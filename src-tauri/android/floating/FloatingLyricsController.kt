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
import kotlin.math.ceil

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
    private data class Line(val timeMs: Long, val text: String, val translation: String = "")
    private var lines: List<Line> = emptyList()
    private var positionBaseMs = 0L
    private var baseElapsed = 0L
    private var playing = false
    private var activeIndex = -2

    // ---- 样式（纯文字：仅字号与颜色；宽度按内容/屏幕自适应） ----
    private var fontSizePx = 22f
    private var textColor = Color.WHITE

    // ---- 视图 ----
    private var root: LinearLayout? = null
    private var currentLineView: TextView? = null
    private var translationView: TextView? = null
    private var playPauseBtn: TextView? = null
    private var controlsRow: LinearLayout? = null
    private var params: WindowManager.LayoutParams? = null
    private val controlButtons: MutableList<TextView> = mutableListOf()
    /** 用户拖动过（或上次会话保存过位置）后不再自动水平居中 */
    private var userPositioned = false

    /** 控制栏默认隐藏，点击歌词时显示，闲置数秒后自动收起 */
    private var controlsVisible = false
    private val hideControlsTask = Runnable { hideControls() }

    // 拖动 / 点击判定（单击 = 切换控制栏；双击 = 回主界面；拖动超过阈值 = 移动悬浮窗）
    private var downRawX = 0f
    private var downRawY = 0f
    private var movedDuringTouch = false
    private var lastTapUpMs = 0L
    private val singleTapTask = Runnable { toggleControls() }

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

    /**
     * @param notifyWeb 是否把「已隐藏」回传前端。用户主动关闭时为 true（需要清掉持久化状态）；
     *   Activity 销毁/配置变更释放时为 false——这种被动隐藏不代表用户意图，
     *   若回传 false 会把「上次退出前显示」的错误状态写进前端持久化，导致每次启动都要手工再开。
     */
    private fun hideInternal(notifyWeb: Boolean) {
        onMain {
            if (!visible) return@onMain
            visible = false
            handler.removeCallbacks(ticker)
            runCatching { windowManager.removeView(root) }.onFailure { Log.w(TAG, "remove overlay failed", it) }
            root = null
            currentLineView = null
            translationView = null
            controlsRow = null
            controlButtons.clear()
            playPauseBtn = null
            params = null
            controlsVisible = false
            handler.removeCallbacks(hideControlsTask)
            if (notifyWeb) dispatchState(false)
        }
    }

    @JavascriptInterface
    fun hide() = hideInternal(notifyWeb = true)

    /**
     * Activity 销毁时释放：移除悬浮窗、停掉所有定时/单击回调，避免持有的
     * WindowManager View 与 Activity Context 泄漏（配置变更/重建后残留悬浮窗）。
     * 不回传隐藏状态给前端——保留用户「上次显示」的偏好，下次启动自动恢复。
     */
    fun release() {
        onMain {
            hideInternal(notifyWeb = false)
            handler.removeCallbacksAndMessages(null)
            main.removeCallbacksAndMessages(null)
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
        val widthPx = dpToPx(96)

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
                userPositioned = true
                x = savedX.coerceIn(0, (dm.widthPixels - widthPx).coerceAtLeast(0))
                y = savedY.coerceIn(0, (dm.heightPixels - dpToPx(48)).coerceAtLeast(0))
            } else {
                x = ((dm.widthPixels - widthPx) / 2).coerceAtLeast(0)
                y = dpToPx(80)
            }
        }
        params = p

        val rootView = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            // 纯文字：无背景、无整体透明度，仅保留防止字形裁切的最小内边距
            setPadding(dpToPx(4), dpToPx(3), dpToPx(4), dpToPx(3))
            background = null
            alpha = 1f
            isClickable = true
        }
        root = rootView

        // 当前句：始终单行，歌词内嵌换行在解析时折叠；超宽由 TextView 末尾省略
        val currentLine = TextView(context).apply {
            text = context.getString(R.string.fl_no_lyrics)
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
            gravity = Gravity.CENTER
            isSingleLine = true
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
            includeFontPadding = false
        }
        currentLineView = currentLine

        // 译文：可选，无译文时隐藏（GONE），避免空行撑高悬浮窗
        val translation = TextView(context).apply {
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx * 0.8f)
            gravity = Gravity.CENTER
            isSingleLine = true
            maxLines = 1
            ellipsize = android.text.TextUtils.TruncateAt.END
            includeFontPadding = false
            alpha = 0.85f
            visibility = View.GONE
        }
        translationView = translation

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

        // 歌词TextView 用 MATCH_PARENT 占满窗口宽度，gravity=CENTER 才能真正居中；
        // 若用默认 WRAP_CONTENT，控件宽度==文字宽度，CENTER 不产生任何偏移（视觉左对齐）。
        val textLp = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT,
            LinearLayout.LayoutParams.WRAP_CONTENT
        )
        rootView.addView(currentLine, textLp)
        rootView.addView(translation, LinearLayout.LayoutParams(textLp))
        rootView.addView(controls)

        updatePlayPauseIcon()

        // 拖动：除控制按钮外均可拖动
        rootView.setOnTouchListener { _, event -> handleDrag(event) }

        runCatching { windowManager.addView(rootView, p) }
            .onFailure { Log.w(TAG, "add overlay failed", it) }
        currentLine.post { resizeToContent() }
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
        // 颜色 / 字号应用到已有视图；宽度仍由歌词内容与屏幕边界决定
        currentLineView?.apply {
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
        }
        translationView?.apply {
            setTextColor(textColor)
            setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx * 0.8f)
        }
        playPauseBtn?.setTextColor(textColor)
        for (btn in controlButtons) {
            btn.setTextColor(textColor)
            btn.setTextSize(TypedValue.COMPLEX_UNIT_PX, fontSizePx)
            btn.background = circleBg(withAlpha(textColor, 0.16f))
        }
        resizeToContent()
    }

    /** 根据当前歌词实测宽度，并把悬浮窗限制在屏幕可视范围内 */
    private fun resizeToContent() {
        val rootView = root ?: return
        val lp = params ?: return
        val view = currentLineView ?: return
        val dm = context.resources.displayMetrics
        val maxWidth = (dm.widthPixels - dpToPx(16)).coerceAtLeast(dpToPx(96))
        val minWidth = if (controlsVisible) dpToPx(180) else dpToPx(96)
        val textWidth = view.text.toString().split('\n').maxOfOrNull { view.paint.measureText(it) } ?: 0f
        // 译文可能比原文更宽，取两者较大值，避免译文被省略号截断
        val translationWidth = translationView?.takeIf { it.visibility == View.VISIBLE }
            ?.let { v -> v.text.toString().split('\n').maxOfOrNull { v.paint.measureText(it) } } ?: 0f
        val desiredWidth = (ceil(maxOf(textWidth, translationWidth).toDouble()).toInt() + dpToPx(16))
            .coerceIn(minWidth, maxWidth)
        if (lp.width != desiredWidth) {
            lp.width = desiredWidth
            // 窗口贴合文字后宽度变化；若仍按左上角定位，歌词会越变越靠左。
            // 未被用户拖动时保持水平中心不动，歌词才真正居中。
            lp.x = if (userPositioned) {
                lp.x.coerceIn(0, (dm.widthPixels - desiredWidth).coerceAtLeast(0))
            } else {
                ((dm.widthPixels - desiredWidth) / 2).coerceAtLeast(0)
            }
        }
        val viewHeight = rootView.height.takeIf { it > 0 } ?: dpToPx(64)
        lp.y = lp.y.coerceIn(0, (dm.heightPixels - viewHeight).coerceAtLeast(0))
        runCatching { windowManager.updateViewLayout(rootView, lp) }
            .onFailure { Log.w(TAG, "resize overlay failed", it) }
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
        // 显示当前句；非同步歌词（全部 timeMs=0）且无命中时回退到首句，避免空白
        val line = if (idx >= 0) lines[idx] else lines.firstOrNull()
        val text = line?.text ?: context.getString(R.string.fl_no_lyrics)
        view.text = if (text.isBlank()) context.getString(R.string.fl_no_lyrics) else text
        translationView?.apply {
            val tr = line?.translation.orEmpty()
            this.text = tr
            visibility = if (tr.isBlank()) View.GONE else View.VISIBLE
        }
        resizeToContent()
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
        resizeToContent()
        handler.removeCallbacks(hideControlsTask)
        handler.postDelayed(hideControlsTask, HIDE_CONTROLS_DELAY)
    }

    private fun hideControls() {
        val row = controlsRow ?: return
        controlsVisible = false
        row.visibility = View.GONE
        resizeToContent()
        handler.removeCallbacks(hideControlsTask)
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
                // 位移超过阈值即判定为拖动（否则视为点击 / 双击）
                if (!movedDuringTouch &&
                    (Math.abs(event.rawX - downRawX) > TAP_SLOP ||
                        Math.abs(event.rawY - downRawY) > TAP_SLOP)
                ) {
                    movedDuringTouch = true
                    userPositioned = true
                    handler.removeCallbacks(singleTapTask)
                    lastTapUpMs = 0L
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
                    if (event.action == MotionEvent.ACTION_CANCEL) {
                        handler.removeCallbacks(singleTapTask)
                        lastTapUpMs = 0L
                    } else if (!movedDuringTouch) {
                        val now = SystemClock.uptimeMillis()
                        if (now - lastTapUpMs <= DOUBLE_TAP_TIMEOUT_MS) {
                            // 双击歌词：回主界面；单击延迟未执行时直接取消
                            handler.removeCallbacks(singleTapTask)
                            lastTapUpMs = 0L
                            activateMain()
                        } else {
                            lastTapUpMs = now
                            handler.postDelayed(singleTapTask, DOUBLE_TAP_TIMEOUT_MS)
                        }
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
                    .replace(Regex("[\\r\\n]+"), " ")
                    .replace(Regex("\\s+"), " ")
                    .trim()
                val translation = obj.optString("translation", "")
                    .replace(Regex("[\\r\\n]+"), " ")
                    .replace(Regex("\\s+"), " ")
                    .trim()
                out.add(Line(timeMs, text, translation))
            }
        }.onFailure { Log.w(TAG, "parse lyrics failed", it) }
        return out
    }

    private fun parseStyle(json: String) {
        runCatching {
            val obj = JSONObject(json)
            if (obj.has("fontSizePx")) fontSizePx = obj.optDouble("fontSizePx", 22.0).toFloat()
            if (obj.has("textColor")) textColor = Color.parseColor(obj.optString("textColor", "#ffffff"))
        }.onFailure { Log.w(TAG, "parse style failed", it) }
    }

    /** 双击悬浮歌词时把应用主界面带回前台 */
    private fun activateMain() {
        runCatching {
            val intent = context.packageManager.getLaunchIntentForPackage(context.packageName) ?: return
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            context.startActivity(intent)
        }.onFailure { Log.w(TAG, "activate main failed", it) }
    }

    private fun dpToPx(dp: Int): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, dp.toFloat(), context.resources.displayMetrics).toInt()

    private fun dpToPx(dp: Float): Int =
        TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, dp, context.resources.displayMetrics).toInt()

    private fun withAlpha(color: Int, factor: Float): Int {
        val a = (Color.alpha(color) * factor).toInt().coerceIn(0, 255)
        return Color.argb(a, Color.red(color), Color.green(color), Color.blue(color))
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
        /** 双击判定窗口（毫秒）；单击控制栏显隐会延迟该时长再执行 */
        private const val DOUBLE_TAP_TIMEOUT_MS = 300L
        /** 控制栏显示后无操作自动收起的延迟（毫秒） */
        private const val HIDE_CONTROLS_DELAY = 3000L
    }
}
