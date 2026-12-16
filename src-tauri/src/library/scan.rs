//! 曲库扫描：遍历目录 + lofty 元数据解析

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::Accessor;

use super::encoding::fix_tag_text;
use super::filename;
use super::models::{album_id_of, codec_from_format, ScanProgress, ScanStage, Track};
use super::persist;
use super::verify;
use crate::player::net_guard;

use rayon::prelude::*;

// ============ 扫描调试追踪（仅 eprintln，不影响流程）============
// 正式构建默认关闭：这些日志会打印完整曲库路径 / 文件名，Release 版不应外泄，
// 也不该在每次扫描时往 stderr 写大量追踪。仅 debug 构建开启。
const SCAN_DEBUG: bool = cfg!(debug_assertions);
macro_rules! sdbg {
    ($($arg:tt)*) => {
        if SCAN_DEBUG {
            eprintln!("[scan-debug] {}", format_args!($($arg)*));
        }
    };
}

/// 实验室·元数据增强开关（默认关闭）。
///
/// 由 `lib.rs` 启动与 `lab_set_feature` 同步，避免在所有 `parse_track` 调用点
/// 透传 flag（扫描 / 监控 / resolve 等多处都会触发解析）。零成本原子读。
pub(crate) static ENHANCED_METADATA: AtomicBool = AtomicBool::new(false);

/// 扫描支持的扩展名（索引范围 ≥ 播放范围：dsd/dts/ape 等可入库展示，
/// 播放时若引擎无法解码会以明确错误事件反馈）。
///
/// 权威定义已迁移至 [`super::formats::INDEX_EXT`]——与播放侧
/// `builtin::BUILTIN_EXT` 同源维护，单元测试保证「播放 ⊆ 索引」不被改错；
/// 此处仅是扫描模块内的引用别名，原有调用点（含 `scan_linux` 参数与测试）零改动。
pub(crate) const SUPPORTED_EXT: &[&str] = super::formats::INDEX_EXT;

/// 历史上曾收录、现已从 `SUPPORTED_EXT` 移除的视频容器扩展名。
///
/// 存量曲库条目对应的磁盘文件仍在，白名单收敛后不再被扫描发现。这些条目
/// 不参与索引与播放，但必须计入 `discovered_count`，否则 `mass_delete_guard`
/// 会把「发现数骤降」误判为整库不可读，长期禁用删除检测。
pub(crate) const LEGACY_EXT: &[&str] = &["mp4", "mkv", "webm"];

/// 增量扫描结果
pub struct ScanResult {
    /// 新增 / 文件已变更（mtime 变化）的曲目
    pub upserts: Vec<Track>,
    /// 磁盘上已不存在、需从库中移除的曲目 id
    pub removed_ids: Vec<String>,
    /// 本次实际重新解析的文件数（未变文件直接跳过）
    pub changed_count: usize,
}

/// 判断文件扩展名是否在支持列表内。
///
/// Linux：按原始字节做 ASCII 大小写无关匹配——NTFS 上的非常规文件名
/// （非 UTF-8）经 `to_str()` 会返回 `None` 被漏判，字节匹配保证可入库。
/// 其它平台：保持原有 `to_str()` 语义（Windows 盘符路径，行为不变）。
#[cfg(target_os = "linux")]
pub(crate) fn ext_supported(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Some(ext) = path.extension() else {
        return false;
    };
    let bytes = ext.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    SUPPORTED_EXT.iter().any(|want| {
        bytes.len() == want.len()
            && bytes
                .iter()
                .zip(want.as_bytes())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn ext_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUPPORTED_EXT.contains(&ext.to_lowercase().as_str()))
}

/// 是否为网络协议路径（`smb://` / `webdav://` / `upnp://`）。
///
/// Windows UNC（`\\server\share`）不带 scheme，由调用方另行判断。
pub fn is_network_uri(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.starts_with("smb://") || lower.starts_with("webdav://") || lower.starts_with("upnp://")
}

/// 系统 / NAS 的回收站、缩略图与快照目录名（按小写比较）。
///
/// 这些目录里的音频是**已删除文件的副本**（群晖 `#recycle`、Windows
/// `$RECYCLE.BIN`、macOS `.Trashes`、Synology 缩略图 `@eaDir` 等）。
/// 若被扫入曲库，会与真实歌曲形成大量重复，且标签常与原件不同（去重键
/// 折不掉），因此一律不纳入扫描。
fn is_junk_dir_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "#recycle"
        || n == "#snapshot"
        || n == "@eadir"
        || n == "$recycle.bin"
        || n == "system volume information"
        || n == "lost+found"
        || n == ".trashes"
        || n.starts_with(".trash") // .Trash / .Trash-1000 / .Trashes
}

/// 路径任一段命中垃圾目录名即视为垃圾路径。
pub(crate) fn is_junk_path(path: &Path) -> bool {
    // 兼容各平台/URI：Path::components 在 Linux 下不会把反斜杠或 webdav:// URI
    // 内的分段拆开，导致 Windows/URI 形式的垃圾目录漏判；这里再按 '/' 与 '\'
    // 二次拆分，保证跨平台/跨协议一致。
    let raw = path.to_string_lossy();
    let decoded;
    let text: &str = if raw.contains('%') {
        // WebDAV / URI 路径里 '#' 等字符会被百分号编码（群晖回收站 `#recycle`
        // 存成 `%23recycle`）。不解码会漏判，导致回收站死曲目入库后长期
        // 显示 0:00（占位无法回填）。只在含 '%' 时解码，普通本地路径零开销。
        decoded = percent_decode_segments(&raw);
        &decoded
    } else {
        &raw
    };
    text.split(['/', '\\']).any(|seg| is_junk_dir_name(seg))
        || path.components().any(|c| match c {
            std::path::Component::Normal(s) => s.to_str().is_some_and(is_junk_dir_name),
            _ => false,
        })
}

/// 最小化百分号解码：只把 `%XX` 还原为对应字节，供垃圾目录名判定使用。
/// 非法转义按原样保留，不影响普通路径。
fn percent_decode_segments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 计算目录树指纹：递归收集每一层子目录的 mtime 并哈希。
///
/// 目录 mtime 只在**直接子项**增删 / 改名时变化，因此只 stat 曲库根目录会漏掉
/// `Root/Artist/Album/新歌.flac` 这类深层变更，导致新歌永不入库、删掉的歌一直显示。
/// 这里只读目录项、不打开任何音频文件，成本远低于完整扫描（后者还要 stat 与解析
/// 每个文件），可以安全地用在启动期的「未变更则跳过」判断上。
///
/// 任一目录读取失败（网络盘掉线 / 权限不足）时返回 `None`——调用方必须视为
/// 「已变更」走完整扫描，绝不能据此跳过。
pub fn tree_fingerprint(root: &Path) -> Option<i64> {
    fn walk(dir: &Path, hasher: &mut Sha256, depth: usize) -> bool {
        // 异常深的目录树不再递归，但不视为失败（避免符号链接环导致栈溢出）
        if depth > 64 {
            return true;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return false,
        };
        let mut subdirs: Vec<PathBuf> = Vec::new();
        for entry in entries {
            let Ok(entry) = entry else { return false };
            let Ok(file_type) = entry.file_type() else { return false };
            let path = entry.path();
            if file_type.is_dir() {
                // 符号链接目录不跟随，避免跳出曲库或形成环
                if !is_junk_path(&path) {
                    subdirs.push(path);
                }
            } else {
                // 文件：纳入 mtime + size，使「原地改内容但保留 mtime」也能被感知为变更，
                // 不再依赖目录 mtime 这一单一维度。单次 metadata() 同时取 mtime 与 size，
                // 不额外增加 stat 调用。任意文件变化（增删 / 改名 / 改大小）都会使指纹改变、
                // 触发完整扫描，属更保守但更可靠的「未变更则跳过」判定。
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(_) => return false,
                };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let size = meta.len();
                hasher.update(path.to_string_lossy().as_bytes());
                hasher.update(mtime.to_le_bytes());
                hasher.update(size.to_le_bytes());
            }
        }
        subdirs.sort();
        for sub in &subdirs {
            let mtime = std::fs::metadata(sub)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            hasher.update(sub.to_string_lossy().as_bytes());
            hasher.update(mtime.to_le_bytes());
            if !walk(sub, hasher, depth + 1) {
                return false;
            }
        }
        true
    }

    let root_mtime = std::fs::metadata(root)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(root.to_string_lossy().as_bytes());
    hasher.update(root_mtime.to_le_bytes());
    if !walk(root, &mut hasher, 0) {
        return None;
    }
    let digest = hasher.finalize();
    let bytes: [u8; 8] = digest[..8].try_into().unwrap_or([0; 8]);
    let fingerprint = i64::from_le_bytes(bytes);
    // 0 在调用方是「无有效指纹」的哨兵，避免极小概率下永远无法命中跳过
    Some(if fingerprint == 0 { -1 } else { fingerprint })
}

/// 大批量误删保护：本轮发现数远少于库内已有记录时，扫描结果不可信，跳过所有删除。
fn mass_delete_guard(existing_count: usize, discovered_count: usize) -> bool {
    existing_count > 0 && (discovered_count == 0 || discovered_count * 4 < existing_count)
}

/// 统计「扩展名已从白名单移除、但磁盘文件仍在」的存量条目数。
///
/// 白名单收敛（移除 mp4/mkv/webm）后这些文件不再进入 `all_audio`；若不计入
/// `discovered_count`，库内此类条目占比过高时会持续触发 `mass_delete_guard`，
/// 连带把其它真实删除也一并跳过。只统计本次未发现且文件确实存在的条目：
/// 已删除的文件不应撑高发现数、绕过保护。
fn legacy_present_count<'a>(paths: impl Iterator<Item = &'a str>) -> usize {
    paths
        .filter(|raw| {
            let p = Path::new(*raw);
            p.exists()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| LEGACY_EXT.contains(&e.to_ascii_lowercase().as_str()))
        })
        .count()
}

/// 判断「文件确实被删除」，而不是「目录暂时不可达」。
///
/// 网络盘掉线 / 挂载未就绪 / 子目录权限不足时 `Path::exists()` 同样返回 false，
/// 仅凭它删除会连带清空收藏、最近播放与歌单。只有父目录仍存在且可枚举时，
/// 才认定这是一次真实的文件删除。按父目录缓存，避免大量候选时重复 `read_dir`。
fn confirmed_missing(
    path: &Path,
    parent_cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    if path.exists() {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    if let Some(&ok) = parent_cache.get(parent) {
        return ok;
    }
    let ok = parent.is_dir() && std::fs::read_dir(parent).is_ok();
    parent_cache.insert(parent.to_path_buf(), ok);
    ok
}

/// 判断 CUE 来源文件是否已**真实删除**（而非临时不可达）。
///
/// 与 [`confirmed_missing`] 同判据：仅当父目录仍可枚举（磁盘在线、权限正常）时，
/// 才认定 CUE 文件确被删除；网络盘掉线 / 挂载未就绪导致 CUE 暂时不可见时，
/// 不据此清理其虚拟分轨，避免误删。共享 `parent_cache` 避免重复 `read_dir`。
fn cue_no_longer_present(
    cue: &str,
    parent_cache: &mut std::collections::HashMap<PathBuf, bool>,
) -> bool {
    let p = Path::new(cue);
    if p.exists() {
        return false;
    }
    let Some(parent) = p.parent() else {
        return false;
    };
    if let Some(&ok) = parent_cache.get(parent) {
        return ok;
    }
    let ok = parent.is_dir() && std::fs::read_dir(parent).is_ok();
    parent_cache.insert(parent.to_path_buf(), ok);
    ok
}

/// 过滤掉落在垃圾目录内的条目（各 `discover_*` 返回前统一调用）。
fn without_junk(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    files.retain(|p| !is_junk_path(p));
    files
}

/// 非 Linux 主扫描路径的单遍发现：一次目录遍历同时分桶出音频 / CUE / ISO。
///
/// 改动前主路径分别调用 `discover_audio_files` / `discover_cue_files` /
/// `discover_sacd_files`，同一棵目录树被枚举三次；网络映射盘上每次 `read_dir`
/// 都是同步往返，三遍开销被放大三倍。这里合并为一遍、按扩展名分桶。
///
/// 目录判定沿用 `path.is_dir()`（跟随符号链接），与改动前行为完全一致；
/// 每个分类返回前仍统一经 `without_junk` 过滤，保证结果与三次独立调用相同。
/// Linux 主路径保持原样（字节级匹配 + 错误收集，见 `scan_linux`），不受影响。
#[cfg(not(target_os = "linux"))]
fn discover_scan_buckets(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    let mut audio = Vec::new();
    let mut cue = Vec::new();
    let mut iso = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if SUPPORTED_EXT.contains(&ext.to_lowercase().as_str()) {
                    audio.push(path);
                } else if ext.eq_ignore_ascii_case("cue") {
                    cue.push(path);
                } else if ext.eq_ignore_ascii_case("iso") {
                    iso.push(path);
                }
            }
        }
    }
    (without_junk(audio), without_junk(cue), without_junk(iso))
}

/// 递归发现目录下所有音频文件
///
/// Linux：走平台适配版 [`super::scan_linux::discover_files_checked`]——
/// 扩展名按字节匹配（容忍 NTFS 非 UTF-8 文件名），目录错误另行收集
/// （见 `scan_directory` 的 `progress.error` 上报），保证文件完整发现。
/// 其它平台：原栈式遍历（Windows 盘符路径语义，行为不变）。
#[cfg(target_os = "linux")]
pub(crate) fn discover_audio_files(root: &Path) -> Vec<PathBuf> {
    without_junk(super::scan_linux::discover_files_checked(root, SUPPORTED_EXT).files)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn discover_audio_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut dirs_walked = 0usize;
    while let Some(dir) = stack.pop() {
        dirs_walked += 1;
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                sdbg!("discover_audio: read_dir FAILED {dir:?} -> {e}");
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if SUPPORTED_EXT.contains(&ext.to_lowercase().as_str()) {
                    files.push(path);
                }
            }
        }
    }
    let before = files.len();
    let out = without_junk(files);
    sdbg!(
        "discover_audio: root={:?} dirs_walked={} files_before_junk={} files_after_junk={}",
        root,
        dirs_walked,
        before,
        out.len()
    );
    out
}

/// 递归发现目录下所有 .cue 索引文件（扫描与拖拽导入通用，Release 同样启用）。
///
/// Linux：同样走平台适配版（字节级扩展名匹配 + 错误收集）。
#[cfg(target_os = "linux")]
pub(crate) fn discover_cue_files(root: &Path) -> Vec<PathBuf> {
    without_junk(super::scan_linux::discover_files_checked(root, &["cue"]).files)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn discover_cue_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("cue") {
                    files.push(path);
                }
            }
        }
    }
    without_junk(files)
}

/// 仅列举**单个目录内**的 `.cue` 文件（非递归），用于点播 / 增量补解析时的
/// 局部发现。与 `discover_cue_files`（递归整棵子树）不同，它只扫给定目录，
/// 开销极小，因此播放时按需解析不会为了找 CUE 而遍历整个曲库树、阻塞 UI。
///
/// 读取目录失败时静默返回空（best-effort），不影响解析主流程。
pub(crate) fn list_cue_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return files,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("cue") {
                    files.push(path);
                }
            }
        }
    }
    without_junk(files)
}

/// 递归发现目录下所有 .iso 文件（用于 SACD ISO 分轨；Release 也启用，不限 debug）。
/// 普通音频 parse_track 误入库；其中能成功解析为 SACD 的才进一步拆出虚拟分轨，
/// 非 SACD 镜像（系统盘 / 游戏 ISO）静默忽略。
///
/// Android 与桌面走同一套发现逻辑：Android 端直接读取用户所选目录的真实路径
///（已授予存储权限；不再镜像复制到内部存储），曲库层用纯 Rust 解析轨表，
/// 播放层用内置解包 + 进程内 ffmpeg 解码，不依赖 sacd_extract / ffmpeg 子进程。
#[cfg(target_os = "linux")]
fn discover_sacd_files(root: &Path) -> Vec<PathBuf> {
    without_junk(super::scan_linux::discover_files_checked(root, &["iso"]).files)
}

#[cfg(not(target_os = "linux"))]
fn discover_sacd_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if ext.eq_ignore_ascii_case("iso") {
                    files.push(path);
                }
            }
        }
    }
    without_junk(files)
}

/// 生成稳定 ID（基于文件路径的 SHA-256 前 16 位 hex）
fn track_id_from_path(path: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    let result = hasher.finalize();
    result.iter().take(8).map(|b| format!("{:02x}", b)).collect()
}

/// 从文件路径**廉价**推断专辑 / 艺人（不读音频标签）：取父目录名作为专辑、
/// 再上一层作为艺人。仅作占位期兜底显示，真实标签在滚动 / 播放按需解析后覆盖。
///
/// 常见布局 `…/艺人/专辑/01 - 曲目.flac` → album=专辑, artist=艺人；
/// `…/专辑/01.flac` → album=专辑, artist=未知艺术家；文件直接在根 → 未知。
pub(crate) fn infer_album_artist(path: &Path) -> (String, String) {
    let dirs: Vec<String> = path
        .parent()
        .map(|p| {
            p.components()
                .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let album = dirs
        .last()
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未知专辑".to_string());
    let artist = dirs
        .iter()
        .rev()
        .nth(1)
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未知艺术家".to_string());
    (album, artist)
}

/// 解析单个音频文件的元数据
pub(crate) fn parse_track(path: &Path) -> Option<Track> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified_at = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let file_size = metadata.len();
    let format = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    let id = track_id_from_path(path);

    // 用 lofty 读取标签
    let (
        title,
        artists,
        album,
        track_number,
        year,
        mut duration,
        bitrate,
        sample_rate,
        has_cover,
        replaygain_db,
        replaygain_peak,
        replaygain_album_db,
        replaygain_album_peak,
        genre,
        composer,
        disc_number,
        pending_parsed,
    ) = match lofty::read_from_path(path) {
        Ok(file) => {
            let tag = file.primary_tag().cloned();
            let props = file.properties();
            // lofty 对 ID3v1 与 ID3v2 `0x00` 帧按 Latin-1 逐字节映射，GBK 中文会变成
            // mojibake 且非空，从而绕过文件名回退。这里先还原编码再参与后续仲裁。
            let raw_title = tag
                .as_ref()
                .and_then(|t| t.title().map(|s| fix_tag_text(&s.to_string())));
            let raw_artist = tag
                .as_ref()
                .and_then(|t| t.artist().map(|s| fix_tag_text(&s.to_string())));

            let album_from_tag = tag
                .as_ref()
                .and_then(|t| t.album().map(|s| fix_tag_text(&s.to_string())))
                .filter(|a| !a.trim().is_empty() && a.trim() != "未知专辑");
            let title_from_tag = raw_title.clone().filter(|t| !t.trim().is_empty());
            let artist_from_tag = raw_artist
                .clone()
                .filter(|a| !a.trim().is_empty() && a.trim() != "未知艺术家");

            // 持久化识别结果（附属文件）：只在标签缺失 / 未知占位时读取，
            // 已有真实标签绝不覆盖；扫描时只多一次 stat，成本可忽略。
            let sidecar = if title_from_tag.is_none()
                || artist_from_tag.is_none()
                || album_from_tag.is_none()
            {
                persist::read_sidecar(path)
            } else {
                None
            };
            let side_title = sidecar
                .as_ref()
                .map(|s| s.title.clone())
                .filter(|t| !t.is_empty());
            let side_artists = sidecar
                .as_ref()
                .map(|s| s.artists.clone())
                .filter(|a| !a.is_empty());
            let side_album = sidecar
                .as_ref()
                .map(|s| s.album.clone())
                .filter(|a| !a.is_empty());

            let fallback_title = || {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "未知标题".to_string())
            };

            let (title, artists, pending_parsed) = if let Some(side_artists) = side_artists {
                // 附属文件中的艺术家是识别终值：直接采用，避免再次按 "/" 拆分
                // 把 "AC/DC" 这类艺名误拆；标题同样优先使用已保存的终值。
                let title = match title_from_tag.clone() {
                    Some(t) if ENHANCED_METADATA.load(Ordering::SeqCst) => {
                        clean_title_enhanced(&t).0
                    }
                    Some(t) => t,
                    None => side_title.clone().unwrap_or_else(fallback_title),
                };
                (title, side_artists, None)
            } else if ENHANCED_METADATA.load(Ordering::SeqCst) {
                // 实验室·元数据增强：更完善的艺术家拆分 + 标题 feat. 规整
                let title_in = title_from_tag
                    .clone()
                    .or_else(|| side_title.clone())
                    .unwrap_or_else(fallback_title);
                let artist_in = artist_from_tag.as_deref().unwrap_or("");
                let artist_unknown = artist_from_tag.is_none();

                // 艺术家未知且标题混排（"艺术家 - 歌曲" / "歌曲 - 艺术家" 等）：
                // 先按文件名/标题本地拆出候选方向，再衔接 feat. 提取与艺术家拆分
                let mut pending_parsed: Option<filename::Parsed> = None;
                let (base_title, base_artist) = if artist_unknown {
                    let (dir_album, dir_artist) = infer_album_artist(path);
                    let ctx = filename::NameCtx {
                        tag_artist: artist_in,
                        parent_artist: (dir_artist != "未知艺术家").then_some(dir_artist.as_str()),
                        parent_album: (dir_album != "未知专辑").then_some(dir_album.as_str()),
                    };
                    match filename::parse_stem(&title_in, &ctx) {
                        Some(parsed) => {
                            let (t, a) = match &parsed.local {
                                Some(c) => (c.title.clone(), c.artist.clone()),
                                // 方向不明且分隔符低置信：保持原样，交在线裁决
                                None => (title_in.clone(), String::new()),
                            };
                            pending_parsed = Some(parsed);
                            (t, a)
                        }
                        None => (title_in.clone(), artist_in.to_string()),
                    }
                } else {
                    (title_in.clone(), artist_in.to_string())
                };

                let (clean_title, mut enh_artists) = enhanced_metadata(&base_title, &base_artist);
                if enh_artists.is_empty() {
                    enh_artists.push("未知艺术家".to_string());
                }
                (clean_title, enh_artists, pending_parsed)
            } else {
                let title = title_from_tag
                    .or(side_title)
                    .unwrap_or_else(fallback_title);
                let artists = artist_from_tag
                    .as_deref()
                    .map(split_artists)
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(|| vec!["未知艺术家".to_string()]);
                (title, artists, None)
            };
            let album = album_from_tag
                .or(side_album)
                .unwrap_or_else(|| "未知专辑".to_string());
            let track_number = tag.as_ref().and_then(|t| t.track());
            let year = tag.as_ref().and_then(|t| t.year());
            let duration = props.duration().as_secs_f64();
            let bitrate = props.audio_bitrate();
            let sample_rate = props.sample_rate();
            let has_cover = tag.as_ref().map(|t| !t.pictures().is_empty()).unwrap_or(false);
            // ReplayGain 内嵌标签：优先取 TRACK 级增益与峰值（形如 "+3.21 dB" / "0.987654"）
            let (replaygain_db, replaygain_peak) = match tag.as_ref() {
                Some(t) => {
                    let gain = t
                        .get_strings(&lofty::tag::ItemKey::ReplayGainTrackGain)
                        .find_map(parse_replaygain_gain_db);
                    let peak = t
                        .get_strings(&lofty::tag::ItemKey::ReplayGainTrackPeak)
                        .find_map(parse_replaygain_peak);
                    (gain, peak)
                }
                None => (None, None),
            };
            // 专辑级 ReplayGain：整专辑播放模式用同一参考增益，避免曲目间忽大忽小
            let (replaygain_album_db, replaygain_album_peak) = match tag.as_ref() {
                Some(t) => {
                    let gain = t
                        .get_strings(&lofty::tag::ItemKey::ReplayGainAlbumGain)
                        .find_map(parse_replaygain_gain_db);
                    let peak = t
                        .get_strings(&lofty::tag::ItemKey::ReplayGainAlbumPeak)
                        .find_map(parse_replaygain_peak);
                    (gain, peak)
                }
                None => (None, None),
            };
            // 流派 / 作曲 / 碟号：用于曲库结构化筛选与智能歌单规则
            let genre = tag
                .as_ref()
                .and_then(|t| {
                    t.get_string(&lofty::tag::ItemKey::Genre)
                        .map(|s| fix_tag_text(&s.to_string()))
                })
                .filter(|s| !s.is_empty());
            let composer = tag
                .as_ref()
                .and_then(|t| {
                    t.get_string(&lofty::tag::ItemKey::Composer)
                        .map(|s| fix_tag_text(&s.to_string()))
                })
                .filter(|s| !s.is_empty());
            let disc_number = tag
                .as_ref()
                .and_then(|t| {
                    t.get_string(&lofty::tag::ItemKey::DiscNumber)
                        .and_then(|s| s.split('/').next())
                        .and_then(|s| s.trim().parse::<u32>().ok())
                })
                .filter(|v| *v > 0);
            (
                title,
                artists,
                album,
                track_number,
                year,
                duration,
                bitrate,
                sample_rate,
                has_cover,
                replaygain_db,
                replaygain_peak,
                replaygain_album_db,
                replaygain_album_peak,
                genre,
                composer,
                disc_number,
                pending_parsed,
            )
        }
        Err(_) => {
            // 无法读取标签（格式不支持 / 文件损坏）：优先还原持久化的识别结果
            let side = persist::read_sidecar(path);
            let title = side
                .as_ref()
                .map(|s| s.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "未知标题".to_string())
                });
            let artists = side
                .as_ref()
                .map(|s| s.artists.clone())
                .filter(|a| !a.is_empty())
                .unwrap_or_else(|| vec!["未知艺术家".to_string()]);
            let album = side
                .as_ref()
                .map(|s| s.album.clone())
                .filter(|a| !a.is_empty())
                .unwrap_or_else(|| "未知专辑".to_string());
            (
                title, artists, album, None, None, 0.0, None, None, false, None, None, None, None,
                None, None, None, None,
            )
        }
    };

    // 时长兜底：lofty 无法解析的格式（dsf/dff/dts/tta 等）用 ffprobe 探测，
    // 否则 duration=0 会导致播放进度不推进、自动连播失效
    if duration <= 0.0 {
        if let Some(probed) = crate::player::engine::probe_duration(path) {
            duration = probed;
        }
    }

    // 编码 / 子类型探测：DTS 家族必须靠 ffprobe 区分 Core / HD HRA / HD MA；
    // 其余 lofty 未给出码率 / 采样率的格式（tta/tak/dts 等）也在此用 ffprobe 补充，
    // 以便前端按采样率 / 编码准确分级。工具缺失或解析失败则保持 lofty 结果（可能为空）。
    let (mut bitrate, mut sample_rate) = (bitrate, sample_rate);
    let mut codec: Option<String> = None;
    let mut codec_profile: Option<String> = None;
    let need_probe = matches!(format.as_str(), "dts" | "dtshd")
        || bitrate.is_none()
        || sample_rate.is_none();
    if need_probe {
        if let Some(info) = crate::player::engine::probe_audio_codec(path) {
            if bitrate.is_none() {
                bitrate = info.bitrate;
            }
            if sample_rate.is_none() {
                sample_rate = info.sample_rate;
            }
            codec = Some(info.codec_name);
            codec_profile = info.profile;
        }
    }
    // 常规 FLAC/MP3 的码率与采样率由 lofty 直接给出，过去不会触发探测 →
    // codec 全库为 NULL。用扩展名兜底，保证前端格式列 / 筛选始终有值。
    if codec.is_none() {
        codec = Some(codec_from_format(&format));
    }

    // 实验室·元数据增强：本地拆分出候选的曲目进入在线校验队列
    // （由扫描/导入完成后 drain，后台批量裁决后回写——见 verify 模块）
    if let Some(parsed) = pending_parsed {
        if !parsed.candidates.is_empty() {
            verify::enqueue(verify::PendingVerify {
                track_id: id.clone(),
                local_title: title.clone(),
                candidates: parsed.candidates,
                duration_ms: (duration * 1000.0) as u64,
            });
        }
    }

    // 专辑稳定 ID 与 Album 聚合同规则（主艺术家 = artists[0]）
    let first_artist = artists.first().map(String::as_str).unwrap_or("");
    let album_id = Some(album_id_of(&album, first_artist));

    // 过滤过短曲目（通知音 / 提示音等，时长 < 10s）：不进入播放列表，避免干扰连播。
    // 仅当时长已被探明（>0）时过滤；未知时长的格式（duration=0）保持原样，
    // 待 ffprobe 兜底探测后再判定，避免误删正常短曲。
    if duration > 0.0 && duration < 10.0 {
        eprintln!("[scan] 跳过过短音频(<10s): {}", path.display());
        return None;
    }

    Some(Track {
        id,
        title,
        artists,
        album,
        album_id,
        duration,
        track_number,
        year,
        file_path: path.to_string_lossy().to_string(),
        file_size,
        format,
        bitrate,
        sample_rate,
        codec,
        codec_profile,
        rating: None,
        genre,
        composer,
        disc_number,
        has_cover,
        replaygain_db,
        replaygain_peak,
        replaygain_album_db,
        replaygain_album_peak,
        added_at: chrono::Utc::now().timestamp(),
        modified_at,
        is_cue: false,
        cue_offset: None,
        cue_source: None,
        is_sacd: false,
        sacd_track_index: 0,
        sacd_area: None,
        sacd_dsd_rate: None,
        metadata_pending: false,
        iso_placeholder: false,
    })
}

/// 曲目文本元数据是否仍为未知占位（未知标题 / 未知艺术家 / 未知专辑）。
///
/// 供「媒体播放 / 媒体信息提取 / 预播放加载」等读取文件头的流程判断是否需要
/// 重新解析；占位轨与 CUE / SACD 虚拟轨由各自的解析链路处理，不在此重复读。
pub(crate) fn needs_metadata_refresh(track: &Track) -> bool {
    if track.metadata_pending || track.is_cue || track.is_sacd || track.iso_placeholder {
        return false;
    }
    let artist_unknown = track.artists.is_empty()
        || track
            .artists
            .iter()
            .all(|a| a.trim().is_empty() || a.trim() == "未知艺术家");
    track.title.trim().is_empty()
        || track.title.trim() == "未知标题"
        || artist_unknown
        || track.album.trim().is_empty()
        || track.album.trim() == "未知专辑"
}

/// 重新读取文件头的去重窗口：播放 / 预加载 / 滚动可见项都可能触发，
/// 解析后仍未知时避免在窗口内反复做无谓 IO。
const REFRESH_TTL: Duration = Duration::from_secs(300);

fn refresh_marks() -> &'static Mutex<Vec<(String, Instant)>> {
    static MARKS: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
    &MARKS
}

/// 重新读取文件头补全文本元数据（与扫描同一套逻辑：标签 → 附属文件 → 文件名拆分）。
///
/// 返回 `Some` 表示解析结果与库内值确有差异，调用方负责写库 / 更新播放器缓存；
/// 无需刷新、命中窗口或结果未变一律返回 `None`。
pub(crate) fn refresh_metadata_from_header(track: &Track) -> Option<Track> {
    if !needs_metadata_refresh(track) {
        return None;
    }
    let key = track.file_path.to_lowercase();
    {
        let mut marks = refresh_marks()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        marks.retain(|(_, at)| now.duration_since(*at) < REFRESH_TTL);
        if marks.iter().any(|(p, _)| p == &key) {
            return None;
        }
        marks.push((key, now));
    }

    let mut full = parse_track(Path::new(&track.file_path))?;
    full.id = track.id.clone();
    // 加入时间以库内记录为准，避免重读文件头把旧曲目顶到「最近添加」
    full.added_at = track.added_at;
    if full.title == track.title && full.artists == track.artists && full.album == track.album {
        return None;
    }
    Some(full)
}

/// 强制重读文件头（标签编辑器「恢复为文件标签」用）。
/// 与 refresh_metadata_from_header 同一套解析，但不受 needs_metadata_refresh / TTL 限制：
/// 用户显式要求恢复时必须以文件当前标签为准。id / added_at 保持库内值。
pub(crate) fn reparse_tags_from_file(track: &Track) -> Option<Track> {
    let mut full = parse_track(Path::new(&track.file_path))?;
    full.id = track.id.clone();
    full.added_at = track.added_at;
    Some(full)
}

/// 解析 ReplayGain TRACK_GAIN 标签（形如 "+3.21 dB" / "-2.5 dB" / "0.00 dB"）
fn parse_replaygain_gain_db(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let numeric = trimmed
        .trim_end_matches("dB")
        .trim_end_matches("db")
        .trim_end_matches("DB")
        .trim();
    numeric.parse::<f32>().ok().map(|v| v.clamp(-24.0, 24.0))
}

/// 解析 ReplayGain 峰值标签：线性值原样返回；`dBFS` 后缀按 20log10 换算为线性。
///
/// 旧实现只去掉 `dBFS` 后缀，导致 `-1.5 dBFS` 被 clamp 成 0，峰值保护完全失效；
/// 车机上表现为归一化后的强曲削波、弱曲又被 1/peak 误压。这里统一收敛到 0..=1。
fn parse_replaygain_peak(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(numeric) = lower.strip_suffix("dbfs") {
        let db = numeric.trim().parse::<f32>().ok()?;
        if !db.is_finite() {
            return None;
        }
        return Some(10.0_f32.powf(db / 20.0).clamp(0.0001, 1.0));
    }
    let value = trimmed.parse::<f32>().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(value.clamp(0.0, 1.0))
}

fn split_artists(raw: &str) -> Vec<String> {
    raw.split(['/', ';', ','])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

// ===== 实验室·元数据增强（enhanced-metadata）=====
//
// 目标：更完善地解析艺术家 / 专辑名称。在基础分隔符（/ ; ,）之外，额外处理：
//  - 合作标记 `feat.` / `ft.` / `featuring`，从标题或艺术家串中拆出合作者；
//  - 分隔符 ` & ` 与 ` x `（必须带空格，避免误伤 AC/DC、3x 这类艺名 / 版本号）；
//  - 合辑标识「群星 / VA / Various Artists」等归一为统一的 `Various Artists`。

/// 实验室·元数据增强：规整标题里的合作艺人（feat.）并入艺术家列表，
/// 同时按增强规则拆分艺术家。返回 `(标题, 艺术家列表)`。
fn enhanced_metadata(title_in: &str, artist_in: &str) -> (String, Vec<String>) {
    let (clean_title, title_coops) = clean_title_enhanced(title_in);
    let mut artists = parse_artists_enhanced(artist_in);
    for c in title_coops {
        if !artists.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
            artists.push(c);
        }
    }
    (clean_title, artists)
}

/// 标题增强：剥离 `feat.` / `ft.` 合作段，返回干净标题与抽出的合作艺人。
fn clean_title_enhanced(title: &str) -> (String, Vec<String>) {
    let (remain, coops) = extract_featuring(title);
    (remain.trim().to_string(), coops)
}

/// 艺术家增强：归一合辑标识并按分隔符拆分成多位艺术家（含 feat. 合作者）。
pub(crate) fn parse_artists_enhanced(raw: &str) -> Vec<String> {
    let normalized = normalize_various_artists(raw);
    let (remain, coops) = extract_featuring(&normalized);
    let mut out = split_on_delimiters(&remain);
    for c in coops {
        if !out.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
            out.push(c);
        }
    }
    if out.is_empty() {
        out.push("未知艺术家".to_string());
    }
    out
}

/// 把 `feat.` / `ft.` / `featuring` 合作标记从句中分离。
///
/// 返回去掉合作段后的剩余文本，以及抽出的合作艺人（已按分隔符拆分）。
/// 例：`"Song (feat. X & Y)"` → `("Song", ["X", "Y"])`；`"Song ft. Z"` → `("Song", ["Z"])`。
fn extract_featuring(text: &str) -> (String, Vec<String>) {
    let lower = text.to_lowercase();
    let markers: &[&str] = &["featuring ", "feat. ", "feat ", "ft. ", "ft "];
    let mut best: Option<(usize, usize)> = None;
    for m in markers {
        if let Some(pos) = lower.find(m) {
            let better = match best {
                None => true,
                Some((p, _)) => pos < p,
            };
            if better {
                best = Some((pos, m.len()));
            }
        }
    }
    let Some((pos, mlen)) = best else {
        return (text.to_string(), Vec::new());
    };
    let before = &text[..pos];
    let after = text[pos + mlen..].trim_end();
    // 去掉合作段可能的闭合括号，再按分隔符拆出每位合作者
    let after = after.strip_suffix(')').unwrap_or(after);
    let coops = split_on_delimiters(after);
    let remain = before
        .trim_end_matches(|c: char| c == ' ' || c == '(' || c == '[')
        .trim()
        .to_string();
    (remain, coops)
}

/// 按艺术家分隔符拆分：`/ ; ,` 为基础，并额外处理 ` & ` 与 ` x `（带空格）。
fn split_on_delimiters(raw: &str) -> Vec<String> {
    let mut expanded: Vec<String> = Vec::new();
    for piece in raw.split(['/', ';', ',']).map(|s| s.trim().to_string()) {
        for sub in piece.split(" & ").map(|s| s.trim().to_string()) {
            for sub2 in sub.split(" x ").map(|s| s.trim().to_string()) {
                if !sub2.is_empty() {
                    expanded.push(sub2);
                }
            }
        }
    }
    expanded
}

/// 归一合辑标识为统一的 `Various Artists`。
fn normalize_various_artists(raw: &str) -> String {
    let t = raw.trim();
    let low = t.to_lowercase();
    let is_va = matches!(
        low.as_str(),
        "various artists" | "various artist" | "va" | "v.a." | "v.a" | "群星" | "群星专辑" | "群星合辑" | "compilation" | "compilations" | "compliation" | "comp" | "various"
    );
    if is_va {
        return "Various Artists".to_string();
    }
    t.to_string()
}

/// 读取文件 mtime（秒）；无法读取时返回 0（退化为总是重新解析）
fn file_mtime(path: &Path) -> i64 {
    std::fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

///
/// 执行增量扫描并推送进度事件。
///
/// `existing` 为库内 (id, file_path, modified_at, metadata_pending) 基线：
///  - mtime 未变的音频文件跳过元数据解析（大曲库二次扫描几乎零成本）；
///  - 新增 / 变更音频文件重新解析进 upserts；
///  - CUE 分轨每轮重新解析（id 稳定，upsert 会保留 added_at）；
///  - 基线中磁盘已消失的曲目（按 id 判定）进 removed_ids。
///
/// `force = true` 时音频逐文件 mtime 跳过全部失效（全量重解析，用于
/// lab 开关切换后按新模式刷新旧曲目）；删除检测与 SACD ISO 跳过仍按基线，
/// 不会因 force 误删条目或重复拆轨。
pub fn scan_directory(
    roots: &[PathBuf],
    existing: &[(String, String, Option<String>, i64, bool)],
    app: &AppHandle,
    force: bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> ScanResult {
    sdbg!("scan_directory ENTRY: roots_count={} force={} roots={:?}", roots.len(), force, roots);
    let mut progress = ScanProgress {
        stage: ScanStage::Discovering,
        processed: 0,
        total: 0,
        current_path: None,
        error: None,
    };
    emit(app, &progress);

    // 网络根先做一次带硬超时的可达性探测：不可达整根跳过，避免逐首超时拖死启动扫描。
    let (reachable_roots, skipped_roots) = net_guard::filter_reachable_roots(roots);
    let roots = reachable_roots.as_slice();

    // 基线索引：path → (id, mtime, pending)；用于音频文件增量跳过。
    // pending（占位未解析）即使 mtime 未变也要重新解析，修复历史 0:00 占位。
    let existing_by_path: std::collections::HashMap<String, (String, i64, bool)> = existing
        .iter()
        .map(|(id, path, _cue_source, mtime, pending)| {
            (path.clone(), (id.clone(), *mtime, *pending))
        })
        .collect();

    // 发现阶段：非 Linux 单遍遍历同时分桶音频 / CUE / ISO（网络盘目录枚举从 3 遍降为 1 遍）；
    // Linux 保持原样（字节级匹配 + 错误收集），CUE / ISO 在各自块内单独发现。
    let mut all_audio = Vec::new();
    #[cfg(not(target_os = "linux"))]
    let mut cue_files: Vec<PathBuf> = Vec::new();
    #[cfg(not(target_os = "linux"))]
    let mut iso_files: Vec<PathBuf> = Vec::new();
    // Linux：收集无法读取的目录（NTFS 权限等），扫描结束时经 progress.error 上报，
    // 避免「部分目录被静默跳过」导致曲目缺失且无提示（Windows 无此概念，保持原行为）
    #[cfg(target_os = "linux")]
    let mut dir_errors: Vec<(String, String)> = Vec::new();
    for root in roots {
        #[cfg(target_os = "linux")]
        {
            let discovery = super::scan_linux::discover_files_checked(root, SUPPORTED_EXT);
            sdbg!("audio root={:?} discovered={} running_total={}", root, discovery.files.len(), all_audio.len() + discovery.files.len());
            all_audio.extend(discovery.files);
            dir_errors.extend(discovery.errors);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let (audio, cue, iso) = discover_scan_buckets(root);
            sdbg!("scan root={:?} audio={} cue={} iso={}", root, audio.len(), cue.len(), iso.len());
            all_audio.extend(audio);
            cue_files.extend(cue);
            iso_files.extend(iso);
        }
    }

    // 虚拟分轨（CUE + SACD）：解析为多条 Track，整盘镜像 / ISO 进 referenced 排除，
    // 避免与分轨重复入库。
    let mut virtual_tracks: Vec<Track> = Vec::new();
    let mut referenced: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    // 「整碟镜像」判定键（目录 + 去扩展名的文件名）：同一张碟的其它副本
    // （如 .ape 与 .flac 同基名）同样不应作为普通曲目入库。
    let mut referenced_discs: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();

    // CUE 分轨（已验证稳定，Release 同样启用，与 SACD 行为一致）
    // 非 Linux 复用单遍遍历收集的 cue_files；Linux 仍需各自字节级发现。
    {
        #[cfg(target_os = "linux")]
        let mut cue_files: Vec<PathBuf> = Vec::new();
        #[cfg(target_os = "linux")]
        for root in roots {
            cue_files.extend(discover_cue_files(root));
        }
        sdbg!("cue files total={}", cue_files.len());
        for cue in &cue_files {
            let tracks = super::cue::parse_cue(cue);
            for t in &tracks {
                referenced.insert(norm_path_for_match(std::path::Path::new(&t.file_path)));
                if let Some(key) = super::models::disc_key(&t.file_path) {
                    referenced_discs.insert(key);
                }
            }
            // CUE 解析不出分轨时（编码 / 路径不匹配等），退化为按 CUE 文件自身的
            // 基名排除同目录同名的整碟副本，保证镜像不与分轨重复入库。
            if tracks.is_empty() {
                if let Some(key) = super::models::disc_key(&cue.to_string_lossy()) {
                    referenced_discs.insert(key);
                }
            }
            virtual_tracks.extend(tracks);
        }
    }

    // SACD ISO：**按需解析**——打开整张 ISO + 逐条探测时长很慢（大 ISO 可能数十秒），
    // 放进扫描会拖慢加载。这里只生成 ISO 占位（列表可见、点击播放时 resolve_one
    // 再拆虚拟分轨），并排除 ISO 本体避免被当作普通音频误入库。
    {
        #[cfg(target_os = "linux")]
        let mut iso_files: Vec<PathBuf> = Vec::new();
        #[cfg(target_os = "linux")]
        for root in roots {
            iso_files.extend(discover_sacd_files(root));
        }
        sdbg!("iso files total={}", iso_files.len());
        for iso in &iso_files {
            referenced.insert(norm_path_for_match(iso));
            let iso_str = iso.to_string_lossy().to_string();
            let unchanged = existing_by_path
                .get(&iso_str)
                .is_some_and(|(_, m, _)| *m == file_mtime(iso) && *m != 0);
            if !unchanged {
                if let Some(track) = placeholder_track(iso, true) {
                    virtual_tracks.push(track);
                }
            }
        }
    }

    // 排除被 CUE / SACD 引用的镜像文件（规范化后比较，避免路径表示差异漏配，
    // 否则整碟大文件会与分轨重复出现在播放列表）；同目录同基名的其它镜像副本
    // （.ape / .flac 等）同样排除。
    let audio_pre = all_audio.len();
    if !referenced.is_empty() || !referenced_discs.is_empty() {
        all_audio.retain(|p| {
            if referenced.contains(&norm_path_for_match(p)) {
                return false;
            }
            match super::models::disc_key(&p.to_string_lossy()) {
                Some(key) => !referenced_discs.contains(&key),
                None => true,
            }
        });
    }
    sdbg!("referenced exclusion: all_audio {} -> {} (virtual CUE/SACD kept={})", audio_pre, all_audio.len(), virtual_tracks.len());

    progress.total = (all_audio.len() + virtual_tracks.len()) as u32;
    progress.stage = ScanStage::Parsing;
    emit(app, &progress);

    // 解析阶段（仅新增 / 变更音频文件重新解析）
    let mut upserts = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(all_audio.len() + virtual_tracks.len());

    // 先收集需要（重新）解析的路径：已解析（非占位）且 mtime 未变的文件跳过
    // （占位 pending 即使 mtime 不变也要重解，修复 0:00 占位；force 全量重解让新规则对旧曲目生效）。
    let mut to_parse: Vec<PathBuf> = Vec::with_capacity(all_audio.len());
    let mut unchanged_count = 0usize;
    for path in &all_audio {
        let path_str = path.to_string_lossy().to_string();
        seen_ids.insert(track_id_from_path(path));
        progress.current_path = Some(path_str.clone());
        let mtime = file_mtime(path);
        let unchanged = !force
            && existing_by_path
                .get(&path_str)
                .is_some_and(|(_, old_mtime, pending)| {
                    !pending && *old_mtime == mtime && mtime != 0
                });
        if unchanged {
            unchanged_count += 1;
        } else {
            to_parse.push(path.clone());
        }
    }

    // 格式分布日志（真机验证口径）：logcat 一眼对比文件管理器计数，
    // 区分「扫描没发现 PCM」与「入库了但界面没显示」两类问题。
    {
        let mut dist: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for path in &all_audio {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_else(|| "?".to_string());
            *dist.entry(ext).or_default() += 1;
        }
        let summary = dist
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!(
            "[scan] 格式分布: {}（发现 {}，待解析/变更 {}，未变 {}）",
            summary,
            all_audio.len(),
            to_parse.len(),
            unchanged_count
        );
    }

    // 并行解析：受控线程池（上限 8）提升大库 / DSD 库解析吞吐；parse_track 除向
    // Mutex 保护的校验队列入队外均为无副作用的纯解析，可安全并行。失败则回退串行。
    let n_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(n_threads)
        .build()
        .ok();

    // 分块并行：每块完成即推送一次进度，避免大库解析期间进度条长时间无反馈
    const PARSE_CHUNK: usize = 256;
    let mut parsed_count = 0usize;
    let mut cancelled = false;
    for chunk in to_parse.chunks(PARSE_CHUNK) {
        // 取消检查：用户点击「取消扫描」后，立即终止后续分块解析，
        // 已解析的曲目仍回写，避免界面长时间停留在「扫描中」无响应。
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            cancelled = true;
            break;
        }
        let parsed: Vec<Track> = match &pool {
            Some(pool) => pool.install(|| {
                chunk
                    .par_iter()
                    .filter_map(|p| parse_track(p))
                    .collect()
            }),
            None => chunk.iter().filter_map(|p| parse_track(p)).collect(),
        };
        upserts.extend(parsed);
        parsed_count += chunk.len();
        // 进度语义与原串行实现一致：已跳过（mtime 未变）+ 已解析
        progress.processed = (unchanged_count + parsed_count) as u32;
        emit(app, &progress);
    }

    if cancelled {
        // 扫描被用户取消：已解析的曲目仍回写，但标记失败态让用户知晓，
        // 并跳过后续虚拟分轨重新解析与删除检测（避免基于不完整集合误删）。
        // 已发现的虚拟分轨（CUE / SACD）一并纳入，避免列表缺失这些条目。
        upserts.extend(virtual_tracks.clone());
        for t in &virtual_tracks {
            seen_ids.insert(t.id.clone());
        }
        progress.error = Some("扫描已取消".to_string());
        progress.stage = ScanStage::Failed;
        progress.current_path = None;
        emit(app, &progress);
        let changed_count = upserts.len();
        return ScanResult {
            upserts,
            removed_ids: Vec::new(),
            changed_count,
        };
    }

    progress.current_path = None;
    progress.processed = (all_audio.len() + virtual_tracks.len()) as u32;
    emit(app, &progress);

    // 虚拟分轨（CUE / SACD）：每轮重新解析（id 稳定，upsert 会保留 added_at）
    for t in &virtual_tracks {
        seen_ids.insert(t.id.clone());
    }
    let virtual_tracks_count = virtual_tracks.len();
    let virtual_tracks_len = virtual_tracks_count;
    upserts.extend(virtual_tracks);

    // 删除检测：基线中存在、本轮未发现的曲目（按 id 判定，
    // 覆盖「同一镜像路径对应多条分轨」与「镜像从整轨转为分轨」的情况）。
    //
    // 保守策略：仅当文件在磁盘上**确已不存在**时才删除——
    //  - 拖拽导入到曲库目录之外的文件（library_import_files）不属于任何扫描根，
    //    下一轮全盘扫描扫不到，但文件仍在，绝不能连收藏/歌单一起级联清除；
    //  - 目录读取失败（权限 / 网络挂载掉线 / Linux NTFS 未挂载）时该目录下的文件
    //    只是"没被发现"，同样必须保留。
    //
    // 防御性保护：如果本轮发现的文件数远少于库内已有记录（例如磁盘/网络盘
    // 暂时不可读、权限不足），说明扫描结果不可信——此时**跳过所有删除**，
    // 避免把整库误删成残缺（历史上曾因此把 2903 首删成 26 首）。
    // 仅在发现数 >= 库内 1/4 时才允许按 removed_ids 删除。
    // 存量视频容器条目（LEGACY_EXT）文件仍在，只是不再被扫描发现；计入发现数，
    // 避免白名单收敛后守卫把「发现数骤降」误判为整库不可读。
    let legacy_present = legacy_present_count(
        existing
            .iter()
            .filter(|(id, ..)| !seen_ids.contains(id.as_str()))
            .map(|(_, path, ..)| path.as_str()),
    );
    let discovered_count = all_audio.len() + virtual_tracks_len + legacy_present;
    let existing_count = existing.len();
    let skip_removals = mass_delete_guard(existing_count, discovered_count);
    let removed_ids: Vec<String> = if skip_removals {
        sdbg!(
            "MASS-DELETE GUARD: discovered={} existing={} -> skip removals",
            discovered_count,
            existing_count
        );
        Vec::new()
    } else {
        let mut parent_cache: std::collections::HashMap<PathBuf, bool> =
            std::collections::HashMap::new();
        let mut ids: Vec<String> = Vec::new();
        for (id, path, cue_source, _, _) in existing.iter() {
            if seen_ids.contains(id) {
                continue;
            }
            // 离线网络根本轮被整体跳过：其中曲目只是暂时不可达，绝不能当删除清理。
            if net_guard::is_under_skipped_roots(path, &skipped_roots) {
                continue;
            }
            let p = Path::new(path);
            // 删除 .cue 但保留被引用音频时：音频仍在故 confirmed_missing 判否，
            // 需凭 cue_source 是否存在来清理其虚拟分轨，避免残留幽灵条目。
            let cue_gone = match cue_source {
                Some(cue) => cue_no_longer_present(cue, &mut parent_cache),
                None => false,
            };
            // 垃圾目录按路径特征清理，与磁盘可达性无关；普通文件则必须确认
            // 父目录仍可枚举，才认定为真实删除而非网络盘/权限造成的假消失。
            if is_junk_path(p) || confirmed_missing(p, &mut parent_cache) || cue_gone {
                ids.push(id.clone());
            }
        }
        ids.sort();
        ids
    };

    let changed_count = upserts.len();
    progress.stage = ScanStage::Writing;
    emit(app, &progress);

    // Linux：把目录读取失败（NTFS 挂载权限/未挂载等）聚合进完成事件，
    // 前端扫描进度条据此向用户明示「哪些目录没扫到、为什么」。
    #[cfg(target_os = "linux")]
    {
        progress.error = super::scan_linux::scan_error_summary(&dir_errors);
    }
    if !skipped_roots.is_empty() {
        progress.error = Some(net_guard::skipped_roots_error(&skipped_roots));
    }

    progress.stage = ScanStage::Done;
    progress.current_path = None;
    emit(app, &progress);

    // 调试：按根拆分最终入库对象（Release 下整块编译掉，避免大库空转）
    #[cfg(debug_assertions)]
    {
        let mut bk: Vec<(String, usize)> =
            roots.iter().map(|r| (r.to_string_lossy().to_string(), 0)).collect();
        for t in &upserts {
            for b in bk.iter_mut() {
                if t.file_path.starts_with(&b.0) {
                    b.1 += 1;
                    break;
                }
            }
        }
        sdbg!(
            "RESULT: upserts={} (virtual CUE/SACD={}) removed_ids={}",
            upserts.len(),
            virtual_tracks_count,
            removed_ids.len()
        );
        for (r, c) in &bk {
            sdbg!("  upserts by root {r} = {c}");
        }
    }

    ScanResult {
        upserts,
        removed_ids,
        changed_count,
    }
}

/// 构造轻量占位轨道（v6 两阶段懒加载）：仅写入文件名 / 路径 / 大小等轻量信息，
/// 元数据、封面、CUE / SACD 分轨全部留待播放或后台异步补解析。
///
/// `is_iso` 为 true 时生成 SACD ISO 占位（`iso_placeholder=true`）：真实 ISO 尚未
/// 解析成虚拟分轨，占位条目保证网络大目录下 SACD 内容可见、可触发解析。
pub(crate) fn placeholder_track(path: &Path, is_iso: bool) -> Option<Track> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified_at = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let file_size = metadata.len();
    let format = if is_iso {
        "iso".to_string()
    } else {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default()
    };
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "未知标题".to_string());
    // 文件夹推断的专辑 / 艺人（廉价兜底，真实标签在滚动 / 播放按需解析后覆盖）
    let (album, first_artist) = infer_album_artist(path);

    Some(Track {
        id: track_id_from_path(path),
        title,
        artists: vec![first_artist.clone()],
        album: album.clone(),
        album_id: Some(super::models::album_id_of(&album, &first_artist)),
        duration: 0.0,
        track_number: None,
        year: None,
        file_path: path.to_string_lossy().to_string(),
        file_size,
        format,
        bitrate: None,
        sample_rate: None,
        codec: None,
        codec_profile: None,
        rating: None,
        genre: None,
        composer: None,
        disc_number: None,
        has_cover: false,
        replaygain_db: None,
        replaygain_peak: None,
        replaygain_album_db: None,
        replaygain_album_peak: None,
        added_at: chrono::Utc::now().timestamp(),
        modified_at,
        is_cue: false,
        cue_offset: None,
        cue_source: None,
        is_sacd: false,
        sacd_track_index: 0,
        sacd_area: None,
        sacd_dsd_rate: None,
        metadata_pending: true,
        iso_placeholder: is_iso,
    })
}

/// 两阶段懒加载 - 阶段一「前期快速加载」。
///
/// 与 `scan_directory` 的区别：
///  - 逐文件**不做** `parse_track` 元数据解析（lofty / ffprobe 全部跳过）；
///  - **不解析** CUE 分轨与 SACD ISO（sacd_extract），ISO 只生成占位条目；
///  - 不读取封面 / 缩略图；
///  - 只做目录遍历 + 文件名 / 路径 / 大小等轻量信息入库（占位轨道，
///    `metadata_pending=true`），因此网络共享大目录（如 \\172.18.0.21\sound）
///    加载耗时仅取决于目录遍历本身，UI 即时可渲染。
///
/// 阶段二（补解析）见 `commands/library.rs` 的 `library_resolve_track` 与后台
/// `spawn_lazy_backfill`：播放某曲目时或空闲后台线程按需补做元数据 / 封面 /
/// CUE 分轨 / SACD 解析，完成后再 apply_scan 覆盖占位轨道并推送增量事件。
/// 后台补解析按本地 / 网络分流：**本地**做深度解析（元数据 + CUE 分轨 +
/// SACD 虚拟分轨），**网络**只读文件头（虚拟分轨留待播放时按需解析）。
///
/// 增量语义与完整扫描一致：mtime 未变且库内已有完整轨道（非 pending）的文件
/// 不再生成占位，避免把已解析元数据覆盖回占位；磁盘上确已不存在的曲目移除。
pub fn scan_directory_fast(
    roots: &[PathBuf],
    existing: &[(String, String, Option<String>, i64)],
    app: &AppHandle,
) -> ScanResult {
    let mut progress = ScanProgress {
        stage: ScanStage::Discovering,
        processed: 0,
        total: 0,
        current_path: None,
        error: None,
    };
    emit(app, &progress);

    // 与完整扫描一致：离线网络根整根跳过，且不参与删除检测。
    let (reachable_roots, skipped_roots) = net_guard::filter_reachable_roots(roots);
    let roots = reachable_roots.as_slice();

    // 基线索引：path → (id, mtime)；用于「已有完整轨道不降级为占位」
    let existing_by_path: std::collections::HashMap<String, (String, i64)> = existing
        .iter()
        .map(|(id, path, _cue_source, mtime)| (path.clone(), (id.clone(), *mtime)))
        .collect();

    // 发现阶段：仅遍历目录，不解析任何元数据
    let mut all_audio = Vec::new();
    let mut iso_files = Vec::new();
    for root in roots {
        #[cfg(target_os = "linux")]
        {
            all_audio.extend(super::scan_linux::discover_files_checked(root, SUPPORTED_EXT).files);
            iso_files.extend(super::scan_linux::discover_files_checked(root, &["iso"]).files);
        }
        #[cfg(not(target_os = "linux"))]
        {
            all_audio.extend(discover_audio_files(root));
            iso_files.extend(discover_sacd_files(root));
        }
    }

    progress.total = (all_audio.len() + iso_files.len()) as u32;
    progress.stage = ScanStage::Parsing;
    emit(app, &progress);

    // 轻量入库阶段：只生成占位轨道，不触碰元数据 / CUE / SACD 解析
    let mut upserts = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(all_audio.len() + iso_files.len());
    for (i, path) in all_audio.iter().enumerate() {
        let path_str = path.to_string_lossy().to_string();
        seen_ids.insert(track_id_from_path(path));

        let mtime = file_mtime(path);
        // 已有完整轨道（mtime 未变）不降级为占位；仅新增 / 变更文件生成占位
        let keep_existing = existing_by_path
            .get(&path_str)
            .is_some_and(|(_, old_mtime)| *old_mtime == mtime && mtime != 0);
        if !keep_existing {
            if let Some(track) = placeholder_track(path, false) {
                upserts.push(track);
            }
        }

        progress.processed = (i + 1) as u32;
        if i % 50 == 0 {
            emit(app, &progress);
        }
    }

    // SACD ISO：不解析，生成占位条目（同一 ISO 已在库中（占位或分轨）则跳过）
    for (i, iso) in iso_files.iter().enumerate() {
        let iso_str = iso.to_string_lossy().to_string();
        seen_ids.insert(track_id_from_path(iso));
        if !existing_by_path.contains_key(&iso_str) {
            if let Some(track) = placeholder_track(iso, true) {
                upserts.push(track);
            }
        }
        progress.processed = (all_audio.len() + i + 1) as u32;
        if i % 50 == 0 {
            emit(app, &progress);
        }
    }

    // 删除检测：与完整扫描同策略（大批量误删保护 + 父目录可达判据）
    // （虚拟分轨与占位的 file_path 指向镜像 / ISO，磁盘仍在故不会误删）
    // 与完整扫描一致：存量视频容器条目仍计入发现数，避免守卫被误触发。
    let legacy_present = legacy_present_count(
        existing
            .iter()
            .filter(|(id, ..)| !seen_ids.contains(id.as_str()))
            .map(|(_, path, ..)| path.as_str()),
    );
    let discovered_count = all_audio.len() + iso_files.len() + legacy_present;
    let existing_count = existing.len();
    let removed_ids: Vec<String> = if mass_delete_guard(existing_count, discovered_count) {
        sdbg!(
            "MASS-DELETE GUARD(fast): discovered={} existing={} -> skip removals",
            discovered_count,
            existing_count
        );
        Vec::new()
    } else {
        let mut parent_cache: std::collections::HashMap<PathBuf, bool> =
            std::collections::HashMap::new();
        let mut ids: Vec<String> = Vec::new();
        for (id, path, cue_source, _) in existing.iter() {
            if seen_ids.contains(id) {
                continue;
            }
            if net_guard::is_under_skipped_roots(path, &skipped_roots) {
                continue;
            }
            let p = Path::new(path);
            let cue_gone = match cue_source {
                Some(cue) => cue_no_longer_present(cue, &mut parent_cache),
                None => false,
            };
            if is_junk_path(p) || confirmed_missing(p, &mut parent_cache) || cue_gone {
                ids.push(id.clone());
            }
        }
        ids.sort();
        ids
    };

    let changed_count = upserts.len();
    progress.stage = ScanStage::Writing;
    emit(app, &progress);

    if !skipped_roots.is_empty() {
        progress.error = Some(net_guard::skipped_roots_error(&skipped_roots));
    }
    progress.stage = ScanStage::Done;
    progress.current_path = None;
    emit(app, &progress);

    ScanResult {
        upserts,
        removed_ids,
        changed_count,
    }
}

/// 拖拽导入 / 显式添加：把给定路径（文件或目录）中的音频与虚拟分轨
/// （SACD ISO / CUE）统一解析为待入库曲目。
///
/// 与 `scan_directory` 的虚拟分轨逻辑保持一致：SACD ISO 与 CUE 分轨在 Release
/// 同样启用。被虚拟分轨引用的整盘镜像文件会从普通音频中
/// 排除，避免与分轨重复入库。返回空表示无可识别音频。
pub(crate) fn collect_import_tracks(paths: &[PathBuf]) -> Vec<Track> {
    let mut audio: Vec<PathBuf> = Vec::new();
    let mut iso: Vec<PathBuf> = Vec::new();
    let mut cue: Vec<PathBuf> = Vec::new();

    for raw in paths {
        if raw.is_dir() {
            audio.extend(discover_audio_files(raw));
            iso.extend(discover_sacd_files(raw));
            cue.extend(discover_cue_files(raw));
        } else if raw.is_file() {
            let ext = raw
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_lowercase());
            match ext.as_deref() {
                // SACD ISO：桌面与 Android 都交给轨表解析生成虚拟分轨
                Some("iso") => iso.push(raw.clone()),
                Some("cue") => {
                    cue.push(raw.clone());
                }
                _ => {
                    if ext_supported(raw) {
                        audio.push(raw.clone());
                    }
                }
            }
        }
    }

    // 虚拟分轨（SACD ISO / CUE）：解析为多条 Track，
    // 整盘镜像 / CUE 引用的音频文件进 referenced 排除，避免与分轨重复入库。
    let mut virtual_tracks: Vec<Track> = Vec::new();
    let mut referenced: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    // 「整碟镜像」判定键（目录 + 去扩展名的文件名），与 scan_directory 保持一致
    let mut referenced_discs: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();

    let mut sacd_titles_by_dir: std::collections::HashMap<
        PathBuf,
        std::collections::HashSet<String>,
    > = std::collections::HashMap::new();
    for f in &iso {
        referenced.insert(norm_path_for_match(f));
        if let Some(mut disc) = super::sacd::SacdDisc::open(f) {
            disc.probe_durations();
            let tracks = disc.to_tracks();
            if let Some(parent) = f.parent() {
                let set = sacd_titles_by_dir
                    .entry(parent.to_path_buf())
                    .or_default();
                for t in &tracks {
                    let n = normalize_title_for_dedup(&t.title);
                    if !n.is_empty() {
                        set.insert(n);
                    }
                }
            }
            virtual_tracks.extend(tracks);
        }
    }
    // "只做 ISO"：剔除同目录下对 ISO 手动解包产出的散落音频（dsf/dff 或标题匹配某轨）
    retain_sacd_derived(&mut audio, &sacd_titles_by_dir);
    for f in &cue {
        let tracks = super::cue::parse_cue(f);
        for t in &tracks {
            referenced.insert(norm_path_for_match(std::path::Path::new(&t.file_path)));
            if let Some(key) = super::models::disc_key(&t.file_path) {
                referenced_discs.insert(key);
            }
        }
        if tracks.is_empty() {
            if let Some(key) = super::models::disc_key(&f.to_string_lossy()) {
                referenced_discs.insert(key);
            }
        }
        virtual_tracks.extend(tracks);
    }

    if !referenced.is_empty() || !referenced_discs.is_empty() {
        audio.retain(|p| {
            if referenced.contains(&norm_path_for_match(p)) {
                return false;
            }
            match super::models::disc_key(&p.to_string_lossy()) {
                Some(key) => !referenced_discs.contains(&key),
                None => true,
            }
        });
    }

    let mut upserts: Vec<Track> = Vec::with_capacity(audio.len() + virtual_tracks.len());
    for p in &audio {
        if let Some(t) = parse_track(p) {
            upserts.push(t);
        }
    }
    upserts.extend(virtual_tracks);
    upserts
}

// 进度上报节流：扫描可能逐文件 emit（上千次 / 秒），海量 IPC 事件在
// 主线程（同时承载 GTK 与 webview）排队，会把 UI 堵到「无响应」。
// 这里限制为「阶段切换 或 距上次 ≥ 200ms」才真正下发，既保留进度观感，
// 又把主线程 IPC 压力降到 ~5 次/秒。
thread_local! {
    static LAST_EMIT: RefCell<Option<(Instant, ScanStage)>> = const { RefCell::new(None) };
}

fn emit(app: &AppHandle, progress: &ScanProgress) {
    let now = Instant::now();
    let should = LAST_EMIT.with(|cell| {
        let mut g = cell.borrow_mut();
        match *g {
            None => {
                *g = Some((now, progress.stage));
                true
            }
            Some((t, stage)) => {
                // 阶段切换（Discovering/Parsing/Writing/Done）或完成帧必发；
                // 否则按时间间隔节流，避免解析阶段逐文件洪泛。
                let force = progress.stage != stage || progress.stage == ScanStage::Done;
                if force || now.duration_since(t) >= Duration::from_millis(200) {
                    *g = Some((now, progress.stage));
                    true
                } else {
                    false
                }
            }
        }
    });
    if should {
        let _ = app.emit("library://scan-progress", progress);
    }
}

/// 规范化路径，用于「CUE / SACD 引用的整碟文件」与「扫描发现的音频文件」之间的比较。
///
/// 直接比较 `PathBuf` 会因 `./` 前缀、`..` 段、符号链接等表示差异而漏配，导致被分轨
/// 引用的整碟大文件没能排除、与分轨重复出现在播放列表。先做词法规范化，能
/// canonicalize 时进一步解析符号链接，保证同一文件的两种表示可匹配。
fn norm_path_for_match(p: &std::path::Path) -> PathBuf {
    let mut lex = PathBuf::new();
    for comp in p.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                lex.pop();
            }
            other => lex.push(other.as_os_str()),
        }
    }
    std::fs::canonicalize(&lex).unwrap_or(lex)
}

/// 归一化标题用于 SACD 去重比对：转小写、去首尾空白，并去掉开头的曲目编号前缀
/// （如 `03 - ` / `03. ` / `03_` / `03 ` → 仅保留歌曲名本身）。
/// 用于把散落文件 `03 - Ultralight.dsf` 与 ISO 音轨 `Ultralight` 对上。
fn normalize_title_for_dedup(title: &str) -> String {
    let t = title.trim().to_lowercase();
    let bytes = t.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return t; // 无前导数字编号，原样返回
    }
    // 去掉数字编号及其后紧跟的一个分隔符
    let rest = t[i..].trim_start();
    let rest = rest
        .strip_prefix('-')
        .or_else(|| rest.strip_prefix('.'))
        .or_else(|| rest.strip_prefix('_'))
        .or_else(|| rest.strip_prefix('—'))
        .or_else(|| rest.strip_prefix(' '))
        .unwrap_or(rest);
    rest.trim().to_string()
}

/// "只做 ISO" 去重：从待入库的散落音频中剔除「位于 SACD ISO 同目录、且实为对该 ISO
/// 手动解包产物」的文件，避免同一首歌以 ISO 虚拟轨 + 散落文件两种来源重复入库。
///
/// 判定满足其一即剔除（仅作用于与某 SACD ISO 同目录的文件）：
///  1. 扩展名为 `dsf` / `dff`（SACD 原生抽取格式，几乎只可能来自 SACD 解包）；
///  2. 文件名归一化后与该目录某条 ISO 音轨标题一致（兼容 .wav 等其它解包格式）。
///
/// 因要求「同目录」且（对非 dsf/dff）「标题真正匹配」，不会误伤与 ISO 同根目录却
/// 无关的其它专辑文件（例如与 Sandy Lam ISO 同处的 Westlife/Mozart 的 mp3/flac/wav）。
fn retain_sacd_derived(
    audio: &mut Vec<PathBuf>,
    iso_titles_by_dir: &std::collections::HashMap<PathBuf, std::collections::HashSet<String>>,
) {
    if iso_titles_by_dir.is_empty() {
        return;
    }
    audio.retain(|p| {
        let Some(parent) = p.parent() else {
            return true;
        };
        let Some(titles) = iso_titles_by_dir.get(parent) else {
            return true; // 不在任何 SACD ISO 目录，保留
        };
        // 信号 1：SACD 原生抽取格式
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());
        if matches!(ext.as_deref(), Some("dsf") | Some("dff")) {
            return false;
        }
        // 信号 2：标题与某条 ISO 音轨匹配
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
            let n = normalize_title_for_dedup(stem);
            if !n.is_empty() && titles.contains(&n) {
                return false;
            }
        }
        true
    });
}

/// 收集 SACD 时长校正的输入：每个 ISO 及其在库内的现有 `(id, duration)`。
///
/// 由调用方在**持有曲库锁**时调用（只做查询，很快）；探测与对比必须在锁外进行。
pub fn sacd_duration_plan(
    library: &super::store::LibraryStore,
) -> Vec<(String, Vec<(String, f64)>)> {
    library
        .sacd_iso_paths()
        .into_iter()
        .map(|iso| {
            let existing = library.sacd_tracks_of_file(&iso);
            (iso, existing)
        })
        .filter(|(_, existing)| !existing.is_empty())
        .collect()
}

/// 按区 TOC 的权威时长码计算需要校正的分轨时长 `(id, 新时长)`。
///
/// 时长来自 `SACDTRL2` 的 MM:SS:FF（与 Windows `sacd_extract -P` 同源，纯 Rust 解析，
/// Android 无外部工具同样可用）。DST 压缩区的存储数据量只有未压缩 DSD 的 ~25%，
/// 旧版本按「区间字节数 / 每帧字节数」推算会压到约 40%（Energy 5:52 显示成 2:22）。
/// 这类错值入库后不会自行消失——扫描只对新增/变更文件重解析，启动期就地校正让升级即生效。
///
/// ISO 无法解析 / 没有权威时长码时不产生任何修改，仍保留原值。
pub fn sacd_duration_fixes(plan: &[(String, Vec<(String, f64)>)]) -> Vec<(String, f64)> {
    let mut fixes: Vec<(String, f64)> = Vec::new();
    for (iso, existing) in plan {
        let Some(mut disc) = super::sacd::SacdDisc::open(std::path::Path::new(iso)) else {
            continue;
        };
        disc.probe_durations();
        if !disc.has_probed_durations() {
            continue;
        }
        for track in disc.to_tracks() {
            let Some((_, old)) = existing.iter().find(|(id, _)| id == &track.id) else {
                continue;
            };
            // 0.5s 容差：避免探测的小数抖动造成无意义写入
            if (old - track.duration).abs() > 0.5 {
                fixes.push((track.id, track.duration));
            }
        }
    }
    fixes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;

    /// 端到端：库里存着旧版本按数据量推算的时长（DST 区约 40%）时，
    /// 启动期校正必须把 duration 就地改成探测值（真实 ISO，需 SACD_TEST_ISO）
    #[test]
    fn sacd_duration_repair_fixes_stale_rows() {
        let Ok(iso) = std::env::var("SACD_TEST_ISO") else {
            return;
        };
        if crate::player::engine::resolve_bin_tool("sacd_extract").is_none() {
            return;
        }
        let Some(mut disc) = super::super::sacd::SacdDisc::open(std::path::Path::new(&iso)) else {
            return;
        };
        disc.probe_durations();
        if !disc.has_probed_durations() {
            return;
        }
        let correct = disc.to_tracks();

        // 模拟旧库：DST 压缩区按字节推算 → 时长约为真实值的 40%
        let mut stale = correct.clone();
        for t in &mut stale {
            t.duration *= 0.4;
        }

        let dir = std::env::temp_dir().join(format!("tplayer-sacd-dur-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut lib = crate::library::store::LibraryStore::open(
            dir.join("library.db"),
            dir.join("legacy.json"),
        )
        .expect("打开临时曲库");
        lib.apply_scan(&stale, &[]).expect("写入旧时长");

        let plan = sacd_duration_plan(&lib);
        assert_eq!(plan.len(), 1, "应收集到该 ISO");
        let fixes = sacd_duration_fixes(&plan);
        assert_eq!(fixes.len(), stale.len(), "每轨时长都应判为需要校正");
        let updated = lib.update_durations(&fixes).expect("写回校正时长");
        assert_eq!(updated, fixes.len());

        let after = lib.sacd_tracks_of_file(&iso);
        for t in &correct {
            let (_, dur) = after
                .iter()
                .find(|(id, _)| id == &t.id)
                .unwrap_or_else(|| panic!("缺少曲目 {}", t.title));
            assert!(
                (dur - t.duration).abs() < 0.6,
                "{}: 校正后 {dur:.2}s，应为 {:.2}s",
                t.title,
                t.duration
            );
        }
        // 5.1 轨同样被校正（其帧数来自立体声区，旧值同样偏短）
        let multich: Vec<_> = after
            .iter()
            .filter(|(_, d)| (d - correct[0].duration).abs() < 0.6)
            .collect();
        assert!(multich.len() >= 2, "5.1 轨也应校正");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_strips_track_number_prefix() {
        assert_eq!(normalize_title_for_dedup("03 - Ultralight"), "ultralight");
        assert_eq!(normalize_title_for_dedup("03. Ultralight"), "ultralight");
        assert_eq!(normalize_title_for_dedup("03_Ultralight"), "ultralight");
        assert_eq!(normalize_title_for_dedup("03 Ultralight"), "ultralight");
        assert_eq!(normalize_title_for_dedup("  Ultralight "), "ultralight");
        // 无前导编号：仅小写/去空白
        assert_eq!(normalize_title_for_dedup("The Whistler"), "the whistler");
        // 纯编号或空：归一为空（调用方据此跳过匹配）
        assert_eq!(normalize_title_for_dedup("03"), "");
    }

    #[test]
    fn tree_fingerprint_reacts_to_file_size_and_additions() {
        let dir = std::env::temp_dir().join(format!("tplayer-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.flac");
        std::fs::write(&f, b"hello world").unwrap();
        // 记录首版 mtime，用于后续在「mtime 不变」前提下验证 size 的影响
        let m0 = std::fs::metadata(&f).unwrap().modified().unwrap();
        let fp1 = tree_fingerprint(&dir).expect("fingerprint 1");

        // 增大内容（size 变化），再把 mtime 还原到 m0：
        // 若指纹仍只依赖目录 mtime，则 fp2 == fp1（误判未变更）；
        // 正确实现应因 size 变化而 fp2 != fp1。
        std::fs::write(&f, b"hello world, this content is longer now").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&f).unwrap();
        let _ = file.set_times(
            std::fs::FileTimes::new()
                .set_modified(m0)
                .set_accessed(m0),
        );
        let fp2 = tree_fingerprint(&dir).expect("fingerprint 2");
        assert_ne!(fp1, fp2, "文件大小变化（即使 mtime 不变）应改变指纹");

        // 新增文件同样改变指纹
        let f2 = dir.join("b.flac");
        std::fs::write(&f2, b"x").unwrap();
        let fp3 = tree_fingerprint(&dir).expect("fingerprint 3");
        assert_ne!(fp2, fp3, "新增文件应改变指纹");

        // 删除文件同样改变指纹
        std::fs::remove_file(&f2).unwrap();
        let fp4 = tree_fingerprint(&dir).expect("fingerprint 4");
        assert_ne!(fp3, fp4, "删除文件应改变指纹");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sacd_derived_dedup_scopes_to_iso_dir_and_matches_title() {
        let iso_dir = PathBuf::from(r"G:\AITEMP\Fourplay - Energy (SACD-2.0-5.1)");
        let root = PathBuf::from(r"G:\AITEMP");

        let mut titles: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        titles
            .entry(iso_dir.clone())
            .or_default()
            .insert("ultralight".to_string());
        titles
            .entry(iso_dir.clone())
            .or_default()
            .insert("the whistler".to_string());

        let mut audio = vec![
            // 同目录、dsf 抽取产物 → 剔除（格式信号）
            iso_dir.join("03 - Ultralight.dsf"),
            // 同目录、标题匹配 ISO 音轨（非 dsf，如 wav 抽取）→ 剔除（标题信号）
            iso_dir.join("04 - The Whistler.wav"),
            // 同目录、标题不匹配 → 保留
            iso_dir.join("Bonus Track.flac"),
            // 根目录、与 ISO 无关的其它专辑文件 → 保留（不被 Sandy Lam 等同根 ISO 误伤）
            root.join("Westlife-Mandy.mp3"),
            root.join("一生一遇.wav"),
        ];
        retain_sacd_derived(&mut audio, &titles);

        let names: Vec<String> = audio
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["Bonus Track.flac", "Westlife-Mandy.mp3", "一生一遇.wav"]);
    }

    #[test]
    fn sacd_derived_dedup_noop_without_iso() {
        let mut audio = vec![PathBuf::from(r"G:\AITEMP\Westlife-Mandy.mp3")];
        retain_sacd_derived(&mut audio, &HashMap::new());
        assert_eq!(audio.len(), 1);
    }

    #[test]
    fn junk_directories_are_excluded() {
        // 用当前平台的分隔符构造路径：Windows 字面量在 Linux 下是一整个组件，
        // 会让这些断言在 Linux CI 上假失败。
        let sep = std::path::MAIN_SEPARATOR.to_string();
        let p = |s: &str| s.replace('\\', &sep);
        // 普通目录不受影响
        assert!(!is_junk_path(Path::new(&p(r"E:\KwDownload\song\小苹果.mp3"))));
        assert!(!is_junk_path(Path::new(&p(r"G:\AITEMP\Westlife-Mandy.mp3"))));
        // 名字里含 trash/recycle 但并非目录段的文件名不被误伤
        assert!(!is_junk_path(Path::new(&p(r"E:\KwDownload\Trash Metal - Song.mp3"))));
        // 各类系统 / NAS 垃圾目录（含 WebDAV URI 形式）
        for raw in [
            r"Y:\#recycle\Music\小苹果 - 筷子兄弟.mp3",
            r"Y:\#snapshot\Music\a.flac",
            r"D:\@eaDir\a.mp3",
            r"E:\$RECYCLE.BIN\a.mp3",
            r"C:\System Volume Information\a.wav",
            r"/mnt/.Trash-1000/a.flac",
            r"/home/u/.Trashes/a.mp3",
            r"/lost+found/a.iso",
            "webdav://172.18.0.21:5005/sound/#recycle/Music/a.flac",
            // 群晖 WebDAV 实际入库形式：'#' 被百分号编码成 %23
            "webdav://172.18.0.21:5005/sound/%23recycle/Music/a.flac",
            "webdav://172.18.0.21:5005/sound/%23RECYCLE/Music/a.flac",
            "webdav://172.18.0.21:5005/music/Music/%40eaDir/a.flac",
            "webdav://172.18.0.21:5005/sound/@eaDir/a.flac",
        ] {
            let path = p(raw);
            assert!(is_junk_path(Path::new(&path)), "{path} 应被判为垃圾路径");
        }
    }

    #[test]
    fn without_junk_retains_normal_paths() {
        // 与 junk_directories_are_excluded 同理（L-03）：Windows 字面量在 Linux 下
        // 是单个组件，先按当前平台分隔符改写输入与期望值，断言两侧同源。
        let sep = std::path::MAIN_SEPARATOR.to_string();
        let plat = |s: &str| s.replace('\\', &sep);
        let files = vec![
            PathBuf::from(plat(r"E:\KwDownload\song\a.mp3")),
            PathBuf::from(plat(r"Y:\#recycle\Music\b.mp3")),
            PathBuf::from(plat(r"G:\AITEMP\c.flac")),
            PathBuf::from(plat(r"E:\$RECYCLE.BIN\d.wav")),
        ];
        let kept = without_junk(files);
        assert_eq!(
            kept.iter().map(|f| f.to_string_lossy().to_string()).collect::<Vec<_>>(),
            vec![
                plat(r"E:\KwDownload\song\a.mp3"),
                plat(r"G:\AITEMP\c.flac")
            ]
        );
    }

    /// 写一段可被 lofty 解析的静音 WAV。
    ///
    /// 时长必须 >= 10s：scan.rs 会过滤「时长已探明且 < 10s」的通知音/提示音，
    /// 用 0.2s 样本会让 parse_track 直接返回 None，测试断言随之失败。
    fn write_test_wav(path: &Path) {
        let channels: u16 = 2;
        let bits: u16 = 16;
        let sample_rate: u32 = 44_100;
        let byte_rate = sample_rate * channels as u32 * bits as u32 / 8;
        let data_len = (sample_rate * 11) * channels as u32 * bits as u32 / 8; // 11 秒
        let mut bytes: Vec<u8> = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.extend(std::iter::repeat(0u8).take(data_len as usize));
        std::fs::write(path, bytes).expect("write wav");
    }

    /// 播放 / 信息提取 / 预加载共用的「重读文件头」入口：
    /// 库内文本为未知占位时用同一套解析逻辑（标签 → 附属文件）补全，且 id / 加入时间不变。
    #[test]
    fn refresh_metadata_from_header_fills_unknown_from_sidecar() {
        let dir = std::env::temp_dir().join(format!("tplayer-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let audio = dir.join("refresh_case.wav");
        write_test_wav(&audio);
        std::fs::write(
            dir.join("refresh_case.wav.tplayer-meta.json"),
            r#"{"version":1,"file":"refresh_case.wav","title":"真实标题","artists":["真实艺术家"],"album":"真实专辑","savedAt":"2026-01-01 00:00:00"}"#,
        )
        .expect("write sidecar");

        let mut stale = parse_track(&audio).expect("应可解析");
        stale.title = "未知标题".into();
        stale.artists = vec!["未知艺术家".into()];
        stale.album = "未知专辑".into();
        assert!(needs_metadata_refresh(&stale), "未知占位应触发重读");

        let refreshed = refresh_metadata_from_header(&stale).expect("应补全文本元数据");
        assert_eq!(refreshed.title, "真实标题");
        assert_eq!(refreshed.artists, vec!["真实艺术家".to_string()]);
        assert_eq!(refreshed.album, "真实专辑");
        assert_eq!(refreshed.id, stale.id, "id 必须保持稳定");
        assert_eq!(refreshed.added_at, stale.added_at, "加入时间应保留");
        // 补全后不再需要刷新，播放 / 信息提取不会重复读文件头
        assert!(!needs_metadata_refresh(&refreshed));

        // 已完成解析且文本完整的曲目：不触发重读
        let known = parse_track(&audio).expect("应可解析");
        assert!(!needs_metadata_refresh(&known));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod replaygain_tag_tests {
    use super::parse_replaygain_peak;

    #[test]
    fn replaygain_peak_accepts_linear_and_dbfs() {
        assert!((parse_replaygain_peak("0.5").unwrap() - 0.5).abs() < 1e-6);
        let dbfs = parse_replaygain_peak("-1.5 dBFS").unwrap();
        assert!((dbfs - 0.841395).abs() < 1e-4, "dBFS must be linearized: {dbfs}");
        assert_eq!(parse_replaygain_peak("garbage"), None);
    }
}
