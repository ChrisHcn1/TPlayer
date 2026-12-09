@file:Suppress("unused")

package com.tplayer.saf

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ContentUris
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.storage.StorageManager
import android.os.storage.StorageVolume
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.Settings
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
import java.util.concurrent.atomic.AtomicReference

@InvokeArg
class ReleaseTreeArgs {
    var treeUri: String? = null
}

@InvokeArg
class ListChildDirsArgs {
    var parent: String? = null
}

@InvokeArg
class ImportLocalDirsArgs {
    var dirs: List<String>? = null
}

@InvokeArg
class OpenExternalUrlArgs {
    var url: String? = null
}

/**
 * Android 媒体库目录访问插件。
 *
 * 授权模型：**一次性全局授权**（由 MainActivity.ensurePermissionsOnce 在安装后 /
 * 新设备首次启动时完成一次，之后不再自动弹出任何授权提示）。本插件内的目录浏览、
 * 扫描、播放链路只读取用户所选目录的真实路径，不请求、不校验、也不撤销逐目录授权；
 * 权限已授予时全程无中断。
 *
 * 目录选择默认调用**系统自身的目录访问方式**（ACTION_OPEN_DOCUMENT_TREE / DocumentsUI），
 * 交互与用户在系统文件管理器里选目录一致；拿到 treeUri 后只解析出真实文件系统绝对路径，
 * 不申请逐目录持久授权、不复制、不镜像，Rust 仍靠一次性全局存储权限直读原文件。
 * 车机 / 精简 ROM 没有 DocumentsUI，或用户选中的是内容提供者（无法换算真实路径）时，
 * 自动回退到应用内目录浏览 / 多选界面，行为与过去一致。
 */
@TauriPlugin
class SafPlugin(private val activity: Activity) : Plugin(activity) {

    /**
     * 单线程后台执行器：目录递归统计 / 清单同步是重 IO，绝不能跑在 WebView/UI 线程上，
     * 否则界面长时间不绘制并可能触发 ANR。
     * Rust 侧命令也已改为 async + spawn_blocking，双方配合彻底解耦主线程。
     */
    private val worker = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "saf-sync").apply { isDaemon = true }
    }
    private val syncing = AtomicBoolean(false)

    /** 车机/精简 ROM 没有 DocumentsUI 时，用 SharedPreferences 持久化用户勾选的本地目录。 */
    private val prefs by lazy {
        activity.getSharedPreferences("tplayer-saf", Context.MODE_PRIVATE)
    }
    private val localRoot: File
        get() = File(activity.cacheDir, "saf/local")

    /**
     * 列出本机与外置存储卷（含 U 盘 / 移动硬盘），供前端目录选择器作为可进入的根目录。
     * 全局权限已在首次启动一次性授予，这里直接读路径，不再打开系统目录选择器、
     * 不再申请任何逐目录授权。
     */
    @Command
    fun listStorageRoots(invoke: Invoke) {
        val roots = volumeEntries().map { entry ->
            val obj = JSObject()
            obj.put("path", entry.dir.absolutePath)
            obj.put("name", entry.label)
            obj.put("removable", entry.removable)
            obj
        }
        val result = JSObject()
        result.put("roots", JSArray.from(roots.toTypedArray()))
        invoke.resolve(result)
    }

    /**
     * 列出某个目录下的直接子目录（一层），供前端逐级浏览。
     * 隐藏目录与 Android 系统目录不可读，直接跳过。
     */
    @Command
    fun listChildDirs(invoke: Invoke) {
        val parent = invoke.parseArgs(ListChildDirsArgs::class.java).parent
        val result = JSObject()
        if (parent.isNullOrBlank()) {
            result.put("parent", "")
            result.put("dirs", JSArray())
            invoke.resolve(result)
            return
        }
        val dir = File(parent)
        val dirs = if (dir.isDirectory && dir.canRead()) {
            dir.listFiles()
                ?.filter { it.isDirectory && !it.name.startsWith(".") && it.name.lowercase() != "android" }
                ?.sortedBy { it.name.lowercase() }
                ?.map { sub ->
                    val obj = JSObject()
                    obj.put("name", sub.name)
                    obj.put("path", sub.absolutePath)
                    obj.put("hasChildren", hasSubdir(sub))
                    obj
                } ?: emptyList()
        } else {
            emptyList()
        }
        result.put("parent", parent)
        result.put("dirs", JSArray.from(dirs.toTypedArray()))
        invoke.resolve(result)
    }

    /**
     * 系统目录选择器（DocumentsUI）在当前设备上是否可用。
     *
     * 车机 / 精简 ROM 常裁掉 DocumentsUI，此时前端直接打开应用内目录浏览器，
     * 不再让用户点一个必然失败的「系统选择」按钮。
     */
    @Command
    fun canUseSystemPicker(invoke: Invoke) {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
        val result = JSObject()
        result.put("available", intent.resolveActivity(activity.packageManager) != null)
        invoke.resolve(result)
    }

    /**
     * Open an external URL with the default browser via ACTION_VIEW.
     *
     * Rust used to spawn `am start` inside the app process, which is blocked by
     * SELinux / package visibility on many ROMs; because the exit code was
     * discarded this failed silently. A native Intent is the reliable path.
     * The Rust command validates the URL before forwarding it here.
     */
    @Command
    fun openExternalUrl(invoke: Invoke) {
        val url = invoke.parseArgs(OpenExternalUrlArgs::class.java).url
        if (url.isNullOrBlank() || !(url.startsWith("http://") || url.startsWith("https://"))) {
            invoke.reject("INVALID_EXTERNAL_URL")
            return
        }
        try {
            val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url)).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                addCategory(Intent.CATEGORY_BROWSABLE)
            }
            if (intent.resolveActivity(activity.packageManager) == null) {
                invoke.reject("NO_BROWSER_AVAILABLE")
                return
            }
            activity.startActivity(intent)
            invoke.resolve(JSObject())
        } catch (e: ActivityNotFoundException) {
            invoke.reject("NO_BROWSER_AVAILABLE")
        } catch (e: Exception) {
            // Stable machine code + diagnostic detail: the frontend localizes the
            // code via errors.* and keeps the detail for troubleshooting only.
            invoke.reject("EXTERNAL_URL_OPEN_FAILED: ${e.message}")
        }
    }

    /**
     * 打开 Android 系统自带的目录选择器，返回用户所选目录的**真实绝对路径**。
     *
     * 与旧「逐目录授权 + 镜像」方案的本质区别：
     *  - 不调用 takePersistableUriPermission：权限来自首次启动的一次性全局授权，
     *    treeUri 只用来换算文件路径，选完即弃，绝不产生逐目录授权记录；
     *  - 不复制任何音频：rootPath 直接作为 Rust 扫描白名单（见 describeLocalDir）；
     *  - 只对能映射到真实文件系统的 provider（externalstorage / raw:）放行，
     *    其余 provider 明确拒绝，由前端回退应用内浏览器，避免误建空曲库。
     *
     * 结果经 MainActivity.onActivityResult → dispatchPickResult 回到这里；
     * 用户取消返回 "picker cancelled"，前端静默处理（不弹错误）。
     */
    @Suppress("DEPRECATION")
    @Command
    fun pickLibraryTree(invoke: Invoke) {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            addFlags(Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
            addFlags(Intent.FLAG_GRANT_PREFIX_URI_PERMISSION)
            // 直接定位到内部存储根，少一次「选择存储卷」点击。
            putExtra(
                DocumentsContract.EXTRA_INITIAL_URI,
                DocumentsContract.buildTreeDocumentUri(
                    "com.android.externalstorage.documents", "primary:"
                )
            )
        }
        if (intent.resolveActivity(activity.packageManager) == null) {
            invoke.reject("system picker unavailable")
            return
        }

        val callback: (Int, Intent?) -> Unit = { resultCode, data ->
            val uri = data?.data
            if (resultCode != Activity.RESULT_OK || uri == null) {
                activity.runOnUiThread { invoke.reject("picker cancelled") }
            } else {
                worker.execute {
                    val path = resolveTreePath(uri)
                    val root = path?.let { describeLocalDir(it) }
                    activity.runOnUiThread {
                        when {
                            path == null -> invoke.reject("unsupported tree uri")
                            root == null -> invoke.reject("unreadable tree dir")
                            else -> invoke.resolve(root)
                        }
                    }
                }
            }
        }
        if (!pendingPick.compareAndSet(null, callback)) {
            invoke.reject("picker already open")
            return
        }
        try {
            activity.startActivityForResult(intent, REQUEST_PICK_TREE)
        } catch (ex: Exception) {
            pendingPick.getAndSet(null)
            invoke.reject(ex.message ?: "failed to open system picker")
        }
    }

    /**
     * 把 SAF treeUri 换算为可直接被 std::fs / lofty / 进程内 FFmpeg 打开的真实路径。
     *
     *  - externalstorage provider：docId 形如 `primary:Music` 或 `XXXX-XXXX:Music`，
     *    分别映射到 `/storage/emulated/0/...` 与 `/storage/<卷ID>/...`；
     *    再用 volumeEntries() 里枚举到的 U 盘 / 移动硬盘根目录做二次匹配，兼容厂商自定义路径。
     *  - downloads provider 的 `raw:/...` 直接返回原始路径。
     *  - 其它 provider 返回 null，交由前端回退，绝不猜测路径。
     */
    private fun resolveTreePath(uri: Uri): String? {
        if (!DocumentsContract.isTreeUri(uri)) return null
        val docId = runCatching { DocumentsContract.getTreeDocumentId(uri) }.getOrNull() ?: return null
        if (docId.startsWith("raw:", ignoreCase = true)) {
            val raw = docId.substring(4)
            return raw.takeIf { File(it).isDirectory && File(it).canRead() }
        }
        if (uri.authority != "com.android.externalstorage.documents") return null
        val sep = docId.indexOf(':')
        if (sep < 0) return null
        val volume = docId.substring(0, sep)
        val relative = docId.substring(sep + 1).trim('/')
        val candidates = mutableListOf<File>()
        val base = if (volume.equals("primary", ignoreCase = true)) {
            Environment.getExternalStorageDirectory()
        } else {
            File("/storage/$volume")
        }
        candidates.add(if (relative.isEmpty()) base else File(base, relative))
        for (entry in volumeEntries()) {
            candidates.add(if (relative.isEmpty()) entry.dir else File(entry.dir, relative))
        }
        return candidates.firstOrNull { it.isDirectory && it.canRead() }?.absolutePath
    }

    /**
     * 存储访问能力/权限状态（按 Android 版本分层）：
     *  - < 29（Android 9-，legacy）：外部存储按传统文件系统访问，授予 READ(/WRITE)_EXTERNAL_STORAGE 即可；
     *  - == 29（Android 10，scoped，车机基准）：分区存储启用但仍可用 READ_EXTERNAL_STORAGE 直接读公共目录；
     *    MANAGE_EXTERNAL_STORAGE 不可用；
     *  - >= 30（Android 11+）：分区存储收紧，遍历任意目录推荐「所有文件访问」(MANAGE_EXTERNAL_STORAGE)。
     */
    @Command
    fun getStorageAccessInfo(invoke: Invoke) {
        val result = JSObject()
        val sdk = Build.VERSION.SDK_INT
        val mode = when {
            sdk >= Build.VERSION_CODES.R -> "scoped-manage"      // 30+：可申请所有文件访问
            sdk == Build.VERSION_CODES.Q -> "scoped-legacy-read" // 29：Android 10，读权限直访公共目录
            else -> "legacy"                                     // <29：传统存储
        }
        val allFiles = if (sdk >= Build.VERSION_CODES.R) Environment.isExternalStorageManager() else false
        // 「所有文件访问」授予后即可用 File API 直读任意目录，媒体读取权限不再是必要条件；
        // 视为已授权，避免设置页误报「未授予」并反复提示用户。
        val readGranted = allFiles || if (sdk >= Build.VERSION_CODES.TIRAMISU) {
            activity.checkSelfPermission(android.Manifest.permission.READ_MEDIA_AUDIO) ==
                android.content.pm.PackageManager.PERMISSION_GRANTED
        } else {
            activity.checkSelfPermission(android.Manifest.permission.READ_EXTERNAL_STORAGE) ==
                android.content.pm.PackageManager.PERMISSION_GRANTED
        }
        // 是否还能通过「所有文件访问」进一步提升可见性（仅 R+ 有意义）
        val canRequestAllFiles = sdk >= Build.VERSION_CODES.R
        result.put("sdkInt", sdk)
        result.put("mode", mode)
        result.put("readGranted", readGranted)
        result.put("allFilesGranted", allFiles)
        result.put("canRequestAllFiles", canRequestAllFiles)
        invoke.resolve(result)
    }

    /**
     * 用户**主动**打开系统存储权限设置（「设置 → 媒体库」的手动兜底入口）。
     *
     * 首次启动的一次性全局授权已由 MainActivity 完成；目录选择器不再调用本命令，
     * 应用也不会自动弹出任何授权提示。仅在用户明确点击时调用，用于「首次引导时拒绝」
     * 或「后来在系统设置里关闭权限」之后自行恢复。
     *  - Android 11+：打开本应用的「所有文件访问」开关页（已授予则不跳转）；
     *  - Android 10 及以下：打开应用详情的权限页，重新授予运行时读权限。
     */
    @Command
    fun requestAllFilesAccess(invoke: Invoke) {
        val sdk = Build.VERSION.SDK_INT
        val pkgUri = Uri.parse("package:${activity.packageName}")
        if (sdk >= Build.VERSION_CODES.R) {
            if (!Environment.isExternalStorageManager()) {
                val candidates = listOf(
                    Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, pkgUri),
                    Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION, pkgUri),
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, pkgUri),
                )
                for (intent in candidates) {
                    if (runCatching { activity.startActivity(intent); true }.getOrDefault(false)) break
                }
            }
        } else {
            runCatching {
                activity.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, pkgUri))
            }
        }
        val granted = if (sdk >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            activity.checkSelfPermission(android.Manifest.permission.READ_EXTERNAL_STORAGE) ==
                android.content.pm.PackageManager.PERMISSION_GRANTED
        }
        val result = JSObject()
        result.put("granted", granted)
        result.put("applicable", sdk >= Build.VERSION_CODES.R)
        invoke.resolve(result)
    }

    /**
     * 用户在前端勾选的多个本地目录：分别镜像到 cacheDir/saf/local/<hash>，
     * 只复制所选目录及其子目录里的音频（含 .cue / .iso 分轨清单），绝不整盘扫描。
     * 结果列表直接作为曲库白名单根目录返回。
     */
    @Command
    fun importLocalDirs(invoke: Invoke) {
        val dirs = invoke.parseArgs(ImportLocalDirsArgs::class.java).dirs?.filter { it.isNotBlank() }
            ?: emptyList()
        if (dirs.isEmpty()) {
            invoke.reject("missing dirs")
            return
        }
        worker.execute {
            try {
                val roots = mutableListOf<JSObject>()
                val saved = mutableListOf<String>()
                var total = 0
                for (raw in dirs) {
                    val described = describeLocalDir(raw)
                    if (described != null) {
                        roots.add(described)
                        saved.add(raw)
                        total += described.getInt("fileCount")
                    }
                }
                // A-03：并集合并——只把本次成功导入的目录追加进清单，
                // 绝不覆盖历史已选目录（旧逻辑整表覆盖会静默丢目录）。
                saveLocalDirs((localDirs() + saved).distinct())
                val result = JSObject()
                result.put("roots", JSArray.from(roots.toTypedArray()))
                result.put("fileCount", total)
                activity.runOnUiThread { invoke.resolve(result) }
            } catch (ex: Exception) {
                activity.runOnUiThread {
                    invoke.reject(ex.message ?: "failed to import local dirs")
                }
            }
        }
    }

    private data class VolumeEntry(val dir: File, val removable: Boolean, val label: String)

    /** 内外部存储卷（含 U 盘/移动硬盘）及其可读标签。 */
    private fun volumeEntries(): List<VolumeEntry> {
        val entries = LinkedHashMap<String, VolumeEntry>()
        val manager = activity.getSystemService(Context.STORAGE_SERVICE) as? StorageManager
        manager?.storageVolumes?.forEach { volume ->
            val dir = storageVolumeDir(volume) ?: return@forEach
            if (!dir.isDirectory || !dir.canRead()) return@forEach
            val removable = volume.isRemovable
            val label = runCatching { volume.getDescription(activity) ?: "" }.getOrDefault("")
            val name = if (label.isNotBlank()) label else if (removable) "外部存储" else "内部存储"
            entries[dir.absolutePath] = VolumeEntry(dir, removable, name)
        }
        val primary = Environment.getExternalStorageDirectory()
        if (primary != null && primary.isDirectory && primary.canRead()) {
            entries.putIfAbsent(primary.absolutePath, VolumeEntry(primary, false, "内部存储"))
        }
        return entries.values.toList()
    }

    private fun storageRoots(): List<File> = volumeEntries().map { it.dir }

    /** 单个用户选择目录对应的镜像缓存根目录；末尾附带原始文件夹名便于前端展示。 */
    private fun localDirCacheRoot(path: String): File =
        File(activity.cacheDir, "saf/local/${hash(path)}_${File(path).name}")

    /** 子目录是否还有下一级子目录（供前端判断是否可继续深入）。 */
    private fun hasSubdir(dir: File): Boolean {
        val children = runCatching { dir.listFiles() }.getOrNull() ?: return false
        return children.any {
            it.isDirectory && !it.name.startsWith(".") && it.name.lowercase() != "android"
        }
    }

    /** 用户已勾选的本地目录集合（SharedPreferences 持久化，以 NUL 分隔避免路径含逗号）。 */
    private fun localDirs(): List<String> {
        val raw = prefs.getString(KEY_LOCAL_DIRS, null) ?: return emptyList()
        return runCatching { raw.split('\u0000').filter { it.isNotBlank() } }.getOrDefault(emptyList())
    }

    private fun saveLocalDirs(dirs: List<String>) {
        prefs.edit().putString(KEY_LOCAL_DIRS, dirs.joinToString("\u0000")).apply()
    }

    /**
     * 描述用户勾选的本地目录：**直接使用原始真实路径，不复制到内部存储**。
     *
     * 授予「所有文件访问」（或旧系统 READ_EXTERNAL_STORAGE）后，Rust 扫描与解码
     * （lofty / symphonia / 进程内 ffmpeg）都能用普通 `File::open` 直接读原文件，
     * 无需镜像，既省内部存储又免去首次拷贝的漫长等待。返回的 rootPath 即原始目录
     * 绝对路径；fileCount 仅用于界面提示（递归统计音频数，不复制）。
     */
    private fun describeLocalDir(rawPath: String): JSObject? {
        val src = File(rawPath)
        if (!src.isDirectory || !src.canRead()) return null
        val result = JSObject()
        result.put("treeUri", "local://${hash(rawPath)}")
        result.put("displayName", src.name.ifBlank { rawPath })
        result.put("rootPath", rawPath)
        result.put("fileCount", countAudioFiles(src, 0))
        return result
    }

    /** 递归统计目录下可读音频数（跳过隐藏目录、Android 与回收站/缩略图等）。 */
    private fun countAudioFiles(dir: File, depth: Int): Int {
        if (depth > 32) return 0
        val children = runCatching { dir.listFiles() }.getOrNull() ?: return 0
        var count = 0
        for (file in children) {
            val name = file.name
            if (name.startsWith(".")) continue
            if (file.isDirectory) {
                if (name.equals("Android", ignoreCase = true)) continue
                val lower = name.lowercase()
                if (lower == "#recycle" || lower == "@eadir" || lower == "\$recycle.bin" ||
                    lower == "lost+found" || lower == "system volume information"
                ) continue
                count += countAudioFiles(file, depth + 1)
            } else if (isAudio(name) && file.canRead()) {
                count++
            }
        }
        return count
    }

    private fun storageVolumeDir(volume: StorageVolume): File? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return runCatching { volume.directory }.getOrNull()
        }
        return runCatching {
            val path = StorageVolume::class.java.getMethod("getPath").invoke(volume) as? String
            path?.let { File(it) }
        }.getOrNull()
    }

    /** 直接遍历用户选择的本地目录：复制其中的音频（含 .cue/.iso）到缓存目录。 */
    private fun walkLocal(
        base: File,
        dir: File,
        outBase: File,
        seen: MutableSet<String>,
        depth: Int,
    ): Int {
        if (depth > 32) return 0
        val children = runCatching { dir.listFiles() }.getOrNull() ?: return 0
        var count = 0
        for (file in children) {
            val name = file.name
            if (name.startsWith(".")) continue
            if (file.isDirectory) {
                // Android/data、Android/obb 在分区存储下不可读，直接跳过避免无谓异常。
                if (name.equals("Android", ignoreCase = true)) continue
                count += walkLocal(base, file, outBase, seen, depth + 1)
            } else if (isAudio(name) && file.canRead()) {
                val relative = file.absolutePath
                    .removePrefix(base.absolutePath)
                    .trimStart(File.separatorChar)
                val target = File(outBase, relative)
                target.parentFile?.mkdirs()
                seen.add(relativePath(outBase, target))
                if (needsCopy(target, file.length(), file.lastModified())) {
                    if (copyFile(file, target)) {
                        target.setLastModified(file.lastModified())
                        count++
                    }
                } else {
                    count++
                }
            }
        }
        return count
    }

    private fun copyFile(source: File, target: File): Boolean {
        val temp = File(target.parentFile, "${target.name}.part")
        return try {
            source.inputStream().use { input ->
                FileOutputStream(temp).use { sink -> input.copyTo(sink, 64 * 1024) }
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

    private fun hasAllFilesAccess(): Boolean =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && Environment.isExternalStorageManager()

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
                // 先清理旧版本遗留的镜像缓存（现在直接读原文件，不再复制，释放内部存储）。
                runCatching { localRoot.deleteRecursively() }
                // 直接返回用户所选目录的真实路径（不复制）：插拔 U 盘后新增文件在下次
                // 扫描时自然收录，且绝不触碰未选择的目录。
                // A-03：暂不可读的目录（SD 卡未挂载 / 权限瞬时丢失）保留并标记
                // unreadable，绝不从清单里丢弃——前端据此不把白名单当过期删除，
                // 目录恢复后曲目自然回归。
                for (path in localDirs()) {
                    val described = describeLocalDir(path)
                    if (described != null) {
                        roots.add(described)
                        total += described.getInt("fileCount")
                    } else {
                        val entry = JSObject()
                        entry.put("treeUri", "local://${hash(path)}")
                        entry.put("displayName", File(path).name.ifBlank { path })
                        entry.put("rootPath", path)
                        entry.put("fileCount", 0)
                        entry.put("unreadable", true)
                        roots.add(entry)
                    }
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

    /**
     * 同步「已选目录清单」：从持久化列表移除该目录，避免下次 syncAll 把它重新加回白名单。
     * 存储权限是全局一次授予的，这里**不撤销任何全局权限**、不删除用户原文件。
     * `content://` 分支仅用于清理旧版本遗留的 SAF 逐目录授权与镜像缓存（历史数据兼容）。
     */
    @Command
    fun releaseTree(invoke: Invoke) {
        val args = invoke.parseArgs(ReleaseTreeArgs::class.java)
        val raw = args.treeUri
        if (raw.isNullOrEmpty()) {
            invoke.reject("missing treeUri")
            return
        }
        // 本机导入没有系统授权可撤销，只清理对应镜像目录并关闭后续自动同步。
        if (raw == LOCAL_TREE_URI) {
            // 兼容旧版整盘导入：清理整个 local 缓存并清空目录清单。
            worker.execute {
                localRoot.deleteRecursively()
                saveLocalDirs(emptyList())
                activity.runOnUiThread { invoke.resolve(JSObject()) }
            }
            return
        }
        if (raw.startsWith("local://")) {
            val path = localDirs().firstOrNull { "local://${hash(it)}" == raw }
            val outRoot = if (path != null) localDirCacheRoot(path) else File(localRoot, raw.removePrefix("local://"))
            worker.execute {
                outRoot.deleteRecursively()
                saveLocalDirs(localDirs().filter { it != path })
                activity.runOnUiThread { invoke.resolve(JSObject()) }
            }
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

    companion object {
        /** 系统目录选择器的 Activity 结果码；MainActivity.onActivityResult 据此转发。 */
        const val REQUEST_PICK_TREE = 2101

        /** 尚未返回的那一次系统目录选择：结果回调捕获了对应的 Invoke 与插件实例。 */
        private val pendingPick = AtomicReference<((Int, Intent?) -> Unit)?>(null)

        /**
         * 由 MainActivity.onActivityResult 转发系统选择结果。
         * 回调只执行一次；Activity 被重建导致结果丢失时，前端的 30 分钟超时会解除等待。
         */
        fun dispatchPickResult(resultCode: Int, data: Intent?) {
            pendingPick.getAndSet(null)?.invoke(resultCode, data)
        }

        /** 本机导入：用户勾选的本地目录清单（SharedPreferences 键，NUL 分隔）。 */
        const val KEY_LOCAL_DIRS = "local_dirs"

        /** 旧版整盘导入使用的伪 treeUri，releaseTree 据此识别并整体清理。 */
        const val LOCAL_TREE_URI = "local://all"

        // 索引范围 ≥ 播放范围：内置解码格式、进程内 FFmpeg 解码格式、
        // 以及 CUE / SACD ISO 分轨清单都必须先镜像进曲库，否则用户看不到这些曲目。
        // .iso 由 Rust 侧纯 Rust 解包成虚拟分轨，不依赖 sacd_extract / ffmpeg 子进程；
        // 代价是整盘镜像会占用内部存储，首次同步大碟耗时较长（界面已有进度提示）。
        val AUDIO_EXTENSIONS = setOf(
            // 内置解码（symphonia）；只收录音频扩展名，不含 mp4/mkv/webm 视频容器
            "mp3", "flac", "wav", "wave", "ogg", "oga", "opus", "aac", "m4a",
            "aif", "aiff", "caf",
            // 进程内 FFmpeg 解码（DSD / DTS / APE / WavPack / TTA / TAK …）
            "ape", "wv", "tta", "tak", "dsf", "dff", "dts", "wma", "thd", "mlp",
            // FFmpeg 的 AIFF/AU demuxer + PCM 解码可覆盖 AIFC / AU(SND)
            "aifc", "au", "snd",
            // 分轨清单
            "cue", "iso"
        )
    }
}
