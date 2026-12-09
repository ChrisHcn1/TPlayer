//! 路径与权限边界（M0 骨架，安全关键模块）
//!
//! 背景：旧版 `fs` / `assetProtocol` 使用 `**/*` 全盘授权。
//! v2 采用三层独立防线，任一层失效都不会直接放开全盘：
//!   1) Tauri capabilities 只授予音乐库目录范围（capabilities/default.json）；
//!   2) 前端 assetProtocol scope 同样限定在音乐库目录（tauri.conf.json）；
//!   3) Rust 侧**任何**来自前端的路径参数都必须经过本模块的 `ensure_allowed`，
//!      白名单 = 用户在设置中登记的曲库目录（AppConfig::library_dirs）。
//!
//! 约定：跨目录删除/移动类操作在 M1 起还需额外确认流程，本模块只负责"能不能读"。

use std::path::{Component, Path, PathBuf};

use crate::error::{AppError, AppResult};

/// 规范化路径：拒绝含 `..` 的越权路径。
///
/// M0 不做 canonicalize（避免符号链接在音乐库内的正常使用被误伤）；
/// M1 再评估是否对白名单根目录做一次 canonicalize 后比较，以防软链接绕过。
pub fn normalize(input: &Path) -> AppResult<PathBuf> {
    if input.components().any(|part| matches!(part, Component::ParentDir)) {
        return Err(AppError::PathNotAllowed(input.display().to_string()));
    }
    Ok(input.to_path_buf())
}

/// 校验路径是否位于音乐库白名单内，并返回规范化后的路径。
///
/// 默认拒绝：白名单为空时不放行任何路径（未配置曲库 = 不可读任何文件）。
pub fn ensure_allowed(input: &Path, library_dirs: &[PathBuf]) -> AppResult<PathBuf> {
    let path = normalize(input)?;

    if library_dirs.is_empty() {
        return Err(AppError::PathNotAllowed(path.display().to_string()));
    }

    let allowed = library_dirs
        .iter()
        .any(|root| !root.as_os_str().is_empty() && path.starts_with(root));

    if allowed {
        Ok(path)
    } else {
        Err(AppError::PathNotAllowed(path.display().to_string()))
    }
}

/// 批量校验（如歌单导入、多选播放）；任一路径越权则整体拒绝，避免部分放行。
pub fn ensure_all_allowed(
    inputs: &[PathBuf],
    library_dirs: &[PathBuf],
) -> AppResult<Vec<PathBuf>> {
    inputs
        .iter()
        .map(|path| ensure_allowed(path, library_dirs))
        .collect()
}

/// 曲库根目录 / 导入路径的登记校验：拒绝空串、超长、相对路径、`..` 与文件系统根。
///
/// 前端 webview 内任何脚本都能调用 Tauri 命令，因此「路径来自 dialog / 拖放，可信」
/// 不能作为跳过校验的理由：空串或根盘一旦进入 `library_dirs`，`compat_fs` 的
/// `starts_with(root)` 前缀比较会退化成全盘放行；`library_remove_dir` 则会清空整库。
///
/// 只做**词法**校验、不要求目录此刻可访问——网络盘 / NAS 未挂载时用户仍应能
/// 保存设置，否则会出现「改个设置就失败」。返回去掉尾部分隔符的规范化字符串。
pub fn validate_library_path(input: &str) -> AppResult<String> {
    let invalid = |reason: &'static str| {
        AppError::PathNotAllowed(format!("LIBRARY_PATH_INVALID:{reason}"))
    };
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(invalid("EMPTY"));
    }
    if trimmed.len() > 4096 {
        return Err(invalid("TOO_LONG"));
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(invalid("NOT_ABSOLUTE"));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::ParentDir => return Err(invalid("PARENT_DIR")),
            Component::Normal(_) => has_normal = true,
            _ => {}
        }
    }
    // 本地盘根（C:\ / C:/）与 POSIX 根都没有 Normal 组件；
    // UNC 共享根（\\host\share）同样没有，但它常被直接用作曲库目录，予以放行。
    let is_unc = trimmed.starts_with("\\\\") || trimmed.starts_with("//");
    if !has_normal && !is_unc {
        return Err(invalid("FILESYSTEM_ROOT"));
    }
    Ok(trimmed
        .trim_end_matches(|c| c == '/' || c == '\\')
        .to_string())
}

/// 白名单比较用的归一化（去尾部分隔符 + 平台语义的大小写 / 分隔符折叠）。
/// 仅用于「两个已登记路径是否相同」的判断，不用于文件访问。
pub fn normalize_library_root(input: &str) -> String {
    let trimmed = input.trim().trim_end_matches(|c| c == '/' || c == '\\');
    #[cfg(windows)]
    {
        trimmed.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

// ---- 在线图片下载边界（SSRF / 任意内容落盘防护）--------------------------

/// 校验图片 URL：必须是 https，且 host 通过调用方白名单。
pub fn validate_image_url(
    raw: &str,
    host_allowed: fn(&str) -> bool,
) -> AppResult<reqwest::Url> {
    let url = reqwest::Url::parse(raw)
        .map_err(|_| AppError::Config("IMAGE_URL_INVALID".into()))?;
    if url.scheme() != "https" || !url.host_str().is_some_and(host_allowed) {
        return Err(AppError::Config("IMAGE_HOST_NOT_ALLOWED".into()));
    }
    Ok(url)
}

/// 逐跳校验重定向目标，防止白名单 URL 被 302 引到内网 / 任意主机。
pub fn image_redirect_policy(host_allowed: fn(&str) -> bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        let url = attempt.url();
        let ok = url.scheme() == "https" && url.host_str().is_some_and(host_allowed);
        if !ok || attempt.previous().len() >= 5 {
            return attempt.stop();
        }
        attempt.follow()
    })
}

/// 下载在线图片：host 白名单 + HTTPS + 状态码 + Content-Type + 流式大小上限
/// + 图片魔数校验，任一不符即拒绝。返回字节一定是可解码的图片。
pub async fn fetch_image(
    client: &reqwest::Client,
    raw_url: &str,
    host_allowed: fn(&str) -> bool,
    max_bytes: usize,
) -> AppResult<Vec<u8>> {
    let url = validate_image_url(raw_url, host_allowed)?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|_| AppError::Config("IMAGE_FETCH_FAILED".into()))?
        .error_for_status()
        .map_err(|_| AppError::Config("IMAGE_HTTP_ERROR".into()))?;
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !content_type.starts_with("image/") {
        return Err(AppError::Config("IMAGE_CONTENT_TYPE".into()));
    }
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(AppError::Config("IMAGE_TOO_LARGE".into()));
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|_| AppError::Config("IMAGE_FETCH_FAILED".into()))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(AppError::Config("IMAGE_TOO_LARGE".into()));
        }
        buf.extend_from_slice(&chunk);
    }
    if image::guess_format(&buf).is_err() {
        return Err(AppError::Config("IMAGE_FORMAT_INVALID".into()));
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_relative_parent_dir_and_oversize() {
        assert!(validate_library_path("").is_err());
        assert!(validate_library_path("   ").is_err());
        assert!(validate_library_path("relative/dir").is_err());
        assert!(validate_library_path("/music/../etc").is_err());
        assert!(validate_library_path(&"x".repeat(5000)).is_err());
        #[cfg(windows)]
        assert!(validate_library_path(r"E:\Music\..\Windows").is_err());
    }

    #[test]
    fn rejects_filesystem_root() {
        #[cfg(windows)]
        {
            assert!(validate_library_path(r"C:\").is_err());
            assert!(validate_library_path("C:/").is_err());
        }
        #[cfg(not(windows))]
        assert!(validate_library_path("/").is_err());
    }

    #[test]
    fn accepts_registered_library_dirs() {
        // 与用户 config.json 中实际登记的写法保持一致，避免校验误伤
        #[cfg(windows)]
        {
            assert_eq!(
                validate_library_path(r"E:\KwDownload").unwrap(),
                r"E:\KwDownload"
            );
            assert_eq!(
                validate_library_path(r"G:\AITEMP\").unwrap(),
                r"G:\AITEMP"
            );
            // UNC 共享根常被直接用作曲库目录，必须放行
            assert!(validate_library_path(r"\\172.18.0.21\sound").is_ok());
        }
        #[cfg(not(windows))]
        assert_eq!(validate_library_path("/mnt/music/").unwrap(), "/mnt/music");
    }

    #[test]
    fn normalize_root_is_comparison_stable() {
        #[cfg(windows)]
        assert_eq!(
            normalize_library_root(r"E:\KwDownload\"),
            normalize_library_root(r"e:/kwdownload")
        );
    }
}
