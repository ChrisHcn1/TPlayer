package com.tplayer

import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.graphics.Color
import android.graphics.PixelFormat
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject

/**
 * Android 原生悬浮歌词（系统级悬浮窗）。
 *
 * 为什么是原生而非 WebView 浮层：应用退到后台 / 锁屏后，Tauri 的 WebView 会被系统冻结
 * （计时器与渲染暂停），纯前端浮层会停更；而本组件由 Android 进程持有，经 [WindowManager]
 * 以 [WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY] 覆盖在任意 App 之上，满足
 * 「后台播放时仍能看到歌词并控制」的需求（含车机环境）。
 *
 * 歌词高亮策略：前端以低频（1s）推送播放进度做「漂移校正」，本组件自身按播放态用墙钟
 * 时间推算当前进度（playing 时 = 基准 + 经过墙钟），即使 WebView 冻结也能持续高亮当前行。
 *
 * 控制指令复用既有通道：按钮 → [MediaSessionController.dispatch] → WebView 事件
 * `android-media-key` → 前端 [applyMediaAction] → Rust，与锁屏 / 蓝牙线控同源，零新增后端。
 *
 * 注意：src-tauri/gen/android 被 .gitignore 忽略，本文件由 scripts/sync-android-sources.ps1
 * 同步进生成工程，且清单需声明 SYSTEM_ALERT_WINDOW（脚本已注入）。
 */
class FloatingLyricsController(
    private val context: Context,
    private val webView: WebView?,
) {
    private val handler = Handler(Looper.getMainLooper())
    private val windowManager = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager
    private val prefs: SharedPreferences =
        context.getSharedPreferences("tplayer-floating", Context.MODE_PRIVATE)

    private val main = Handler(Looper.getMainLooper())

    /** 主线程安全执行（JavaBridge 线程调用 @JavascriptInterface 时需切主线程） */
    private fun onMain(block: () -> Unit) {
        val safe: () -> Unit = {
            runCatching { block() }
                .onFailure { Log.w(TAG, "floating lyrics call failed", it) }
            Unit
        }
        if (Looper.myLooper() == Looper.getMainLooper()) safe() else main.post(safe)
    }

    @Volatile
    private var visible = false

    // ---- 歌词与播放状态 ----
    private data class Line(val timeMs: Long, val text: String)
    private var lines: List<Line> = emptyList()
    private var positionBaseMs = 0L
    private var baseElapsed = 0L
    private var playing = false
    private var activeIndex = -2

    // ---- 样式 ----
    private var fontSizePx = 22f
    private var opacity = 0.9f
    private var textColor = Color.WHITE
    private var bgColor = Color.parseColor("#12141A")
    private var widthDp = 360

    // ---- 视图 ----
    private var root: LinearLayout? = null
    private var currentLineView: TextView? = null
    private var playPauseBtn: TextView? = null
    private var controlsRow: LinearLayout? = null
    private var params: WindowManager.LayoutParams? = null
    private val controlButtons: MutableList<TextView> = mutableListOf()

    /** 控制栏默认隐藏，点击歌词时显示，闲置数秒后自动收起 */
    private var controlsVisible = false
    private val hideControlsTask = Runnable { hideControls() }

    // 拖动 / 点击判定（点击歌词 = 切换控制栏；拖动超过阈值 = 移动悬浮窗）
    private var downRawX = 0f
    private var downRawY = 0f
    private var movedDuringTouch = false

    /** 自带回退定时器：playing 时按墙钟推算进度，持续高亮当前行 */
    private val ticker = object : Runnable {
        override fun run() {
            if (!visible || !playing) return
            updateActiveLine()
            handler.postDelayed(this, TICK_MS)
        }
    }

    // ================= 权限 =================

    /** 是否已授予「显示在其他应用上」权限 */
    @JavascriptInterface
    fun canDrawOverlay(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.M || Settings.canDrawOverlays(context)

    /** 跳转系统设置申请悬浮窗权限 */
    @JavascriptInterface
    fun requestPermission() {
        onMain {
            if (canDrawOverlay()) return@onMain
            runCatching {
                val intent = Intent(
                    Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                    Uri.parse("package:${context.packageName}"),
                )
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                context.startActivity(intent)
            }.onFailure { Log.w(TAG, "open overlay permission settings failed", it) }
        }
    }

    // ================= 生命周期 =================

    @JavascriptInterface
    fun isVisible(): Boolean = visible

    @JavascriptInterface
    fun show() {
        onMain {
            if (visible) return@onMain
            if (!canDrawOverlay()) return@onMain
            visible = true
            buildAndAttach()
            updateActiveLine()
            if (playing) handler.post(ticker)
            dispatchState(true)
        }
    }

    @JavascriptInterface
    fun hide() {
        onMain {
            if (!visible) return@onMain
            visible = false
            handler.removeCallbacks(ticker)
            runCatching { windowManager.removeView(root) }.onFailure { Log.w(TAG, "remove overlay failed", it) }
            root = null
            currentLineView = null
            controlsRow = null
            controlButtons.clear()
            playPauseBtn = null
            params = null
            controlsVisible = false
            handler.removeCallbacks(hideControlsTask)
            dispatchState(false)
        }
    }

    @JavascriptInterface
    fun setLyrics(json: String) {
        onMain {
            lines = parseLines(json)
            activeIndex = -2
            updateActiveLine()
        }
    }

    @JavascriptInterface
    fun setPlayback(positionMs: Long, playing: Boolean) {
        onMain {
            positionBaseMs = positionMs.coerceAtLeast(0)
            baseElapsed = SystemClock.elapsedRealtime()
            val wasPlaying = this.playing
            this.playing = playing
            if (playing && !wasPlaying) handler.post(ticker)
            updatePlayPauseIcon()
            updateActiveLine()
        }
    }

    @JavascriptInterface
    fun setStyle(json: String) {
        onMain {
            parseStyle(json)
            applyStyle()
        }
    }

    // ================= 构建与样式 =================

    private fun buildAndAttach() {
        val dm = context.resources.displayMetrics
        val widthPx = dpToPx(widthDp)

        val p = WindowManager.LayoutParams().apply {
            type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
            } else {
                @Suppress("DEPRECATION")
                WindowManager.LayoutParams.TYPE_PHONE
            }
            format = PixelFormat.TRANSLUCENT
            flags = (
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                    or WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                    or WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                )
            gravity = Gravity.TOP or Gravity.START
            width = widthPx
            height = WindowManager.LayoutParams.WRAP_CONTENT
            // 记忆位置；首次落在顶部居中
            val savedX = prefs.getInt(KEY_X, Int.MIN_VALUE)
            val savedY = prefs.getInt(KEY_Y, Int.MIN_VALUE)
            if (savedX != Int.MIN_VALUE && savedY != Int.MIN_VALUE) {
                x = savedX
                y = savedY
            } else {
                x = ((dm.widthPixels - widthPx) / 2).coerceAtLeast(0)
                y = dpToPx(80)
            }
        }
        params = p

        val rootView = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dpToPx(12), dpToPx(10), dpToPx(12), dpToPx(10))
            alpha = opacity
            background = roundedBg(bgColor)
            isClickable = true
        }
        root = rootView

        // 单行歌词（当前句）：超长截断，避免占用过多面积
        val currentLine = TextView(context).apply {
            text = context.getString(R.string.fl_no_lyrics)
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
            gravity = Gravity.CENTER
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
            setPadding(0, dpToPx(2), 0, dpToPx(2))
        }
        currentLineView = currentLine

        // 控制栏：上一首 / 播放暂停 / 下一首 / 关闭（关闭并入控制栏以压缩高度）
        val controls = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            setPadding(0, dpToPx(6), 0, 0)
        }
        val prevBtn = makeControlButton(R.string.fl_previous, "⏮") {
            MediaSessionController.dispatch("previous")
        }
        playPauseBtn = makeControlButton(R.string.fl_play, "▶") {
            MediaSessionController.dispatch(if (playing) "pause" else "play")
        }
        val nextBtn = makeControlButton(R.string.fl_next, "⏭") {
            MediaSessionController.dispatch("next")
        }
        val closeBtn = makeControlButton(R.string.fl_close, "✕") {
            hide()
        }
        controls.addView(prevBtn)
        controls.addView(playPauseBtn)
        controls.addView(nextBtn)
        controls.addView(closeBtn)
        // 控制栏默认隐藏，点击歌词时显隐
        controls.visibility = View.GONE
        controlsRow = controls

        rootView.addView(currentLine)
        rootView.addView(controls)

        updatePlayPauseIcon()

        // 拖动：除控制按钮外均可拖动
        rootView.setOnTouchListener { _, event -> handleDrag(event) }

        runCatching { windowManager.addView(rootView, p) }
            .onFailure { Log.w(TAG, "add overlay failed", it) }
    }

    private fun makeControlButton(textRes: Int, glyph: String, onClick: () -> Unit): TextView {
        val btn = TextView(context).apply {
            contentDescription = context.getString(textRes)
            text = glyph
            textAlignment = View.TEXT_ALIGNMENT_CENTER
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
            setPadding(dpToPx(12), dpToPx(6), dpToPx(12), dpToPx(6))
            background = circleBg(withAlpha(textColor, 0.16f))
            setOnClickListener { onClick() }
        }
        controlButtons.add(btn)
        return btn
    }

    private fun applyStyle() {
        root?.let {
            it.alpha = opacity
            it.background = roundedBg(bgColor)
        }
        params?.let { lp ->
            lp.width = dpToPx(widthDp)
            runCatching { windowManager.updateViewLayout(root, lp) }
        }
        // 颜色 / 字号应用到已有视图
        currentLineView?.apply {
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
        }
        playPauseBtn?.setTextColor(textColor)
        for (btn in controlButtons) {
            btn.setTextColor(textColor)
            btn.setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
            btn.background = circleBg(withAlpha(textColor, 0.16f))
        }
    }

    // ================= 播放进度与高亮 =================

    private fun currentMs(): Long =
        if (playing) positionBaseMs + (SystemClock.elapsedRealtime() - baseElapsed) else positionBaseMs

    private fun updateActiveLine() {
        val view = currentLineView ?: return
        val ms = currentMs()
        // 找到时间 <= 当前进度的最大下标（同步歌词）
        var idx = -1
        for (i in lines.indices) {
            if (lines[i].timeMs in 1..ms) idx = i else break
        }
        if (idx == activeIndex) return
        activeIndex = idx
        // 单行显示当前句；非同步歌词（全部 timeMs=0）且无命中时回退到首句，避免空白
        val text = if (idx >= 0) {
            lines[idx].text
        } else if (lines.isNotEmpty()) {
            lines[0].text
        } else {
            context.getString(R.string.fl_no_lyrics)
        }
        view.text = if (text.isBlank()) context.getString(R.string.fl_no_lyrics) else text
    }

    private fun updatePlayPauseIcon() {
        playPauseBtn?.text = if (playing) "⏸" else "▶"
    }

    /** 点击歌词：控制栏显隐切换 */
    private fun toggleControls() {
        if (controlsVisible) hideControls() else showControls()
    }

    private fun showControls() {
        val row = controlsRow ?: return
        controlsVisible = true
        row.visibility = View.VISIBLE
        relayout()
        handler.removeCallbacks(hideControlsTask)
        handler.postDelayed(hideControlsTask, HIDE_CONTROLS_DELAY)
    }

    private fun hideControls() {
        val row = controlsRow ?: return
        controlsVisible = false
        row.visibility = View.GONE
        relayout()
        handler.removeCallbacks(hideControlsTask)
    }

    /** 控制栏显隐导致悬浮窗高度变化时，通知 WindowManager 重新测量 */
    private fun relayout() {
        runCatching { windowManager.updateViewLayout(root, params) }
    }

    // ================= 拖动 =================

    private var dragging = false
    private var dragOffsetX = 0
    private var dragOffsetY = 0

    private fun handleDrag(event: MotionEvent): Boolean {
        when (event.action) {
            MotionEvent.ACTION_DOWN -> {
                // 命中控制按钮则不拖动，交给按钮处理点击
                if (isTouchOnControls(event.x, event.y)) {
                    dragging = false
                    movedDuringTouch = false
                    return false
                }
                dragging = true
                movedDuringTouch = false
                downRawX = event.rawX
                downRawY = event.rawY
                val p = params ?: return true
                dragOffsetX = event.rawX.toInt() - p.x
                dragOffsetY = event.rawY.toInt() - p.y
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (!dragging) return false
                // 位移超过阈值即判定为拖动（否则视为点击）
                if (!movedDuringTouch &&
                    (Math.abs(event.rawX - downRawX) > TAP_SLOP ||
                        Math.abs(event.rawY - downRawY) > TAP_SLOP)
                ) {
                    movedDuringTouch = true
                }
                val p = params ?: return true
                val dm = context.resources.displayMetrics
                val viewW = p.width
                val viewH = root?.height ?: dpToPx(160)
                p.x = (event.rawX.toInt() - dragOffsetX)
                    .coerceIn(0, (dm.widthPixels - viewW).coerceAtLeast(0))
                p.y = (event.rawY.toInt() - dragOffsetY)
                    .coerceIn(0, (dm.heightPixels - viewH).coerceAtLeast(0))
                runCatching { windowManager.updateViewLayout(root, p) }
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (dragging) {
                    dragging = false
                    if (!movedDuringTouch) {
                        // 点击歌词：切换控制栏显隐
                        toggleControls()
                    } else {
                        params?.let { prefs.edit().putInt(KEY_X, it.x).putInt(KEY_Y, it.y).apply() }
                    }
                }
                return false
            }
            else -> return false
        }
    }

    private fun isTouchOnControls(x: Float, y: Float): Boolean {
        val rect = android.graphics.Rect()
        for (btn in controlButtons) {
            btn.getHitRect(rect)
            if (rect.contains(x.toInt(), y.toInt())) return true
        }
        return false
    }

    // ================= 解析与工具 =================

    private fun parseLines(json: String): List<Line> {
        val out = mutableListOf<Line>()
        runCatching {
            val arr = JSONArray(json)
            for (i in 0 until arr.length()) {
                val obj = arr.getJSONObject(i)
                val timeMs = obj.optLong("timeMs", 0L)
                val text = obj.optString("text", "")
                out.add(Line(timeMs, text))
            }
        }.onFailure { Log.w(TAG, "parse lyrics failed", it) }
        return out
    }

    private fun parseStyle(json: String) {
        runCatching {
            val obj = JSONObject(json)
            if (obj.has("fontSizePx")) fontSizePx = obj.optDouble("fontSizePx", 22.0).toFloat()
            if (obj.has("opacity")) opacity = obj.optDouble("opacity", 0.9).toFloat()
            if (obj.has("textColor")) textColor = Color.parseColor(obj.optString("textColor", "#ffffff"))
            if (obj.has("bgColor")) bgColor = Color.parseColor(obj.optString("bgColor", "#12141A"))
            if (obj.has("widthDp")) widthDp = obj.optInt("widthDp", 360)
        }.onFailure { Log.w(TAG, "parse style failed", it) }
    }

    private fun dpToPx(dp: Int): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, dp.toFloat(), context.resources.displayMetrics).toInt()

    private fun dpToPx(dp: Float): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, dp, context.resources.displayMetrics).toInt()

    private fun withAlpha(color: Int, factor: Float): Int {
        val a = (Color.alpha(color) * factor).toInt().coerceIn(0, 255)
        return Color.argb(a, Color.red(color), Color.green(color), Color.blue(color))
    }

    private fun roundedBg(color: Int): GradientDrawable =
        GradientDrawable().apply {
            setColor(color)
            cornerRadius = dpToPx(12).toFloat()
        }

    private fun circleBg(color: Int): GradientDrawable =
        GradientDrawable().apply {
            setColor(color)
            cornerRadius = dpToPx(20).toFloat()
        }

    /** 关闭按钮回传前端，同步「期望可见」开关状态 */
    private fun dispatchState(visible: Boolean) {
        val view = webView ?: return
        val safe = if (visible) "true" else "false"
        val script =
            "window.dispatchEvent(new CustomEvent('android-floating-lyrics',{detail:{visible:$safe}}))"
        if (Looper.myLooper() == Looper.getMainLooper()) view.evaluateJavascript(script, null)
        else view.post { view.evaluateJavascript(script, null) }
    }

    companion object {
        private const val TAG = "TPlayerFloating"
        private const val KEY_X = "overlay_x"
        private const val KEY_Y = "overlay_y"
        private const val TICK_MS = 100L
        /** 判定为拖动（而非点击）的位移阈值（像素） */
        private const val TAP_SLOP = 8f
        /** 控制栏显示后无操作自动收起的延迟（毫秒） */
        private const val HIDE_CONTROLS_DELAY = 3000L
    }
}
