//! 网络路径（SMB / WebDAV / UNC）播放前的可用性预检。
//!
//! 背景：引擎线程是单线程命令循环。直接对 `\\server\share\...` 或网络 URI 调用
//! `File::open` / ffmpeg 打开时，若服务端无响应，SMB 的阻塞读取会把引擎线程
//! 卡住几十秒到数分钟——期间换曲、暂停、停止全部排队，界面表现为"未响应"。
//!
//! 处理策略（与"网络共享不进本地缓存，不可用就跳过"的既有产品决策一致）：
//! 1. 播放前在**独立线程**里做一次带硬超时的**连通性探测（TCP 445/139）**，
//!    不打开文件、不发起 SMB 协议交互——断网时最多等一个 TCP 连接超时，
//!    绝不会卡在 `File::open` 的 SMB 系统调用上；
//! 2. 不可达 → 按共享加入短期黑名单，本曲直接跳过（`play_or_skip` 继续）；
//! 3. 黑名单内的共享后续曲目**零网络访问、零等待**跳过，不再让播放路径碰到它。
//!
//! 探测线程本身可能仍卡在 DNS 解析里，但它不持有 player 锁、不占用引擎线程，
//! 也不影响界面；同共享失败后会进入黑名单，不会反复产生新线程。

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 扫描进度里的「网络根已跳过」机器码前缀。
/// 后端不写死用户可见文案（i18n），前端据此映射到双语提示。
pub const NETWORK_SKIP_MARKER: &str = "__TPLAYER_NETWORK_ROOTS_SKIPPED__:";

/// 单端口 TCP 连接超时：断网时 Windows 立即失败；跨网段最坏按该值返回。
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_millis(700);
/// 连通性探测总预算（含 DNS 解析与 445 → 139 端口回退）。
const PROBE_TIMEOUT: Duration = Duration::from_millis(1600);
/// 探测失败时该共享的冷却时长（后续曲目直接跳过，不再访问网络）。
const BLACKLIST_TTL: Duration = Duration::from_secs(10 * 60);

fn blacklist_state() -> &'static Mutex<HashMap<String, Instant>> {
    static BLACKLIST: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    BLACKLIST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 后台重试看门狗：每 60s 对已拉黑的共享重新探测。
/// 探测成功 → 解除拉黑；探测失败/超时 → **续期**拉黑，
/// 保证冷却到期后不会由播放路径再次试错（播放永远不是探测者）。
fn ensure_retry_watchdog() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.get().is_some() {
        return;
    }
    let _ = STARTED.set(());
    let _ = std::thread::Builder::new()
        .name("net-retry-watchdog".into())
        .spawn(|| loop {
            std::thread::sleep(Duration::from_secs(60));
            let keys: Vec<String> = {
                let guard = blacklist_state().lock().unwrap_or_else(|e| e.into_inner());
                guard.keys().cloned().collect()
            };
            for key in keys {
                if tcp_probe(&key) {
                    let mut guard = blacklist_state().lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&key);
                    crate::player::trace::log(format!("[net] 共享 {key} 重试成功，已解除拉黑"));
                } else {
                    // 仍不可达：续期，避免冷却到期后播放路径重新访问不可达共享
                    let mut guard = blacklist_state().lock().unwrap_or_else(|e| e.into_inner());
                    guard.insert(key.clone(), Instant::now() + BLACKLIST_TTL);
                }
            }
        });
}

/// 从网络路径 / 共享键解析探测目标：主机 + 候选端口。
///
/// - `\\server\share\a.flac` → `server`，端口 445 → 139
/// - `smb://host/share/a.flac` → `host:445`
/// - `webdav://host:5005/x.flac` → `host:5005`
fn probe_target(path: &str) -> Option<(String, Vec<u16>)> {
    // Windows UNC：\\server\share\...
    if let Some(rest) = path.strip_prefix("\\\\") {
        let server = rest.split(['\\', '/']).next().unwrap_or("");
        if !server.is_empty() {
            // 先试 SMB 直连端口，再回退 NetBIOS 会话端口
            return Some((server.to_string(), vec![445, 139]));
        }
    }
    let pos = path.find("://")?;
    let scheme = path[..pos].to_ascii_lowercase();
    let rest = &path[pos + 3..];
    let authority = rest.split('/').next().unwrap_or("");
    // 去掉可能的 userinfo（user:pass@host）
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    if hostport.is_empty() {
        return None;
    }
    let (host, explicit_port) = match hostport.rsplit_once(':') {
        Some((h, p)) => match p.parse::<u16>() {
            Ok(port) => (h, Some(port)),
            Err(_) => (hostport, None),
        },
        None => (hostport, None),
    };
    if host.is_empty() {
        return None;
    }
    let ports = match (scheme.as_str(), explicit_port) {
        (_, Some(port)) => vec![port],
        ("webdav", None) => vec![80, 443],
        ("upnp", None) => vec![80, 443],
        _ => vec![445, 139],
    };
    Some((host.to_string(), ports))
}

/// 带硬超时的主机连通性探测。
///
/// 只做 TCP 握手，不打开文件、不发起 SMB 请求——这是与 `File::open` 的关键区别：
/// 断网 / 共享掉线时 SMB 打开可能阻塞数分钟，而 TCP 连接最多等一个连接超时。
/// DNS 解析同样在探测线程内执行，最坏情况由 `recv_timeout` 截断。
///
/// Windows 映射盘符（Y:\music）：先用 `WNetGetUniversalNameW` 反查到底层 UNC
/// （如 `\\172.18.0.21\music`），再做 TCP 探测；反查失败说明盘已断开，直接 false。
fn tcp_probe(path: &str) -> bool {
    // Windows 映射盘符：尝试反查 UNC 路径；反查失败（盘已断开）直接 false
    #[cfg(target_os = "windows")]
    let path = match mapped_drive_to_unc(path) {
        Some(unc) => unc,
        None => return false,
    };
    #[cfg(not(target_os = "windows"))]
    let path = path.to_string();

    let Some((host, ports)) = probe_target(&path) else {
        return false;
    };
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("net-tcp-probe".into())
        .spawn(move || {
            let ok = ports.iter().any(|port| {
                let addrs = match (host.as_str(), *port).to_socket_addrs() {
                    Ok(addrs) => addrs,
                    Err(_) => return false,
                };
                addrs
                    .into_iter()
                    .any(|addr| TcpStream::connect_timeout(&addr, TCP_CONNECT_TIMEOUT).is_ok())
            });
            let _ = tx.send(ok);
        });
    if spawned.is_err() {
        return false;
    }
    matches!(rx.recv_timeout(PROBE_TIMEOUT), Ok(true))
}

/// Windows：把映射盘符路径转换成底层 UNC 路径。
///
/// - `Y:\music\a.flac` → `\\172.18.0.21\music`（实际主机/共享取决于映射）
/// - 盘已断开 / 非网络盘 → None
///
/// 使用 `WNetGetUniversalNameW`（信息级 UNIVERSAL_NAME_INFO_LEVEL）。
/// 返回的缓冲区布局：前 8 字节（x64）是 `UNIVERSAL_NAME_INFO.pUniversalName`
/// 指针，后续是 UNC 宽字符字符串（指针指向缓冲区内部该位置）。
#[cfg(target_os = "windows")]
fn mapped_drive_to_unc(path: &str) -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_MORE_DATA, NO_ERROR};
    use windows::Win32::NetworkManagement::WNet::{
        WNetGetUniversalNameW, UNIVERSAL_NAME_INFO_LEVEL,
    };

    // 只处理盘符路径（Y:\...），UNC/URI 不用转换
    let bytes = path.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return None;
    }

    // 输入路径转 UTF-16，确保有 null terminator
    let input_wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();

    // 先查所需缓冲区大小
    let mut size: u32 = 0;
    let rc = unsafe {
        WNetGetUniversalNameW(
            PCWSTR(input_wide.as_ptr()),
            UNIVERSAL_NAME_INFO_LEVEL,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != ERROR_MORE_DATA {
        return None; // 盘已断开或不是映射盘
    }

    // 分配缓冲区再查一次（分配 size 字节；API 内部会填 UNC 字符串到缓冲区）
    let mut buf: Vec<u8> = vec![0u8; size as usize];
    let rc = unsafe {
        WNetGetUniversalNameW(
            PCWSTR(input_wide.as_ptr()),
            UNIVERSAL_NAME_INFO_LEVEL,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut size,
        )
    };
    if rc != NO_ERROR {
        return None;
    }

    // UNIVERSAL_NAME_INFO 在缓冲区起始处，只有一个 PWSTR 字段（8 字节 on x64）。
    // 但该指针指向的是**进程内地址**——在当前进程中，API 实际把 UNC 字符串
    // 放在 buf 内部，指针值就是 buf.as_ptr() + offset。
    // 我们把 buf 当作 [u16] 扫描：跳过前 8 字节（结构体头），
    // 从第一个非零宽字符开始读，直到遇到 null terminator。
    let wide = unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr() as *const u16,
            buf.len() / 2,
        )
    };
    // 前 4 个 u16 = 8 字节（PWSTR 指针），跳过；从 buf 内部找首个 '\'
    // 实际上更简单：从头扫描，跳过零值，找非零起始
    let mut start = 0;
    while start < wide.len() && wide[start] == 0 {
        start += 1;
    }
    if start >= wide.len() {
        return None;
    }
    let mut end = start;
    while end < wide.len() && wide[end] != 0 {
        end += 1;
    }
    if end <= start {
        return None;
    }
    String::from_utf16(&wide[start..end]).ok()
}

/// 是否为需要预检的网络路径。
///
/// - URI scheme：`smb://` / `webdav://` / `upnp://`；
/// - Windows UNC：`\\server\share`；
/// - Windows 映射盘符（关键！）：`Y:\music` 实际指向网络共享，按
///   `GetDriveTypeW` 返回 `DRIVE_REMOTE`(=4) 判定——否则「把共享映射成盘符」
///   的用户会被当成本地盘，所有 preflight 链路完全不触发，SMB stat
///   / File::open 照常卡死；
/// - Linux：`//host/share` / `/mnt/` / `/run/media/`。
///
/// 此函数在扫描、预加载、播放、engine 解码四条路径上统一调用，保证
/// 同一映射盘符在所有环节都走「preflight → 拉黑 → 静默跳过」策略。
pub fn is_network_path(path: &str) -> bool {
    // 先处理 URI scheme（跨平台，不依赖系统 API）
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("smb://") || lower.starts_with("webdav://") || lower.starts_with("upnp://") {
        return true;
    }
    // UNC 前缀（跨平台：Windows \\ 与 Linux/macOS //）
    if path.starts_with("\\\\") || path.starts_with("//") {
        return true;
    }
    // Linux：/mnt/、/run/media/ 等非常驻挂载
    #[cfg(target_os = "linux")]
    {
        if path.starts_with("/mnt/") || path.starts_with("/run/media/") {
            return true;
        }
    }
    // Windows：映射盘符检测（Y:\ 实际指向网络共享 → GetDriveTypeW DRIVE_REMOTE=4）
    #[cfg(target_os = "windows")]
    {
        if is_windows_remote_drive(path) {
            return true;
        }
    }
    false
}

/// Windows：路径带盘符且该盘是「网络驱动器」时为 true。
///
/// 识别规则：首字符是 ASCII 字母、次字符是 ':'、后跟 '\\' 或 '/'。
/// `GetDriveTypeW` 的返回值：DRIVE_FIXED=3（本地盘）、DRIVE_REMOTE=4（网络盘）。
#[cfg(target_os = "windows")]
fn is_windows_remote_drive(path: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;

    let bytes = path.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let root: Vec<u16> = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase())
        .encode_utf16()
        .collect();
    // DRIVE_REMOTE = 4；别写成 3（那是 DRIVE_FIXED，会误判本地盘）
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == 4 }
}

/// 提取共享级键：同一共享下的所有曲目共享冷却状态。
///
/// - `\\server\share\dir\a.flac` → `\\server\share`
/// - `smb://host/share/a.flac` → `smb://host`
/// - Windows 映射盘符 `Y:\music\a.flac` → `Y:\`（同一盘符下所有曲目共享冷却）
fn share_key(path: &str) -> String {
    // 映射盘符：提取盘符根（Y:\），同一盘符下所有曲目都在同一网络共享上
    #[cfg(target_os = "windows")]
    {
        let bytes = path.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
            return format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
        }
    }
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.splitn(3, '\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        if !server.is_empty() {
            return if share.is_empty() {
                format!("\\\\{server}")
            } else {
                format!("\\\\{server}\\{share}")
            };
        }
    }
    if let Some(pos) = path.find("://") {
        let scheme = &path[..pos];
        let rest = &path[pos + 3..];
        let host = rest.split('/').next().unwrap_or("");
        if !host.is_empty() {
            return format!("{scheme}://{host}");
        }
    }
    path.to_string()
}

/// 共享键是否处于冷却期（此前探测超时）。调用方已保证 `key` 是共享键。
fn is_blacklisted_key(key: &str) -> bool {
    if !is_network_path(key) {
        return false;
    }
    let mut guard = blacklist_state().lock().unwrap_or_else(|e| e.into_inner());
    match guard.get(key) {
        Some(until) if *until > Instant::now() => true,
        Some(_) => {
            guard.remove(key);
            false
        }
        None => false,
    }
}

/// 共享是否处于冷却期（此前探测超时）。
pub fn is_blacklisted(path: &str) -> bool {
    if !is_network_path(path) {
        return false;
    }
    is_blacklisted_key(&share_key(path))
}

/// 按共享键拉黑：已处于冷却期时静默返回（不重复刷日志）。
fn blacklist_key(key: &str, reason: &str) {
    {
        let mut guard = blacklist_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(until) = guard.get(key) {
            if *until > Instant::now() {
                return;
            }
        }
        guard.insert(key.to_string(), Instant::now() + BLACKLIST_TTL);
    }
    ensure_retry_watchdog();
    crate::player::trace::log(format!(
        "[net] 共享 {key} 不可达，{}s 内不再访问（{reason}）",
        BLACKLIST_TTL.as_secs()
    ));
}

/// 将共享加入短期黑名单，并写一条可追溯的日志。
pub fn blacklist(path: &str, reason: &str) {
    if !is_network_path(path) {
        return;
    }
    blacklist_key(&share_key(path), reason);
}

/// 启动 / 曲库刷新后的后台预探测：对曲库中出现的每个网络共享做一次
/// 带硬超时的连通性探测，不可达的共享**立即拉黑**。
/// 目标：共享宕机时播放路径零网络访问、零报错、零等待 —— 播放前就已知谁不可达。
/// 全程后台线程，绝不阻塞调用方。
pub fn preprobe(paths: &[String]) {
    let mut shares: Vec<String> = Vec::new();
    for p in paths {
        if is_network_path(p) {
            let key = share_key(p);
            if !shares.contains(&key) {
                shares.push(key);
            }
        }
    }
    if shares.is_empty() {
        return;
    }
    ensure_retry_watchdog();
    let _ = std::thread::Builder::new()
        .name("net-preprobe".into())
        .spawn(move || {
            for key in shares {
                if is_blacklisted_key(&key) {
                    continue;
                }
                if tcp_probe(&key) {
                    crate::player::trace::log(format!("[net] 预探测可达 {key}"));
                } else {
                    blacklist_key(&key, "启动预探测：共享不可达");
                }
            }
        });
}

/// 扫描 / 监听前的根可达性过滤。
///
/// 断网时逐首访问 UNC/WebDAV 共享会让 `read_dir` 阻塞到 SMB 超时，启动扫描
/// 长时间不结束。这里在**遍历之前**按共享做一次带硬超时的 TCP 探测，
/// 不可达的整根直接跳过并拉黑（播放路径随后也零等待跳过）。
///
/// 返回 `(可达根, 被跳过的根)`；本地根不做任何网络访问，原样保留。
pub fn filter_reachable_roots(roots: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let mut reachable = Vec::with_capacity(roots.len());
    let mut skipped = Vec::new();
    let mut probed: HashMap<String, bool> = HashMap::new();
    for root in roots {
        let text = root.to_string_lossy().to_string();
        if !is_network_path(&text) {
            reachable.push(root.clone());
            continue;
        }
        let key = share_key(&text);
        let ok = match probed.get(&key) {
            Some(ok) => *ok,
            None => {
                let ok = !is_blacklisted_key(&key) && tcp_probe(&key);
                if !ok {
                    blacklist_key(&key, "扫描根可达性探测失败");
                }
                probed.insert(key, ok);
                ok
            }
        };
        if ok {
            reachable.push(root.clone());
        } else {
            skipped.push(text);
        }
    }
    (reachable, skipped)
}

/// 路径是否位于已跳过的离线根之下（用于阻止删除检测误删离线曲目）。
pub fn is_under_skipped_roots(path: &str, roots: &[String]) -> bool {
    let normalize = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
    let p = normalize(path);
    roots
        .iter()
        .any(|r| p == normalize(r) || p.starts_with(&(normalize(r) + "/")))
}

/// 生成扫描完成事件里的机器码错误（前端按 marker 映射为双语提示）。
pub fn skipped_roots_error(skipped: &[String]) -> String {
    format!("{NETWORK_SKIP_MARKER}{}", skipped.len())
}

/// 播放前预检网络路径；本地路径直接通过。
///
/// 返回 `Err` 表示该曲目应被跳过（主机不可达 / 正处于冷却期），
/// 调用方按普通播放失败处理即可（`play_or_skip` 会继续下一首）。
/// 探测只做 TCP 握手，**不会**打开文件——打不开的单曲由后续读取快速失败并跳过。
pub fn preflight(path: &str) -> Result<(), String> {
    if !is_network_path(path) {
        return Ok(());
    }
    if is_blacklisted(path) {
        return Err("网络共享近期无响应，已跳过".to_string());
    }
    let started = Instant::now();
    if tcp_probe(path) {
        crate::player::trace::log(format!(
            "[net] 预检通过 耗时 {}ms path={path}",
            started.elapsed().as_millis()
        ));
        Ok(())
    } else {
        blacklist(path, &format!("连通性预检失败 {}ms", started.elapsed().as_millis()));
        crate::player::trace::log(format!(
            "[net] 预检未通过（主机不可达），已跳过 path={path}"
        ));
        Err("网络共享无响应，已跳过".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_key_collapses_to_share_root() {
        assert_eq!(
            share_key("\\\\nas\\music\\a\\b.flac"),
            "\\\\nas\\music"
        );
        assert_eq!(share_key("smb://172.18.0.21/music/a.flac"), "smb://172.18.0.21");
        assert_eq!(share_key("webdav://host:5005/x.flac"), "webdav://host:5005");
    }

    #[test]
    fn local_paths_are_not_network() {
        assert!(!is_network_path("/music/a.flac"));
        assert!(!is_network_path("E:\\KwDownload\\a.flac"));
        assert!(is_network_path("\\\\nas\\music\\a.flac"));
        assert!(is_network_path("smb://nas/music/a.flac"));
    }

    #[test]
    fn skipped_roots_match_unc_and_webdav() {
        let skipped = vec![
            r"\\172.18.0.21\music".to_string(),
            "webdav://172.18.0.21:5005/sound".to_string(),
        ];
        assert!(is_under_skipped_roots(r"\\172.18.0.21\music\小苹果.flac", &skipped));
        assert!(is_under_skipped_roots(
            "webdav://172.18.0.21:5005/sound/#recycle/a.flac",
            &skipped
        ));
        assert!(!is_under_skipped_roots(r"E:\KwDownload\a.flac", &skipped));
    }

    #[test]
    fn skipped_roots_error_uses_machine_code() {
        assert_eq!(
            skipped_roots_error(&["a".into(), "b".into()]),
            format!("{NETWORK_SKIP_MARKER}2")
        );
    }

    #[test]
    fn probe_target_parses_host_and_ports() {
        assert_eq!(
            probe_target("\\\\172.18.0.21\\sound\\a.flac"),
            Some(("172.18.0.21".to_string(), vec![445, 139]))
        );
        assert_eq!(
            probe_target("smb://nas/music/a.flac"),
            Some(("nas".to_string(), vec![445, 139]))
        );
        assert_eq!(
            probe_target("webdav://host:5005/x.flac"),
            Some(("host".to_string(), vec![5005]))
        );
        assert_eq!(probe_target("E:\\KwDownload\\a.flac"), None);
    }
}
