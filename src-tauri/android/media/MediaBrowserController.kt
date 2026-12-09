package com.tplayer

import android.media.MediaDescription
import android.media.browse.MediaBrowser
import android.os.Bundle
import android.service.media.MediaBrowserService
import android.util.Log
import org.json.JSONArray
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * CarLife / MQB 车机可发现的媒体浏览服务。
 *
 * 车机通过 `android.media.browse.MediaBrowserService` 找到本服务，读取浏览树：
 * 根目录 → 全部歌曲 / 最近播放 / 收藏 → 具体曲目。曲目数据由 WebView 中的
 * `window.__tplayerMediaBrowse` 提供，避免 Kotlin 再维护一份曲库。
 *
 * 使用平台 MediaBrowserService（API 21+），不额外引 AndroidX media 依赖；
 * 与 [MediaSessionController] 共用同一个 MediaSession.Token。
 */
class MediaBrowserController : MediaBrowserService() {

    /** 大曲库 JSON → MediaItem 解析放后台线程，避免车机打开曲库时卡住主线程 */
    private val browseExecutor: ExecutorService =
        Executors.newFixedThreadPool(2) { runnable ->
            Thread(runnable, "TPlayerBrowse").apply { isDaemon = true }
        }
    private val diagExecutor: ExecutorService =
        Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "TPlayerBrowserDiag").apply { isDaemon = true }
        }

    override fun onCreate() {
        super.onCreate()
        carDiag("service:onCreate")
        ensureSessionToken()
    }

    /** 写入 logcat + 启动诊断文件，便于无 adb 真机确认车机是否绑定过本服务。 */
    private fun carDiag(event: String) {
        val line = "media-browser:$event"
        runCatching { Log.i(TAG, line) }
        val context = applicationContext
        diagExecutor.execute { runCatching { MainActivity.trace(context, line) } }
    }

    /** 服务可能先于 WebView 启动；每次车机连接都重试绑定 token。 */
    private fun ensureSessionToken() {
        runCatching {
            val token = MediaSessionController.instance?.token ?: return
            setSessionToken(token)
        }.onFailure { Log.w("TPlayerMedia", "media browser session token unavailable", it) }
    }

    /**
     * A-07：调用方白名单——本服务必须 `exported="true"`（车机客户端靠
     * `MediaBrowserService` intent-filter 发现它），因此在 onGetRoot 收敛：
     * 仅放行自身 / 系统进程 / 已知车机媒体客户端，其余返回 null 拒绝绑定，
     * 第三方应用无法读取浏览树。被拒包名写入 carDiag 日志，遇到新的合法
     * 车机客户端时在 [ALLOWED_CLIENTS] 追加即可。
     */
    override fun onGetRoot(
        clientPackageName: String,
        clientUid: Int,
        rootHints: Bundle?,
    ): BrowserRoot? {
        val allowed = isAllowedClient(clientPackageName, clientUid)
        carDiag("onGetRoot client=$clientPackageName uid=$clientUid allowed=$allowed")
        if (!allowed) return null
        ensureSessionToken()
        return BrowserRoot(ROOT_ID, null)
    }

    /** 是否放行该浏览客户端（白名单判定，见 onGetRoot 注释） */
    private fun isAllowedClient(pkg: String, uid: Int): Boolean {
        // 自身（同包调试 / 自测工具）
        if (pkg == packageName) return true
        // 系统进程：SystemUI、车载系统服务、蓝牙媒体栈等以 system/root 身份运行
        if (uid == android.os.Process.SYSTEM_UID || uid == 0) return true
        return pkg in ALLOWED_CLIENTS
    }

    override fun onLoadChildren(
        parentId: String,
        result: Result<MutableList<MediaBrowser.MediaItem>>,
    ) {
        carDiag("onLoadChildren parent=$parentId")
        if (parentId == ROOT_ID) {
            result.sendResult(
                mutableListOf(
                    buildCategory(ID_ALL),
                    buildCategory(ID_RECENT),
                    buildCategory(ID_FAVORITES),
                ),
            )
            return
        }
        val (collection, _) = parsePage(parentId)
        if (!isCollection(collection)) {
            result.sendResult(mutableListOf())
            return
        }
        requestChildren(parentId, result)
    }

    override fun onLoadItem(itemId: String, result: Result<MediaBrowser.MediaItem>) {
        carDiag("onLoadItem id=$itemId")
        val (itemCollection, _) = parsePage(itemId)
        if (isCollection(itemCollection)) {
            result.sendResult(buildCategory(itemCollection))
            return
        }
        if (!itemId.startsWith(MEDIA_ID_PREFIX)) {
            result.sendResult(null)
            return
        }
        result.detach()
        val controller = MediaSessionController.instance
        if (controller == null) {
            result.sendResult(null)
            return
        }
        controller.requestBrowse("item:$itemId") { json ->
            browseExecutor.execute {
                val item = parseItems(json).firstOrNull()
                runCatching { result.sendResult(item) }
                    .onFailure { Log.w("TPlayerMedia", "send browse item failed", it) }
            }
        }
    }

    /** 解析 `collection|offset=N` 分页 parentId */
    private fun parsePage(parentId: String): Pair<String, Int> {
        val index = parentId.indexOf(PAGE_SUFFIX)
        if (index < 0) return parentId to 0
        val offset = parentId.substring(index + PAGE_SUFFIX.length).toIntOrNull() ?: 0
        return parentId.substring(0, index) to offset.coerceAtLeast(0)
    }

    /** 分类内容异步取自前端曲库；一次只取一页，满页时追加「加载更多」。 */
    private fun requestChildren(
        parentId: String,
        result: Result<MutableList<MediaBrowser.MediaItem>>,
    ) {
        result.detach()
        val controller = MediaSessionController.instance
        if (controller == null) {
            result.sendResult(mutableListOf())
            return
        }
        controller.requestBrowse(parentId) { json ->
            browseExecutor.execute {
                runCatching {
                    val items = parseItems(json)
                    val (collection, offset) = parsePage(parentId)
                    if (items.size >= PAGE_SIZE) {
                        items.add(buildMoreItem(collection, offset + PAGE_SIZE))
                    }
                    result.sendResult(items)
                }.onFailure { Log.w("TPlayerMedia", "send browse children failed", it) }
            }
        }
    }

    private fun buildCategory(id: String): MediaBrowser.MediaItem {
        val description = MediaDescription.Builder()
            .setMediaId(id)
            .setTitle(titleFor(id))
            .build()
        return MediaBrowser.MediaItem(
            description,
            MediaBrowser.MediaItem.FLAG_BROWSABLE or MediaBrowser.MediaItem.FLAG_PLAYABLE,
        )
    }

    /** 「加载更多」：browsable 节点，点击后由 onLoadChildren 请求下一页 */
    private fun buildMoreItem(collection: String, nextOffset: Int): MediaBrowser.MediaItem {
        val description = MediaDescription.Builder()
            .setMediaId("$collection$PAGE_SUFFIX$nextOffset")
            .setTitle(label("car_media_more"))
            .build()
        return MediaBrowser.MediaItem(description, MediaBrowser.MediaItem.FLAG_BROWSABLE)
    }

    private fun parseItems(json: String): MutableList<MediaBrowser.MediaItem> {
        val items = mutableListOf<MediaBrowser.MediaItem>()
        runCatching {
            val array = JSONArray(json)
            for (i in 0 until array.length()) {
                val obj = array.optJSONObject(i) ?: continue
                val mediaId = obj.optString("mediaId", "")
                if (mediaId.isEmpty()) continue
                val extras = Bundle().apply {
                    putLong("durationMs", obj.optLong("durationMs", 0L))
                    putInt("trackNumber", obj.optInt("trackNumber", 0))
                }
                val description = MediaDescription.Builder()
                    .setMediaId(mediaId)
                    .setTitle(obj.optString("title", ""))
                    .setSubtitle(obj.optString("artist", ""))
                    .setDescription(obj.optString("album", ""))
                    .setExtras(extras)
                    .build()
                items.add(
                    MediaBrowser.MediaItem(description, MediaBrowser.MediaItem.FLAG_PLAYABLE),
                )
            }
        }.onFailure { Log.w("TPlayerMedia", "parse browse items failed", it) }
        carDiag("browse-items count=${items.size}")
        return items
    }

    override fun onDestroy() {
        browseExecutor.shutdownNow()
        diagExecutor.shutdownNow()
        super.onDestroy()
    }

    private fun isCollection(id: String): Boolean =
        id == ID_ALL || id == ID_RECENT || id == ID_FAVORITES

    /** 分页节点为 browsable（非 playable），不会触发 onPlay，无需额外 play mediaId 解析 */

    private fun titleFor(itemId: String): String = when (itemId) {
        ID_RECENT -> label("car_media_recent")
        ID_FAVORITES -> label("car_media_favorites")
        else -> label("car_media_all")
    }

    /** 按名称取字符串资源，避免直接依赖生成工程的 R 包路径。 */
    private fun label(name: String): String {
        val id = resources.getIdentifier(name, "string", packageName)
        return if (id != 0) getString(id) else ""
    }

    companion object {
        private const val TAG = "TPlayerBrowser"
        const val ROOT_ID = "com.tplayer.root"
        const val ID_ALL = "com.tplayer.all"
        const val ID_RECENT = "com.tplayer.recent"
        const val ID_FAVORITES = "com.tplayer.favorites"
        /** 必须与 src/services/androidMedia.ts 中的 ANDROID_MEDIA_ID_PREFIX 一致 */
        const val MEDIA_ID_PREFIX = "tplayer://track/"
        /** 车机每页曲目数，与前端 ANDROID_BROWSE_PAGE_SIZE 保持一致 */
        internal const val PAGE_SIZE = 300
        internal const val PAGE_SUFFIX = "|offset="

        /**
         * A-07：允许浏览曲库的已知客户端包名（Android Auto / 百度 CarLife 系）。
         * 系统进程走 uid 判定不在表内；被拒客户端见 onGetRoot 的 carDiag 日志。
         */
        private val ALLOWED_CLIENTS: Set<String> = setOf(
            "com.google.android.projection.gearhead", // Android Auto（手机侧投影）
            "com.google.android.apps.carla",          // Android Auto（部分 ROM 别名）
            "com.baidu.carlife",                      // 百度 CarLife
            "com.baidu.carlife.mini",                 // CarLife 精简版
            "com.baidu.carlife.x",                    // CarLife+
        )
    }
}
