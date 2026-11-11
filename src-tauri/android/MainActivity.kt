package com.tplayer

import android.Manifest
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.MediaStore
import android.provider.Settings
import android.system.Os
import android.system.OsConstants
import android.util.Log
import android.webkit.WebView
import java.io.File
import androidx.activity.enableEdgeToEdge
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
    private var controller: MediaSessionController? = null

    /** 首次引导中是否还需要跳转到「所有文件访问」设置页（仅本次启动流程内有效）。 */
    private var pendingAllFilesSettings = false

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
        // 权限引导：安装后 / 新设备首次启动一次性完成「全局存储访问」授权，
        // 之后无论结果如何都不再自动弹出任何授权提示；已授予时完全静默无中断。
        runCatching { ensurePermissionsOnce() }
            .onFailure { Log.w(TAG, "storage permission onboarding failed", it) }
        trace(this, "onCreate:done")
    }

    override fun onResume() {
        super.onResume()
        trace(this, "onResume")
    }

    /**
     * Tauri `WryActivity.setWebView()` 提供的官方钩子。
     * 旧实现靠反射查找名为 `webView` 的私有字段，但实际字段是 `mWebView`，
     * 反射永远返回 null；改用官方钩子后在 WebView 创建的第一时间注入媒体桥。
     */
    override fun onWebViewCreate(webView: WebView) {
        trace(this, "webview:hook")
        super.onWebViewCreate(webView)
        // 该钩子抛异常会中断 WebView 创建，进程直接退出；媒体会话是可选项，必须兜底。
        runCatching {
            val session = controller ?: MediaSessionController(this, webView).also { controller = it }
            webView.addJavascriptInterface(AndroidMediaBridge(session), "AndroidMediaBridge")
            trace(this, "media-bridge:ok")
        }.onFailure {
            Log.w(TAG, "media bridge unavailable", it)
            trace(this, "media-bridge:failed ${it.javaClass.simpleName}")
        }
        // 原生悬浮歌词桥：前端经它把歌词 / 进度 / 样式推给系统级悬浮窗
        runCatching {
            webView.addJavascriptInterface(FloatingLyricsController(this, webView), "AndroidFloatingLyrics")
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
        runCatching { controller?.release() }
            .onFailure { Log.w(TAG, "media session release failed", it) }
        controller = null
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
}
