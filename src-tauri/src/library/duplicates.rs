//! 曲库重复项检测：元数据归一化匹配 + 轻量音频指纹确认。
//!
//! 设计要点：
//!  - 元数据规则：标题/艺术家归一化后相同（艺术家集合有交集）且时长差 ≤ 2 秒；
//!    专辑名只参与置信度加权，不是分组必要条件。
//!  - 指纹规则：只对「元数据候选组内」或「时长相差 ≤ 1 秒」的曲目解码，
//!    避免全库 O(n²) 解码。取每首开头 30 秒、降为单声道、按 0.5 秒窗口
//!    计算 RMS 能量包络（约 60 维），min-max 归一化后比较平均绝对差。
//!  - 解码失败 / 不支持的格式（DSD、APE 等）/ 虚拟轨（CUE、SACD、ISO 占位）
//!    自动跳过指纹，只保留元数据规则。
//!  - 候选过多时最多解码 200 首（按文件大小降序），并通过
//!    `fingerprint_limited` 告知前端结果被截断。
//!
//! 命令 `library_duplicate_groups` 由 lib.rs 注册（本模块不改 lib.rs）。

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use serde::Serialize;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use tauri::{AppHandle, Manager};

use crate::error::{AppError, AppResult};
use crate::library::models::Track;
use crate::AppState;

/// 指纹分析时长（秒）：只解码每首开头 30 秒。
const FINGERPRINT_SECONDS: f64 = 30.0;
/// 能量窗口长度（秒）：0.5 秒 → 30 秒约 60 维。
const WINDOW_SECONDS: f64 = 0.5;
/// 平均绝对差阈值：≤ 0.12 判定为同一音频。
pub const FINGERPRINT_THRESHOLD: f64 = 0.12;
/// 元数据规则允许的最大时长差（秒）。
const META_DURATION_TOLERANCE: f64 = 2.0;
/// 指纹前置过滤：时长差 ≤ 1 秒才值得解码比较。
const FINGERPRINT_DURATION_PRE_FILTER: f64 = 1.0;
/// 指纹比较时的时长差上限（秒）：覆盖元数据组内 2 秒容差。
const FINGERPRINT_DURATION_TOLERANCE: f64 = 3.0;
/// 单次检测最多解码多少首（按文件大小降序截断）。
const FINGERPRINT_MAX_TRACKS: usize = 200;
/// 指纹最少窗口数（约 4 秒音频），过短时放弃指纹。
const MIN_WINDOWS: usize = 8;
/// 时长邻域扫描时每个曲目最多比较的邻居数，避免同质时长曲库退化成 O(n²)。
const MAX_NEIGHBORS: usize = 4;

/// 归一化时视为「feat 片段起点」的 token（标点已在归一化中被移除）。
const FEAT_MARKERS: [&str; 3] = ["feat", "ft", "featuring"];

/// 重复项中的单曲精简信息（camelCase 序列化，供前端列表展示）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateTrack {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration: f64,
    pub format: String,
    pub bitrate: Option<u32>,
    pub file_size: u64,
    pub file_path: String,
}

/// 一组重复曲目。
///
/// `reason`：`"metadata"`（仅元数据命中）/ `"fingerprint"`（仅指纹命中）/
/// `"both"`（两种规则均命中）；`confidence`：0~1 简单加权。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub reason: String,
    pub confidence: f64,
    pub tracks: Vec<DuplicateTrack>,
}

/// 检测结果：分组列表 + 指纹是否因数量上限被截断。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateReport {
    pub groups: Vec<DuplicateGroup>,
    pub fingerprint_limited: bool,
}

/// 文本归一化：小写、去括号内容、去标点、压缩空白、剔除 feat 片段。
///
/// 括号覆盖中英文圆括号 / 方括号 / 书名号等常见收尾标记；括号内容整体丢弃，
/// 因此 `"Song (Live) [Remastered]"` 与 `"song"` 归一化后相同。
pub fn normalize_text(raw: &str) -> String {
    let lowered = raw.to_lowercase();
    let without_brackets = strip_bracket_content(&lowered);
    let mut cleaned = String::with_capacity(without_brackets.len());
    for ch in without_brackets.chars() {
        if ch.is_alphanumeric() {
            cleaned.push(ch);
        } else {
            // 常见标点 / 分隔符统一折叠为空格
            cleaned.push(' ');
        }
    }
    let mut out = String::new();
    for token in cleaned.split_whitespace() {
        if FEAT_MARKERS.contains(&token) {
            // feat./ft./featuring 之后属于客串艺人，标题比对时整体丢弃
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(token);
    }
    out
}

/// 去掉括号及其内部内容（支持嵌套；不配对时按普通字符处理）。
fn strip_bracket_content(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        match ch {
            '(' | '[' | '（' | '【' | '《' | '{' => {
                depth += 1;
                out.push(' ');
            }
            ')' | ']' | '）' | '】' | '》' | '}' => {
                depth = depth.saturating_sub(1);
                out.push(' ');
            }
            _ if depth > 0 => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// 艺术家集合归一化：逐个归一、去空、去重。
pub fn normalize_artists(artists: &[String]) -> HashSet<String> {
    artists
        .iter()
        .map(|a| normalize_text(a))
        .filter(|a| !a.is_empty())
        .collect()
}

/// 艺术家集合是否有交集。
///
/// 双方都无艺术家标签时无法据此排除，交给标题 + 时长决定（视为可匹配）；
/// 仅一方缺失时仍要求交集非空，避免把「有人声标签」与「无标签」硬凑成一组。
fn artists_match(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    if a.is_empty() && b.is_empty() {
        return true;
    }
    !a.is_disjoint(b)
}

/// 曲目是否可做指纹分析：虚拟分轨 / 占位条目 / 无实体文件时跳过。
pub(crate) fn fingerprint_eligible(track: &Track) -> bool {
    !track.is_cue
        && !track.is_sacd
        && !track.iso_placeholder
        && track.file_size > 0
        && track.duration > 0.0
}

/// 计算一组 RMS 包络的指纹距离（平均绝对差 + 长度差异惩罚）。
///
/// 返回 0 表示完全一致；长度不同时按差异比例附加惩罚，避免「只有几秒窗口」
/// 的极短曲目与完整曲目被误判成同一音频。
pub fn fingerprint_distance(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 1.0;
    }
    let common = a.len().min(b.len());
    let diff: f64 = a
        .iter()
        .zip(b.iter())
        .take(common)
        .map(|(x, y)| (*x as f64 - *y as f64).abs())
        .sum::<f64>()
        / common as f64;
    let longest = a.len().max(b.len());
    let length_penalty = (longest - common) as f64 / longest as f64;
    diff + length_penalty * 0.5
}

/// 并查集：把元数据命中与指纹命中的曲目合并成连通分量。
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0; n],
        }
    }

    fn find(&mut self, x: usize) -> usize {
        let mut root = x;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        // 路径压缩
        let mut cur = x;
        while self.parent[cur] != cur {
            let next = self.parent[cur];
            self.parent[cur] = root;
            cur = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
        true
    }
}

/// 检测重复项（纯逻辑，可在单测中直接调用）。
///
/// `use_fingerprint = false` 时只做元数据匹配，不读取任何音频文件。
pub fn detect_duplicates(tracks: &[Track], use_fingerprint: bool) -> DuplicateReport {
    let mut uf = UnionFind::new(tracks.len());
    let mut meta_edges: Vec<(usize, usize)> = Vec::new();

    // —— 元数据规则：标题归一后分桶，桶内两两比较 ——
    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, track) in tracks.iter().enumerate() {
        let key = normalize_text(&track.title);
        if !key.is_empty() {
            buckets.entry(key).or_default().push(idx);
        }
    }
    let artist_sets: Vec<HashSet<String>> = tracks
        .iter()
        .map(|t| normalize_artists(&t.artists))
        .collect();

    for indices in buckets.values() {
        if indices.len() < 2 {
            continue;
        }
        for i in 0..indices.len() {
            for j in (i + 1)..indices.len() {
                let (a, b) = (indices[i], indices[j]);
                if !artists_match(&artist_sets[a], &artist_sets[b]) {
                    continue;
                }
                if (tracks[a].duration - tracks[b].duration).abs() > META_DURATION_TOLERANCE {
                    continue;
                }
                uf.union(a, b);
                meta_edges.push((a, b));
            }
        }
    }

    // —— 指纹规则：只解码候选，最后与元数据结果合并 ——
    let mut fingerprint_limited = false;
    let mut fp_edges: Vec<(usize, usize)> = Vec::new();
    if use_fingerprint {
        let mut candidates = fingerprint_candidates(tracks, &meta_edges);
        // 文件越大通常品质越高：截断时优先保留大文件
        candidates.sort_by(|&a, &b| tracks[b].file_size.cmp(&tracks[a].file_size));
        if candidates.len() > FINGERPRINT_MAX_TRACKS {
            candidates.truncate(FINGERPRINT_MAX_TRACKS);
            fingerprint_limited = true;
        }

        let fingerprints: Vec<(usize, Vec<f32>)> = candidates
            .into_iter()
            .filter_map(|idx| compute_fingerprint(&tracks[idx].file_path).map(|fp| (idx, fp)))
            .collect();

        for i in 0..fingerprints.len() {
            for j in (i + 1)..fingerprints.len() {
                let (a, va) = &fingerprints[i];
                let (b, vb) = &fingerprints[j];
                if (tracks[*a].duration - tracks[*b].duration).abs()
                    > FINGERPRINT_DURATION_TOLERANCE
                {
                    continue;
                }
                if fingerprint_distance(va, vb) <= FINGERPRINT_THRESHOLD {
                    uf.union(*a, *b);
                    fp_edges.push((*a, *b));
                }
            }
        }
    }

    // —— 汇总连通分量 ——
    let roots: Vec<usize> = (0..tracks.len()).map(|i| uf.find(i)).collect();
    let mut components: HashMap<usize, Vec<usize>> = HashMap::new();
    for (idx, &root) in roots.iter().enumerate() {
        components.entry(root).or_default().push(idx);
    }

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    for (&root, members) in components.iter() {
        if members.len() < 2 {
            continue;
        }
        let has_meta = meta_edges
            .iter()
            .any(|&(a, b)| roots[a] == root && roots[b] == root);
        let has_fp = fp_edges
            .iter()
            .any(|&(a, b)| roots[a] == root && roots[b] == root);
        let reason = match (has_meta, has_fp) {
            (true, true) => "both",
            (true, false) => "metadata",
            (false, true) => "fingerprint",
            (false, false) => continue,
        };

        // 组内按文件大小降序：大文件通常为无损母带，便于用户优先保留
        let mut members = members.clone();
        members.sort_by(|&a, &b| {
            tracks[b]
                .file_size
                .cmp(&tracks[a].file_size)
                .then_with(|| tracks[a].id.cmp(&tracks[b].id))
        });

        let confidence = match (has_meta, has_fp) {
            (true, true) => 1.0,
            // 专辑名只做加权：同专辑的纯元数据命中置信度略高
            (true, false) => {
                if same_album(tracks, &members) {
                    0.7
                } else {
                    0.6
                }
            }
            (false, true) => 0.4,
            (false, false) => 0.0,
        };

        groups.push(DuplicateGroup {
            reason: reason.to_string(),
            confidence,
            tracks: members
                .iter()
                .map(|&idx| to_duplicate_track(&tracks[idx]))
                .collect(),
        });
    }

    // 结果按置信度降序，其次按组内首曲（最大文件）大小降序
    groups.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let sa = a.tracks.first().map(|t| t.file_size).unwrap_or(0);
                let sb = b.tracks.first().map(|t| t.file_size).unwrap_or(0);
                sb.cmp(&sa)
            })
    });

    DuplicateReport {
        groups,
        fingerprint_limited,
    }
}

/// 挑选指纹候选：元数据候选组成员 + 时长邻近（≤ 1 秒）的曲目。
fn fingerprint_candidates(tracks: &[Track], meta_edges: &[(usize, usize)]) -> Vec<usize> {
    let mut marked = vec![false; tracks.len()];
    for &(a, b) in meta_edges {
        marked[a] = true;
        marked[b] = true;
    }

    let eligible: Vec<bool> = tracks.iter().map(fingerprint_eligible).collect();
    let mut order: Vec<usize> = (0..tracks.len())
        .filter(|&i| eligible[i] && tracks[i].duration > 0.0)
        .collect();
    order.sort_by(|&a, &b| {
        tracks[a]
            .duration
            .partial_cmp(&tracks[b].duration)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    for pos in 0..order.len() {
        let i = order[pos];
        let mut checked = 0usize;
        for &j in order.iter().skip(pos + 1) {
            if tracks[j].duration - tracks[i].duration > FINGERPRINT_DURATION_PRE_FILTER {
                break;
            }
            marked[i] = true;
            marked[j] = true;
            checked += 1;
            if checked >= MAX_NEIGHBORS {
                break;
            }
        }
    }

    (0..tracks.len())
        .filter(|&i| marked[i] && eligible[i])
        .collect()
}

/// 组内专辑名是否一致（归一化后非空且全部相同），用于置信度加权。
fn same_album(tracks: &[Track], members: &[usize]) -> bool {
    let Some(&first) = members.first() else {
        return false;
    };
    let album = normalize_text(&tracks[first].album);
    if album.is_empty() {
        return false;
    }
    members
        .iter()
        .all(|&idx| normalize_text(&tracks[idx].album) == album)
}

fn to_duplicate_track(track: &Track) -> DuplicateTrack {
    DuplicateTrack {
        id: track.id.clone(),
        title: track.title.clone(),
        artists: track.artists.clone(),
        album: track.album.clone(),
        duration: track.duration,
        format: track.format.clone(),
        bitrate: track.bitrate,
        file_size: track.file_size,
        file_path: track.file_path.clone(),
    }
}

/// 解码开头 30 秒并生成 RMS 能量包络指纹。
///
/// 不支持的格式 / 解码失败 / 过短或恒定响度音频一律返回 `None`，
/// 调用方据此退化为纯元数据判定。
pub(crate) fn compute_fingerprint(path: &str) -> Option<Vec<f32>> {
    let file = File::open(path).ok()?;
    let stream = MediaSourceStream::new(
        Box::new(file),
        MediaSourceStreamOptions {
            buffer_len: 128 * 1024,
        },
    );

    let mut hint = Hint::new();
    if let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ext.to_ascii_lowercase());
    }

    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;

    let track = format.default_track(TrackType::Audio)?;
    let track_id = track.id;
    let params = track.codec_params.clone()?;
    let audio_params = params.audio()?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .ok()?;

    let sample_rate = audio_params.sample_rate.unwrap_or(44_100).max(8_000);
    let window_len = ((sample_rate as f64) * WINDOW_SECONDS).round().max(1.0) as u64;
    let max_frames = (sample_rate as f64 * FINGERPRINT_SECONDS) as u64;
    let total_windows = (FINGERPRINT_SECONDS / WINDOW_SECONDS).round() as usize;

    let mut windows: Vec<f32> = Vec::with_capacity(total_windows);
    let mut sum_sq = 0f64;
    let mut window_samples = 0u64;
    let mut frames_seen = 0u64;
    let mut buf: Vec<i16> = Vec::new();

    'outer: loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            // symphonia 0.6 用 Ok(None) 表示正常 EOF
            Ok(None) => break,
            Err(SymphoniaError::IoError(ref e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            // 单包损坏不应放弃整首
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        };
        let count = decoded.samples_interleaved();
        let frames = decoded.frames();
        if count == 0 || frames == 0 {
            continue;
        }
        let channels = (count / frames).max(1);
        buf.resize(count, 0);
        decoded.copy_to_slice_interleaved::<i16, _>(&mut buf);

        for frame in buf.chunks_exact(channels) {
            // 多声道简单平均降为单声道
            let sum: i32 = frame.iter().map(|&s| s as i32).sum();
            let mono = sum as f64 / channels as f64;
            sum_sq += mono * mono;
            window_samples += 1;
            frames_seen += 1;

            if window_samples >= window_len {
                windows.push((sum_sq / window_samples as f64).sqrt() as f32);
                sum_sq = 0.0;
                window_samples = 0;
                if windows.len() >= total_windows {
                    break 'outer;
                }
            }
            if frames_seen >= max_frames {
                break 'outer;
            }
        }
    }

    // 尾部不足一个完整窗口时，只要过半仍补一维（短曲目尽量保留信息）
    if windows.len() < total_windows && window_samples >= window_len / 2 {
        windows.push((sum_sq / window_samples as f64).sqrt() as f32);
    }

    if windows.len() < MIN_WINDOWS {
        return None;
    }
    if !normalize_envelope(&mut windows) {
        return None;
    }
    Some(windows)
}

/// min-max 归一化能量包络；动态范围过小（静音 / 恒定响度）时返回 false。
fn normalize_envelope(windows: &mut [f32]) -> bool {
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    for &v in windows.iter() {
        if v.is_finite() {
            min = min.min(v);
            max = max.max(v);
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return false;
    }
    let span = max - min;
    if span < 1e-4 {
        return false;
    }
    for v in windows.iter_mut() {
        *v = (*v - min) / span;
    }
    true
}

/// 检测曲库重复项：在阻塞线程池执行，避免解码占满异步运行时。
///
/// 前端调用：`invoke("library_duplicate_groups", { useFingerprint: true })`。
#[tauri::command]
pub async fn library_duplicate_groups(
    app: AppHandle,
    use_fingerprint: bool,
) -> AppResult<DuplicateReport> {
    tauri::async_runtime::spawn_blocking(move || -> AppResult<DuplicateReport> {
        // 只在取快照时持锁（锁守卫在该语句结束时释放），解码阶段不阻塞其它曲库命令
        let state = app.state::<AppState>();
        let tracks = state
            .library
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tracks()?;
        Ok(detect_duplicates(&tracks, use_fingerprint))
    })
    .await
    .map_err(|e| AppError::Library(format!("重复项检测线程异常: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造测试曲目（字段全量填充，避免依赖 Default）。
    fn track(
        id: &str,
        title: &str,
        artists: &[&str],
        album: &str,
        duration: f64,
        file_size: u64,
    ) -> Track {
        Track {
            id: id.to_string(),
            title: title.to_string(),
            artists: artists.iter().map(|s| s.to_string()).collect(),
            album: album.to_string(),
            album_id: None,
            duration,
            track_number: None,
            year: None,
            file_path: format!("/music/{id}.flac"),
            file_size,
            format: "flac".to_string(),
            bitrate: Some(1000),
            sample_rate: Some(44_100),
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
    fn normalize_strips_brackets_punctuation_and_feat() {
        assert_eq!(normalize_text("  Hello   World  "), "hello world");
        assert_eq!(normalize_text("Song Name (Live) [Remastered]"), "song name");
        assert_eq!(normalize_text("Song Name（现场版）【限定】"), "song name");
        assert_eq!(normalize_text("Song---Name!!"), "song name");
        assert_eq!(normalize_text("Song feat. Guest"), "song");
        assert_eq!(normalize_text("Song ft. Guest"), "song");
        assert_eq!(normalize_text("Song featuring Guest"), "song");
    }

    #[test]
    fn normalize_artists_dedup_and_strip_feat() {
        let set = normalize_artists(&[
            "A feat. B".to_string(),
            " a ".to_string(),
            "   ".to_string(),
        ]);
        assert_eq!(set.len(), 1);
        assert!(set.contains("a"));
    }

    #[test]
    fn metadata_group_merges_same_title_and_artist() {
        let tracks = vec![
            track(
                "1",
                "Yesterday (Remastered)",
                &["The Beatles"],
                "Album A",
                125.0,
                10_000_000,
            ),
            track(
                "2",
                "yesterday",
                &["the beatles", "Paul"],
                "Album B",
                126.5,
                4_000_000,
            ),
            // 同标题但艺术家无交集：不应并入
            track("3", "Yesterday", &["Other"], "Album C", 125.2, 5_000_000),
            // 同标题同艺术家但时长差 > 2 秒：不应并入
            track(
                "4",
                "Yesterday",
                &["The Beatles"],
                "Album A",
                140.0,
                6_000_000,
            ),
        ];

        let report = detect_duplicates(&tracks, false);
        assert!(!report.fingerprint_limited);
        assert_eq!(report.groups.len(), 1);

        let group = &report.groups[0];
        assert_eq!(group.reason, "metadata");
        assert_eq!(group.tracks.len(), 2);
        assert!(group.confidence >= 0.6 && group.confidence <= 0.7);
        // 组内按文件大小降序
        assert_eq!(group.tracks[0].id, "1");
        assert_eq!(group.tracks[1].id, "2");
        assert!(group.tracks.iter().all(|t| t.id != "3" && t.id != "4"));
    }

    #[test]
    fn fingerprint_distance_zero_for_identical_and_large_for_different() {
        let a = [0.1f32, 0.5, 0.9, 0.3, 0.6];
        assert_eq!(fingerprint_distance(&a, &a), 0.0);

        let b = [0.9f32, 0.1, 0.1, 0.9, 0.1];
        assert!(fingerprint_distance(&a, &b) > FINGERPRINT_THRESHOLD);
    }
}
