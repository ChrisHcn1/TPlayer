@file:Suppress("unused")

package com.tplayer.saf

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.DocumentsContract
import androidx.activity.result.ActivityResult
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

@InvokeArg
class ReleaseTreeArgs {
    var treeUri: String? = null
}

/**
 * Android 系统目录访问（Storage Access Framework）插件。
 *
 * 桌面版以「绝对路径白名单 + 递归 read_dir」建立曲库；Android 的分区存储下应用
 * 无法遍历公共目录，因此改为：ACTION_OPEN_DOCUMENT_TREE 取得可持久化授权的 treeUri，
 * 再通过 DocumentsContract 递归枚举音频文档，镜像到应用内部 cacheDir。
 * 镜像目录是真实可读的本地目录，可继续复用现有 Rust 扫描 / rodio 播放链。
 */
@TauriPlugin
class SafPlugin(private val activity: Activity) : Plugin(activity) {

    /**
     * 单线程后台执行器：镜像整库音频是重 IO，绝不能跑在 WebView/UI 线程上，
     * 否则界面长时间不绘制（表现为「选完目录黑屏」）并可能触发 ANR。
     * Rust 侧命令也已改为 async + spawn_blocking，双方配合彻底解耦主线程。
     */
    private val worker = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "saf-sync").apply { isDaemon = true }
    }
    private val syncing = AtomicBoolean(false)

    /** 选择目录树并完成首次同步；一次往返即可得到可直接扫描的本地目录 */
    @Command
    fun pickAndSync(invoke: Invoke) {
        try {
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                addFlags(
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                )
            }
            startActivityForResult(invoke, intent, "pickAndSyncResult")
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "failed to open document tree")
        }
    }

    @ActivityCallback
    fun pickAndSyncResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK || result.data?.data == null) {
            invoke.reject("cancelled")
            return
        }
        try {
            val uri = result.data!!.data!!
            activity.contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION
            )
            worker.execute {
                try {
                    val synced = syncTree(uri)
                    activity.runOnUiThread { invoke.resolve(synced) }
                } catch (ex: Exception) {
                    activity.runOnUiThread {
                        invoke.reject(ex.message ?: "failed to sync document tree")
                    }
                }
            }
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "failed to grant tree permission")
        }
    }

    /** 重新同步所有已授权的目录树；返回最新镜像目录列表，供前端校正白名单 */
    @Command
    fun syncAll(invoke: Invoke) {
        if (!syncing.compareAndSet(false, true)) {
            invoke.reject("sync already in progress")
            return
        }
        worker.execute {
            try {
                val roots = mutableListOf<JSObject>()
                var total = 0
                for (permission in activity.contentResolver.persistedUriPermissions) {
                    if (!permission.isReadPermission) continue
                    val synced = syncTree(permission.uri)
                    roots.add(synced)
                    total += synced.getInt("fileCount")
                }
                val result = JSObject()
                result.put("roots", JSArray.from(roots.toTypedArray()))
                result.put("fileCount", total)
                activity.runOnUiThread { invoke.resolve(result) }
            } catch (ex: Exception) {
                activity.runOnUiThread {
                    invoke.reject(ex.message ?: "failed to sync document trees")
                }
            } finally {
                syncing.set(false)
            }
        }
    }

    /** 撤销目录树授权并清理镜像缓存 */
    @Command
    fun releaseTree(invoke: Invoke) {
        val args = invoke.parseArgs(ReleaseTreeArgs::class.java)
        val raw = args.treeUri
        if (raw.isNullOrEmpty()) {
            invoke.reject("missing treeUri")
            return
        }
        try {
            val uri = Uri.parse(raw)
            activity.contentResolver.releasePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION
            )
            worker.execute {
                cacheRoot(uri).deleteRecursively()
                activity.runOnUiThread { invoke.resolve(JSObject()) }
            }
        } catch (ex: Exception) {
            invoke.reject(ex.message ?: "failed to release tree permission")
        }
    }

    /**
     * 增量镜像：**不再** `deleteRecursively()` 重建整棵目录。
     *
     * 旧实现每次同步都删库重建，导致：
     *  1. 数千个音频文件被无条件重新复制（重 IO，黑屏直接诱因）；
     *  2. 镜像根目录 mtime 每次都变，Rust 侧「目录未变则复用曲库 DB」的判断
     *     永久失效 → 每次扫描都全量重解析 + 全量 IPC → 界面再次卡死。
     * 现在只复制新增/变更文件、清理已删除文件；无变化时目录 mtime 稳定，
     * 既有扫描链路即可瞬时复用 DB。
     */
    private fun syncTree(treeUri: Uri): JSObject {
        val root = cacheRoot(treeUri)
        root.mkdirs()
        val seen = HashSet<String>()
        val count = walk(treeUri, treeDocumentId(treeUri), root, root, seen)
        prune(root, root, seen)
        val result = JSObject()
        result.put("treeUri", treeUri.toString())
        result.put("displayName", treeDisplayName(treeUri))
        result.put("rootPath", root.absolutePath)
        result.put("fileCount", count)
        return result
    }

    private fun walk(
        treeUri: Uri,
        parentDocumentId: String,
        root: File,
        destination: File,
        seen: MutableSet<String>,
    ): Int {
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, parentDocumentId)
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
            DocumentsContract.Document.COLUMN_LAST_MODIFIED
        )
        val cursor = activity.contentResolver.query(childrenUri, projection, null, null, null)
            ?: return 0
        var count = 0
        cursor.use { c ->
            val idIndex = c.getColumnIndexOrThrow(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
            val nameIndex = c.getColumnIndexOrThrow(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
            val mimeIndex = c.getColumnIndexOrThrow(DocumentsContract.Document.COLUMN_MIME_TYPE)
            val sizeIndex = c.getColumnIndex(DocumentsContract.Document.COLUMN_SIZE)
            val modifiedIndex = c.getColumnIndex(DocumentsContract.Document.COLUMN_LAST_MODIFIED)
            while (c.moveToNext()) {
                val documentId = c.getString(idIndex) ?: continue
                val name = c.getString(nameIndex) ?: continue
                val mime = c.getString(mimeIndex) ?: ""
                val safe = name.replace('/', '_').replace('\\', '_')
                val target = File(destination, safe)
                val relative = relativePath(root, target)
                if (mime == DocumentsContract.Document.MIME_TYPE_DIR) {
                    target.mkdirs()
                    seen.add(relative)
                    count += walk(treeUri, documentId, root, target, seen)
                } else if (isAudio(name)) {
                    seen.add(relative)
                    val size = if (sizeIndex >= 0 && !c.isNull(sizeIndex)) c.getLong(sizeIndex) else -1L
                    val modified =
                        if (modifiedIndex >= 0 && !c.isNull(modifiedIndex)) c.getLong(modifiedIndex) else -1L
                    if (needsCopy(target, size, modified)) {
                        val documentUri =
                            DocumentsContract.buildDocumentUriUsingTree(treeUri, documentId)
                        if (copyDocument(documentUri, target)) {
                            // 让镜像文件 mtime 与 SAF 文档一致：既保证下次增量判断准确，
                            // 也让 Rust 侧基于 mtime 的增量解析只处理真正变化的文件。
                            if (modified > 0) target.setLastModified(modified)
                            count++
                        }
                    } else {
                        count++
                    }
                }
            }
        }
        return count
    }

    private fun needsCopy(target: File, size: Long, modified: Long): Boolean {
        if (!target.isFile) return true
        if (size > 0 && target.length() != size) return true
        if (modified > 0 && target.lastModified() != modified) return true
        return false
    }

    private fun relativePath(root: File, file: File): String =
        file.absolutePath.removePrefix(root.absolutePath).trimStart(File.separatorChar)

    /** 清掉 SAF 中已删除、但镜像里仍残留的文件与空目录 */
    private fun prune(root: File, dir: File, seen: Set<String>) {
        dir.listFiles()?.forEach { file ->
            if (file.isDirectory) {
                prune(root, file, seen)
                if (file.list()?.isEmpty() == true) file.delete()
            } else if (!seen.contains(relativePath(root, file))) {
                file.delete()
            }
        }
    }

    private fun copyDocument(uri: Uri, target: File): Boolean {
        val temp = File(target.parentFile, "${target.name}.part")
        return try {
            val input = activity.contentResolver.openInputStream(uri) ?: return false
            input.use { source ->
                FileOutputStream(temp).use { sink -> source.copyTo(sink, 64 * 1024) }
            }
            if (temp.renameTo(target)) true else {
                temp.delete()
                false
            }
        } catch (_: Exception) {
            temp.delete()
            false
        }
    }

    private fun isAudio(name: String): Boolean {
        val ext = name.substringAfterLast('.', "").lowercase()
        return ext in AUDIO_EXTENSIONS
    }

    private fun treeDocumentId(treeUri: Uri): String {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            DocumentsContract.getTreeDocumentId(treeUri)
        } else {
            DocumentsContract.getDocumentId(treeUri)
        }
    }

    private fun treeDisplayName(treeUri: Uri): String {
        return try {
            val docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, treeDocumentId(treeUri))
            val cursor = activity.contentResolver.query(
                docUri,
                arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
                null,
                null,
                null
            )
            val name = cursor?.use { if (it.moveToFirst()) it.getString(0) else null }
            name?.takeIf { it.isNotBlank() } ?: fallbackName(treeUri)
        } catch (_: Exception) {
            fallbackName(treeUri)
        }
    }

    private fun fallbackName(treeUri: Uri): String {
        return treeUri.lastPathSegment?.take(48)?.takeIf { it.isNotBlank() } ?: "Music"
    }

    private fun cacheRoot(treeUri: Uri): File {
        return File(activity.cacheDir, "saf/${hash(treeUri.toString())}")
    }

    private fun hash(value: String): String {
        val bytes = MessageDigest.getInstance("SHA-256").digest(value.toByteArray())
        return bytes.take(8).joinToString("") { "%02x".format(it) }
    }

    private companion object {
        // 索引范围 ≥ 播放范围：内置 symphonia 直接解码的格式 + 需前端 FFmpeg.wasm
        // 兜底的冷门无损格式（APE / WavPack / TTA / TAK / DSD-DSF/DFF / DTS …）都必须
        // 先镜像进曲库，否则用户根本看不到这些曲目、更无从验证播放。
        // 明确不含 iso：Android 端已放弃 SACD ISO 镜像支持（无需复制整盘数 GB 数据）。
        val AUDIO_EXTENSIONS = setOf(
            // 内置解码（symphonia）
            "mp3", "flac", "wav", "wave", "ogg", "oga", "opus", "aac", "m4a", "mp4",
            "aif", "aiff", "caf", "mkv", "webm",
            // 兜底解码（FFmpeg.wasm）
            "ape", "wv", "tta", "tak", "dsf", "dff", "dts", "wma", "thd", "mlp",
            // CUE 分轨清单
            "cue"
        )
    }
}
