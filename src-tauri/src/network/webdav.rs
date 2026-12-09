//! 实验室·网络 NAS —— WebDAV 目录浏览。
//!
//! 用 PROPFIND Depth:1 读取 DAV: 多状态响应，统一转换成 `MediaNode`。
//! 群晖 / Synology WebDAV 常用 HTTPS 5006（或反向代理 443），
//! 自签证书可通过 `allow_insecure` 显式放行；默认仍校验证书。

use reqwest::header::CONTENT_TYPE;
use reqwest::{Method, Url};
use xml::reader::{EventReader, XmlEvent};

use super::{Error, MediaNode, Result};

const PROPFIND_BODY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:displayname/>
    <d:resourcetype/>
    <d:getcontentlength/>
    <d:getcontenttype/>
  </d:prop>
</d:propfind>"#;

/// 列出 WebDAV 目录。
///
/// `url` 可以是完整目录 URL（推荐），也可以是服务器根 URL；
/// 返回条目的 `stream_url` 是绝对路径，可直接用于播放或继续 PROPFIND。
pub async fn list_dir(
    url: &str,
    username: &str,
    password: &str,
    allow_insecure: bool,
) -> Result<Vec<MediaNode>> {
    let base = normalize_dir_url(url)?;
    let mut builder = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20));
    if allow_insecure {
        builder = builder
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true);
    }
    let client = builder.build().map_err(|e| Error::Http(e.to_string()))?;

    let method = Method::from_bytes(b"PROPFIND").map_err(|e| Error::Http(e.to_string()))?;
    let mut request = client
        .request(method, base.clone())
        .header("Depth", "1")
        .header(CONTENT_TYPE, "application/xml; charset=utf-8")
        .header("Accept", "application/xml, text/xml, */*")
        .body(PROPFIND_BODY);
    if !username.is_empty() {
        request = request.basic_auth(username, Some(password));
    }

    let response = request
        .send()
        .await
        .map_err(|e| Error::Http(e.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Http(format!("WebDAV PROPFIND 返回 {}", status)));
    }
    let body = response
        .text()
        .await
        .map_err(|e| Error::Http(e.to_string()))?;
    parse_multistatus(&body, &base)
}

#[derive(Default)]
struct DavEntry {
    href: String,
    display_name: String,
    content_type: String,
    is_collection: bool,
}

fn parse_multistatus(xml: &str, base: &Url) -> Result<Vec<MediaNode>> {
    let parser = EventReader::new(xml.as_bytes());
    let mut entries: Vec<DavEntry> = Vec::new();
    let mut current: Option<DavEntry> = None;
    let mut capture: Option<&str> = None;
    let mut text = String::new();

    for event in parser {
        match event {
            Ok(XmlEvent::StartElement { name, .. }) => match name.local_name.as_str() {
                "response" => current = Some(DavEntry::default()),
                "collection" => {
                    if let Some(entry) = current.as_mut() {
                        entry.is_collection = true;
                    }
                }
                "href" if current.is_some() => {
                    capture = Some("href");
                    text.clear();
                }
                "displayname" if current.is_some() => {
                    capture = Some("displayname");
                    text.clear();
                }
                "getcontenttype" if current.is_some() => {
                    capture = Some("getcontenttype");
                    text.clear();
                }
                _ => {}
            },
            Ok(XmlEvent::Characters(chunk)) => {
                if capture.is_some() {
                    text.push_str(&chunk);
                }
            }
            Ok(XmlEvent::EndElement { name }) => match name.local_name.as_str() {
                "href" => {
                    if let (Some(entry), Some(field)) = (current.as_mut(), capture.take()) {
                        if field == "href" {
                            entry.href = text.trim().to_string();
                        }
                    }
                    text.clear();
                }
                "displayname" => {
                    if let (Some(entry), Some(field)) = (current.as_mut(), capture.take()) {
                        if field == "displayname" {
                            entry.display_name = text.trim().to_string();
                        }
                    }
                    text.clear();
                }
                "getcontenttype" => {
                    if let (Some(entry), Some(field)) = (current.as_mut(), capture.take()) {
                        if field == "getcontenttype" {
                            entry.content_type = text.trim().to_string();
                        }
                    }
                    text.clear();
                }
                "response" => {
                    if let Some(entry) = current.take() {
                        entries.push(entry);
                    }
                }
                _ => {}
            },
            Err(_) => continue,
            _ => {}
        }
    }

    let base_path = normalized_path(base);
    let mut nodes = Vec::new();
    for entry in entries {
        if entry.href.is_empty() {
            continue;
        }
        let absolute = match base.join(&entry.href) {
            Ok(url) => url,
            Err(_) => continue,
        };
        // PROPFIND Depth:1 的第一个 response 是当前目录本身，不展示。
        if normalized_path(&absolute) == base_path {
            continue;
        }
        let title = if entry.display_name.is_empty() {
            absolute
                .path_segments()
                .and_then(|mut segments| segments.next_back().map(percent_decode))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| absolute.to_string())
        } else {
            entry.display_name.clone()
        };
        let mime = if entry.content_type.is_empty() {
            guess_mime(&title)
        } else {
            entry.content_type.clone()
        };
        let host = format!(
            "{}{}",
            absolute.host_str().unwrap_or(""),
            absolute.port().map(|p| format!(":{p}")).unwrap_or_default()
        );
        nodes.push(MediaNode {
            uri: format!("webdav://{}{}", host, absolute.path()),
            title,
            artist: String::new(),
            album: String::new(),
            duration_ms: 0,
            mime,
            source: "webdav".to_string(),
            browsable: entry.is_collection,
            stream_url: Some(absolute.to_string()),
            share: None,
            path: Some(absolute.path().to_string()),
        });
    }
    Ok(nodes)
}

/// 目录 URL 必须以 `/` 结尾，否则 `Url::join` 会把末段当成文件名替换掉。
fn normalize_dir_url(url: &str) -> Result<Url> {
    let mut parsed = Url::parse(url).map_err(|e| Error::Http(e.to_string()))?;
    if !parsed.path().ends_with('/') {
        let mut path = parsed.path().to_string();
        path.push('/');
        parsed.set_path(&path);
    }
    Ok(parsed)
}

fn normalized_path(url: &Url) -> String {
    url.path().trim_matches('/').to_string()
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_value(bytes[i + 1]);
            let lo = hex_value(bytes[i + 2]);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                decoded.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&decoded).to_string()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn guess_mime(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "aac" | "m4a" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "wma" => "audio/x-ms-wma",
        "ape" => "audio/ape",
        "dsf" => "audio/dsf",
        "dff" => "audio/dff",
        _ => "application/octet-stream",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn propfind_skips_collection_itself_and_marks_children() {
        let xml = r#"<?xml version="1.0"?>
<D:multistatus xmlns:D="DAV:">
  <D:response>
    <D:href>/music/</D:href>
    <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat>
  </D:response>
  <D:response>
    <D:href>/music/Album%201/</D:href>
    <D:propstat><D:prop><D:displayname>Album 1</D:displayname><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat>
  </D:response>
  <D:response>
    <D:href>/music/Album%201/01.flac</D:href>
    <D:propstat><D:prop><D:displayname>01.flac</D:displayname><D:resourcetype/><D:getcontenttype>audio/flac</D:getcontenttype></D:prop></D:propstat>
  </D:response>
</D:multistatus>"#;
        let base = Url::parse("https://172.18.0.21:5006/music/").unwrap();
        let nodes = parse_multistatus(xml, &base).unwrap();
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0].title, "Album 1");
        assert!(nodes[0].browsable);
        assert_eq!(nodes[1].title, "01.flac");
        assert!(!nodes[1].browsable);
        assert_eq!(nodes[1].mime, "audio/flac");
        assert_eq!(
            nodes[1].stream_url.as_deref(),
            Some("https://172.18.0.21:5006/music/Album%201/01.flac")
        );
    }

    #[test]
    fn directory_url_always_ends_with_slash() {
        let url = normalize_dir_url("https://172.18.0.21:5006/music").unwrap();
        assert_eq!(url.as_str(), "https://172.18.0.21:5006/music/");
    }

    #[test]
    fn percent_decode_handles_utf8_and_bad_escape() {
        assert_eq!(percent_decode("%E4%B8%AD%E6%96%87.mp3"), "中文.mp3");
        assert_eq!(percent_decode("%ZZ.mp3"), "%ZZ.mp3");
    }
}
