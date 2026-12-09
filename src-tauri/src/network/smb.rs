//! SMB2/3 客户端 —— share 枚举 + 目录列表 + 文件流式读取。
//!
//! smb2 v0.7 高层快捷 API（纯 Rust 无 FFI）：
//!   `smb2::connect("host:port", user, pass)` → `Result<SmbClient>`（一步完成连接+认证）
//!   `client.list_shares()` → 枚举服务器上所有 share
//!   `client.connect_share(name)` → 返回 `Tree`
//!   `client.list_directory(&mut tree, path)` → 列出目录条目
//!   `client.download(&mut tree, path)` → `FileDownload`，用 `.next_chunk()` 逐块读

use super::{Error, MediaNode, MediaServer, Result};

/// 连接 SMB 服务器（一步完成连接+认证）
pub async fn connect(
    server: &str,
    port: u16,
    username: &str,
    password: &str,
) -> Result<smb2::SmbClient> {
    let port = if port == 0 { 445 } else { port };
    let addr = format!("{server}:{port}");
    smb2::connect(&addr, username, password)
        .await
        .map_err(|e| Error::Smb(e.to_string()))
}

/// 枚举服务器上所有 SMB share
pub async fn list_shares(client: &mut smb2::SmbClient, host: &str) -> Result<Vec<MediaServer>> {
    let shares = client
        .list_shares()
        .await
        .map_err(|e| Error::Smb(e.to_string()))?;
    let mut result = Vec::new();
    for s in shares {
        if s.name.ends_with('$') {
            continue;
        }
        result.push(MediaServer {
            id: format!("smb:{}", s.name),
            name: s.name.clone(),
            source: "smb".to_string(),
            host: host.to_string(),
            port: 445,
            description_url: None,
            control_url: None,
            uuid: None,
        });
    }
    Ok(result)
}

/// 列出 share 内某个目录
pub async fn list_dir(
    client: &mut smb2::SmbClient,
    host: &str,
    share_name: &str,
    path: &str,
) -> Result<Vec<MediaNode>> {
    let mut tree = client
        .connect_share(share_name)
        .await
        .map_err(|e| Error::Smb(e.to_string()))?;

    let entries = client
        .list_directory(&mut tree, path)
        .await
        .map_err(|e| Error::Smb(e.to_string()))?;

    let mut nodes = Vec::new();
    for entry in entries {
        let name = entry.name;
        if name == "." || name == ".." {
            continue;
        }
        let is_dir = entry.is_directory;
        let mime = if is_dir {
            String::new()
        } else {
            guess_mime(&name)
        };
        let rel_path = if path.trim_matches('/').is_empty() {
            name.clone()
        } else {
            format!("{}/{}", path.trim_matches('/'), name)
        };
        nodes.push(MediaNode {
            uri: format!("smb://{host}/{share_name}/{rel_path}"),
            title: name.clone(),
            artist: String::new(),
            album: String::new(),
            duration_ms: 0,
            mime,
            source: "smb".to_string(),
            browsable: is_dir,
            stream_url: None,
            share: Some(share_name.to_string()),
            path: Some(rel_path),
        });
    }
    Ok(nodes)
}

/// 读取 SMB 文件内容（完整字节，MVP 版本）
/// 生产环境应该改写成流式 pipe 喂给 symphonia
pub async fn read_file(
    client: &mut smb2::SmbClient,
    share_name: &str,
    path: &str,
) -> Result<Vec<u8>> {
    let tree = client
        .connect_share(share_name)
        .await
        .map_err(|e| Error::Smb(e.to_string()))?;

    let mut download = client
        .download(&tree, path)
        .await
        .map_err(|e| Error::Smb(e.to_string()))?;

    let mut buf = Vec::new();
    while let Some(chunk) = download.next_chunk().await {
        let chunk = chunk.map_err(|e| Error::Smb(e.to_string()))?;
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn guess_mime(name: &str) -> String {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => "audio/mpeg".into(),
        "flac" => "audio/flac".into(),
        "wav" => "audio/wav".into(),
        "aac" | "m4a" => "audio/mp4".into(),
        "ogg" | "oga" => "audio/ogg".into(),
        "wma" => "audio/x-ms-wma".into(),
        "ape" | "mac" => "audio/ape".into(),
        "dsf" => "audio/dsf".into(),
        "dff" => "audio/dff".into(),
        "tak" => "audio/x-tak".into(),
        "tta" => "audio/x-tta".into(),
        _ => format!("audio/{ext}"),
    }
}
