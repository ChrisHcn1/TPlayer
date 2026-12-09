//! 实验室·无网同步续播：曲目身份层（纯本地，零网络）。
//!
//! `tracks.id` 是路径哈希且被大量外键引用，不能替换；本模块只生成跨设备
//! 逻辑标识 `canonical_id`，通过 `track_identity` 建立映射，不触碰曲库主键。
//!
//! ## 两段式判定
//!
//! - **弱键**：归一化标题 + 排序后的艺术家集合 + 5 秒时长桶，生成 `canonical_id`；
//!   与文件路径、编码格式无关，重命名/移动目录后保持稳定。
//! - **强校验**：跨设备映射前再用 RMS 指纹比对（阈值 0.12），避免同名同artist
//!   不同录音被误合并。指纹缓存到 `track_fingerprint`，避免重复解码。
//!
//! 所有计算默认不发生：只有 `sync-resume` 开启时由 lab 开关 / 扫描完成后
//! 异步触发批量回填；关闭状态下没有新写入、没有音频解码。

use std::collections::HashMap;

use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::error::AppResult;
use crate::library::duplicates::{
    compute_fingerprint, fingerprint_distance, fingerprint_eligible, normalize_artists,
    normalize_text, FINGERPRINT_THRESHOLD,
};
use crate::library::models::Track;
use crate::library::store::LibraryStore;
use crate::AppState;

/// 身份映射来源：仅元数据弱键，尚未做指纹强校验。
pub const MATCHED_BY_META: &str = "meta";
/// 身份映射来源：已通过 RMS 指纹校验。
pub const MATCHED_BY_FINGERPRINT: &str = "fingerprint";
/// 身份映射来源：用户手动指定（Phase 2+ 保留）。
pub const MATCHED_BY_MANUAL: &str = "manual";
/// 单次异步回填上限：避免大库一次性解码拖慢界面。
pub const BACKFILL_BATCH_SIZE: usize = 200;

/// 身份映射记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityRecord {
    pub canonical_id: String,
    pub matched_by: String,
    pub verified_at: i64,
}

/// 一批待落盘的身份计算结果（计算阶段不持库锁）。
#[derive(Debug, Clone)]
pub struct IdentityBackfillEntry {
    pub local_track_id: String,
    pub canonical_id: String,
    pub fingerprint: Option<Vec<f32>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 时长桶：`(duration_ms + 2500) / 5000`，等价于四舍五入到最近 5 秒。
///
/// 179.9s 与 180.1s 都落入 36 桶；0 / 非有限值返回 0（表示不可用于身份键）。
pub fn duration_bucket(duration_seconds: f64) -> u64 {
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return 0;
    }
    ((duration_seconds * 1000.0 + 2500.0) / 5000.0) as u64
}

/// 生成跨设备弱键 `canonical_id`。
///
/// 结构：`sha256(normalize_text(title) + "|" + sorted(norm artists).join(",") + "|" + bucket)`。
/// 不接收文件路径，因此重命名 / 移动目录后保持不变。
pub fn canonical_id_for(title: &str, artists: &[String], duration_seconds: f64) -> Option<String> {
    let title = normalize_text(title);
    if title.is_empty() {
        return None;
    }
    let bucket = duration_bucket(duration_seconds);
    if bucket == 0 {
        return None;
    }
    let mut artists: Vec<String> = normalize_artists(artists).into_iter().collect();
    artists.sort();

    let mut hasher = Sha256::new();
    hasher.update(title.as_bytes());
    hasher.update(b"|");
    hasher.update(artists.join(",").as_bytes());
    hasher.update(b"|");
    hasher.update(bucket.to_string().as_bytes());
    Some(hex(&hasher.finalize()))
}

/// 从曲目模型生成 `canonical_id`（不读文件、不依赖 `file_path`）。
pub fn canonical_id_from_track(track: &Track) -> Option<String> {
    canonical_id_for(&track.title, &track.artists, track.duration)
}

/// 附加身份键摘要长度（12 字节 / 24 hex）。
///
/// 只用于交接窗口这类「同口径两端各自计算」的场景，碰撞概率对几千首曲库可忽略，
/// 同时把 20 首窗口 + 8 个键的载荷控制在几 KB 内。
const IDENTITY_KEY_BYTES: usize = 12;

fn key_digest(tag: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update(b"|");
    }
    let digest = hasher.finalize();
    format!("{tag}:{}", hex(&digest[..IDENTITY_KEY_BYTES]))
}

/// 去掉分轨标题常见的曲目号前缀（归一化后的 `01 标题` / `1 标题`）。
///
/// CUE / SACD 分轨在不同平台可能一边带「01 - 」、一边不带；只剥离开头
/// **纯数字且不超过 3 位**的独立 token，避免误伤「2002年的第一场雪」这类标题。
fn strip_track_prefix(normalized: &str) -> &str {
    if let Some((first, rest)) = normalized.split_once(' ') {
        if !rest.is_empty()
            && first.len() <= 3
            && first.chars().all(|c| c.is_ascii_digit())
        {
            return rest;
        }
    }
    normalized
}

/// 归一化标题并剥掉分轨曲目号前缀（身份键与模糊匹配共用同一口径）。
pub fn normalize_title_for_match(title: &str) -> String {
    let normalized = normalize_text(title);
    strip_track_prefix(&normalized).to_string()
}

fn duration_bucket_of(duration_seconds: f64, bucket_ms: f64) -> u64 {
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return 0;
    }
    ((duration_seconds * 1000.0 + bucket_ms / 2.0) / bucket_ms) as u64
}

fn is_multichannel(track: &Track) -> bool {
    matches!(track.sacd_area, Some(crate::library::sacd::SacdArea::MultiCh))
}

/// 生成跨设备身份键集合（按可信度从高到低）。
///
/// 相比单一 `canonical_id`，额外提供：
/// - `idx`：剥掉 CUE 常见的「01 - 」标题前缀；
/// - `disc`：专辑 + 音轨号 + 时长桶，标题格式完全不一致时仍能命中（CUE / SACD 分轨）；
/// - 10 秒时长桶变体：不同解码器计算分轨时长可能差几秒；
/// - `title`：艺术家标签不一致 / 缺失时兜底。
///
/// 全部键只由元数据与时长推导，**不含路径**，可安全用于跨平台交接。
pub fn identity_keys_for(
    title: &str,
    artists: &[String],
    album: &str,
    track_number: Option<u32>,
    duration_seconds: f64,
) -> Vec<String> {
    let title = normalize_text(title);
    if title.is_empty() {
        return Vec::new();
    }
    let title_no_prefix = strip_track_prefix(&title).to_string();
    let mut artists: Vec<String> = normalize_artists(artists).into_iter().collect();
    artists.sort();
    let artist_key = artists.join(",");
    let album = normalize_text(album);

    let mut keys = Vec::with_capacity(8);
    for (bucket_ms, suffix) in [(5000.0_f64, ""), (10000.0_f64, "10")] {
        let bucket = duration_bucket_of(duration_seconds, bucket_ms);
        if bucket == 0 {
            continue;
        }
        keys.push(key_digest(
            &format!("full{suffix}"),
            &[&title, &artist_key, &bucket.to_string()],
        ));
        if title_no_prefix != title {
            keys.push(key_digest(
                &format!("idx{suffix}"),
                &[&title_no_prefix, &artist_key, &bucket.to_string()],
            ));
        }
        if !album.is_empty() {
            if let Some(number) = track_number.filter(|n| *n > 0) {
                keys.push(key_digest(
                    &format!("disc{suffix}"),
                    &[&album, &number.to_string(), &bucket.to_string()],
                ));
            }
        }
    }
    // 标题兜底键最后放：艺术家标签差异大时仍有机会命中，但优先级最低。
    for bucket_ms in [5000.0_f64, 10000.0_f64] {
        let bucket = duration_bucket_of(duration_seconds, bucket_ms);
        if bucket > 0 {
            keys.push(key_digest("title", &[&title_no_prefix, &bucket.to_string()]));
        }
    }
    keys
}

/// 从曲目模型生成身份键集合。
pub fn identity_keys_from_track(track: &Track) -> Vec<String> {
    identity_keys_for(
        &track.title,
        &track.artists,
        &track.album,
        track.track_number,
        track.duration,
    )
}

/// 构建 `身份键 -> local_track_id` 本地索引。
///
/// 同一键可能对应多首曲目（例如同一张 SACD 的立体声 / 5.1 两套分轨）：
/// 值按「非环绕优先」再按入库顺序排序，续播时优先选立体声版本。
pub fn build_identity_map(tracks: &[Track]) -> HashMap<String, Vec<String>> {
    let mut raw: HashMap<String, Vec<(bool, usize, String)>> = HashMap::new();
    for (order, track) in tracks.iter().enumerate() {
        let multich = is_multichannel(track);
        // 兼容旧版对端：它们只发送 canonical_id，本地仍按原键收录。
        if let Some(canonical_id) = canonical_id_from_track(track) {
            raw.entry(canonical_id)
                .or_default()
                .push((multich, order, track.id.clone()));
        }
        for key in identity_keys_from_track(track) {
            raw.entry(key)
                .or_default()
                .push((multich, order, track.id.clone()));
        }
    }
    raw.into_iter()
        .map(|(key, mut items)| {
            items.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            let ids = items.into_iter().map(|(_, _, id)| id).collect();
            (key, ids)
        })
        .collect()
}

/// 指纹编码为紧凑文本（逗号分隔，6 位小数）。
pub fn encode_fingerprint(fingerprint: &[f32]) -> String {
    fingerprint
        .iter()
        .map(|v| format!("{v:.6}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 解析指纹文本；任一维非法（空 / NaN / 非有限）即整体失败。
pub fn decode_fingerprint(raw: &str) -> Option<Vec<f32>> {
    if raw.trim().is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for part in raw.split(',') {
        let v: f32 = part.trim().parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    (!out.is_empty()).then_some(out)
}

/// 指纹是否足以确认两条元数据弱键指向同一录音。
pub fn fingerprint_matches(candidate: &[f32], cached: &[f32]) -> bool {
    fingerprint_distance(candidate, cached) <= FINGERPRINT_THRESHOLD
}

/// 取出待回填曲目（只做 DB 查询，不解码音频）。
pub fn tracks_missing_identity(store: &LibraryStore, limit: usize) -> Vec<Track> {
    store.tracks_missing_identity(limit)
}

/// 计算一批身份与指纹（纯 CPU / IO，不持库锁）。
pub fn compute_backfill(tracks: Vec<Track>) -> Vec<IdentityBackfillEntry> {
    tracks
        .into_iter()
        .filter_map(|track| {
            let canonical_id = canonical_id_from_track(&track)?;
            let fingerprint = if fingerprint_eligible(&track) {
                compute_fingerprint(&track.file_path)
            } else {
                None
            };
            Some(IdentityBackfillEntry {
                local_track_id: track.id,
                canonical_id,
                fingerprint,
            })
        })
        .collect()
}

/// 把计算结果落盘（短事务，持库锁时间只覆盖写库）。
pub fn apply_backfill(store: &LibraryStore, entries: &[IdentityBackfillEntry]) -> AppResult<usize> {
    let now = chrono::Utc::now().timestamp_millis();
    for entry in entries {
        store.save_track_identity(
            &entry.local_track_id,
            &entry.canonical_id,
            MATCHED_BY_META,
            now,
        )?;
        if let Some(fingerprint) = &entry.fingerprint {
            store.save_track_fingerprint(
                &entry.local_track_id,
                &encode_fingerprint(fingerprint),
                now,
            )?;
        }
    }
    Ok(entries.len())
}

/// 在后台分批回填身份；关闭 `sync-resume` 时调用方不应触发本函数。
///
/// 只取快照和写库时短持锁，音频解码在锁外完成，避免拖住扫描 / 播放命令。
pub fn spawn_backfill(app: AppHandle, limit: usize) {
    let tracks = {
        let state = app.state::<AppState>();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        tracks_missing_identity(&library, limit)
    };
    if tracks.is_empty() {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let entries = compute_backfill(tracks);
        let state = app.state::<AppState>();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        let _ = apply_backfill(&library, &entries);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str, title: &str, artists: &[&str], duration: f64, path: &str) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artists: artists.iter().map(|s| (*s).to_string()).collect(),
            album: "Album".to_string(),
            album_id: None,
            duration,
            track_number: None,
            year: None,
            file_path: path.to_string(),
            file_size: 1_000_000,
            format: "flac".to_string(),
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
            added_at: 0,
            modified_at: 0,
            is_cue: false,
            cue_offset: None,
            cue_source: None,
            is_sacd: false,
            sacd_track_index: 0,
            sacd_area: None,
            sacd_dsd_rate: None,
            metadata_pending: false,
            iso_placeholder: false,
        }
    }

    #[test]
    fn duration_bucket_rounds_to_nearest_five_seconds() {
        assert_eq!(duration_bucket(179.9), 36);
        assert_eq!(duration_bucket(180.1), 36);
        assert_eq!(duration_bucket(182.5), 37);
        assert_eq!(duration_bucket(0.0), 0);
        assert_eq!(duration_bucket(f64::NAN), 0);
    }

    #[test]
    fn canonical_id_ignores_path_and_format() {
        let original = track(
            "path-hash-a",
            "Yesterday (Remastered)",
            &["The Beatles"],
            125.2,
            "/music/a.flac",
        );
        let moved = track(
            "path-hash-b",
            "yesterday",
            &["the beatles"],
            124.9,
            "/nas/other/01.mp3",
        );
        assert_eq!(
            canonical_id_from_track(&original),
            canonical_id_from_track(&moved),
            "重命名 / 移动目录 / 改编码后弱键应稳定"
        );
    }

    #[test]
    fn canonical_id_sorts_artists_and_rejects_missing_metadata() {
        let a = canonical_id_for("Song", &["B".into(), "A".into()], 100.0).unwrap();
        let b = canonical_id_for("Song", &["A".into(), "B".into()], 100.0).unwrap();
        assert_eq!(a, b, "艺术家顺序不应影响弱键");
        assert_eq!(canonical_id_for("  ", &[], 100.0), None);
        assert_eq!(canonical_id_for("Song", &[], 0.0), None);
    }

    #[test]
    fn build_identity_map_is_deterministic() {
        let t1 = track("z", "Song", &["Artist"], 100.0, "/z.flac");
        let t2 = track("a", "Song (Live)", &["artist"], 100.4, "/a.flac");
        let map = build_identity_map(&[t1, t2]);
        let canonical = canonical_id_for("Song", &["Artist".into()], 100.0).unwrap();
        // 同一弱键的多个本地曲目按入库顺序稳定排列（不再按 id 字典序）
        assert_eq!(map.get(&canonical), Some(&vec!["z".to_string(), "a".to_string()]));
    }

    #[test]
    fn cue_separated_titles_share_identity_keys() {
        // CUE 分轨常见「01 - 标题」；同一张碟在不同设备上可能带 / 不带前缀
        let with_prefix = identity_keys_for(
            "01 - Song",
            &["Artist".into()],
            "Album",
            Some(1),
            200.0,
        );
        let plain = identity_keys_for("Song", &["Artist".into()], "Album", Some(1), 200.0);
        assert!(with_prefix.iter().any(|k| plain.contains(k)));
    }

    #[test]
    fn disc_key_matches_when_titles_differ() {
        // 标题完全不同（"Track 01" vs 真实标题），但专辑 + 音轨号 + 时长一致
        let a = identity_keys_for("Track 01", &[], "Album", Some(1), 200.0);
        let b = identity_keys_for("真实标题", &[], "Album", Some(1), 201.0);
        assert!(a.iter().any(|k| b.contains(k)), "disc 键应命中");
    }

    #[test]
    fn sacd_multichannel_suffix_does_not_break_identity() {
        let stereo = identity_keys_for("Song", &["Artist".into()], "SACD", Some(1), 200.0);
        // normalize_text 会去掉 "[5.1]" 括号内容，两套分轨仍共享 full 键
        let multich = identity_keys_for(
            "Song [5.1]",
            &["Artist".into()],
            "SACD",
            Some(1),
            200.0,
        );
        assert!(stereo.iter().any(|k| multich.contains(k)));
    }

    #[test]
    fn identity_map_prefers_stereo_over_multichannel() {
        let mut stereo = track("s", "Song", &["Artist"], 200.0, "/sacd.iso");
        stereo.is_sacd = true;
        stereo.sacd_area = Some(crate::library::sacd::SacdArea::Stereo2ch);
        stereo.track_number = Some(1);
        let mut multich = track("m", "Song [5.1]", &["Artist"], 200.0, "/sacd.iso");
        multich.is_sacd = true;
        multich.sacd_area = Some(crate::library::sacd::SacdArea::MultiCh);
        multich.track_number = Some(1);
        let map = build_identity_map(&[multich, stereo]);
        let disc = identity_keys_for("Song", &["Artist".into()], "Album", Some(1), 200.0)
            .into_iter()
            .find(|k| k.starts_with("disc"))
            .unwrap();
        assert_eq!(map.get(&disc).unwrap().first().map(String::as_str), Some("s"));
    }

    #[test]
    fn fingerprint_text_roundtrips_and_rejects_corruption() {
        let fp = vec![0.0f32, 0.25, 0.5, 1.0];
        let encoded = encode_fingerprint(&fp);
        let decoded = decode_fingerprint(&encoded).unwrap();
        assert_eq!(decoded.len(), fp.len());
        for (a, b) in decoded.iter().zip(fp.iter()) {
            assert!((a - b).abs() < 1e-5);
        }
        assert_eq!(decode_fingerprint(""), None);
        assert_eq!(decode_fingerprint("0.1,NaN"), None);
    }

    #[test]
    fn fingerprint_matches_uses_shared_threshold() {
        let a = vec![0.1f32, 0.5, 0.9];
        let close = vec![0.12f32, 0.49, 0.88];
        let far = vec![0.9f32, 0.1, 0.1];
        assert!(fingerprint_matches(&a, &close));
        assert!(!fingerprint_matches(&a, &far));
    }

    #[test]
    fn compute_backfill_skips_unreadable_audio_without_losing_identity() {
        let tracks = vec![track(
            "t1",
            "Song",
            &["Artist"],
            120.0,
            "/definitely/missing/song.flac",
        )];
        let entries = compute_backfill(tracks);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].local_track_id, "t1");
        assert_eq!(entries[0].canonical_id.len(), 64, "sha256 hex 应为 64 字符");
        assert!(
            entries[0].fingerprint.is_none(),
            "文件不存在时只跳过指纹，身份弱键仍应保留"
        );
    }
}
