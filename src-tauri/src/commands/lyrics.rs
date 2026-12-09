//! 歌词相关命令
//!
//! 来源优先级链（本地优先）：
//!   1. 内嵌标签（lofty 读取 Lyrics 字段）；
//!   2. 同目录同名 .lrc 边车文件；
//!   3. 在线匹配（受设置 online.enabled 双闸控制，默认关闭；
//!      成功后写为 .lrc 边车，下次本地命中不再请求网络）。
//! 用户手动校正的偏移持久化在 lyrics_offsets.json。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use tauri::State;

use crate::error::AppResult;
use crate::lyrics::online::{self, LyricProvider};
use crate::lyrics::parser::{self, Lyrics, LyricsSource, SidecarMeta};
use crate::AppState;

/// 有界歌词缓存：切走再切回不必重新 `lofty::read_from_path` 全文件解析。
/// key = trackId，value = (来源文件最新 mtime, 解析结果)；文件变更后自动失效。
const LYRICS_CACHE_CAP: usize = 96;
fn lyrics_cache() -> &'static Mutex<HashMap<String, (SystemTime, Lyrics)>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<String, (SystemTime, Lyrics)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_stamp(audio: &Path, sidecar: &Path) -> SystemTime {
    let audio_mtime = std::fs::metadata(audio)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let sidecar_mtime = std::fs::metadata(sidecar)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    audio_mtime.max(sidecar_mtime)
}

fn cached_lyrics(track_id: &str, stamp: SystemTime) -> Option<Lyrics> {
    let cache = lyrics_cache().lock().unwrap_or_else(|e| e.into_inner());
    match cache.get(track_id) {
        Some((cached_stamp, lyrics)) if *cached_stamp == stamp => Some(lyrics.clone()),
        _ => None,
    }
}

fn finalize_lyrics(
    track_id: &str,
    stamp: SystemTime,
    offset_path: &Path,
    mut lyrics: Lyrics,
) -> Lyrics {
    lyrics.offset_ms = parser::get_offset(&offset_path.to_path_buf(), track_id);
    remember_lyrics(track_id, stamp, &lyrics);
    lyrics
}

fn remember_lyrics(track_id: &str, stamp: SystemTime, lyrics: &Lyrics) {
    let mut cache = lyrics_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= LYRICS_CACHE_CAP && !cache.contains_key(track_id) {
        // 简单 LRU 近似：删掉最先插入的一项（HashMap 无序，但容量小、命中率高）。
        if let Some(oldest) = cache.keys().next().cloned() {
            cache.remove(&oldest);
        }
    }
    cache.insert(track_id.to_string(), (stamp, lyrics.clone()));
}

/// 读取音频内嵌歌词文本（Lyrics 标签，如 ID3v2 USLT 帧）
fn read_embedded_lyrics(path: &std::path::Path) -> Option<String> {
    use lofty::file::TaggedFileExt;
    use lofty::tag::ItemKey;

    let tagged = lofty::read_from_path(path).ok()?;
    // 主标签优先，其次遍历全部标签（多标签文件如 ID3v1+ID3v2 并存）
    let mut tags: Vec<&lofty::tag::Tag> = Vec::new();
    if let Some(primary) = tagged.primary_tag() {
        tags.push(primary);
    }
    tags.extend(tagged.tags().iter());
    for tag in tags {
        if let Some(text) = tag.get_string(&ItemKey::Lyrics) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// 同名歌词边车：逐字格式优先（.qrc / .yrc / .ttml），回落 .lrc。
/// song.flac → song.qrc / song.yrc / song.ttml / song.lrc
fn sidecar_path(audio: &Path) -> PathBuf {
    for ext in ["qrc", "yrc", "ttml", "lrc"] {
        let candidate = audio.with_extension(ext);
        if candidate.is_file() {
            return candidate;
        }
    }
    audio.with_extension("lrc")
}

/// 读取指定曲目的歌词；三个来源均无歌词时返回 None
#[tauri::command]
pub async fn lyrics_load(
    state: State<'_, AppState>,
    track_id: String,
) -> AppResult<Option<Lyrics>> {
    // 取出所需数据后立即释放锁（不得跨 await 持锁）
    let (track, online_enabled, lyric_providers) = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        let config = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = config.online.enabled
            && !config.online.provider.is_empty()
            && config.online.provider != "none";
        // 解析歌词源回退顺序；空列表回落为全部启用（netease → qq → kugou）
        let providers: Vec<LyricProvider> = if config.online.lyrics_providers.is_empty() {
            LyricProvider::all().to_vec()
        } else {
            config
                .online
                .lyrics_providers
                .iter()
                .filter_map(|s| LyricProvider::parse(s))
                .collect()
        };
        let providers: Vec<LyricProvider> = if providers.is_empty() {
            LyricProvider::all().to_vec()
        } else {
            providers
        };
        (library.get_track(&track_id), enabled, providers)
    };
    let Some(track) = track else { return Ok(None) };
    // Linux：曲库路径可能是非 UTF-8 文件名的容错编码（NTFS 场景），
    // 先还原为文件系统真实路径，内嵌歌词与 .lrc 边车才能正确读到。
    // 合法路径零成本（一次 exists 探测）；Windows 行为不变。
    #[cfg(target_os = "linux")]
    let audio_path = crate::library::scan_linux::resolve_path_str(&track.file_path);
    #[cfg(not(target_os = "linux"))]
    let audio_path = PathBuf::from(&track.file_path);

    let sidecar = sidecar_path(&audio_path);
    let stamp = cache_stamp(&audio_path, &sidecar);
    let offsets_path = state.lyrics_offsets_path.clone();

    // 本地探测（缓存 / lofty 全文件解析 / 边车读写）是同步重活，放阻塞线程池，
    // 避免大 FLAC / 网络盘解析占住 Tauri async runtime 工作线程。
    let local = {
        let track_id = track_id.clone();
        let audio_path = audio_path.clone();
        let sidecar = sidecar.clone();
        let offsets_path = offsets_path.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(mut lyrics) = cached_lyrics(&track_id, stamp) {
                lyrics.offset_ms = parser::get_offset(&offsets_path, &track_id);
                return Some(lyrics);
            }
            // 1. 内嵌标签
            if let Some(content) = read_embedded_lyrics(&audio_path) {
                let lyrics = parser::parse(&track_id, LyricsSource::Embedded, &content);
                return Some(finalize_lyrics(&track_id, stamp, &offsets_path, lyrics));
            }
            // 2. 同名 .lrc / .qrc / .yrc / .ttml 边车
            if let Ok(bytes) = std::fs::read(&sidecar) {
                // .lrc 边车常为 GBK/GB18030（中文），自动识别编码，避免歌词乱码
                let content = crate::library::cue::decode_text(&bytes);
                if !content.trim().is_empty() {
                    let lyrics = parser::parse(&track_id, LyricsSource::Sidecar, &content);
                    return Some(finalize_lyrics(&track_id, stamp, &offsets_path, lyrics));
                }
            }
            None
        })
        .await
        .unwrap_or(None)
    };
    if local.is_some() {
        return Ok(local);
    }

    // 3. 在线匹配（默认关闭；成功后写为边车供下次本地命中）
    if online_enabled {
        let duration_ms = (track.duration * 1000.0) as u64;
        if let Some(content) =
            online::fetch_lyrics(&track.title, &track.artists, duration_ms, &lyric_providers).await
        {
            // 落盘边车失败不阻断返回（目录只读等场景降级为纯在线歌词）
            let written = std::fs::write(&sidecar, &content).is_ok();
            let lyrics = parser::parse(&track_id, LyricsSource::Online, &content);
            let online_stamp = if written {
                cache_stamp(&audio_path, &sidecar)
            } else {
                stamp
            };
            return Ok(Some(finalize_lyrics(
                &track_id,
                online_stamp,
                &offsets_path,
                lyrics,
            )));
        }
    }

    Ok(None)
}

/// 保存用户手动校正的歌词偏移（毫秒），持久化到 lyrics_offsets.json
#[tauri::command]
pub fn lyrics_save_offset(
    state: State<'_, AppState>,
    track_id: String,
    offset_ms: i64,
) -> AppResult<()> {
    parser::save_offset(&state.lyrics_offsets_path, &track_id, offset_ms);
    Ok(())
}

/// 清空歌词缓存（当前为全部曲目的手动偏移记录）
#[tauri::command]
pub fn lyrics_clear_cache(state: State<'_, AppState>) -> AppResult<()> {
    parser::clear_offsets(&state.lyrics_offsets_path);
    Ok(())
}

/// 读取同名 .lrc 边车并解析其中的元数据标签（[ar:]/[al:]/[ti:]/[au:]/[by:]），
/// 用于「歌词元数据补全」实验室功能回填未知艺术家/专辑。无边车、无标签或读取出错时返回 None。
#[tauri::command]
pub async fn lyrics_sidecar_metadata(
    state: State<'_, AppState>,
    track_id: String,
) -> AppResult<Option<SidecarMeta>> {
    let track = {
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.get_track(&track_id)
    };
    let Some(track) = track else {
        return Ok(None);
    };
    // 还原真实文件系统路径（同 lyrics_load），保证 .lrc 边车正确命中
    #[cfg(target_os = "linux")]
    let audio_path = crate::library::scan_linux::resolve_path_str(&track.file_path);
    #[cfg(not(target_os = "linux"))]
    let audio_path = PathBuf::from(&track.file_path);

    let sidecar = sidecar_path(&audio_path);
    let Ok(bytes) = std::fs::read(&sidecar) else {
        return Ok(None);
    };
    // .lrc 边车常为 GBK/GB18030（中文），自动识别编码，避免乱码
    let content = crate::library::cue::decode_text(&bytes);
    if content.trim().is_empty() {
        return Ok(None);
    }
    let meta = parser::parse_sidecar_metadata(&content);
    if meta.artist.is_none()
        && meta.album.is_none()
        && meta.title.is_none()
        && meta.author.is_none()
        && meta.by.is_none()
    {
        return Ok(None);
    }
    Ok(Some(meta))
}
