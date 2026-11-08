package com.tplayer

import android.Manifest
import android.content.ContentValues
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.provider.MediaStore
import android.system.Os
import android.system.OsConstants
import android.util.Log
import android.webkit.WebView
import java.io.File
import androidx.activity.enableEdgeToEdge
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat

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
        // 媒体通知在 Android 13+ 属于运行时权限；不申请则锁屏/通知栏控制完全不显示。
        runCatching { requestNotificationPermissionIfNeeded() }
            .onFailure { Log.w(TAG, "notification permission request failed", it) }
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

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED
        ) return
        ActivityCompat.requestPermissions(
            this,
            arrayOf(Manifest.permission.POST_NOTIFICATIONS),
            REQUEST_POST_NOTIFICATIONS,
        )
    }

    override fun onDestroy() {
        runCatching { controller?.release() }
            .onFailure { Log.w(TAG, "media session release failed", it) }
        controller = null
        super.onDestroy()
    }

    companion object {
        const val TAG = "TPlayerMain"
        const val REQUEST_POST_NOTIFICATIONS = 1001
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
