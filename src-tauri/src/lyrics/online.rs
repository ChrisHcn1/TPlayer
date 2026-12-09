//! 在线歌词抓取（默认关闭，受设置 online.enabled 控制）
//!
//! 多源回退：内置多个**免 Key** 的公开接口（网易云 / QQ 音乐 / 酷狗），按配置顺序逐源
//! 尝试，任一命中即返回，提升「无内嵌 / 无边车歌词」时的命中率。各源均为公开 HTTP 接口、
//! 不依赖私有签名密钥，且本应用只发送曲名 / 艺术家等最小检索字段（受 online 安全模型约束）。
//!
//! 数据流（单源内）：搜索（标题 + 艺术家）→ 按时长选最佳匹配 → 取 LRC 歌词 →
//! 合并翻译行为同时间戳行（本应用 LRC 解析器约定的双语格式）→ 返回合并后的 LRC 文本，
//! 由调用方写为 .lrc 边车（下次本地命中，不再请求网络）。

use serde_json::Value;

/// 支持的在线歌词源（均为免 Key 的公开接口，按默认顺序回退）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricProvider {
    /// 网易云音乐
    Netease,
    /// QQ 音乐
    Qq,
    /// 酷狗音乐
    Kugou,
}

impl LyricProvider {
    /// 由配置字符串解析；未知值忽略（返回 None）。
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "netease" | "163" => Some(Self::Netease),
            "qq" | "qqmusic" => Some(Self::Qq),
            "kugou" => Some(Self::Kugou),
            _ => None,
        }
    }

    /// 全部可用源（默认回退顺序）。
    pub fn all() -> &'static [LyricProvider] {
        &[LyricProvider::Netease, LyricProvider::Qq, LyricProvider::Kugou]
    }

    /// 稳定字符串（用于配置与日志）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Netease => "netease",
            Self::Qq => "qq",
            Self::Kugou => "kugou",
        }
    }
}

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) TPlayer/2.0";
/// 时长匹配容差（毫秒）：搜索结果与本地时长差在此范围内优先选用
const DURATION_TOLERANCE_MS: i64 = 3000;

/// 搜索关键词：艺术家无效时只用标题（与本地「未知艺术家」约定一致）
fn keyword(title: &str, artist: &str) -> String {
    if artist.trim().is_empty() || artist.trim() == "未知艺术家" {
        title.trim().to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    }
}

fn http_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .ok()
}

/// 标准 Base64 解码（仅用于 QQ 音乐返回 base64 编码的歌词；不引入额外依赖）。
/// 容错：忽略空白与非法字符，尾部 `=` 视为填充；解码失败返回 None。
fn base64_decode(input: &str) -> Option<String> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let chars: Vec<u8> = input.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut buf = [0u32; 4];
        let mut pad = 0u32;
        for k in 0..4 {
            if i + k >= chars.len() {
                buf[k] = 0;
                pad += 1;
            } else {
                let c = chars[i + k];
                if c == b'=' {
                    buf[k] = 0;
                    pad += 1;
                } else {
                    buf[k] = val(c)?;
                }
            }
        }
        let triple = (buf[0] << 18) | (buf[1] << 12) | (buf[2] << 6) | buf[3];
        out.push((triple >> 16) as u8);
        if pad < 2 {
            out.push((triple >> 8) as u8);
        }
        if pad == 0 {
            out.push(triple as u8);
        }
        i += 4;
        if pad > 0 {
            break;
        }
    }
    String::from_utf8(out).ok()
}

// ---- 各源的搜索 / 取词实现 ----

const NETEASE_SEARCH: &str = "https://music.163.com/api/search/get";
const NETEASE_LYRIC: &str = "https://music.163.com/api/song/lyric";

/// 网易云搜索：返回 (歌曲 ID, 时长毫秒)
async fn search_netease(
    client: &reqwest::Client,
    title: &str,
    artist: &str,
) -> Option<Vec<(String, i64)>> {
    let resp = client
        .get(NETEASE_SEARCH)
        .query(&[("s", keyword(title, artist).as_str()), ("type", "1"), ("limit", "10")])
        .header("Referer", "https://music.163.com")
        .send()
        .await
        .ok()?;
    let json: Value = resp.json().await.ok()?;
    let songs = json.get("result")?.get("songs")?.as_array()?;
    let mut out = Vec::new();
    for song in songs {
        let id = song.get("id")?.as_u64()?.to_string();
        let duration = song.get("duration").and_then(|d| d.as_i64()).unwrap_or(0);
        out.push((id, duration));
    }
    Some(out)
}

/// 网易云歌词：(原文 LRC, 翻译 LRC)
async fn lyric_netease(client: &reqwest::Client, id: &str) -> Option<(String, String)> {
    let resp = client
        .get(NETEASE_LYRIC)
        .query(&[
            ("id", id.to_string()),
            ("lv", "1".to_string()),
            ("kv", "1".to_string()),
            ("tv", "-1".to_string()),
        ])
        .header("Referer", "https://music.163.com")
        .send()
        .await
        .ok()?;
    let json: Value = resp.json().await.ok()?;
    let lrc = json
        .get("lrc")
        .and_then(|v| v.get("lyric"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if lrc.trim().is_empty() {
        return None;
    }
    let tlyric = json
        .get("tlyric")
        .and_then(|v| v.get("lyric"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Some((lrc, tlyric))
}

const QQ_SEARCH: &str = "https://c.y.qq.com/soso/fcgi-bin/client_search_cp";
const QQ_LYRIC: &str = "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg";

/// QQ 音乐搜索：返回 (songmid, 时长毫秒)
async fn search_qq(client: &reqwest::Client, title: &str, artist: &str) -> Option<Vec<(String, i64)>> {
    let resp = client
        .get(QQ_SEARCH)
        .query(&[
            ("w", keyword(title, artist).as_str()),
            ("format", "json"),
            ("p", "1"),
            ("n", "10"),
            ("cr", "1"),
        ])
        .header("Referer", "https://y.qq.com/")
        .send()
        .await
        .ok()?;
    let json: Value = resp.json().await.ok()?;
    let list = json.get("data")?.get("song")?.get("list")?.as_array()?;
    let mut out = Vec::new();
    for song in list {
        let mid = song.get("songmid").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if mid.is_empty() {
            continue;
        }
        // interval 既可能是数字也可能是字符串
        let duration = song
            .get("interval")
            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok())))
            .unwrap_or(0)
            * 1000;
        out.push((mid, duration));
    }
    Some(out)
}

/// QQ 音乐歌词：lyric / trans 字段为 base64 编码
async fn lyric_qq(client: &reqwest::Client, id: &str) -> Option<(String, String)> {
    let resp = client
        .get(QQ_LYRIC)
        .query(&[("songmid", id), ("format", "json"), ("nobase64", "0")])
        .header("Referer", "https://y.qq.com/")
        .send()
        .await
        .ok()?;
    let json: Value = resp.json().await.ok()?;
    let lrc = json
        .get("lyric")
        .and_then(|v| v.as_str())
        .and_then(base64_decode)
        .unwrap_or_default();
    if lrc.trim().is_empty() {
        return None;
    }
    let tlyric = json
        .get("trans")
        .and_then(|v| v.as_str())
        .and_then(base64_decode)
        .unwrap_or_default();
    Some((lrc, tlyric))
}

const KUGOU_SEARCH: &str = "https://songsearch.kugou.com/song_search_v2";
const KUGOU_LYRIC: &str = "https://www.kugou.com/yy/index.php";

/// 酷狗搜索：返回 (FileHash, 时长毫秒)
async fn search_kugou(client: &reqwest::Client, title: &str, artist: &str) -> Option<Vec<(String, i64)>> {
    let resp = client
        .get(KUGOU_SEARCH)
        .query(&[
            ("keyword", keyword(title, artist).as_str()),
            ("page", "1"),
            ("pagesize", "10"),
            ("platform", "WebFilter"),
            ("filter", "2"),
        ])
        .header("Referer", "https://www.kugou.com/")
        .send()
        .await
        .ok()?;
    let json: Value = resp.json().await.ok()?;
    let list = json.get("data")?.get("lists")?.as_array()?;
    let mut out = Vec::new();
    for song in list {
        let hash = song.get("FileHash").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if hash.is_empty() {
            continue;
        }
        let duration = song.get("Duration").and_then(|v| v.as_i64()).unwrap_or(0) * 1000;
        out.push((hash, duration));
    }
    Some(out)
}

/// 酷狗歌词：data.lyrics 为明文 LRC；翻译在 transdata（base64）中尽力获取
async fn lyric_kugou(client: &reqwest::Client, id: &str) -> Option<(String, String)> {
    let resp = client
        .get(KUGOU_LYRIC)
        .query(&[("r", "play/getdata"), ("hash", id)])
        .header("Referer", "https://www.kugou.com/")
        .send()
        .await
        .ok()?;
    let json: Value = resp.json().await.ok()?;
    let data = json.get("data")?;
    let lrc = data.get("lyrics").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if lrc.trim().is_empty() {
        return None;
    }
    let tlyric = data
        .get("transdata")
        .and_then(|v| v.as_str())
        .and_then(base64_decode)
        .unwrap_or_default();
    Some((lrc, tlyric))
}

/// 按源搜索候选
async fn search(
    client: &reqwest::Client,
    provider: LyricProvider,
    title: &str,
    artist: &str,
) -> Option<Vec<(String, i64)>> {
    match provider {
        LyricProvider::Netease => search_netease(client, title, artist).await,
        LyricProvider::Qq => search_qq(client, title, artist).await,
        LyricProvider::Kugou => search_kugou(client, title, artist).await,
    }
}

/// 按源取歌词文本
async fn lyric_text(
    client: &reqwest::Client,
    provider: LyricProvider,
    id: &str,
) -> Option<(String, String)> {
    match provider {
        LyricProvider::Netease => lyric_netease(client, id).await,
        LyricProvider::Qq => lyric_qq(client, id).await,
        LyricProvider::Kugou => lyric_kugou(client, id).await,
    }
}

/// 在候选中按时长容差优先选最佳，否则首个
fn pick_best(cands: &[(String, i64)], duration_ms: u64) -> Option<String> {
    if cands.is_empty() {
        return None;
    }
    if duration_ms > 0 {
        cands
            .iter()
            .filter(|(_, d)| (*d - duration_ms as i64).abs() <= DURATION_TOLERANCE_MS)
            .min_by_key(|(_, d)| (*d - duration_ms as i64).abs())
            .or_else(|| cands.first())
            .map(|(id, _)| id.clone())
    } else {
        cands.first().map(|(id, _)| id.clone())
    }
}

/// 单源尝试：搜索 → 选最佳 → 取词 → 合并翻译
async fn try_provider(
    client: &reqwest::Client,
    provider: LyricProvider,
    title: &str,
    artist: &str,
    duration_ms: u64,
) -> Option<String> {
    let candidates = search(client, provider, title, artist).await?;
    let id = pick_best(&candidates, duration_ms)?;
    let (lrc, tlyric) = lyric_text(client, provider, &id).await?;
    Some(merge_translation(&lrc, &tlyric))
}

/// 在线匹配歌词（多源按序回退）：成功返回合并后的 LRC 文本；全失败/网络失败返回 None。
/// `providers` 为空时由调用方回落为全部启用。
pub async fn fetch_lyrics(
    title: &str,
    artists: &[String],
    duration_ms: u64,
    providers: &[LyricProvider],
) -> Option<String> {
    let client = http_client()?;
    let artist = artists.first().cloned().unwrap_or_default();
    for &provider in providers {
        if let Some(text) = try_provider(&client, provider, title, &artist, duration_ms).await {
            return Some(text);
        }
    }
    None
}

// ---- 歌词元数据增强：仅网易云（保留原 search_hits 语义） ----

/// 网易云公开接口（provider = netease）用于元数据增强
const _SEARCH_URL: &str = NETEASE_SEARCH;

/// 搜索歌曲元数据：返回命中列表（网络失败 / 接口异常返回空，由调用方降级为本地结果）
pub async fn search_hits(title: &str, artist: &str) -> Vec<SearchHit> {
    let keyword = if artist.trim().is_empty() || artist.trim() == "未知艺术家" {
        title.to_string()
    } else {
        format!("{} {}", title.trim(), artist.trim())
    };
    let Some(client) = http_client() else {
        return Vec::new();
    };
    let Ok(resp) = client
        .get(_SEARCH_URL)
        .query(&[("s", keyword.as_str()), ("type", "1"), ("limit", "10")])
        .header("Referer", "https://music.163.com")
        .send()
        .await
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let Some(songs) = json.get("result").and_then(|r| r.get("songs")).and_then(|s| s.as_array())
    else {
        return Vec::new();
    };
    songs
        .iter()
        .filter_map(|song| {
            let id = song.get("id")?.as_u64()?;
            let name = song.get("name")?.as_str()?.to_string();
            let artists = song
                .get("artists")
                .and_then(|a| a.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.get("name").and_then(|n| n.as_str()).map(String::from))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let album = song
                .get("album")
                .and_then(|a| a.get("name"))
                .and_then(|n| n.as_str())
                .map(String::from);
            let duration_ms = song.get("duration").and_then(|d| d.as_i64()).unwrap_or(0);
            Some(SearchHit {
                id,
                name,
                artists,
                album,
                duration_ms,
            })
        })
        .collect()
}

/// 搜索命中条目（元数据增强·在线校验用：取回歌名/艺术家/专辑用于比对裁决）
#[derive(Debug, Clone)]
pub struct SearchHit {
    /// 网易云歌曲 ID
    pub id: u64,
    /// 歌曲名
    pub name: String,
    /// 艺术家列表
    pub artists: Vec<String>,
    /// 专辑名（缺失为 None）
    pub album: Option<String>,
    /// 时长毫秒
    pub duration_ms: i64,
}

/// 翻译合并用时间标签正则：原文逐行调用 extract_timed，缓存避免每行重新编译。
static TIMED_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

/// 提取 LRC 文本中的 (时间标签毫秒, 文本) 行（宽松解析，供翻译合并使用）
fn extract_timed(content: &str) -> Vec<(u64, String)> {
    let re = TIMED_RE.get_or_init(|| {
        regex::Regex::new(r"\[\s*(\d+)\s*:\s*(\d+(?:[.,]\d+)?)\s*\]")
            .expect("时间标签正则编译失败")
    });
    let mut out = Vec::new();
    for line in content.lines() {
        let matches: Vec<_> = re.captures_iter(line).collect();
        if matches.is_empty() {
            continue;
        }
        let text = re.replace_all(line, "").trim().to_string();
        if text.is_empty() {
            continue;
        }
        if let Some(cap) = matches.first() {
            let m = cap[1].trim().parse::<u64>().unwrap_or(0);
            let s = cap[2].replace(',', ".").trim().parse::<f64>().unwrap_or(0.0);
            out.push((((m as f64 * 60.0 + s) * 1000.0) as u64, text));
        }
    }
    out
}

/// 合并原文与翻译：翻译按相同时间戳插在原文行之后
/// （parser.rs 的解析约定：相邻同时间行的第二行作为翻译）
fn merge_translation(lrc: &str, tlyric: &str) -> String {
    let translations = extract_timed(tlyric);
    if translations.is_empty() {
        return lrc.to_string();
    }
    let tmap: std::collections::HashMap<u64, String> = translations.into_iter().collect();

    let mut out = String::new();
    for line in lrc.lines() {
        out.push_str(line);
        out.push('\n');
        for (t, _text) in extract_timed(line) {
            if let Some(translation) = tmap.get(&t) {
                out.push_str(&format!("{}{}\n", super::parser::format_lrc_time(t), translation));
            }
        }
    }
    out
}
