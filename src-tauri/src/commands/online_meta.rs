//! 在线元数据补全与在线流派目录（数据源：MusicBrainz / Cover Art Archive）
//!
//! - `metadata_search_online`：按曲目标题 + 艺术家（+ 专辑）检索 MusicBrainz 录音，
//!   返回可应用的候选（专辑 / 年份 / 流派 / 厂牌 / 封面 URL 等，缺失字段一律为 None）；
//! - `metadata_apply_online`：把用户勾选的字段写回音频标签与曲库，复用标签编辑器的
//!   写标签流程（`persist::write_tag_patch` → `library.update_track_tags` →
//!   清 override → 刷新播放器 → emit `library://tracks-resolved`）；
//!   虚拟轨（CUE / SACD / ISO 占位）只写曲库；可选把候选封面嵌入音频文件；
//! - `genre_catalog`：MusicBrainz 全量流派目录，进程内缓存 24 小时。
//!
//! MusicBrainz 官方要求同一客户端每秒最多一次请求，且 User-Agent 可联系；
//! 所有对 musicbrainz.org 的请求经 [`MB_GATE`] 串行并保持 ≥1100ms 间隔，
//! Cover Art Archive 的图片下载不占用该限流。

use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::cover;
use crate::error::{AppError, AppResult};
use crate::library::models::TagPatch;
use crate::library::persist;
use crate::AppState;

/// MusicBrainz 要求可联系的 User-Agent（应用名 / 版本 / 联系地址）
const MB_USER_AGENT: &str = "TPlayer/2.0.7 ( https://tplayer.gleckes.cn )";
/// 录音检索接口
const MB_RECORDING_SEARCH: &str = "https://musicbrainz.org/ws/2/recording";
/// 流派目录接口
const MB_GENRE_ALL: &str = "https://musicbrainz.org/ws/2/genre/all";
/// 同一 IP 的请求间隔下限（官方建议约 1 秒，留 100ms 余量）
const MB_MIN_INTERVAL: Duration = Duration::from_millis(1100);
/// 流派目录缓存有效期
const GENRE_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// 单张在线封面大小上限
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;

/// 进程级限流闸门：记录上一次 musicbrainz.org 请求结束的时间。
/// 持锁完成「等待 + 发请求」，保证任意两个请求之间至少间隔 [`MB_MIN_INTERVAL`]。
static MB_GATE: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

// ---- 数据模型 -------------------------------------------------------------

/// 在线候选曲目（字段缺失用 None 表达，不编造数据）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineCandidate {
    /// MusicBrainz recording id
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub year: Option<i32>,
    pub genres: Vec<String>,
    pub label: Option<String>,
    pub duration_ms: Option<u64>,
    pub score: Option<f64>,
    /// Cover Art Archive 封面地址（仅当候选带 release id 时有值）
    pub cover_url: Option<String>,
}

/// 在线应用字段：只有非 None 的字段会写入标签与曲库
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineApplyFields {
    pub title: Option<String>,
    pub artists: Option<Vec<String>>,
    pub album: Option<String>,
    pub year: Option<i32>,
    pub genre: Option<String>,
}

/// 在线应用结果
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataApplyResult {
    pub track: crate::library::models::Track,
    /// tag = 已写入音频标签；fallback = 仅写曲库（虚拟轨 / 格式不支持 / 写入失败）
    pub target: String,
    /// 中文说明（写入位置 / 封面结果 / 降级原因）
    pub detail: String,
    /// 封面是否成功嵌入音频文件
    pub cover_saved: bool,
}

// ---- MusicBrainz JSON -----------------------------------------------------

#[derive(Debug, Deserialize)]
struct MbSearchResponse {
    #[serde(default)]
    recordings: Vec<MbRecording>,
}

#[derive(Debug, Deserialize)]
struct MbRecording {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    length: Option<u64>,
    #[serde(default)]
    score: Option<f64>,
    #[serde(default, rename = "artist-credit")]
    artist_credit: Vec<MbArtistCredit>,
    #[serde(default)]
    releases: Vec<MbRelease>,
    #[serde(default)]
    genres: Vec<MbGenre>,
    #[serde(default)]
    tags: Vec<MbTag>,
}

#[derive(Debug, Deserialize)]
struct MbArtistCredit {
    #[serde(default)]
    name: String,
    #[serde(default)]
    artist: Option<MbArtist>,
}

#[derive(Debug, Deserialize)]
struct MbArtist {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct MbRelease {
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default, rename = "release-group")]
    release_group: Option<MbReleaseGroup>,
    #[serde(default, rename = "label-info")]
    label_info: Vec<MbLabelInfo>,
}

#[derive(Debug, Deserialize)]
struct MbReleaseGroup {
    #[serde(default)]
    genres: Vec<MbGenre>,
    #[serde(default)]
    tags: Vec<MbTag>,
}

#[derive(Debug, Deserialize)]
struct MbLabelInfo {
    #[serde(default)]
    label: Option<MbLabel>,
}

#[derive(Debug, Deserialize)]
struct MbLabel {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct MbGenre {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct MbTag {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct MbGenrePage {
    #[serde(default)]
    genres: Vec<MbGenre>,
}

impl MbSearchResponse {
    fn into_candidates(self) -> Vec<OnlineCandidate> {
        self.recordings
            .into_iter()
            .filter_map(MbRecording::into_candidate)
            .collect()
    }
}

impl MbRecording {
    /// 一条 recording → 一条候选；无 id / 标题的条目直接丢弃（不编造数据）。
    fn into_candidate(self) -> Option<OnlineCandidate> {
        let MbRecording {
            id,
            title,
            length,
            score,
            artist_credit,
            releases,
            genres,
            tags,
        } = self;

        let id = id.trim().to_string();
        let title = title.trim().to_string();
        if id.is_empty() || title.is_empty() {
            return None;
        }

        let artists = dedup_names(artist_credit.into_iter().map(|credit| {
            if credit.name.trim().is_empty() {
                credit.artist.map(|a| a.name).unwrap_or_default()
            } else {
                credit.name
            }
        }));

        let release = releases.into_iter().next();

        let album = release
            .as_ref()
            .map(|r| r.title.trim().to_string())
            .filter(|name| !name.is_empty());

        let year = release
            .as_ref()
            .and_then(|r| r.date.as_deref())
            .and_then(year_from_date);

        // 流派优先级：release-group.genres → recording.genres → release-group.tags → recording.tags
        let release_group_genres = release
            .as_ref()
            .and_then(|r| r.release_group.as_ref())
            .map(|rg| dedup_names(rg.genres.iter().map(|g| g.name.as_str())))
            .unwrap_or_default();
        let release_group_tags = release
            .as_ref()
            .and_then(|r| r.release_group.as_ref())
            .map(|rg| dedup_names(rg.tags.iter().map(|t| t.name.as_str())))
            .unwrap_or_default();
        let recording_genres = dedup_names(genres.iter().map(|g| g.name.as_str()));
        let recording_tags = dedup_names(tags.iter().map(|t| t.name.as_str()));
        let genre_list = [
            release_group_genres,
            recording_genres,
            release_group_tags,
            recording_tags,
        ]
        .into_iter()
        .find(|list| !list.is_empty())
        .unwrap_or_default();

        let label = release
            .as_ref()
            .and_then(|r| r.label_info.first())
            .and_then(|info| info.label.as_ref())
            .map(|l| l.name.trim().to_string())
            .filter(|name| !name.is_empty());

        let cover_url = release
            .as_ref()
            .map(|r| r.id.trim())
            .filter(|release_id| !release_id.is_empty())
            .map(|release_id| {
                format!("https://coverartarchive.org/release/{release_id}/front-500")
            });

        Some(OnlineCandidate {
            id,
            title,
            artists,
            album,
            year,
            genres: genre_list,
            label,
            duration_ms: length.filter(|ms| *ms > 0),
            score,
            cover_url,
        })
    }
}

/// 去空、去重（忽略大小写），保留原始顺序
fn dedup_names<I>(names: I) -> Vec<String>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.as_ref().trim();
        if name.is_empty() {
            continue;
        }
        if out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            continue;
        }
        out.push(name.to_string());
    }
    out
}

/// MusicBrainz 日期（"2005-11-01" / "2005"）→ 年份
fn year_from_date(date: &str) -> Option<i32> {
    let year = date.split('-').next()?.trim();
    if year.len() != 4 {
        return None;
    }
    year.parse::<i32>().ok().filter(|value| *value > 0)
}

// ---- Lucene 查询 ----------------------------------------------------------

/// 转义 Lucene 查询语法字符（与 Lucene `QueryParser.escape` 的字符集一致）。
fn escape_lucene(input: &str) -> String {
    const SPECIAL: &[char] = &[
        '\\', '+', '-', '!', '(', ')', ':', '^', '[', ']', '"', '{', '}', '~', '*', '?', '|', '&',
        '/',
    ];
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if SPECIAL.contains(&ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// 拼装检索表达式：标题必填，艺术家与专辑可选（占位文本「未知艺术家」不参与检索）
fn build_query(title: &str, artist: &str, album: Option<&str>) -> String {
    let mut parts = vec![format!("recording:\"{}\"", escape_lucene(title.trim()))];
    let artist = artist.trim();
    if !artist.is_empty() && artist != "未知艺术家" {
        parts.push(format!("artist:\"{}\"", escape_lucene(artist)));
    }
    if let Some(album) = album.map(str::trim).filter(|value| !value.is_empty()) {
        parts.push(format!("release:\"{}\"", escape_lucene(album)));
    }
    parts.join(" AND ")
}

// ---- 网络访问 -------------------------------------------------------------

fn mb_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(MB_USER_AGENT)
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| AppError::Library(format!("无法初始化 MusicBrainz 网络客户端：{e}")))
}

/// 限流后请求 MusicBrainz JSON 接口。
async fn mb_get_json(client: &reqwest::Client, url: reqwest::Url) -> AppResult<serde_json::Value> {
    let mut gate = MB_GATE.lock().await;
    if let Some(previous) = *gate {
        let elapsed = previous.elapsed();
        if elapsed < MB_MIN_INTERVAL {
            tokio::time::sleep(MB_MIN_INTERVAL - elapsed).await;
        }
    }
    let response = client.get(url).send().await;
    // 无论成功与否都记录本次请求时间，避免失败后立刻重试造成连续请求
    *gate = Some(Instant::now());
    drop(gate);

    let response = response.map_err(|e| AppError::Library(format!("MusicBrainz 请求失败：{e}")))?;
    let status = response.status();
    if !status.is_success() {
        return Err(AppError::Library(format!(
            "MusicBrainz 返回异常状态：{status}"
        )));
    }
    response
        .json::<serde_json::Value>()
        .await
        .map_err(|e| AppError::Library(format!("MusicBrainz 响应解析失败：{e}")))
}

/// 在线封面下载只允许 Cover Art Archive 及其归档存储跳转目标
fn cover_host_allowed(host: &str) -> bool {
    host == "coverartarchive.org"
        || host.ends_with(".coverartarchive.org")
        || host == "archive.org"
        || host.ends_with(".archive.org")
}

fn cover_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(MB_USER_AGENT)
        .timeout(Duration::from_secs(15))
        // 逐跳校验重定向，防止被引到内网 / 任意主机
        .redirect(crate::security::image_redirect_policy(cover_host_allowed))
        .build()
        .map_err(|e| AppError::Library(format!("无法初始化封面下载客户端：{e}")))
}

/// 下载封面字节（HTTPS + 主机白名单 + 大小上限 + 图片魔数由 security::fetch_image 校验）
async fn download_cover(url: &str) -> AppResult<Vec<u8>> {
    let client = cover_client()?;
    crate::security::fetch_image(&client, url, cover_host_allowed, MAX_COVER_BYTES)
        .await
        .map_err(|e| AppError::Library(format!("封面下载失败：{e}")))
}

/// MusicBrainz 录音检索
async fn search_musicbrainz(
    title: &str,
    artist: &str,
    album: Option<&str>,
) -> AppResult<Vec<OnlineCandidate>> {
    let client = mb_client()?;
    let mut url = reqwest::Url::parse(MB_RECORDING_SEARCH)
        .map_err(|e| AppError::Library(format!("MusicBrainz 检索地址无效：{e}")))?;
    url.query_pairs_mut()
        .append_pair("query", &build_query(title, artist, album))
        .append_pair("fmt", "json")
        .append_pair("limit", "5");
    let json = mb_get_json(&client, url).await?;
    let parsed: MbSearchResponse = serde_json::from_value(json)
        .map_err(|e| AppError::Library(format!("MusicBrainz 检索结果解析失败：{e}")))?;
    Ok(parsed.into_candidates())
}

/// 流派目录：去空、去重（忽略大小写）、按字典序排序
fn normalize_genres(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = names
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    out.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

/// 类型流派目录缓存：(取回时刻, 流派列表)。
type GenreCache = (Instant, Vec<String>);

fn genre_cache() -> &'static Mutex<Option<GenreCache>> {
    static CACHE: OnceLock<Mutex<Option<GenreCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

async fn fetch_genre_catalog() -> AppResult<Vec<String>> {
    let client = mb_client()?;
    let mut url = reqwest::Url::parse(MB_GENRE_ALL)
        .map_err(|e| AppError::Library(format!("MusicBrainz 流派地址无效：{e}")))?;
    url.query_pairs_mut().append_pair("fmt", "json");
    let json = mb_get_json(&client, url).await?;
    let page: MbGenrePage = serde_json::from_value(json)
        .map_err(|e| AppError::Library(format!("MusicBrainz 流派目录解析失败：{e}")))?;
    Ok(normalize_genres(page.genres.into_iter().map(|g| g.name)))
}

// ---- 字段映射 -------------------------------------------------------------

/// 在线字段 → 标签补丁 + 需要写入的字段名（顺序固定，仅非 None 的字段参与）
fn patch_from_fields(fields: &OnlineApplyFields) -> (TagPatch, Vec<String>) {
    let mut patch = TagPatch::default();
    let mut names: Vec<String> = Vec::new();

    if let Some(title) = fields.title.clone() {
        patch.title = Some(title);
        names.push("title".to_string());
    }
    if let Some(artists) = fields.artists.clone() {
        patch.artists = Some(artists);
        names.push("artists".to_string());
    }
    if let Some(album) = fields.album.clone() {
        patch.album = Some(album);
        names.push("album".to_string());
    }
    if let Some(year) = fields.year {
        if let Ok(year) = u32::try_from(year) {
            patch.year = Some(year);
            names.push("year".to_string());
        }
    }
    if let Some(genre) = fields.genre.clone() {
        patch.genre = Some(genre);
        names.push("genre".to_string());
    }

    (patch, names)
}

// ---- 命令 -----------------------------------------------------------------

/// 在线检索候选元数据（MusicBrainz）。
#[tauri::command]
pub async fn metadata_search_online(
    app: AppHandle,
    track_id: String,
) -> AppResult<Vec<OnlineCandidate>> {
    let track = {
        let state = app.state::<AppState>().inner();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.get_track(&track_id)
    }
    .ok_or_else(|| AppError::Library(format!("曲目不存在: {track_id}")))?;

    let title = track.title.trim();
    if title.is_empty() {
        return Ok(Vec::new());
    }
    let artist = track.artists.first().cloned().unwrap_or_default();
    let album = track.album.trim();
    let album = if album.is_empty() || album == "未知专辑" {
        None
    } else {
        Some(album)
    };
    search_musicbrainz(title, &artist, album).await
}

/// 应用在线元数据：写标签（虚拟轨只写曲库）→ 可选嵌入封面 → 刷新曲库 / 播放器 / 事件。
#[tauri::command]
pub async fn metadata_apply_online(
    app: AppHandle,
    track_id: String,
    fields: OnlineApplyFields,
    cover_url: Option<String>,
) -> AppResult<MetadataApplyResult> {
    let track = {
        let state = app.state::<AppState>().inner();
        let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        library.get_track(&track_id)
    }
    .ok_or_else(|| AppError::Library(format!("曲目不存在: {track_id}")))?;

    let (patch, write_fields) = patch_from_fields(&fields);
    if write_fields.is_empty() {
        return Err(AppError::Library("没有需要应用的元数据字段".to_string()));
    }

    let virtual_track = track.is_cue || track.is_sacd || track.iso_placeholder;

    // 封面：虚拟轨不写；下载失败不影响标签结果（cover_saved=false）
    let mut cover_note: Option<String> = None;
    let cover: Option<(&'static str, Vec<u8>)> = if virtual_track {
        if cover_url.is_some() {
            cover_note = Some("虚拟轨不写入封面".to_string());
        }
        None
    } else if let Some(url) = cover_url.as_deref() {
        match download_cover(url).await {
            Ok(bytes) => Some((cover::sniff_image_mime(&bytes), bytes)),
            Err(err) => {
                cover_note = Some(format!("{err}，已跳过封面"));
                None
            }
        }
    } else {
        None
    };

    // 写文件是同步重活，放阻塞线程池，绝不占用 async runtime
    let path = track.file_path.clone();
    let patch_for_write = patch.clone();
    let fields_for_write = write_fields.clone();
    let cover_for_write = cover;
    let (target, mut detail, cover_saved) = tauri::async_runtime::spawn_blocking(move || {
        let (target, mut detail) = match persist::write_tag_patch(
            &path,
            virtual_track,
            &patch_for_write,
            &fields_for_write,
        ) {
            Ok(("tag", label)) => ("tag", format!("已写入音频标签（{label}）")),
            Ok((_, reason)) => ("fallback", format!("{reason}，编辑仅保存到曲库")),
            Err(err) => (
                "fallback",
                format!("写入文件失败（{err}），编辑仅保存到曲库"),
            ),
        };

        let mut cover_saved = false;
        if let Some((mime, bytes)) = cover_for_write {
            match persist::write_cover_data(Path::new(&path), &bytes, mime) {
                Ok(label) => {
                    cover_saved = true;
                    detail.push_str(&format!("；封面已嵌入（{label}）"));
                }
                Err(err) => detail.push_str(&format!("；封面嵌入失败（{err}）")),
            }
        }
        (target, detail, cover_saved)
    })
    .await
    .map_err(|e| AppError::Library(format!("在线元数据写入任务执行失败: {e}")))?;

    if let Some(note) = cover_note {
        detail.push_str(&format!("；{note}"));
    }

    // 写库：虚拟轨只写曲库 override；文件写入成功则清除 override（文件即真相源）
    let state = app.state::<AppState>();
    let updated = {
        let mut library = state.library.lock().unwrap_or_else(|e| e.into_inner());
        if virtual_track {
            library.update_track_tags_db_only(&track_id, &patch, &write_fields)?;
        } else {
            library.update_track_tags(&track_id, &patch, &write_fields)?;
            if target == "tag" {
                let _ = library.clear_track_overrides(&track_id, &write_fields);
            }
        }
        library.get_track(&track_id)
    }
    .ok_or_else(|| AppError::Library(format!("应用后无法读取曲目: {track_id}")))?;

    state
        .player
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .apply_track_changes(std::slice::from_ref(&updated), &[]);
    let _ = app.emit(
        "library://tracks-resolved",
        serde_json::json!({ "tracks": [&updated], "removedIds": Vec::<String>::new() }),
    );

    Ok(MetadataApplyResult {
        track: updated,
        target: target.to_string(),
        detail,
        cover_saved,
    })
}

/// 在线流派目录（MusicBrainz，进程内缓存 24 小时）。
#[tauri::command]
pub async fn genre_catalog(_app: AppHandle) -> AppResult<Vec<String>> {
    {
        let cache = genre_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, genres)) = cache.as_ref() {
            if at.elapsed() < GENRE_CACHE_TTL {
                return Ok(genres.clone());
            }
        }
    }

    let genres = fetch_genre_catalog().await?;
    *genre_cache().lock().unwrap_or_else(|e| e.into_inner()) =
        Some((Instant::now(), genres.clone()));
    Ok(genres)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB_FIXTURE: &str = r#"
    {
      "count": 2,
      "recordings": [
        {
          "id": "9c4f6e2a-1111-4a4e-8c1e-000000000001",
          "score": 98,
          "title": "夜曲",
          "length": 226000,
          "artist-credit": [
            { "name": "周杰伦", "joinphrase": " & " },
            { "name": "费玉清", "joinphrase": "" }
          ],
          "releases": [
            {
              "id": "rel-0001",
              "title": "十一月的萧邦",
              "date": "2005-11-01",
              "release-group": {
                "genres": [{ "name": "Pop" }, { "name": "Rock" }],
                "tags": [{ "name": "不应优先使用" }]
              },
              "label-info": [
                { "label": { "name": "Sony Music" }, "catalog-number": "SD-1" }
              ]
            }
          ]
        },
        {
          "id": "9c4f6e2a-2222-4a4e-8c1e-000000000002",
          "score": 80,
          "title": "No Release",
          "length": null,
          "artist-credit": [],
          "genres": [{ "name": "Jazz" }],
          "tags": [{ "name": "tag-only" }],
          "releases": []
        }
      ]
    }
    "#;

    #[test]
    fn lucene_escape_covers_all_special_characters() {
        assert_eq!(escape_lucene("AC/DC"), r"AC\/DC");
        assert_eq!(
            escape_lucene(r#"a+b -c && d || !e (f) {g} [h] ^i "j" ~k *l ?m :n \o"#),
            r#"a\+b \-c \&\& d \|\| \!e \(f\) \{g\} \[h\] \^i \"j\" \~k \*l \?m \:n \\o"#
        );
        // 普通中文 / 空格不受影响
        assert_eq!(escape_lucene("夜曲 周杰伦"), "夜曲 周杰伦");
    }

    #[test]
    fn musicbrainz_fixture_maps_to_candidates() {
        let response: MbSearchResponse =
            serde_json::from_str(MB_FIXTURE).expect("fixture 应可解析");
        let candidates = response.into_candidates();
        assert_eq!(candidates.len(), 2);

        let first = &candidates[0];
        assert_eq!(first.id, "9c4f6e2a-1111-4a4e-8c1e-000000000001");
        assert_eq!(first.title, "夜曲");
        assert_eq!(first.artists, vec!["周杰伦", "费玉清"]);
        assert_eq!(first.album.as_deref(), Some("十一月的萧邦"));
        assert_eq!(first.year, Some(2005));
        // release-group.genres 优先于 tags
        assert_eq!(first.genres, vec!["Pop", "Rock"]);
        assert_eq!(first.label.as_deref(), Some("Sony Music"));
        assert_eq!(first.duration_ms, Some(226000));
        assert_eq!(first.score, Some(98.0));
        assert_eq!(
            first.cover_url.as_deref(),
            Some("https://coverartarchive.org/release/rel-0001/front-500")
        );

        // 无 release：专辑 / 年份 / 厂牌 / 封面缺失，流派回落到 recording.genres
        let second = &candidates[1];
        assert_eq!(second.title, "No Release");
        assert!(second.artists.is_empty());
        assert!(second.album.is_none());
        assert!(second.year.is_none());
        assert!(second.label.is_none());
        assert!(second.cover_url.is_none());
        assert_eq!(second.duration_ms, None);
        assert_eq!(second.genres, vec!["Jazz"]);
    }

    #[test]
    fn apply_fields_map_to_tag_patch_only_when_present() {
        let fields = OnlineApplyFields {
            title: Some("稻香".into()),
            artists: Some(vec!["周杰伦".into()]),
            album: Some("叶惠美".into()),
            year: Some(2003),
            genre: Some("流行".into()),
        };
        let (patch, names) = patch_from_fields(&fields);
        assert_eq!(
            names,
            vec!["title", "artists", "album", "year", "genre"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        assert_eq!(patch.title.as_deref(), Some("稻香"));
        assert_eq!(patch.artists, Some(vec!["周杰伦".to_string()]));
        assert_eq!(patch.album.as_deref(), Some("叶惠美"));
        assert_eq!(patch.year, Some(2003));
        assert_eq!(patch.genre.as_deref(), Some("流行"));
        assert!(patch.composer.is_none());
        assert!(patch.track_number.is_none());
        assert!(patch.disc_number.is_none());

        // 全部 None：不产生任何字段（命令层据此报错，不写任何内容）
        let (empty_patch, empty_names) = patch_from_fields(&OnlineApplyFields {
            title: None,
            artists: None,
            album: None,
            year: None,
            genre: None,
        });
        assert!(empty_names.is_empty());
        assert!(empty_patch.title.is_none() && empty_patch.year.is_none());
    }
}
