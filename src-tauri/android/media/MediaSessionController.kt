package com.tplayer

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaMetadata
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Base64
import android.util.Log
import android.view.WindowManager
import android.webkit.JavascriptInterface
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * 前端 WebView 可调用的 JS 桥：把当前曲目与播放状态推给原生 MediaSession，
 * 使蓝牙耳机 / 系统锁屏能显示歌名、艺术家与控制状态；并管理音频焦点。
 *
 * 命名为 `AndroidMediaBridge`，前端通过 `window.AndroidMediaBridge.xxx(...)` 调用。
 */
class AndroidMediaBridge(private val controller: MediaSessionController) {
    /**
     * addJavascriptInterface 的方法运行在 WebView 的 JavaBridge 线程，而非主线程。
     * MediaSession / 通知 / 音频焦点都在主线程维护，统一 post 过去避免竞态与
     * 「只在主线程有效」的 API 被误用。已在主线程时立即执行，减少一次调度。
     */
    private val main = Handler(Looper.getMainLooper())
    /** 封面 base64 解码/位图采样放到后台线程，避免车机切歌时阻塞 WebView 主线程 */
    private val artworkExecutor: ExecutorService =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "TPlayerArtwork").apply { isDaemon = true }
        }

    /** Activity 销毁时关闭后台解码线程池，避免频繁重建累积线程刘 */
    fun dispose() {
        // WakeLock 释放由 MediaSessionController.release() 负责（playing→pause 时已释放，
        // 这里只处理 AndroidMediaBridge 自己的 artwork 后台线程池）。
        artworkExecutor.shutdownNow()
    }

    private fun onMain(block: () -> Unit) {
        // JavaBridge 线程上的未捕获异常会直接终止进程（真机表现为随机闪退）。
        // 媒体控制只是附加能力，任何一次调用失败都只记录、不影响播放。
        val safe: () -> Unit = {
            runCatching { block() }
                .onFailure { Log.w("TPlayerMedia", "media bridge call failed", it) }
            Unit
        }
        if (Looper.myLooper() == Looper.getMainLooper()) safe()
        else main.post(safe)
    }

    @JavascriptInterface
    fun updateMetadata(
        title: String?,
        artist: String?,
        mediaId: String?,
        album: String?,
        durationMs: Long,
    ) {
        onMain {
            controller.updateMetadata(
                title ?: "",
                artist ?: "",
                mediaId ?: "",
                album ?: "",
                durationMs,
            )
        }
    }

    /** 当前曲目封面（data URL），解码放到后台线程后再回主线程发布 */
    @JavascriptInterface
    fun updateArtwork(dataUrl: String?) {
        artworkExecutor.execute {
            val bitmap = runCatching { decodeArtworkDataUrl(dataUrl) }
                .onFailure { Log.w("TPlayerMedia", "artwork decode failed", it) }
                .getOrNull()
            main.post {
                runCatching { controller.applyArtwork(bitmap) }
                    .onFailure { Log.w("TPlayerMedia", "artwork publish failed", it) }
            }
        }
    }

    private fun decodeArtworkDataUrl(dataUrl: String?): Bitmap? {
        if (dataUrl.isNullOrBlank() || !dataUrl.startsWith("data:image/")) return null
        val comma = dataUrl.indexOf(',')
        if (comma < 0) return null
        val bytes = Base64.decode(dataUrl.substring(comma + 1), Base64.DEFAULT)
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val target = 256
        val scale = maxOf(1, minOf(bounds.outWidth / target, bounds.outHeight / target))
        val decoded = BitmapFactory.Options().apply { inSampleSize = scale }
        return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, decoded)
    }

    /** 前芳端曲库浏览查询结果回传，匹配 [MediaSessionController.requestBrowse] */
    @JavascriptInterface
    fun onBrowseResult(requestId: String?, json: String?) {
        val id = requestId ?: return
        val value = json ?: "[]"
        onMain { controller.resolveBrowseRequest(id, value) }
    }

    @JavascriptInterface
    fun updatePlayback(playing: Boolean) {
        onMain { controller.updatePlayback(playing) }
    }

    /** 播放彻底停止（非暂停）时调用：放弃音频焦点，允许其他应用接管媒体流 */
    @JavascriptInterface
    fun abandonFocus() {
        onMain { controller.abandonFocus() }
    }

    /** 当前歌词行变化（毫秒级滚动）时调用：推送到原生 MediaSession，供锁屏 / 通知显示 */
    @JavascriptInterface
    fun updateLyric(line: String?) {
        val value = line ?: ""
        onMain { controller.updateLyric(value) }
    }

    /**
     * 播放位置 / 总时长（毫秒）。由前端以低频（约 1s）推送，原生只记录一次基准，
     * 之后锁屏进度条由系统按 playbackSpeed 自行推算，**不产生持续 IPC**。
     */
    @JavascriptInterface
    fun updateProgress(positionMs: Long, durationMs: Long) {
        onMain { controller.updateProgress(positionMs, durationMs) }
    }

    /** 播放列表彻底清空 / 停止时调用：退出前台服务，避免后台常驻耗电 */
    @JavascriptInterface
    fun stopForegroundPlayback() {
        onMain { controller.stopForegroundPlayback() }
    }

    /** 播放页常亮：用户主动开启，暂停/停止时由前端关闭 */
    @JavascriptInterface
    fun setKeepScreenOn(enabled: Boolean) {
        onMain { controller.setKeepScreenOn(enabled) }
    }
}

/** 通知与锁屏展示用的轻量状态快照（供 [MediaPlaybackService] 构建通知） */
data class MediaSnapshot(
    val title: String = "",
    val artist: String = "",
    val lyric: String = "",
    val playing: Boolean = false,
    val artwork: Bitmap? = null,
)

/**
 * Android 媒体会话 + 音频焦点管理。
 *
 * 解决两个核心问题：
 *  1. 蓝牙耳机 / 线控 / 锁屏控制（[MediaSession]）；
 *  2. 来电等音频焦点抢占后自动恢复（[AudioManager] + [AudioFocusRequest]）。
 *
 * 音频焦点恢复闭环：
 *  - 开始/恢复播放（updatePlayback(true)）→ requestAudioFocus(AUDIOFOCUS_GAIN)；
 *  - 短暂停失（来电 AUDIOFOCUS_LOSS_TRANSIENT）→ 暂停并记录 needResume，等待回归；
 *  - 焦点回归（AUDIOFOCUS_GAIN，通话结束）→ 若 needResume，则恢复播放；
 *  - 永久丢失（AUDIOFOCUS_LOSS）→ 暂停并标记待恢复，焦点回归（GAIN）后续播；
 *  - 暂停（updatePlayback(false)）**不**立即放弃焦点：保留焦点才能在未来来电结束后
 *    仍能收到 GAIN 并自动恢复，避免"声道/状态无法回落"导致的无法继续播放。
 *  - 彻底停止（abandonFocus）才释放焦点。
 *
 * 兼容性：AudioFocusRequest 需 API 26+，低版本走旧 [AudioManager.requestAudioFocus] 重载。
 */
class MediaSessionController(
    private val context: android.content.Context,
    webView: android.webkit.WebView?,
) {
    /**
     * 控制器是 Activity 级单例，而 WebView 会在重建（配置变更 / 进程内重新创建）时换实例；
     * 若固定持有构造期的实例，线控与车机指令会打到已销毁的 WebView 上被静默丢弃，
     * 因此由 [attachWebView] 随时重新挂接。
     */
    @Volatile
    private var webView: android.webkit.WebView? = webView

    /** WebView 重建后重新挂接（见 [webView]） */
    fun attachWebView(view: android.webkit.WebView?) {
        webView = view
    }

    private val handler = Handler(Looper.getMainLooper())
    private val session: MediaSession = MediaSession(context, "TPlayer")
    private val audioManager =
        context.getSystemService(Context.AUDIO_SERVICE) as AudioManager

    private var focusRequest: AudioFocusRequest? = null
    private var hasFocus = false
    /** 最近一次已知播放态：用于区分"来电打断了正在播放"还是"本就暂停" */
    internal var lastPlaying = false
        private set
    /** 因短暂丢失焦点而暂停，通话结束需自动恢复 */
    private var needResume = false

    /**
     * PARTIAL_WAKE_LOCK：Android Doze 模式下 CPU 仍持续运行。
     *
     * 为什么需要它：前台服务（FOREGROUND_SERVICE_MEDIA_PLAYBACK）只保证进程不被杀，
     * 但 Doze / 低功耗模式下系统仍会把前台服务的普通 CPU 线程（含 Rust 跨语言
     * 调用的 progress-clock 线程）的 sleep 拉长到几秒甚至几十秒。没有 PARTIAL
     * 锁时 progress-clock 的 50ms tick 被节流 → 曲末判定窗口被错过 → 表现为
     * "播放完卡住不跳下一首"。
     *
     * 生命周期：playing=true acquire（不超时，CPU 不挂）；pause/stop 立即 release。
     * PARTIAL 对耗电影响最小（屏幕可熄、其他组件正常休眠），只保证 Rust 音频
     * 引擎与 progress-clock 线程的定时精度。
     *
     * 注意：WAKE_LOCK 权限已在 sync-android-sources.ps1 自动注入 Manifest，
     * 但权限本身只声明 capability，真正生效必须有 PowerManager.acquire() 调用。
     */
    private val wakeLock: android.os.PowerManager.WakeLock? by lazy {
        runCatching {
            val pm = context.getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
            pm.newWakeLock(
                android.os.PowerManager.PARTIAL_WAKE_LOCK,
                "TPlayer:ProgressClock",
            ).apply {
                setReferenceCounted(false) // 手动 acquire/release，避免嵌套释放
            }
        }.getOrNull()
    }

    /** 播放进度基准：只在低频推送时更新，系统据此自行推算锁屏进度条 */
    internal var positionMs = 0L
        private set
    internal var durationMs = 0L
        private set

    /** 通知 / 锁屏状态快照（主线程读写，JS 桥与前台服务均在主线程访问） */
    @Volatile
    var snapshot: MediaSnapshot = MediaSnapshot()
        private set

    /** 供 MediaStyle 通知绑定会话 */
    val token get() = session.sessionToken

    private val focusListener = AudioManager.OnAudioFocusChangeListener { change ->
        Log.i("TPlayerMedia", "focus change=$change lastPlaying=$lastPlaying needResume=$needResume hasFocus=$hasFocus")
        when (change) {
            AudioManager.AUDIOFOCUS_LOSS -> {
                // 永久丢失（其他应用长期占用 / 车机路由切换）：先暂停，但按
                // 「失焦前是否在播」标记待恢复——焦点回来（GAIN）时必须续播，
                // 否则车机切一次蓝牙/USB 就永久停在暂停态，tick 门关闭不再切歌。
                val wasPlaying = lastPlaying
                if (wasPlaying) dispatchToWebView("pause")
                needResume = wasPlaying
                // 必须清 hasFocus：否则后续 updatePlayback(true) 会被
                // requestFocus() 的 `if (hasFocus) return` 早退，永远不再真正申请焦点。
                // 焦点请求本身不 abandon，保证重新拿到焦点时仍能收到 GAIN 回调。
                hasFocus = false
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> {
                // 短暂丢失（来电 / 其他 App 短暂播放）：暂停，记待恢复
                if (lastPlaying) {
                    dispatchToWebView("pause")
                    needResume = true
                }
            }
            AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
                // 可降音量（导航播报等）：保持播放，由系统压低 STREAM_MUSIC 音量
            }
            AudioManager.AUDIOFOCUS_GAIN -> {
                // 焦点确实回来了：无论是否自动恢复，都同步 hasFocus，
                // 避免后续 updatePlayback(true) 误判「已有焦点」而跳过申请。
                hasFocus = true
                // 因失焦（永久 / 瞬态）暂停过的，焦点回归时恢复播放；
                // 用户本就暂停时 needResume=false，不会错误自动播放。
                if (needResume) {
                    needResume = false
                    dispatchToWebView("play")
                }
                // 焦点回归不等于输出路由变化：设备增删 / becoming noisy 已有专门的
                // AudioDeviceCallback / 广播通知。旧实现在这里派发 "focus" 事件，
                // 前端把它当设备变化处理（androidDeviceType 被写成 "unknown" 并
                // 无条件 scheduleReopen），会把正在播放的输出流拆掉重建。
                Log.i("TPlayerMedia", "focus gain handled (no device reopen)")
            }
        }
    }

    init {
        session.setFlags(
            MediaSession.FLAG_HANDLES_MEDIA_BUTTONS or
                MediaSession.FLAG_HANDLES_TRANSPORT_CONTROLS,
        )
        session.setCallback(MediaCallback(), handler)
        // 点击锁屏 / 通知里的媒体卡片回到应用
        val launchIntent = context.packageManager
            .getLaunchIntentForPackage(context.packageName)
            ?: Intent(context, MainActivity::class.java)
        val launch = PendingIntent.getActivity(
            context,
            0,
            launchIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        session.setSessionActivity(launch)
        // 会话从创建起保持活跃：过去在 Activity.onStop() 里置 false，
        // 一到后台锁屏 / 蓝牙控制就消失。是否显示由播放状态决定，而非 Activity 生命周期。
        session.isActive = true
        updatePlayback(false)
        instance = this
        registerDeviceListeners()
    }

    private var deviceCallback: AudioDeviceCallback? = null
    private var noisyReceiver: BroadcastReceiver? = null
    private var listenersRegistered = false
    private var lastDeviceEventAt = 0L

    /**
     * 监听输出设备增删与 ACTION_AUDIO_BECOMING_NOISY。
     *
     * Rust 侧 cpal/Oboe 的流绑定在创建时的设备上，路由切换后不会自动跟随；
     * 这里只负责把变化通知 WebView，由 player_reopen_output 重建输出流。
     * 使用平台 API，不引入 androidx.media 依赖。
     */
    private fun registerDeviceListeners() {
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                val callback = object : AudioDeviceCallback() {
                    override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
                        dispatchAudioEvent("added", audioDeviceType(addedDevices))
                    }

                    override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
                        dispatchAudioEvent("removed", audioDeviceType(removedDevices))
                    }
                }
                audioManager.registerAudioDeviceCallback(callback, handler)
                deviceCallback = callback
            }
            val receiver = object : BroadcastReceiver() {
                override fun onReceive(ctx: Context?, intent: Intent?) {
                    if (intent?.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY) {
                        // 不再派 pause：拔耳机 / 切蓝牙若先暂停，前端再无可靠恢复路径，
                        // 会永久停在 Paused 并关闭 Rust tick 的 Playing 门，播完不续播。
                        // 只派 noisy 事件，由前端重建输出流后继续播放（reopen 不改状态机）。
                        Log.i("TPlayerMedia", "becoming noisy: lastPlaying=$lastPlaying, 仅重建输出流不暂停")
                        dispatchAudioEvent("noisy", "speaker")
                    }
                }
            }
            val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                context.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
            } else {
                @Suppress("UnspecifiedRegisterReceiverFlag")
                context.registerReceiver(receiver, filter)
            }
            noisyReceiver = receiver
            listenersRegistered = true
        }.onFailure { Log.w("TPlayerMedia", "audio device listener unavailable", it) }
    }

    /**
     * 设备增删回调常连续到达；按 600ms 合并，避免频繁重建输出流。
     * `noisy` 只是「立即暂停」提示，不占用合并窗口：拔耳机时随后到达的
     * removed / added 仍必须派发，否则前端只暂停而不重建输出流，恢复播放时
     * 旧流仍绑定已失效设备，表现为「进度在走但没声音，只能重启应用」。
     */
    private fun audioDeviceType(devices: Array<out AudioDeviceInfo>?): String {
        val type = devices?.firstOrNull()?.type ?: return "unknown"
        return when {
            type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ||
                type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO -> "bluetooth"
            type == AudioDeviceInfo.TYPE_WIRED_HEADSET ||
                type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES -> "wired"
            else -> "speaker"
        }
    }

    private fun dispatchAudioEvent(kind: String, type: String = "unknown") {
        val now = SystemClock.elapsedRealtime()
        if (kind != "noisy") {
            if (now - lastDeviceEventAt < 600L) {
                Log.i("TPlayerMedia", "audio event throttled: kind=$kind type=$type")
                return
            }
            lastDeviceEventAt = now
        }
        Log.i("TPlayerMedia", "audio event dispatch: kind=$kind type=$type")
        val view = webView ?: run {
            Log.i("TPlayerMedia", "audio event dropped (no webview): kind=$kind type=$type")
            return
        }
        val safe = kind.replace(Regex("[^a-zA-Z0-9_-]"), "")
        val safeType = type.replace(Regex("[^a-zA-Z0-9_-]"), "")
        val script =
            "window.dispatchEvent(new CustomEvent('android-audio-device',{detail:{kind:'$safe',type:'$safeType'}}))"
        if (Looper.myLooper() == Looper.getMainLooper()) {
            view.evaluateJavascript(script, null)
        } else {
            view.post { view.evaluateJavascript(script, null) }
        }
    }

    fun release() {
        handler.removeCallbacks(degradeForeground)
        // 确保 WakeLock 释放，避免进程退出前锁泄漏
        runCatching { wakeLock?.let { if (it.isHeld) it.release() } }
        if (listenersRegistered) {
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                    deviceCallback?.let { audioManager.unregisterAudioDeviceCallback(it) }
                }
                noisyReceiver?.let { context.unregisterReceiver(it) }
            }.onFailure { Log.w("TPlayerMedia", "audio device listener release failed", it) }
            deviceCallback = null
            noisyReceiver = null
            listenersRegistered = false
        }
        abandonFocus()
        browseRequests.values.forEach { handler.removeCallbacks(it.second) }
        browseRequests.clear()
        MediaPlaybackService.stop(context)
        session.isActive = false
        session.release()
        diagExecutor.shutdownNow()
        if (instance === this) instance = null
    }

    // ---- 音频焦点 ----

    fun requestFocus() {
        if (hasFocus) return
        val result = if (Build.VERSION.SDK_INT >= 26) {
            val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build(),
                )
                .setOnAudioFocusChangeListener(focusListener)
                .build()
            focusRequest = req
            audioManager.requestAudioFocus(req)
        } else {
            @Suppress("DEPRECATION")
            audioManager.requestAudioFocus(
                focusListener,
                AudioManager.STREAM_MUSIC,
                AudioManager.AUDIOFOCUS_GAIN,
            )
        }
        hasFocus = result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
        Log.i("TPlayerMedia", "requestFocus result=$result hasFocus=$hasFocus")
    }

    fun abandonFocus() {
        if (!hasFocus) return
        if (Build.VERSION.SDK_INT >= 26) {
            focusRequest?.let { audioManager.abandonAudioFocusRequest(it) }
        } else {
            @Suppress("DEPRECATION")
            audioManager.abandonAudioFocus(focusListener)
        }
        hasFocus = false
        needResume = false
    }

    // ---- 媒体会话 ----

    /** 缓存最后已知的曲目信息，供前端尚未推送时也能显示正确状态 */
    private var lastTitle: String = ""
    private var lastArtist: String = ""
    private var lastMediaId: String = ""
    private var lastAlbum: String = ""

    /** CarLife 曲库浏览请求：requestId -> (回调, 超时任务) */
    private val browseRequests =
        ConcurrentHashMap<String, Pair<(String) -> Unit, Runnable>>()

    /** 诊断文件写入放后台线程，避免车机频繁请求时阻塞主线程 */
    private val diagExecutor: ExecutorService =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "TPlayerMediaDiag").apply { isDaemon = true }
        }

    private fun diag(event: String) {
        runCatching { Log.i("TPlayerMedia", event) }
        diagExecutor.execute { runCatching { MainActivity.trace(context, event) } }
    }

    fun updateMetadata(
        title: String,
        artist: String,
        mediaId: String,
        album: String,
        duration: Long,
    ) {
        lastTitle = title
        lastArtist = artist
        lastMediaId = mediaId
        lastAlbum = album
        if (duration > 0) durationMs = duration
        snapshot = snapshot.copy(title = title, artist = artist)
        publishMetadata()
        MediaPlaybackService.update(context)
    }

    /** 后台线程解码完成后回主线程发布封面 */
    fun applyArtwork(bitmap: Bitmap?) {
        snapshot = snapshot.copy(artwork = bitmap)
        publishMetadata()
        MediaPlaybackService.update(context)
    }

    /** 设置 Activity 窗口常亮标志；仅影响当前应用窗口，不申请 WakeLock 权限。 */
    fun setKeepScreenOn(enabled: Boolean) {
        runCatching {
            val activity = context as? android.app.Activity ?: return
            val window = activity.window ?: return
            if (enabled) {
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } else {
                window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
        }.onFailure { Log.w("TPlayerMedia", "setKeepScreenOn failed", it) }
    }

    /**
     * 向 WebView 查询浏览树内容。`MediaBrowserController.onLoadChildren`  detach 结果后
     * 在此异步回调；3s 超时兜底，避免 WebView 尚未注入桥时车机一直等待。
     */
    fun requestBrowse(parentId: String, callback: (String) -> Unit) {
        diag("media-browse:request $parentId")
        val requestId = "browse-${SystemClock.elapsedRealtimeNanos()}"
        val timeout = Runnable {
            if (browseRequests.remove(requestId) != null) callback("[]")
        }
        browseRequests[requestId] = callback to timeout
        handler.postDelayed(timeout, 3000L)

        val view = webView
        if (view == null) {
            handler.post {
                if (browseRequests.remove(requestId) != null) callback("[]")
            }
            return
        }
        val script = buildString {
            append("(function(){")
            append("var p=").append(JSONObject.quote(parentId)).append(';')
            append("var id=").append(JSONObject.quote(requestId)).append(';')
            append("var tries=0;")
            append("function done(v){AndroidMediaBridge.onBrowseResult(id, typeof v==='string'?v:JSON.stringify(v||[]));}")
            append("function fail(){AndroidMediaBridge.onBrowseResult(id,'[]');}")
            append("function run(){var fn=window.__tplayerMediaBrowse;")
            append("if(!fn){if(++tries<5){setTimeout(run,400);return;}fail();return;}")
            append("Promise.resolve(fn(p)).then(done)['catch'](fail);}")
            append("run();")
            append("})()")
        }
        runCatching { view.evaluateJavascript(script, null) }
            .onFailure {
                Log.w("TPlayerMedia", "browse query failed", it)
                handler.post {
                    if (browseRequests.remove(requestId) != null) callback("[]")
                }
            }
    }

    fun resolveBrowseRequest(requestId: String, json: String) {
        val pending = browseRequests.remove(requestId) ?: return
        handler.removeCallbacks(pending.second)
        diag("media-browse:result $requestId bytes=${json.length}")
        pending.first(json)
    }

    private fun publishMetadata() {
        val meta = MediaMetadata.Builder()
            .putString(MediaMetadata.METADATA_KEY_TITLE, lastTitle)
            .putString(MediaMetadata.METADATA_KEY_ARTIST, lastArtist)
            .putString(MediaMetadata.METADATA_KEY_ALBUM, lastAlbum)
            .putString(MediaMetadata.METADATA_KEY_MEDIA_ID, lastMediaId)
            .apply {
                if (snapshot.lyric.isNotEmpty()) {
                    putString(MediaMetadata.METADATA_KEY_DISPLAY_SUBTITLE, snapshot.lyric)
                }
                if (durationMs > 0) {
                    putLong(MediaMetadata.METADATA_KEY_DURATION, durationMs)
                }
                snapshot.artwork?.let { putBitmap(MediaMetadata.METADATA_KEY_ART, it) }
            }
            .build()
        session.setMetadata(meta)
    }

    /**
     * 当前歌词行推送到媒体会话元数据。Android 锁屏 / 媒体通知会以
     * [MediaMetadata.METADATA_KEY_DISPLAY_SUBTITLE] 形式展示，实现歌词实时同步。
     * 保留已缓存的标题 / 艺术家，避免覆盖。
     */
    fun updateLyric(line: String) {
        snapshot = snapshot.copy(lyric = line)
        publishMetadata()
        MediaPlaybackService.update(context)
    }

    private val degradeForeground = Runnable {
        // 只移除前台态与通知，保留服务实例：恢复播放时无需重新拉起服务，
        // 也就不会再次触碰 startForegroundService() 的 5s 前台化倒计时。
        if (!lastPlaying) MediaPlaybackService.demote()
    }

    fun updatePlayback(playing: Boolean) {
        if (playing != lastPlaying) {
            Log.i("TPlayerMedia", "updatePlayback playing=$playing")
        }
        handler.removeCallbacks(degradeForeground)
        lastPlaying = playing
        // PARTIAL_WAKE_LOCK：playing 时 acquire（防止 Doze 冻结 Rust progress-clock），
        // 暂停 / 停止时立即 release（省电，progress-clock 本来就会降到 500ms tick）。
        runCatching {
            if (playing) {
                wakeLock?.let { if (!it.isHeld) it.acquire() }
            } else {
                wakeLock?.let { if (it.isHeld) it.release() }
            }
        }
        // 开始/恢复播放 → 申请焦点；暂停 → 保留焦点（便于来电后自动恢复）
        if (playing) requestFocus()
        snapshot = snapshot.copy(playing = playing)
        publishPlaybackState()
        if (playing) {
            MediaPlaybackService.start(context)
        } else {
            // 暂停 30s 后放弃前台优先级：MediaSession 仍 active，锁屏/蓝牙控制保留，
            // 但进程不再以 full foreground 优先级阻止 CPU 深睡。恢复播放会取消该任务。
            handler.postDelayed(degradeForeground, 30_000L)
        }
        MediaPlaybackService.update(context)
    }

    /**
     * 低频进度基准（前端约 1s 一次）。
     *
     * `setState(state, position, speed, updateTime)` 会让系统按 speed 自行外推当前位置，
     * 锁屏进度条持续更新却不需要任何持续 IPC，显著优于每 50ms 推一次事件。
     */
    fun updateProgress(position: Long, duration: Long) {
        positionMs = position.coerceAtLeast(0)
        val durationChanged = durationMs != duration.coerceAtLeast(0)
        durationMs = duration.coerceAtLeast(0)
        // 进度本身只影响 PlaybackState；重复重建 metadata 会带着 artwork 一起重发，造成切歌抖动
        if (durationChanged) publishMetadata()
        publishPlaybackState()
    }

    /** 播放列表清空：结束前台服务，避免后台常驻耗电 */
    fun stopForegroundPlayback() {
        lastPlaying = false
        snapshot = snapshot.copy(playing = false)
        publishPlaybackState()
        MediaPlaybackService.stop(context)
        abandonFocus()
    }

    private fun publishPlaybackState() {
        val actions =
            (
                PlaybackState.ACTION_PLAY or
                    PlaybackState.ACTION_PAUSE or
                    PlaybackState.ACTION_SKIP_TO_NEXT or
                    PlaybackState.ACTION_SKIP_TO_PREVIOUS or
                    PlaybackState.ACTION_STOP or
                    PlaybackState.ACTION_SEEK_TO
            ).toLong()
        val state = if (lastPlaying) PlaybackState.STATE_PLAYING else PlaybackState.STATE_PAUSED
        val speed = if (lastPlaying) 1f else 0f
        val ps = PlaybackState.Builder()
            .setActions(actions)
            .setState(state, positionMs, speed, SystemClock.elapsedRealtime())
            .build()
        session.setPlaybackState(ps)
    }

    private inner class MediaCallback : MediaSession.Callback() {
        override fun onPlay() = dispatchToWebView("play")

        override fun onPause() = dispatchToWebView("pause")

        override fun onStop() = dispatchToWebView("stop")

        override fun onSkipToNext() = dispatchToWebView("next")

        override fun onSkipToPrevious() = dispatchToWebView("previous")

        override fun onSeekTo(pos: Long) = dispatchToWebView("seek:$pos")

        // CarLife / 车机媒体浏览器：点选具体曲目直接起播；点选分类则从首曲播放
        override fun onPlayFromMediaId(mediaId: String?, extras: Bundle?) {
            if (mediaId != null && mediaId.startsWith(MediaBrowserController.MEDIA_ID_PREFIX)) {
                dispatchPlayMediaId(mediaId)
                return
            }
            val collection = when (mediaId) {
                MediaBrowserController.ID_ALL -> "all"
                MediaBrowserController.ID_RECENT -> "recent"
                MediaBrowserController.ID_FAVORITES -> "favorites"
                else -> null
            }
            if (collection != null) dispatchMediaCollection(collection)
            else dispatchToWebView("play")
        }

        // 车机语音搜索：先带用户进入搜索页，查询词由界面输入
        override fun onPlayFromSearch(query: String?, extras: Bundle?) =
            dispatchMediaCollection("search")

        // 音量：蓝牙耳机的硬件音量键经 AVRCP 调整系统 STREAM_MUSIC，由 Android 直接处理，
        // 无需 app 干预即准确响应；此处不 override onSetVolumeTo，避免低 compileSdk 报错。
    }

    /** 把 CarLife 点选的具体曲目回传前端，由前端解析 mediaId 并按对应集合起播 */
    private fun dispatchPlayMediaId(mediaId: String) {
        diag("media:playMediaId $mediaId")
        val view = webView ?: return
        val script =
            "window.dispatchEvent(new CustomEvent('android-media-play-id',{detail:{mediaId:${JSONObject.quote(mediaId)}}}))"
        runCatching {
            if (Looper.myLooper() == Looper.getMainLooper()) view.evaluateJavascript(script, null)
            else view.post { view.evaluateJavascript(script, null) }
        }.onFailure { Log.w("TPlayerMedia", "play mediaId dispatch failed", it) }
    }

    /** 把车机浏览树点选的分类回传前端（detail.collection 为受控常量） */
    private fun dispatchMediaCollection(collection: String) {
        diag("media:collection $collection")
        val view = webView ?: return
        val safe = collection.replace(Regex("[^a-zA-Z0-9_-]"), "")
        val script =
            "window.dispatchEvent(new CustomEvent('android-media-collection',{detail:{collection:'$safe'}}))"
        if (Looper.myLooper() == Looper.getMainLooper()) {
            view.evaluateJavascript(script, null)
        } else {
            view.post { view.evaluateJavascript(script, null) }
        }
    }

    /** 把线控指令回传前端（detail.action 与 Windows SMTC 同一套语义） */
    private fun dispatchToWebView(action: String) {
        val view = webView
        if (view == null) {
            diag("media:key $action dropped (no webview)")
            return
        }
        diag("media:key $action")
        // action 仅来自受控常量，不含用户输入；转义以防未来扩展引入注入风险
        val safe = action.replace(Regex("[^a-zA-Z0-9:-]"), "")
        val script =
            "window.dispatchEvent(new CustomEvent('android-media-key',{detail:{action:'$safe'}}))"
        runCatching {
            if (Looper.myLooper() == Looper.getMainLooper()) {
                view.evaluateJavascript(script, null)
            } else {
                view.post { view.evaluateJavascript(script, null) }
            }
        }.onFailure { Log.w("TPlayerMedia", "media key dispatch failed: $safe", it) }
    }

    companion object {
        @Volatile
        var instance: MediaSessionController? = null
            private set

        /** 供 [MediaPlaybackService] 通知按钮转发；服务与会话同进程，无 IPC 开销 */
        fun dispatch(action: String) {
            val controller = instance ?: return
            // 通知按钮 / 蓝牙线控回到 WebView 时，WebView 可能已销毁；不让回调异常杀进程。
            val safe: () -> Unit = {
                runCatching { controller.dispatchToWebView(action) }
                    .onFailure { Log.w("TPlayerMedia", "dispatch failed", it) }
                Unit
            }
            if (Looper.myLooper() == Looper.getMainLooper()) safe()
            else controller.handler.post(safe)
        }
    }
}
