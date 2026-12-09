//! 曲库领域模型（与前端 src/types/track.ts 一一对应，camelCase 序列化）

use serde::{Deserialize, Serialize};

use super::sacd::SacdArea;

/// 由扩展名推断编码名（ffprobe 不可用时的兜底）。
///
/// `codec` 字段过去只在 bitrate/sample_rate 缺失时才探测，正常 FLAC/MP3
/// 永远为 NULL。这里给出与扩展名对应的常用编码名，保证前端格式列可用；
/// ffprobe / DTS 探测拿到的精确值优先，不会被此处的推断覆盖。
pub(crate) fn codec_from_format(format: &str) -> String {
    match format.to_ascii_lowercase().as_str() {
        "mp3" => "mp3",
        "flac" => "flac",
        "wav" | "wave" => "pcm",
        "ogg" | "oga" => "vorbis",
        "opus" => "opus",
        "aac" | "m4a" => "aac",
        "aif" | "aiff" | "aifc" | "au" | "snd" => "pcm",
        "caf" => "pcm",
        "wma" => "wma",
        "ape" => "ape",
        "wv" => "wavpack",
        "tta" => "tta",
        "tak" => "tak",
        "dsf" | "dff" => "dsd",
        "dts" | "thd" | "mlp" => "dts",
        other => other,
    }
    .to_string()
}

/// 单曲
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    #[serde(rename = "albumId")]
    pub album_id: Option<String>,
    /// 时长（秒）
    pub duration: f64,
    #[serde(rename = "trackNumber")]
    pub track_number: Option<u32>,
    pub year: Option<u32>,
    #[serde(rename = "filePath")]
    pub file_path: String,
    #[serde(rename = "fileSize")]
    pub file_size: u64,
    pub format: String,
    pub bitrate: Option<u32>,
    #[serde(rename = "sampleRate")]
    pub sample_rate: Option<u32>,
    /// 音频编码名（ffprobe codec_name，如 flac/mp3/dts），用于 DTS 子类型识别与编码级分级
    #[serde(rename = "codec", default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// 编码 profile（ffprobe profile，如 "DTS-HD MA" / "DTS-HD HRA" / "DTS"），区分 DTS 无损母带与有损核心
    #[serde(rename = "codecProfile", default, skip_serializing_if = "Option::is_none")]
    pub codec_profile: Option<String>,
    /// 用户星级评分（0~5；NULL = 未评分），与收藏并列的用户标记
    #[serde(rename = "rating", default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    /// 流派（标签 ID3v2:TCON / Vorbis:GENRE）
    #[serde(rename = "genre", default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    /// 作曲者（标签 TCOM / COMPOSER）
    #[serde(rename = "composer", default, skip_serializing_if = "Option::is_none")]
    pub composer: Option<String>,
    /// 碟号（多碟专辑的 disc number）
    #[serde(rename = "discNumber", default, skip_serializing_if = "Option::is_none")]
    pub disc_number: Option<u32>,
    #[serde(rename = "hasCover")]
    pub has_cover: bool,
    /// ReplayGain 归一化增益（dB；NULL 表示尚无增益数据，播放时触发分析计算）
    #[serde(rename = "replaygainDb", skip_serializing_if = "Option::is_none")]
    pub replaygain_db: Option<f32>,
    /// ReplayGain 峰值（线性，0..1；防削波限制用）
    #[serde(rename = "replaygainPeak", skip_serializing_if = "Option::is_none")]
    pub replaygain_peak: Option<f32>,
    /// ReplayGain 专辑级增益（dB；整专辑播放模式优先使用）
    #[serde(rename = "replaygainAlbumDb", skip_serializing_if = "Option::is_none")]
    pub replaygain_album_db: Option<f32>,
    /// ReplayGain 专辑级峰值
    #[serde(rename = "replaygainAlbumPeak", skip_serializing_if = "Option::is_none")]
    pub replaygain_album_peak: Option<f32>,
    /// 入库时间（Unix 秒）
    #[serde(rename = "addedAt")]
    pub added_at: i64,
    /// 文件修改时间（Unix 秒），用于增量扫描
    #[serde(rename = "modifiedAt")]
    pub modified_at: i64,
    /// 是否为 CUE 分轨曲目（整盘镜像中的某一轨）
    #[serde(rename = "isCue", skip_serializing_if = "is_false")]
    pub is_cue: bool,
    /// CUE 分轨在镜像文件中的起始偏移（秒）；非 CUE 曲目为 None
    #[serde(rename = "cueOffset", skip_serializing_if = "Option::is_none")]
    pub cue_offset: Option<f64>,
    /// CUE 分轨的来源文件（.cue 绝对路径）；非 CUE 曲目为 None。
    /// 删除 .cue 但保留被引用音频时，凭此字段判定虚拟分轨应一并移除，
    /// 避免残留「幽灵」条目（其 file_path 指向被引用音频，按旧逻辑不会被识别为已删除）。
    #[serde(rename = "cueSource", default, skip_serializing_if = "Option::is_none")]
    pub cue_source: Option<String>,
    // —— SACD ISO 分轨字段（与 CUE 同构的虚拟分轨）——
    #[serde(rename = "isSacd", default)]
    pub is_sacd: bool,
    #[serde(rename = "sacdTrackIndex", default)]
    pub sacd_track_index: u32,
    #[serde(rename = "sacdArea", default, skip_serializing_if = "Option::is_none")]
    pub sacd_area: Option<SacdArea>,
    #[serde(rename = "sacdDsdRate", default, skip_serializing_if = "Option::is_none")]
    pub sacd_dsd_rate: Option<String>,
    /// v6 两阶段懒加载：true = 轻量占位轨道（仅文件名/路径/大小已就绪，
    /// 元数据 / 封面 / CUE / SACD 尚未解析，待播放或后台异步补解析）
    #[serde(rename = "metadataPending", default, skip_serializing_if = "is_false")]
    pub metadata_pending: bool,
    /// v6 SACD ISO 占位：真实 ISO 文件尚未解析成虚拟分轨时的占位条目
    #[serde(rename = "isoPlaceholder", default, skip_serializing_if = "is_false")]
    pub iso_placeholder: bool,
}

/// 标签编辑器提交的一批字段值。
///
/// None 表示「该字段不在本次编辑范围内」；字段是否应用由前端传来的 fields 决定，
/// 因此 Option 的 None 也能表达「清空可选字段」（字段在 fields 中但值为 null）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagPatch {
    pub title: Option<String>,
    pub artists: Option<Vec<String>>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    #[serde(rename = "discNumber")]
    pub disc_number: Option<u32>,
    #[serde(rename = "trackNumber")]
    pub track_number: Option<u32>,
    pub year: Option<u32>,
}

/// 整碟镜像判定键：(所在目录, 去掉扩展名的文件名)
///
/// 同一张碟往往有多个镜像副本（同一目录下同基名、不同扩展名，如
/// `Album.flac` / `Album.ape`），CUE 只引用其中之一。这些副本描述的是同一张碟，
/// 若都以普通曲目入库，会与 CUE 分轨重复。
///
/// 路径分隔符统一为 `/`；Windows / macOS 文件系统不区分大小写，键统一转小写，
/// Linux 区分大小写则保持原样，避免误伤 `Album.flac` 与 `album.flac` 这类共存文件。
pub fn disc_key(file_path: &str) -> Option<(String, String)> {
    let norm = file_path.replace('\\', "/");
    let name = norm.rsplit('/').next().unwrap_or_default();
    if name.is_empty() {
        return None;
    }
    let dir = match norm.rfind('/') {
        Some(idx) => &norm[..idx],
        None => "",
    };
    // 去掉最后一个扩展名（`.` 在开头时不算扩展名，如 `.hidden`）
    let stem = match name.rfind('.') {
        Some(idx) if idx > 0 => &name[..idx],
        _ => name,
    };
    Some((norm_case(dir), norm_case(stem)))
}

/// 平台相关的大小写归一（Linux 区分大小写，其余不区分）
fn norm_case(s: &str) -> String {
    if cfg!(target_os = "linux") {
        s.to_string()
    } else {
        s.to_lowercase()
    }
}

/// serde skip 辅助：值为 false 时不序列化 isCue 字段
fn is_false(v: &bool) -> bool {
    !*v
}

///
/// 专辑稳定 ID：`album:<专辑名>:<主艺术家>`。
/// 扫描入库与专辑聚合必须共用此规则，保证 Track.album_id 与 Album.id 一致、
/// 前端按 albumId 过滤曲目与后端封面聚合都能命中。
pub fn album_id_of(album: &str, first_artist: &str) -> String {
    format!("album:{}:{}", album, first_artist)
}

/// CUE 分轨专辑的稳定 ID：在「专辑名」基础上叠加 CUE 所在目录指纹。
///
/// 这样同一 CUE 文件内的所有分轨（共享同一目录）仍聚合为一张专辑；
/// 但同名 CUE 专辑位于不同目录（例如两个镜像 / 备份根目录）时会产生不同 ID，
/// 不再被折叠为一张 —— 修复「单目录扫描全有、双目录扫描部分缺失」的深层根因
/// （旧版 `album_id` 仅按专辑名聚合，跨根同名 CUE 专辑会合并成一张）。
pub fn cue_album_id(album: &str, cue_dir: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(cue_dir.as_bytes());
    let d: String = hasher
        .finalize()
        .iter()
        .take(6)
        .map(|b| format!("{:02x}", b))
        .collect();
    format!("album:{}:{}", album, d)
}

/// 专辑（聚合视图）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Album {
    pub id: String,
    pub name: String,
    pub artists: Vec<String>,
    pub year: Option<u32>,
    #[serde(rename = "trackCount")]
    pub track_count: u32,
    #[serde(rename = "hasCover")]
    pub has_cover: bool,
    /// 是否为 CUE 分轨专辑
    #[serde(rename = "isCue")]
    pub is_cue: bool,
    /// 是否为 SACD ISO 分轨专辑
    #[serde(rename = "isSacd")]
    pub is_sacd: bool,
}

/// 歌手（聚合视图）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(rename = "albumCount")]
    pub album_count: u32,
    #[serde(rename = "trackCount")]
    pub track_count: u32,
}

/// 歌单
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "trackIds")]
    pub track_ids: Vec<String>,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
    #[serde(rename = "isSystem")]
    pub is_system: bool,
    /// 智能歌单标记：true = 曲目由 ruleJson 规则动态求值生成
    #[serde(rename = "isSmart", default, skip_serializing_if = "is_false")]
    pub is_smart: bool,
    /// 智能歌单规则（JSON 字符串，前端解析求值）；普通歌单为 None
    #[serde(rename = "ruleJson", default, skip_serializing_if = "Option::is_none")]
    pub rule_json: Option<String>,
}

/// 扫描进度
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanProgress {
    pub stage: ScanStage,
    pub processed: u32,
    pub total: u32,
    #[serde(rename = "currentPath")]
    pub current_path: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanStage {
    Idle,
    Discovering,
    Parsing,
    Writing,
    /// 后台补解析阶段（扫描已结束，线程继续解析占位条目的元数据 / CUE / SACD 分轨）
    Backfilling,
    Done,
    Failed,
}

/// 曲库统计
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryStats {
    #[serde(rename = "trackCount")]
    pub track_count: u32,
    #[serde(rename = "albumCount")]
    pub album_count: u32,
    #[serde(rename = "artistCount")]
    pub artist_count: u32,
    /// 曲库总时长（秒）
    #[serde(rename = "totalDuration")]
    pub total_duration: f64,
    #[serde(rename = "lastScanAt")]
    pub last_scan_at: Option<i64>,
}

/// 最近播放条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentEntry {
    #[serde(rename = "trackId")]
    pub track_id: String,
    /// 最近一次播放时间（Unix 秒）
    #[serde(rename = "playedAt")]
    pub played_at: i64,
}
