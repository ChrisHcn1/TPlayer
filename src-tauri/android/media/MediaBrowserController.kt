package com.tplayer

import android.media.MediaDescription
import android.media.browse.MediaBrowser
import android.os.Bundle
import android.service.media.MediaBrowserService
import android.util.Log

/**
 * 车机 / CarLife / Android Auto 的媒体浏览服务。
 *
 * 使用平台 `android.service.media.MediaBrowserService`（API 21+），不引入
 * androidx.media / media3 依赖；与 [MediaSessionController] 共用同一个
 * MediaSession.Token，车机据此显示曲目并发送播放 / 切歌 / 进度指令。
 *
 * 浏览树只提供三个入口（全部歌曲 / 最近播放 / 收藏）。标题取自 Android
 * 字符串资源（由 sync-android-sources.ps1 注入并做中文本地化），点选后由
 * `MediaSession.Callback.onPlayFromMediaId` 把分类指令送回 WebView，
 * 曲库内容仍由前端统一渲染，避免在此维护第二份曲目状态。
 */
class MediaBrowserController : MediaBrowserService() {

    override fun onCreate() {
        super.onCreate()
        ensureSessionToken()
    }

    /**
     * 会话由 Activity 的 onWebViewCreate 创建，服务可能先于 WebView 启动，
     * 因此每次车机连接（onGetRoot）都重试一次 token 绑定。
     */
    private fun ensureSessionToken() {
        runCatching {
            val token = MediaSessionController.instance?.token ?: return
            setSessionToken(token)
        }.onFailure { Log.w("TPlayerMedia", "media browser session token unavailable", it) }
    }

    override fun onGetRoot(
        clientPackageName: String,
        clientUid: Int,
        rootHints: Bundle?,
    ): BrowserRoot {
        ensureSessionToken()
        return BrowserRoot(ROOT_ID, null)
    }

    override fun onLoadChildren(
        parentId: String,
        result: Result<MutableList<MediaBrowser.MediaItem>>,
    ) {
        val items = if (parentId == ROOT_ID) {
            listOf(
                buildItem(ID_ALL),
                buildItem(ID_RECENT),
                buildItem(ID_FAVORITES),
            )
        } else {
            emptyList()
        }
        result.sendResult(items.toMutableList())
    }

    override fun onLoadItem(itemId: String, result: Result<MediaBrowser.MediaItem>) {
        result.sendResult(buildItem(itemId))
    }

    private fun buildItem(id: String): MediaBrowser.MediaItem {
        val description = MediaDescription.Builder()
            .setMediaId(id)
            .setTitle(titleFor(id))
            .build()
        return MediaBrowser.MediaItem(description, MediaBrowser.MediaItem.FLAG_PLAYABLE)
    }

    private fun titleFor(itemId: String): String = when (itemId) {
        ID_RECENT -> label("car_media_recent")
        ID_FAVORITES -> label("car_media_favorites")
        else -> label("car_media_all")
    }

    /** 按名称取字符串资源，避免直接依赖生成工程的 R 包路径 */
    private fun label(name: String): String {
        val id = resources.getIdentifier(name, "string", packageName)
        return if (id != 0) getString(id) else ""
    }

    companion object {
        const val ROOT_ID = "com.tplayer.root"
        const val ID_ALL = "com.tplayer.all"
        const val ID_RECENT = "com.tplayer.recent"
        const val ID_FAVORITES = "com.tplayer.favorites"
    }
}
