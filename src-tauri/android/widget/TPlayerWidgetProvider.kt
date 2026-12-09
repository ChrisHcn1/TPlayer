package com.tplayer.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.widget.RemoteViews
import com.tplayer.MainActivity
import com.tplayer.R
import com.tplayer.MediaPlaybackService
import com.tplayer.MediaSessionController
import java.util.Locale

/**
 * Android 桌面卡片（AppWidget）。
 *
 * 数据完全来自 [MediaSessionController] 的既有媒体会话快照，不额外开数据库、不启动 WebView；
 * 控制按钮优先直接转发给前台服务，应用未运行时回落为启动 Activity 并在 WebView 就绪后补发指令。
 */
class TPlayerWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        for (id in appWidgetIds) updateOne(context, appWidgetManager, id)
    }

    companion object {
        const val EXTRA_MEDIA_ACTION = "com.tplayer.widget.MEDIA_ACTION"

        /** 媒体会话状态变化时刷新所有已放置的桌面卡片。 */
        fun updateAll(context: Context) {
            runCatching {
                val manager = AppWidgetManager.getInstance(context)
                val ids = manager.getAppWidgetIds(ComponentName(context, TPlayerWidgetProvider::class.java))
                for (id in ids) updateOne(context, manager, id)
            }
        }

        private fun updateOne(context: Context, manager: AppWidgetManager, id: Int) {
            val views = RemoteViews(context.packageName, R.layout.tplayer_widget)
            val controller = MediaSessionController.instance
            val snapshot = controller?.snapshot
            val rawTitle = snapshot?.title
            val title = if (rawTitle.isNullOrBlank()) "TPlayer" else rawTitle
            val artist = snapshot?.artist.orEmpty()
            val playing = controller?.lastPlaying == true
            val position = controller?.positionMs ?: 0L
            val duration = controller?.durationMs ?: 0L

            views.setTextViewText(R.id.widget_title, title)
            views.setTextViewText(R.id.widget_artist, artist)
            views.setTextViewText(R.id.widget_progress_text, "${formatTime(position)} / ${formatTime(duration)}")
            views.setProgressBar(
                R.id.widget_progress,
                duration.coerceAtLeast(1).toInt(),
                position.coerceAtLeast(0).coerceAtMost(duration).toInt(),
                false,
            )
            views.setTextViewText(R.id.widget_play, if (playing) "❚❚" else "▶")
            views.setTextViewText(R.id.widget_previous, "⏮")
            views.setTextViewText(R.id.widget_next, "⏭")

            val artwork = snapshot?.artwork
            if (artwork != null) views.setImageViewBitmap(R.id.widget_artwork, artwork)
            else views.setImageViewResource(R.id.widget_artwork, R.mipmap.ic_launcher)

            views.setOnClickPendingIntent(R.id.widget_root, launchIntent(context, null))
            views.setOnClickPendingIntent(R.id.widget_previous, controlIntent(context, "previous"))
            views.setOnClickPendingIntent(R.id.widget_play, controlIntent(context, if (playing) "pause" else "play"))
            views.setOnClickPendingIntent(R.id.widget_next, controlIntent(context, "next"))
            manager.updateAppWidget(id, views)
        }

        private fun controlIntent(context: Context, action: String): PendingIntent {
            // 应用仍在运行：直接复用媒体前台服务，不打断当前界面。
            if (MediaSessionController.instance != null) {
                val serviceAction = when (action) {
                    "play" -> MediaPlaybackService.ACTION_PLAY
                    "pause" -> MediaPlaybackService.ACTION_PAUSE
                    "next" -> MediaPlaybackService.ACTION_NEXT
                    "previous" -> MediaPlaybackService.ACTION_PREVIOUS
                    else -> MediaPlaybackService.ACTION_PLAY
                }
                val intent = Intent(context, MediaPlaybackService::class.java).setAction(serviceAction)
                return PendingIntent.getService(
                    context,
                    action.hashCode(),
                    intent,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
            }
            // 应用未运行：拉起 Activity，WebView 就绪后由 MainActivity 补发媒体指令。
            return launchIntent(context, action)
        }

        private fun launchIntent(context: Context, action: String?): PendingIntent {
            val intent = Intent(context, MainActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
                if (action != null) putExtra(EXTRA_MEDIA_ACTION, action)
            }
            return PendingIntent.getActivity(
                context,
                action?.hashCode() ?: 0,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        private fun formatTime(ms: Long): String {
            if (ms <= 0) return "0:00"
            val total = ms / 1000
            val hours = total / 3600
            val minutes = (total % 3600) / 60
            val seconds = total % 60
            return if (hours > 0) {
                String.format(Locale.US, "%d:%02d:%02d", hours, minutes, seconds)
            } else {
                String.format(Locale.US, "%d:%02d", minutes, seconds)
            }
        }
    }
}
