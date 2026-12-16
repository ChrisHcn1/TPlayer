package com.tplayer

import android.Manifest
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.MediaStore
import android.provider.Settings
import android.system.Os
import android.system.OsConstants
import android.util.DisplayMetrics
import android.util.Log
import android.view.WindowManager
import android.webkit.WebView
import java.io.File
import androidx.activity.enableEdgeToEdge
import androidx.activity.OnBackPressedCallback
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import com.tplayer.saf.SafPlugin

/**
 * 应用采用 edge-to-edge：WebView 铺满整个窗口。
 *
 * 系统状态栏与底部手势条的占位并不由原生 View 消化，而是由 InsetsPlugin 读取
 * 真实 systemBars insets 后注入前端 CSS 变量 --app-inset-*，由标题栏 / 播放条
 * 自行避让。
 *
 * 启动诊断：真机 USB 调试未开启时无法用 logcat 定位闪退，因此每个启动阶段都
 * 落盘到 crash/startup.txt；Java 层异常还会额外写一份完整报告到公共「下载」
 * 目录，用户用系统文件管理即可取到，无需 adb。
 *
 * 注意：src-tauri/gen/android 被 .gitignore 忽略，本文件由
 * scripts/sync-android-sources.ps1 同步进生成工程。
 */
class MainActivity : TauriActivity() {
    /**
     * 关闭 Wry 内置的「按 WebView 历史后退」回调。
     *
     * Wry 默认会注册自己的返回键回调，且注册时机取决于 WebView 创建时机，
     * 可能会抢在 [installBackHandler] 之前/之后，导致浮层打开时返回键被路由后退消费。
     * 这里统一交给我们自己的回调：先关浮层、再退页面、最后退后台。
     */
    override val handleBackNavigation: Boolean = false

    private var controller: MediaSessionController? = null
    private var mediaBridge: AndroidMediaBridge? = null
    private var floatingLyrics: FloatingLyricsController? = null
    /** 生命周期变化时向 WebView 下发统一可见性事件（车机 WebView 不一定触发 visibilitychange） */
    private var appWebView: WebView? = null

    /** 首次引导中是否还需要跳转到「所有文件访问」设置页（仅本次启动流程内有效）。 */
    private var pendingAllFilesSettings = false

    /** 返回键正在等待前端结果，避免连续按键重复触发 */
    private var backInFlight = false

    /** 连按时被 in-flight 挡下的那一次：回调完成后补发，避免多层浮层退出时按键被吞。 */
    private var backQueued = false

    /**
     * backInFlight 看门狗（A-02）：evaluateJavascript 的回调若因前端崩溃 / 主线程
     * 卡死而永不返回，in-flight 标志会永久为 true——此后所有返回只进队列，
     * 表现为「驾驶模式退不出去」的另一种成因。800ms 未回即复位标志；迟到的
     * 回调再复位一次无害，若它带出补发说明按键并未丢失。看门狗不主动
     * moveTaskToBack：JS 只是慢时会误退后台。
     */
    private val backWatchdog = Runnable {
        if (backInFlight) {
            Log.w(TAG, "back dispatch watchdog: JS callback missing, reset in-flight")
            backInFlight = false
        }
    }

    /**
     * WiFi 组播锁：Android 只有在持锁时才会把局域网广播 / 组播交给应用。
     * 无网同步靠 UDP 广播发现设备，不持锁时收不到对端 announce（表现为「发现不到设备」）。
     */
    private var multicastLock: WifiManager.MulticastLock? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        trace(this, "onCreate:begin")
        runCatching { installCrashLogger() }
        trace(this, "crash-logger:installed")
        // 这些都属于「增强能力」：部分厂商 ROM 的 window / 权限控制器实现有差异，
        // 一旦抛异常会让 Activity 创建失败，表现为安装后启动即闪退。全部兜底。
        runCatching { enableEdgeToEdge() }
            .onFailure {
                Log.w(TAG, "edge-to-edge unavailable", it)
                trace(this, "edge-to-edge:failed ${it.javaClass.simpleName}")
            }
        // WryActivity.onCreate() 内部会 Rust.onCreate() 加载 native 库：
        // 这一前一后两行是判断「闪退发生在 JNI 加载还是之后」的关键标记。
        trace(this, "super.onCreate:enter")
        super.onCreate(savedInstanceState)
        trace(this, "super.onCreate:done")
        runCatching { reportScreenMetrics() }
        // 权限引导：安装后 / 新设备首次启动一次性完成「全局存储访问」授权，
        // 之后无论结果如何都不再自动弹出任何授权提示；已授予时完全静默无中断。
        runCatching { ensurePermissionsOnce() }
            .onFailure { Log.w(TAG, "storage permission onboarding failed", it) }
        // 返回键接管：默认行为会直接结束 Activity（音频中断），此处交给前端分层处理。
        runCatching { installBackHandler() }
            .onFailure { Log.w(TAG, "back handler unavailable", it) }
        // 组播锁：让 Android 在息屏 / 省电下仍把局域网 UDP 广播交给应用，否则同步发现收不到对端。
        runCatching { acquireMulticastLock() }
            .onFailure { Log.w(TAG, "multicast lock unavailable", it) }
        trace(this, "onCreate:done")
    }

    /** 持有 WiFi 组播锁（非引用计数，一次 acquire / 一次 release 即可）。 */
    private fun acquireMulticastLock() {
        if (multicastLock?.isHeld == true) return
        val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
        runCatching {
            multicastLock = wifi.createMulticastLock("tplayer-sync").apply {
                setReferenceCounted(false)
                acquire()
            }
        }.onFailure { Log.w(TAG, "multicast acquire failed", it) }
    }

    private fun releaseMulticastLock() {
        runCatching { multicastLock?.release() }
            .onFailure { Log.w(TAG, "multicast release failed", it) }
        multicastLock = null
    }


    /**
     * 返回键 / 车机方向盘返回键。
     *
     * 顺序：前端 window.__tplayerHandleBack() 按「对话框 → 浮层 → 页面」消费；
     * 前端返回 false（已在首页且无浮层）时 moveTaskToBack(true) 退到后台，
     * 音频与 MediaSession 继续存活，而不是像默认行为那样直接结束 Activity。
     */
    private fun installBackHandler() {
        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    dispatchBack()
                }
            },
        )
    }

    private fun dispatchBack() {
        val webView = appWebView
        if (webView == null) {
            moveTaskToBack(true)
            return
        }
        // 连续快速按两次时，第一次的 evaluateJavascript 尚未回调：不再直接丢弃，
        // 而是记录一次，等回调完成后补发，保证多层浮层能逐次退出（修复「驾驶模式退不出去」）。
        if (backInFlight) {
            backQueued = true
            return
        }
        backInFlight = true
        window.decorView?.postDelayed(backWatchdog, 800)
        runCatching {
            webView.evaluateJavascript(
                "(function(){try{return window.__tplayerHandleBack?window.__tplayerHandleBack()===true:false}catch(e){return false}})()",
            ) { result ->
                window.decorView?.removeCallbacks(backWatchdog)
                backInFlight = false
                if (backQueued) {
                    backQueued = false
                    dispatchBack()
                    return@evaluateJavascript
                }
                if (result?.trim() != "true") {
                    moveTaskToBack(true)
                }
            }
        }.onFailure {
            window.decorView?.removeCallbacks(backWatchdog)
            backInFlight = false
            backQueued = false
            Log.w(TAG, "back dispatch failed", it)
            moveTaskToBack(true)
        }

    }

    override fun onResume() {
        super.onResume()
        trace(this, "onResume")
        dispatchAppVisibility(hidden = false)
    }

    override fun onPause() {
        super.onPause()
        // 只通知前端降低渲染/跨进程频率，不碰 MediaSession 与音频焦点：后台播放必须继续。
        dispatchAppVisibility(hidden = true)
    }

    private fun dispatchAppVisibility(hidden: Boolean) {
        runCatching {
            appWebView?.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('tplayer-app-visibility',{detail:{hidden:$hidden}}));",
                null,
            )
        }.onFailure { Log.w(TAG, "app visibility dispatch failed", it) }
    }

    /**
     * Tauri `WryActivity.setWebView()` 提供的官方钩子。
     * 旧实现靠反射查找名为 `webView` 的私有字段，但实际字段是 `mWebView`，
     * 反射永远返回 null；改用官方钩子后在 WebView 创建的第一时间注入媒体桥。
     */
    override fun onWebViewCreate(webView: WebView) {
        trace(this, "webview:hook")
        super.onWebViewCreate(webView)
        appWebView = webView
        // 该钩子抛异常会中断 WebView 创建，进程直接退出；媒体会话是可选项，必须兜底。
        runCatching {
            val session = controller ?: MediaSessionController(this, webView).also { controller = it }
            // 控制器是单例，WebView 重建后必须重新挂接，否则线控指令会被静默丢弃
            session.attachWebView(webView)
            mediaBridge = AndroidMediaBridge(session).also {
                webView.addJavascriptInterface(it, "AndroidMediaBridge")
            }
            trace(this, "media-bridge:ok")
        }.onFailure {
            Log.w(TAG, "media bridge unavailable", it)
            trace(this, "media-bridge:failed ${it.javaClass.simpleName}")
        }
        // 原生悬浮歌词桥：前端经它把歌词 / 进度 / 样式推给系统级悬浮窗
        runCatching {
            // 钩子重复触发时旧控制器仍挂着 WindowManager View，先释放再换新实例
            floatingLyrics?.release()
            floatingLyrics = FloatingLyricsController(this, webView).also {
                webView.addJavascriptInterface(it, "AndroidFloatingLyrics")
            }
            trace(this, "floating-lyrics-bridge:ok")
        }.onFailure {
            Log.w(TAG, "floating lyrics bridge unavailable", it)
            trace(this, "floating-lyrics-bridge:failed ${it.javaClass.simpleName}")
        }
    }

    private fun installCrashLogger() {
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        val app = applicationContext
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            runCatching {
                val pageSize = runCatching { Os.sysconf(OsConstants._SC_PAGESIZE) }.getOrDefault(0L)
                val report = buildString {
                    appendLine("TPlayer crash report")
                    appendLine("device=${Build.MANUFACTURER} ${Build.MODEL} sdk=${Build.VERSION.SDK_INT}")
                    appendLine("pageSize=$pageSize abis=${Build.SUPPORTED_ABIS.joinToString(",")}")
                    appendLine("thread=${thread.name}")
                    appendLine("--- startup trace ---")
                    append(startupTraceSnapshot())
                    appendLine("--- stack ---")
                    appendLine(Log.getStackTraceString(throwable))
                }
                val ts = System.currentTimeMillis()
                val base = app.getExternalFilesDir(null) ?: app.filesDir
                val dir = File(base, "crash").apply { mkdirs() }
                File(dir, "crash-$ts.txt").writeText(report)
                // 公共「下载」目录无需权限也无需 adb，用户可直接用文件管理打开/分享。
                writePublicReport(app, "TPlayer-crash-$ts.txt", report)
            }
            previous?.uncaughtException(thread, throwable)
        }
    }

    /**
     * 一次性「全局存储访问」授权引导（替代过去每次启动都可能弹权限框的做法）。
     *
     * 规则：
     *  - 所需权限全部已授予 → 直接返回，不弹窗、不跳转、不打断任何操作；
     *  - 未授予且**从未引导过**（安装后首次启动 / 新设备首次加载）→ 一次性发起：
     *      · 运行时权限（通知 + 媒体读取）合并为一次系统对话框；
     *      · Android 11+ 再引导一次「所有文件访问」设置页（分区存储下直读任意目录必需，
     *        该权限没有运行时对话框，只能由用户在系统设置开启）；
     *  - 已引导过 → 静默返回，此后绝不重复弹出授权提示。若当时拒绝，用户可在
     *    「设置 → 媒体库」通过手动入口重新开启（用户主动触发，非自动弹窗）。
     *
     * 标记存于应用私有 SharedPreferences：随安装保留，卸载重装 / 换新设备即重置为
     * 「首次」，正好对应「安装后首次启动或新设备首次加载显示一次」。
     *
     * 授权是**全局**的：一次授予即可访问所有已选音乐目录，不再按目录逐一申请；
     * 目录浏览 / 扫描 / 播放链路不做任何权限拦截，已授权时全程无中断。
     */
    private fun ensurePermissionsOnce() {
        val prefs = getSharedPreferences(PERMISSION_PREFS, MODE_PRIVATE)
        val missing = requiredRuntimePermissions().filter {
            ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
        }
        val needsAllFiles = needsAllFilesAccess()

        if (missing.isEmpty() && !needsAllFiles) {
            // 已授予（含升级安装 / 车机预授权）：静默，并补齐标记，后续启动也不引导。
            if (!prefs.getBoolean(KEY_PERMISSION_ONBOARDING_DONE, false)) {
                prefs.edit().putBoolean(KEY_PERMISSION_ONBOARDING_DONE, true).apply()
            }
            trace(this, "permissions:already-granted")
            return
        }
        if (prefs.getBoolean(KEY_PERMISSION_ONBOARDING_DONE, false)) {
            // 已经引导过一次：无论上次结果如何，都不再自动弹出授权提示。
            trace(this, "permissions:onboarding-already-done")
            return
        }

        // 先落标记再发起，避免配置变更 / 快速重启导致重复弹窗。
        prefs.edit().putBoolean(KEY_PERMISSION_ONBOARDING_DONE, true).apply()
        pendingAllFilesSettings = needsAllFiles
        trace(this, "permissions:onboarding-once")

        if (missing.isNotEmpty()) {
            // 一次系统对话框覆盖全部运行时权限（通知 + 媒体读取），不按目录拆分。
            ActivityCompat.requestPermissions(this, missing.toTypedArray(), REQUEST_ALL_PERMISSIONS)
        } else if (needsAllFiles) {
            pendingAllFilesSettings = false
            openAllFilesAccessSettings()
        }
    }

    /** 按 Android 版本分层列出所需运行时权限（全局申请，与具体目录无关）。 */
    private fun requiredRuntimePermissions(): List<String> {
        val list = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            list.add(Manifest.permission.POST_NOTIFICATIONS)
            list.add(Manifest.permission.READ_MEDIA_AUDIO)
        } else {
            list.add(Manifest.permission.READ_EXTERNAL_STORAGE)
            if (Build.VERSION.SDK_INT <= Build.VERSION_CODES.P) {
                list.add(Manifest.permission.WRITE_EXTERNAL_STORAGE)
            }
        }
        return list
    }

    /** Android 11+ 是否仍缺少「所有文件访问」（全局目录直读的关键权限）。 */
    private fun needsAllFilesAccess(): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && !Environment.isExternalStorageManager()

    /**
     * 打开本应用的「所有文件访问」设置页。部分 ROM 没有
     * ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION，逐级回退到通用设置页 /
     * 应用详情，保证首次引导不会因 ROM 差异而中断启动。
     */
    private fun openAllFilesAccessSettings() {
        val pkgUri = Uri.parse("package:$packageName")
        val candidates = mutableListOf<Intent>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            candidates.add(Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, pkgUri))
            candidates.add(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION, pkgUri))
        }
        candidates.add(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, pkgUri))
        for (intent in candidates) {
            val opened = runCatching {
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                startActivity(intent)
                true
            }.getOrDefault(false)
            if (opened) {
                trace(this, "permissions:all-files-settings-opened")
                return
            }
        }
        Log.w(TAG, "no available storage access settings activity")
    }

    /**
     * 转发系统目录选择器（ACTION_OPEN_DOCUMENT_TREE）的结果给 SafPlugin。
     * 只有用户主动点击「选择音乐目录」才会走到这里，与首次启动的一次性全局授权无关，
     * 也不会因此产生任何逐目录授权记录。
     */
    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == SafPlugin.REQUEST_PICK_TREE) {
            SafPlugin.dispatchPickResult(resultCode, data)
        }
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQUEST_ALL_PERMISSIONS && pendingAllFilesSettings) {
            // 同一次「首次引导」的第二阶段：全局文件访问设置页，仅跳一次。
            pendingAllFilesSettings = false
            openAllFilesAccessSettings()
        }
    }

    override fun onDestroy() {
        runCatching { floatingLyrics?.release() }
            .onFailure { Log.w(TAG, "floating lyrics release failed", it) }
        floatingLyrics = null
        runCatching { mediaBridge?.dispose() }
            .onFailure { Log.w(TAG, "media bridge dispose failed", it) }
        mediaBridge = null
        runCatching { controller?.release() }
            .onFailure { Log.w(TAG, "media session release failed", it) }
        controller = null
        releaseMulticastLock()
        super.onDestroy()
    }

    companion object {
        const val TAG = "TPlayerMain"
        /** 首次启动一次性授权引导：所有运行时权限合并为一次请求 */
        const val REQUEST_ALL_PERMISSIONS = 1002
        /** 记录「已完成首次授权引导」的私有偏好文件与键（随安装保留，换设备/重装即重置） */
        const val PERMISSION_PREFS = "tplayer-permissions"
        const val KEY_PERMISSION_ONBOARDING_DONE = "permission_onboarding_done"
        private val traceLock = Any()
        private val startupTrace = StringBuilder()

        /** 每个阶段立即覆写落盘：native 崩溃（无 Java 异常）时仍保留最后到达的阶段 */
        fun trace(context: Context, stage: String) {
            runCatching {
                val text = synchronized(traceLock) {
                    startupTrace.append(System.currentTimeMillis()).append(' ').appendLine(stage)
                    startupTrace.toString()
                }
                val base = context.getExternalFilesDir(null) ?: context.filesDir
                val dir = File(base, "crash").apply { mkdirs() }
                File(dir, "startup.txt").writeText(text)
            }
        }

        fun startupTraceSnapshot(): String = synchronized(traceLock) { startupTrace.toString() }

        /** MediaStore 写公共下载（Android 10+ 无需任何权限） */
        fun writePublicReport(context: Context, name: String, content: String) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
            val resolver = context.contentResolver
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, name)
                put(MediaStore.Downloads.MIME_TYPE, "text/plain")
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return
            resolver.openOutputStream(uri)?.use { it.write(content.toByteArray()) }
            values.clear()
            values.put(MediaStore.Downloads.IS_PENDING, 0)
            resolver.update(uri, values, null, null)
        }
    }

    /**
     * 屏幕尺寸与设备形态诊断（启动时 logcat 输出一次）。
     * 车机 / 平板 / 手机三种场景的布局断点差异极大，这条日志是后续精准布局调优的依据。
     * 落盘到 crash/screen-metrics.txt（用户用文件管理即可打开），同时打 Log 方便 adb 取。
     */
    private fun reportScreenMetrics() {
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        windowManager.defaultDisplay.getMetrics(dm)
        val cfg = resources.configuration
        val isLandscape = cfg.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE
        val isCar = Build.MANUFACTURER.equals("Tesla", ignoreCase = true) ||
                Build.MODEL.contains("Automotive") ||
                (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                        packageManager.hasSystemFeature(PackageManager.FEATURE_AUTOMOTIVE))
        val isTablet = cfg.screenLayout and android.content.res.Configuration.SCREENLAYOUT_SIZE_MASK >=
                android.content.res.Configuration.SCREENLAYOUT_SIZE_LARGE
        val densityClass = when {
            dm.densityDpi <= DisplayMetrics.DENSITY_LOW -> "ldpi"
            dm.densityDpi <= DisplayMetrics.DENSITY_MEDIUM -> "mdpi"
            dm.densityDpi <= DisplayMetrics.DENSITY_HIGH -> "hdpi"
            dm.densityDpi <= DisplayMetrics.DENSITY_XHIGH -> "xhdpi"
            dm.densityDpi <= DisplayMetrics.DENSITY_XXHIGH -> "xxhdpi"
            else -> "xxxhdpi"
        }
        val report = buildString {
            appendLine("TPlayer screen metrics")
            appendLine("device=${Build.MANUFACTURER} ${Build.MODEL}")
            appendLine("sdk=${Build.VERSION.SDK_INT} density=${dm.density} densityDpi=${dm.densityDpi} ($densityClass)")
            appendLine("screenPx=${dm.widthPixels}x${dm.heightPixels} screenDp=${(dm.widthPixels / dm.density).toInt()}x${(dm.heightPixels / dm.density).toInt()}")
            appendLine("orientation=${if (isLandscape) "landscape" else "portrait"} tablet=$isTablet car=$isCar")
            appendLine("screenLayout=0x${Integer.toHexString(cfg.screenLayout)} smallestWidthDp=${cfg.smallestScreenWidthDp}")
        }
        Log.i(TAG, report.replace("\n", " | "))
        runCatching {
            val base = getExternalFilesDir(null) ?: filesDir
            val dir = File(base, "crash").apply { mkdirs() }
            File(dir, "screen-metrics.txt").writeText(report)
        }
    }
}
