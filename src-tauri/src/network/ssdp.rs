//! SSDP / UPnP 发现 —— 通过 UDP 1900 M-SEARCH 发现局域网 DLNA 媒体服务器。
//!
//! ssdp-client v2.1 API：
//!   - `search(&SearchTarget, Duration, mx: usize, ttl: Option<u32>)` → Stream<Result<SearchResponse>>
//!   - `SearchTarget::URN("urn:schemas-upnp-org:device:MediaServer:1".to_string())`
//!   - `resp.location()` / `resp.usn()` 返回 String

use std::collections::HashMap;

use ssdp_client::{search, SearchTarget, URN};
use tokio_stream::StreamExt;

use super::{Error, MediaServer, Result};

pub async fn discover_media_servers(timeout_ms: u64) -> Result<Vec<MediaServer>> {
    let timeout_ms = if timeout_ms == 0 { 5000 } else { timeout_ms };
    let timeout = std::time::Duration::from_millis(timeout_ms);

    let target = SearchTarget::URN(URN::device("schemas-upnp-org", "MediaServer", 1));
    let mx = 2usize;
    let ttl = Some(4u32);
    let stream = search(&target, timeout, mx, ttl)
        .await
        .map_err(|e| Error::Dlna(e.to_string()))?;

    let mut seen: HashMap<String, bool> = HashMap::new();
    let mut servers: Vec<MediaServer> = Vec::new();

    tokio::pin!(stream);

    while let Some(resp) = stream.next().await {
        let resp = match resp {
            Ok(r) => r,
            Err(_) => continue,
        };

        let location = resp.location().to_string();
        let usn = resp.usn();
        let uuid = usn
            .split("::")
            .next()
            .unwrap_or("")
            .trim_start_matches("uuid:")
            .to_string();

        if location.is_empty() || seen.contains_key(&location) {
            continue;
        }
        seen.insert(location.clone(), true);

        let (host, port) = parse_host_port(&location);
        servers.push(MediaServer {
            id: uuid.clone(),
            name: if uuid.is_empty() {
                location.clone()
            } else {
                uuid.clone()
            },
            source: "upnp".to_string(),
            host,
            port,
            description_url: Some(location.clone()),
            control_url: None,
            uuid: Some(uuid),
        });
    }

    let mut result = Vec::with_capacity(servers.len());
    for srv in servers {
        result.push(fill_device_description(srv.clone()).await.unwrap_or(srv));
    }
    Ok(result)
}

async fn fill_device_description(mut srv: MediaServer) -> Result<MediaServer> {
    let port = if srv.port == 0 { 80 } else { srv.port };
    let loc = srv
        .description_url
        .clone()
        .unwrap_or_else(|| format!("http://{}:{port}/desc.xml", srv.host));
    let resp = reqwest::Client::new()
        .get(&loc)
        .timeout(std::time::Duration::from_millis(1500))
        .send()
        .await
        .map_err(|e| Error::Http(e.to_string()))?;
    let body = resp.text().await.map_err(|e| Error::Http(e.to_string()))?;

    if let Some(name) = extract_tag(&body, "friendlyName") {
        srv.name = name;
    }
    if let Some(ctrl) = find_content_directory_control_url(&body) {
        srv.control_url = Some(ctrl);
    }
    Ok(srv)
}

fn extract_tag(xml: &str, tag: &str) -> Option<String> {
    let pattern = format!(r"<(?:[\w-]+:)?{tag}>([^<]+)</(?:[\w-]+:)?{tag}>", tag = tag);
    let re = regex::Regex::new(&pattern).ok()?;
    re.captures(xml).map(|c| c[1].to_string())
}

fn find_content_directory_control_url(xml: &str) -> Option<String> {
    let re = regex::Regex::new(
        r"(?s)<(?:[\w-]+:)?service>\s*<(?:[\w-]+:)?serviceType>urn:schemas-upnp-org:service:ContentDirectory:[^<]+</(?:[\w-]+:)?serviceType>.*?<(?:[\w-]+:)?controlURL>([^<]+)</(?:[\w-]+:)?controlURL>"
    ).ok()?;
    re.captures(xml).map(|c| c[1].to_string())
}

fn parse_host_port(url: &str) -> (String, u16) {
    let u = reqwest::Url::parse(url)
        .ok()
        .unwrap_or_else(|| reqwest::Url::parse("http://0.0.0.0").unwrap());
    let host = u.host_str().unwrap_or("0.0.0.0").to_string();
    let port = u
        .port()
        .unwrap_or_else(|| if u.scheme() == "http" { 80 } else { 0 });
    (host, port)
}
