//! UPnP ContentDirectory SOAP —— Browse / Search 媒体库目录。
//!
//! SSDP 拿到 MediaServer 的 controlURL + serviceType 后，用 SOAP XML POST
//! 调 Browse/Search，返回 DIDL-Lite XML 描述的 Item/Container 列表。

use std::collections::HashMap;

use reqwest::header::CONTENT_TYPE;
use xml::reader::{EventReader, XmlEvent};

use super::{MediaNode, MediaServer, Result};

const CONTENT_DIRECTORY_TYPE: &str = "urn:schemas-upnp-org:service:ContentDirectory:1";
const DEFAULT_BROWSE_FLAG: &str = "BrowseDirectChildren";
const DEFAULT_SORT: &str = "";

/// 浏览某个容器（ContentDirectory 的 Browse）
pub async fn browse(
    server: &MediaServer,
    object_id: &str,
    start: u32,
    count: u32,
) -> Result<Vec<MediaNode>> {
    let control_url = resolve_control_url(server);

    let body = make_soap_envelope(
        "Browse",
        &[
            ("ObjectID", object_id),
            ("BrowseFlag", DEFAULT_BROWSE_FLAG),
            ("Filter", "*"),
            ("StartingIndex", &start.to_string()),
            ("RequestedCount", &count.to_string()),
            ("SortCriteria", DEFAULT_SORT),
        ],
    );

    let resp = reqwest::Client::new()
        .post(&control_url)
        .header(CONTENT_TYPE, "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{CONTENT_DIRECTORY_TYPE}#Browse\""))
        .body(body)
        .timeout(std::time::Duration::from_millis(3000))
        .send()
        .await
        .map_err(|e| crate::network::Error::Http(e.to_string()))?;

    let xml = resp
        .text()
        .await
        .map_err(|e| crate::network::Error::Http(e.to_string()))?;
    parse_didl_lite(&xml, server)
}

/// 文字搜索（ContentDirectory 的 Search）
pub async fn search(
    server: &MediaServer,
    query: &str,
    start: u32,
    count: u32,
) -> Result<Vec<MediaNode>> {
    let control_url = resolve_control_url(server);

    let body = make_soap_envelope("Search", &[
        ("ContainerID", "0"),
        ("SearchCriteria", &format!("dc:title contains \"{}\" OR upnp:artist contains \"{}\" OR upnp:album contains \"{}\"", query, query, query)),
        ("Filter", "*"),
        ("StartingIndex", &start.to_string()),
        ("RequestedCount", &count.to_string()),
        ("SortCriteria", DEFAULT_SORT),
    ]);

    let resp = reqwest::Client::new()
        .post(&control_url)
        .header(CONTENT_TYPE, "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", format!("\"{CONTENT_DIRECTORY_TYPE}#Search\""))
        .body(body)
        .timeout(std::time::Duration::from_millis(3000))
        .send()
        .await
        .map_err(|e| crate::network::Error::Http(e.to_string()))?;

    let xml = resp
        .text()
        .await
        .map_err(|e| crate::network::Error::Http(e.to_string()))?;
    parse_didl_lite(&xml, server)
}

fn resolve_control_url(server: &MediaServer) -> String {
    let fallback = format!(
        "http://{}:{}/upnp/control/ContentDirectory",
        server.host,
        if server.port == 0 { 80 } else { server.port }
    );
    let Some(control) = server.control_url.clone() else {
        return fallback;
    };
    let Some(base) = server.description_url.as_deref() else {
        return control;
    };
    if let Ok(absolute) = reqwest::Url::parse(&control) {
        if absolute.has_host() {
            return absolute.to_string();
        }
    }
    match reqwest::Url::parse(base) {
        Ok(base) => base
            .join(control.as_str())
            .map(|u| u.to_string())
            .unwrap_or(control),
        Err(_) => control,
    }
}

fn make_soap_envelope(action: &str, params: &[(&str, &str)]) -> String {
    let body = params
        .iter()
        .map(|(k, v)| format!("<{k}>{}</{k}>", xml_escape(v)))
        .collect::<Vec<_>>()
        .join("");

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">
  <s:Body>
    <u:{action} xmlns:u="{CONTENT_DIRECTORY_TYPE}">
      {body}
    </u:{action}>
  </s:Body>
</s:Envelope>"#
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn parse_didl_lite(xml: &str, server: &MediaServer) -> Result<Vec<MediaNode>> {
    // SOAP 的 <Result> 可能直接内嵌 DIDL-Lite，也可能把尖括号转义成实体。
    // 后者必须先反转义，否则 EventReader 只会把它当成纯文本，解析结果为空。
    let decoded;
    let haystack = if xml.contains("&lt;DIDL-Lite") {
        decoded = xml
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&");
        decoded.as_str()
    } else {
        xml
    };

    let start = haystack.find("<DIDL-Lite");
    let end = haystack.rfind("</DIDL-Lite>");
    let didl = match (start, end) {
        (Some(s), Some(e)) if e > s => &haystack[s..e + "</DIDL-Lite>".len()],
        _ => haystack,
    };

    let parser = EventReader::new(std::io::Cursor::new(didl.as_bytes()));
    let mut nodes = Vec::new();
    let mut stack: Vec<MediaNode> = Vec::new();
    let mut current_text = String::new();
    let mut current_attrs: HashMap<String, String> = HashMap::new();
    let mut in_item = false;

    for e in parser {
        match e {
            Ok(XmlEvent::StartElement {
                name, attributes, ..
            }) => {
                current_text.clear();
                current_attrs.clear();
                for a in attributes {
                    current_attrs.insert(a.name.local_name, a.value);
                }
                match name.local_name.as_str() {
                    "container" | "item" => {
                        let id = current_attrs.remove("id").unwrap_or_default();
                        let parent = current_attrs.remove("parentID").unwrap_or_default();
                        stack.push(MediaNode {
                            uri: format!("upnp://{}/{id}", server.id),
                            title: String::new(),
                            artist: String::new(),
                            album: String::new(),
                            duration_ms: 0,
                            mime: current_attrs.remove("type").unwrap_or_default(),
                            source: "upnp".to_string(),
                            browsable: name.local_name == "container",
                            stream_url: None,
                            share: None,
                            path: Some(id.clone()),
                        });
                        in_item = true;
                        let _ = parent;
                    }
                    _ => {}
                }
            }
            Ok(XmlEvent::Characters(s)) => {
                current_text = s;
            }
            Ok(XmlEvent::EndElement { name }) => {
                if !in_item {
                    continue;
                }
                match name.local_name.as_str() {
                    "title" => {
                        if let Some(node) = stack.last_mut() {
                            node.title = current_text.clone();
                        }
                    }
                    "creator" | "artist" => {
                        if let Some(node) = stack.last_mut() {
                            node.artist = current_text.clone();
                        }
                    }
                    "album" => {
                        if let Some(node) = stack.last_mut() {
                            node.album = current_text.clone();
                        }
                    }
                    "duration" => {
                        // UPnP 时长格式："H:MM:SS"
                        if let Some(node) = stack.last_mut() {
                            node.duration_ms = parse_upnp_duration(&current_text);
                        }
                    }
                    "res" => {
                        if let Some(node) = stack.last_mut() {
                            node.stream_url = Some(current_text.trim().to_string());
                            if let Some(protocol) = current_attrs.get("protocolInfo") {
                                if let Some(mime) = protocol.split(':').next() {
                                    if !mime.is_empty() {
                                        node.mime = mime.to_string();
                                    }
                                }
                            }
                        }
                    }
                    "container" | "item" => {
                        if let Some(node) = stack.pop() {
                            nodes.push(node);
                        }
                        in_item = false;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    Ok(nodes)
}

fn parse_upnp_duration(s: &str) -> u64 {
    // "1:23:45.000" → ms
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        return 0;
    }
    let h: u64 = parts[0].parse().unwrap_or(0);
    let m: u64 = parts[1].parse().unwrap_or(0);
    let sec: u64 = parts[2]
        .split('.')
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let ms = parts[2]
        .split('.')
        .nth(1)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    (h * 3600 + m * 60 + sec) * 1000 + ms
}
