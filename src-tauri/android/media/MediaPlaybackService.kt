package com.tplayer

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log

/**
 * 后台播放前台服务 + 媒体通知（通知栏 / 锁屏 / 蓝牙控制面板的传输控件）。
 *
 * 为什么需要它：
 *  - 音频由 Rust 线程输出，应用退到后台后若没有前台服务，进程很容易被系统回收，
 *    表现为「锁屏后一会儿就断播」；
 *  - 只有 MediaSession 而没有 MediaStyle 通知时，多数厂商的锁屏 / 通知栏
 *    不会显示可点的传输控件。
 *
 * 进度采用 PlaybackState 的 `position + speed + updateTime` 由系统自行推算，
 * 前端无需轮询推送，避免高频跨语言调用带来的耗电。
 *
 * 注意：src-tauri/gen/android 被 .gitignore 忽略，本文件由
 * scripts/sync-android-sources.ps1 同步进生成工程。
 */
class MediaPlaybackService : Service() {

    /** 是否已成功进入前台态；demote() 后复位，恢复播放时重新前台化 */
    private var foregrounded = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        active = this
        // 前台化放在最早的回调里：系统对 startForegroundService() 只给 5s，
        // onStartCommand 可能因主线程排队或前置异常被延后。
        runCatching { ensureChannel() }
            .onFailure { diag("ensure-channel-failed", it) }
        ensureForeground()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // 服务被复用（demote 后恢复播放）时重新前台化；失败只降级，绝不杀进程。
        ensureForeground()
        if (foregrounded) refreshNotification()

        when (intent?.action) {
            ACTION_PLAY -> MediaSessionController.dispatch("play")
            ACTION_PAUSE -> MediaSessionController.dispatch("pause")
            ACTION_NEXT -> MediaSessionController.dispatch("next")
            ACTION_PREVIOUS -> MediaSessionController.dispatch("previous")
            ACTION_STOP -> {
                MediaSessionController.dispatch("stop")
                stopSelf()
            }
        }
        // 不再 START_STICKY：进程回收后由前端状态同步重新拉起服务，
        // 避免系统以 null intent 自动重启服务时再次触发前台化竞态。
        return START_NOT_STICKY
    }

    /**
     * 关键路径只做一次 startForeground。任何失败都分层兜底 + 落盘诊断，
     * 但绝不因为它终止进程：音频由 Rust 线程输出，通知只是附加能力。
     */
    private fun ensureForeground() {
        if (foregrounded) return
        val notification = runCatching { buildMinimalNotification() }
            .onFailure { diag("minimal-notification-failed", it) }
            .getOrNull()
            ?: runCatching { buildFallbackNotification() }
                .onFailure { diag("fallback-notification-failed", it) }
                .getOrNull()
        if (notification == null) {
            diag("notification-unavailable", null)
            return
        }
        val ok = runCatching { startForegroundCompat(notification) }
            .onFailure { diag("start-foreground-failed", it) }
            .isSuccess
        if (ok) {
            foregrounded = true
        } else {
            // 部分 ROM 对带 foregroundServiceType 的重载校验过严，用旧重载再试一次。
            foregrounded = runCatching { startForeground(NOTIFICATION_ID, notification) }
                .onFailure { diag("start-foreground-retry-failed", it) }
                .isSuccess
        }
        if (!foregrounded) diag("foreground-unavailable", null)
    }

    /**
     * 前台化失败原因落盘：无 adb 时用户可直接从「下载」取报告，
     * startup.txt 里也会留下对应阶段，便于区分通知/渠道/权限问题。
     */
    private fun diag(stage: String, error: Throwable?) {
        val line = buildString {
            append("fgs:").append(stage)
            error?.let { append(' ').append(it.javaClass.name).append(':').append(it.message) }
        }
        Log.w(TAG, line, error)
        runCatching { MainActivity.trace(this, line) }
        if (error == null) return
        runCatching {
            val report = buildString {
                appendLine("TPlayer foreground service report")
                appendLine("device=${Build.MANUFACTURER} ${Build.MODEL} sdk=${Build.VERSION.SDK_INT}")
                appendLine("stage=$stage")
                appendLine(Log.getStackTraceString(error))
            }
            MainActivity.writePublicReport(
                this,
                "TPlayer-fgs-$stage-${System.currentTimeMillis()}.txt",
                report,
            )
        }
    }

    /**
     * 极简通知：只保留系统强制要求的 smallIcon + 标题，供 startForeground 关键路径使用。
     * 不挂 ContentIntent / MediaStyle / Action / LargeIcon，避免厂商 ROM 解析差异。
     */
    private fun buildMinimalNotification(): Notification =
        notificationBuilder()
            .setSmallIcon(R.drawable.ic_stat_music)
            .setContentTitle(getString(R.string.app_name))
            .build()

    /** 渠道创建失败时的兜底：不带渠道构造，部分 ROM 仍允许 startForeground。 */
    @Suppress("DEPRECATION")
    private fun buildFallbackNotification(): Notification =
        Notification.Builder(this)
            .setSmallIcon(R.drawable.ic_stat_music)
            .setContentTitle(getString(R.string.app_name))
            .build()

    /** 刷新通知：完整媒体样式失败时回退极简通知，绝不让通知刷新拖垮进程。 */
    private fun refreshNotification() {
        val notification = runCatching { buildNotification() }
            .onFailure { Log.w(TAG, "full notification unavailable", it) }
            .getOrNull()
            ?: runCatching { buildMinimalNotification() }
                .onFailure { Log.w(TAG, "minimal notification unavailable", it) }
                .getOrNull()
            ?: return
        runCatching {
            val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            manager.notify(NOTIFICATION_ID, notification)
        }.onFailure { Log.w(TAG, "notify failed", it) }
    }

    private fun notificationBuilder(): Notification.Builder =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }

    private fun launchPendingIntent(): PendingIntent {
        val launchIntent = packageManager.getLaunchIntentForPackage(packageName)
            ?: Intent(this, MainActivity::class.java)
        return PendingIntent.getActivity(
            this,
            0,
            launchIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    private fun startForegroundCompat(notification: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun buildNotification(): Notification {
        val controller = MediaSessionController.instance
        val token = controller?.token
        val state = controller?.snapshot ?: MediaSnapshot()

        val launch = launchPendingIntent()
        val builder = notificationBuilder()

        builder
            .setSmallIcon(R.drawable.ic_stat_music)
            .setContentTitle(state.title.ifEmpty { getString(R.string.app_name) })
            .setContentText(state.artist)
            .setSubText(state.lyric.ifEmpty { null })
            .setContentIntent(launch)
            .setVisibility(Notification.VISIBILITY_PUBLIC)
            .setOnlyAlertOnce(true)
            .setOngoing(state.playing)
            .setShowWhen(false)

        state.artwork?.let { builder.setLargeIcon(it) }

        // MediaStyle 让系统把通知识别为媒体会话：锁屏与通知栏据此生成传输控件。
        if (token != null) {
            builder.setStyle(
                Notification.MediaStyle()
                    .setMediaSession(token)
                    .setShowActionsInCompactView(0, 1, 2),
            )
        }

        builder.addAction(mediaAction(ACTION_PREVIOUS, "Previous"))
        builder.addAction(
            mediaAction(
                if (state.playing) ACTION_PAUSE else ACTION_PLAY,
                if (state.playing) "Pause" else "Play",
            ),
        )
        builder.addAction(mediaAction(ACTION_NEXT, "Next"))
        return builder.build()
    }

    private fun mediaAction(name: String, label: String): Notification.Action {
        val intent = Intent(this, MediaPlaybackService::class.java).setAction(name)
        val pending = PendingIntent.getService(
            this,
            name.hashCode(),
            intent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        // 小图标必须是纯 alpha 蒙版；复用启动图标的前景资源，保证在所有密度下存在。
        return Notification.Action.Builder(
            R.drawable.ic_stat_music,
            label,
            pending,
        ).build()
    }

    private fun ensureChannel() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (manager.getNotificationChannel(CHANNEL_ID) != null) return
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.app_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = "Playback controls"
            setShowBadge(false)
            lockscreenVisibility = Notification.VISIBILITY_PUBLIC
        }
        manager.createNotificationChannel(channel)
    }

    override fun onDestroy() {
        foregrounded = false
        active = null
        super.onDestroy()
    }

    companion object {
        private const val TAG = "TPlayerPlayback"
        const val CHANNEL_ID = "tplayer_playback"
        const val NOTIFICATION_ID = 4201
        const val ACTION_PLAY = "com.tplayer.media.PLAY"
        const val ACTION_PAUSE = "com.tplayer.media.PAUSE"
        const val ACTION_NEXT = "com.tplayer.media.NEXT"
        const val ACTION_PREVIOUS = "com.tplayer.media.PREVIOUS"
        const val ACTION_STOP = "com.tplayer.media.STOP"

        @Volatile
        private var active: MediaPlaybackService? = null

        /**
         * 播放开始时提升为前台服务。
         *
         * 绝不调用 startForegroundService()：它一旦调度就会挂上系统的 5s 前台化
         * 倒计时，厂商 ROM 上渠道 / 小图标 / 权限任一环节异常都会让 startForeground()
         * 未按时完成，系统随即抛出 ForegroundServiceDidNotStartInTimeException
         * 杀掉应用（真机启动即闪退）。改用 startService() + 服务内 startForeground()：
         * 同样能提升为前台服务，且前台化失败只降级为普通服务，不影响播放与进程存活。
         */
        fun start(context: Context) {
            val running = active
            if (running != null) {
                running.ensureForeground()
                return
            }
            runCatching { context.startService(Intent(context, MediaPlaybackService::class.java)) }
                .onFailure { Log.w(TAG, "startService unavailable", it) }
        }

        /** 暂停降级：只移除前台态与通知，保留服务实例供恢复播放时直接重新前台化。 */
        fun demote() {
            val running = active ?: return
            runCatching {
                running.stopForeground(Service.STOP_FOREGROUND_REMOVE)
                running.foregrounded = false
            }.onFailure { Log.w(TAG, "stopForeground failed", it) }
        }

        fun stop(context: Context) {
            runCatching { context.stopService(Intent(context, MediaPlaybackService::class.java)) }
        }

        /** 状态/元数据变化时刷新同一条通知（不重建服务，避免闪烁与额外开销）。 */
        @Suppress("UNUSED_PARAMETER")
        fun update(context: Context) {
            // 保留 context 参数与 start/stop 对称；用服务自身上下文统一走降级刷新。
            active?.refreshNotification()
        }
    }
}
