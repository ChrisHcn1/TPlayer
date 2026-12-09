@file:Suppress("unused")

package com.tplayer.insets

import android.app.Activity
import android.os.Build
import android.view.WindowInsets
import app.tauri.annotation.Command
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

/**
 * 系统栏占位查询插件。
 *
 * MainActivity 启用了 edge-to-edge（targetSdk 36 下系统亦强制），WebView 会从
 * y=0 开始绘制，状态栏与底部手势条会压在应用按钮上。Android WebView 的
 * env(safe-area-inset-*) 在多数机型上恒为 0，无法用于布局避让，因此由本插件
 * 读取真实的 systemBars insets，换算成 CSS px 交给前端写入 :root 变量。
 *
 * 只用 framework API，不依赖 androidx.core，避免额外引入 Gradle 依赖。
 */
@TauriPlugin
class InsetsPlugin(private val activity: Activity) : Plugin(activity) {

    @Command
    fun get(invoke: Invoke) {
        try {
            val bars = readSystemBars()
            val density = activity.resources.displayMetrics.density.coerceAtLeast(1f)
            val result = JSObject()
            result.put("top", (bars[0] / density).toDouble())
            result.put("bottom", (bars[1] / density).toDouble())
            result.put("left", (bars[2] / density).toDouble())
            result.put("right", (bars[3] / density).toDouble())
            invoke.resolve(result)
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "failed to read window insets")
        }
    }

    /** 返回 [top, bottom, left, right]，单位物理像素 */
    private fun readSystemBars(): IntArray {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val metrics = activity.windowManager.currentWindowMetrics
            val bars = metrics.windowInsets.getInsets(WindowInsets.Type.systemBars())
            return intArrayOf(bars.top, bars.bottom, bars.left, bars.right)
        }
        @Suppress("DEPRECATION")
        val legacy = activity.window.decorView.rootWindowInsets
        if (legacy != null) {
            return intArrayOf(
                legacy.systemWindowInsetTop,
                legacy.systemWindowInsetBottom,
                legacy.systemWindowInsetLeft,
                legacy.systemWindowInsetRight,
            )
        }
        // decorView 尚未 attach 时的兜底：读系统资源尺寸
        return intArrayOf(dimen("status_bar_height"), dimen("navigation_bar_height"), 0, 0)
    }

    private fun dimen(name: String): Int {
        val id = activity.resources.getIdentifier(name, "dimen", "android")
        return if (id > 0) activity.resources.getDimensionPixelSize(id) else 0
    }
}
