package com.tplayer.boot

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import android.util.Log
import com.tplayer.MainActivity

/**
 * 车机开机自动续播。
 *
 * 仅当上次关机前处于「正在播放」时才拉起应用；暂停 / 停止不会触发。
 * 播放状态由媒体会话在每次播放/暂停时写入 SharedPreferences，避免依赖 WebView 已启动。
 */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val action = intent?.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED && action != QUICKBOOT_POWERON) return
        val shouldResume = runCatching {
            context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                .getBoolean(KEY_BOOT_AUTO_PLAY, false)
        }.getOrDefault(false)
        if (!shouldResume) return

        val launch = Intent(context, MainActivity::class.java).apply {
            putExtra(EXTRA_BOOT_AUTO_PLAY, true)
            flags = Intent.FLAG_ACTIVITY_NEW_TASK
        }
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                context.startActivity(launch)
            } else {
                @Suppress("DEPRECATION")
                context.startActivity(launch)
            }
        }.onFailure { Log.w(TAG, "boot autoplay launch failed", it) }
    }

    companion object {
        private const val TAG = "TPlayerBoot"
        private const val PREFS = "tplayer-playback"
        const val KEY_BOOT_AUTO_PLAY = "boot_auto_play"
        const val EXTRA_BOOT_AUTO_PLAY = "com.tplayer.boot.AUTO_PLAY"
        private const val QUICKBOOT_POWERON = "android.intent.action.QUICKBOOT_POWERON"
    }
}
