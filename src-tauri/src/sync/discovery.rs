//! 无网同步 Phase 2：局域网 UDP 广播发现
//!
//! 每 3 秒向 `255.255.255.255` 与 `127.0.0.1` 广播 announce；收到 announce 的设备
//! 单播回 ack。收到的设备信息带 30 秒有效期，由命令层过滤过期记录。
//! 所有流量只有设备 ID / 名称 / 长期公钥 / TCP 端口，不含播放状态。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::task::JoinHandle;

use crate::error::{AppError, AppResult};

use super::identity::DeviceIdentity;

/// 发现到新设备时推送给前端的事件名；前端收到后重新拉取 overview。
pub const PEERS_CHANGED_EVENT: &str = "sync://peers-changed";

pub const DISCOVERY_PORT: u16 = 47_892;
pub const TCP_PORT: u16 = 47_893;
pub const PEER_TTL_SECS: i64 = 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum DiscoveryMessage {
    Announce {
        device_id: String,
        name: String,
        tcp_port: u16,
        public_key: String,
    },
    Ack {
        device_id: String,
        name: String,
        tcp_port: u16,
        public_key: String,
    },
}

impl DiscoveryMessage {
    pub fn announce(identity: &DeviceIdentity, tcp_port: u16) -> Self {
        let dto = identity.dto();
        Self::Announce {
            device_id: dto.device_id,
            name: dto.name,
            tcp_port,
            public_key: dto.public_key,
        }
    }

    fn ack(identity: &DeviceIdentity, tcp_port: u16) -> Self {
        let dto = identity.dto();
        Self::Ack {
            device_id: dto.device_id,
            name: dto.name,
            tcp_port,
            public_key: dto.public_key,
        }
    }

    fn fields(&self) -> (&str, &str, u16, &str) {
        match self {
            Self::Announce {
                device_id,
                name,
                tcp_port,
                public_key,
            }
            | Self::Ack {
                device_id,
                name,
                tcp_port,
                public_key,
            } => (device_id, name, *tcp_port, public_key),
        }
    }
}

pub fn encode(message: &DiscoveryMessage) -> AppResult<Vec<u8>> {
    serde_json::to_vec(message).map_err(|e| AppError::Sync(format!("编码发现包失败: {e}")))
}

pub fn decode(bytes: &[u8]) -> AppResult<DiscoveryMessage> {
    serde_json::from_slice(bytes).map_err(|e| AppError::Sync(format!("解码发现包失败: {e}")))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub name: String,
    pub public_key: String,
    pub tcp_port: u16,
    pub address: SocketAddr,
    pub last_seen: i64,
}

pub type PeerMap = Arc<Mutex<HashMap<String, DiscoveredPeer>>>;

/// 判断接口是否为虚拟网卡（Hyper-V / VMware / VirtualBox / WSL / Docker / VPN 等）。
/// 这类接口的 IP 往往不是用户真实 LAN 地址，参与广播会把发现流量发到错误的子网。
fn is_virtual_iface(name: &str) -> bool {
    let lower = name.to_lowercase();
    // 热点 / 移动数据共享的真实出口常带 "Virtual" 字样（Windows 的
    // Wi-Fi Direct Virtual Adapter、Hosted Network Adapter 就是热点子网的
    // 宿主接口）。这类接口必须保留，否则双机走手机热点 / Windows 移动热点时
    // 发现广播发不出去，表现为「同一网段却互相发现不了」。
    const SHARING_KEYWORDS: &[&str] = &["wi-fi direct", "hosted network"];
    if SHARING_KEYWORDS.iter().any(|k| lower.contains(k)) {
        return false;
    }
    const VIRTUAL_KEYWORDS: &[&str] = &[
        "vethernet",
        "virtual",
        "vmware",
        "virtualbox",
        "hyper-v",
        "wsl",
        "docker",
        "tap",
        "tun",
        "vpn",
        "pseudo",
    ];
    VIRTUAL_KEYWORDS.iter().any(|k| lower.contains(k))
}

/// 判断 IPv4 是否为非真实 LAN 地址（环回 / 未指定 / 链路本地 169.254）。
fn is_usable_lan_ip(ip: std::net::Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !(ip.octets()[0] == 169 && ip.octets()[1] == 254)
}

/// 本机首选 IPv4 地址（非环回、非虚拟网卡、非链路本地），用于配对信息展示。
pub fn local_ipv4() -> Option<std::net::Ipv4Addr> {
    // 先严格过滤虚拟网卡；若无结果，放宽为任意非环回 IPv4，避免显示 “—”
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in &ifaces {
            if is_virtual_iface(&iface.name) {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = &iface.addr {
                if is_usable_lan_ip(v4.ip) {
                    return Some(v4.ip);
                }
            }
        }
        for iface in &ifaces {
            if let if_addrs::IfAddr::V4(v4) = &iface.addr {
                if !v4.ip.is_loopback() && !v4.ip.is_unspecified() {
                    return Some(v4.ip);
                }
            }
        }
    }
    None
}

/// 计算广播目标集合：
///  - 有限广播 255.255.255.255（多数 LAN 可用）
///  - 环回 127.0.0.1（本机多窗口 / 测试）
///  - 每个本机 IPv4 接口的子网定向广播（Windows 多网卡 / VPN 场景，
///    有限广播常只走默认路由网卡，局域网对端收不到）。
///
/// 失败时退化为仅有限广播 + 环回，绝不 panic。
fn broadcast_targets(port: u16) -> Vec<SocketAddr> {
    let mut targets = vec![
        SocketAddr::from(([255, 255, 255, 255], port)),
        SocketAddr::from(([127, 0, 0, 1], port)),
    ];
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            let if_addrs::IfAddr::V4(v4) = iface.addr else {
                continue;
            };
            // 广播目标**不再按网卡名过滤虚拟网卡**：Windows 移动热点 /
            // 手机 USB 网络共享创建的网卡名常含 "virtual"/"hosted"，此前被
            // is_virtual_iface 过滤，导致热点网段的定向广播漏发，两设备明明
            // 同网段却互相发现不了。多向几个网卡发广播无副作用，漏发才致命。
            if !is_usable_lan_ip(v4.ip) {
                continue;
            }
            // 优先用系统给出的 broadcast；没有则由地址 + 掩码算：ip | !netmask。
            let broadcast = v4.broadcast.unwrap_or_else(|| {
                let ip_bits = u32::from(v4.ip);
                let mask_bits = u32::from(v4.netmask);
                std::net::Ipv4Addr::from(ip_bits | !mask_bits)
            });
            if broadcast.is_broadcast() || broadcast.is_unspecified() {
                continue;
            }
            targets.push(SocketAddr::from((broadcast, port)));
        }
    }
    // 去重，避免同一广播地址重复发送
    targets.sort();
    targets.dedup();
    targets
}

/// 把用户输入的 IP / 主机名解析为发现端口地址。
///
/// 支持 `192.168.1.10` 与 `192.168.1.10:47892` 两种写法；未带端口时用默认发现端口。
async fn resolve_probe_target(host: &str) -> AppResult<SocketAddr> {
    let host = host.trim();
    if host.is_empty() {
        return Err(AppError::Sync("对端地址不能为空".to_string()));
    }
    if let Ok(address) = host.parse::<SocketAddr>() {
        return Ok(address);
    }
    let (name, port) = if let Some((name, port)) = host.rsplit_once(':') {
        let port = port
            .parse::<u16>()
            .map_err(|_| AppError::Sync("对端端口不合法".to_string()))?;
        (name, port)
    } else {
        (host, DISCOVERY_PORT)
    };
    if name.is_empty() {
        return Err(AppError::Sync("对端地址不能为空".to_string()));
    }
    let mut addresses = tokio::net::lookup_host((name, port))
        .await
        .map_err(|e| AppError::Sync(format!("解析对端地址失败: {e}")))?;
    addresses
        .find(|address| address.is_ipv4())
        .or_else(|| addresses.next())
        .ok_or_else(|| AppError::Sync("无法解析对端地址".to_string()))
}

/// 直连探测：向指定 IP 单播 announce，等待对端 ack。
///
/// 广播在部分 Android/车机网络或被 AP 隔离的局域网里会被丢弃，但设备间单播仍通。
/// 用户在实验室面板填入对端 IP 后走这条路径，拿到设备信息后复用既有配对流程。
pub async fn probe_peer(host: &str, identity: &DeviceIdentity) -> AppResult<DiscoveredPeer> {
    let target = resolve_probe_target(host).await?;
    let socket = tokio::net::UdpSocket::bind(("0.0.0.0", 0))
        .await
        .map_err(|e| AppError::Sync(format!("创建直连探测套接字失败: {e}")))?;
    let bytes = encode(&DiscoveryMessage::announce(identity, TCP_PORT))?;
    let timeout_error = || {
        AppError::Sync("直连探测超时，请确认对端已开启设备发现且在同一网络".to_string())
    };

    let mut buffer = [0u8; 2048];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut next_send = tokio::time::Instant::now();
    loop {
        // 每 500ms 重发一次 announce：AP 隔离 / WiFi 省电常会丢掉首个单播包，
        // 原「单次发送 + 3 秒等待」过于脆弱，表现为「同一网络填 IP 也连不上」。
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(timeout_error());
        }
        if now >= next_send {
            let _ = socket.send_to(&bytes, target).await;
            next_send = now + Duration::from_millis(500);
        }
        let (len, source) =
            match tokio::time::timeout_at(deadline, socket.recv_from(&mut buffer)).await {
                Err(_) => return Err(timeout_error()),
                Ok(Ok(pair)) => pair,
                Ok(Err(e)) => return Err(AppError::Sync(format!("直连探测接收失败: {e}"))),
            };
        let Ok(message) = decode(&buffer[..len]) else {
            continue;
        };
        let (device_id, name, tcp_port, public_key) = message.fields();
        // 接受对端回给我们、或它自己广播出来的 announce / ack，只要不是本机。
        if device_id == identity.device_id {
            continue;
        }
        return Ok(DiscoveredPeer {
            device_id: device_id.to_string(),
            name: name.to_string(),
            public_key: public_key.to_string(),
            tcp_port,
            address: source,
            last_seen: chrono::Utc::now().timestamp(),
        });
    }
}

/// 单播探测目标：记忆地址（`sync_peers.address`，重启前配对过的设备）
/// ∪ 发现表内地址；端口统一修正为发现端口（直连探测的 source 可能是
/// 临时端口，直接回发会打错端口）。
fn unicast_targets(peers: &PeerMap, known: &[SocketAddr], port: u16) -> Vec<SocketAddr> {
    let mut targets: Vec<SocketAddr> = known
        .iter()
        .map(|addr| SocketAddr::new(addr.ip(), port))
        .collect();
    if let Ok(map) = peers.lock() {
        targets.extend(map.values().map(|p| SocketAddr::new(p.address.ip(), port)));
    }
    targets.sort();
    targets.dedup();
    targets
}

/// 从持久化的 `sync_peers` 动态读取已配对设备的最新记忆地址。
///
/// 发现循环启动时传入的 `known` 是一次性快照；若设备换了 IP / 换了 WiFi，
/// 旧地址探测永远不通。每轮 tick 重新读库，实现「设备靠近即自动重新发现」
/// （配合 reconnect 循环自动建链），无需用户手动重连。
fn refresh_known_targets(app: &Option<AppHandle>, port: u16) -> Vec<SocketAddr> {
    let Some(app) = app else {
        return Vec::new();
    };
    let state = app.state::<crate::AppState>();
    let library = state.library.lock().unwrap_or_else(|e| e.into_inner());
    let records = match library.sync_peers() {
        Ok(list) => list,
        Err(e) => {
            eprintln!("[sync] 读取记忆设备失败: {e}");
            return Vec::new();
        }
    };
    records
        .into_iter()
        .filter_map(|record| {
            let ip: std::net::IpAddr = record.address.parse().ok()?;
            Some(SocketAddr::new(ip, port))
        })
        .collect()
}

/// 启动发现循环；返回的 JoinHandle 被 abort 或 cancel 置位即停止。
///
/// `known` 是持久化的记忆地址（上次会话对端可达 IP）：除每 3 秒广播外，
/// 每轮还会向这些地址以及发现表内地址**主动单播** announce —— 广播在
/// AP 隔离 / 手机热点共享网络里常被丢弃，但设备间单播仍通，对端回 ack
/// 即完成发现。这是「真正的设备发现」兜底，不再依赖用户手填 IP。
pub fn start(
    identity: Arc<DeviceIdentity>,
    peers: PeerMap,
    cancel: Arc<AtomicBool>,
    port: u16,
    app: Option<AppHandle>,
    known: Vec<SocketAddr>,
) -> AppResult<JoinHandle<()>> {
    let std_socket = std::net::UdpSocket::bind(("0.0.0.0", port))
        .map_err(|e| AppError::Sync(format!("绑定 UDP {} 端口失败: {e}", port)))?;
    std_socket
        .set_broadcast(true)
        .map_err(|e| AppError::Sync(format!("启用 UDP 广播失败: {e}")))?;
    let socket = tokio::net::UdpSocket::from_std(std_socket)
        .map_err(|e| AppError::Sync(format!("接入异步 UDP 失败: {e}")))?;

    Ok(tokio::spawn(async move {
        let mut buffer = [0u8; 2048];
        let mut ticker = tokio::time::interval(Duration::from_secs(3));
        // 启动即时 announce 突发，不必等第一个 tick，加快冷启动时的相互发现。
        // 记忆地址同样在首发里直探：重启后第一秒就开始回连尝试。
        if let Ok(bytes) = encode(&DiscoveryMessage::announce(&identity, TCP_PORT)) {
            let mut targets = broadcast_targets(port);
            targets.extend(unicast_targets(&peers, &known, port));
            for _ in 0..3 {
                for target in &targets {
                    let _ = socket.send_to(&bytes, *target).await;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        // 记录上次推送的设备集合，仅在新设备出现或设备信息变化时 emit，
        // 避免每 3 秒一次的无意义事件风暴。
        let mut last_notified: Vec<(String, String)> = Vec::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            tokio::select! {
                _ = ticker.tick() => {
                    let Ok(bytes) = encode(&DiscoveryMessage::announce(&identity, TCP_PORT)) else {
                        continue;
                    };
                    for target in broadcast_targets(port) {
                        let _ = socket.send_to(&bytes, target).await;
                    }
                    // 主动单播探测：广播到不了的网络里，靠记忆地址与
                    // 发现表地址直发 announce，对端回 ack 即刷新发现。
                    // 每轮重新读取已配对设备地址，设备换 IP / 靠近后能自动重新发现。
                    let mut current_known = known.clone();
                    current_known.extend(refresh_known_targets(&app, port));
                    current_known.sort();
                    current_known.dedup();
                    for target in unicast_targets(&peers, &current_known, port) {
                        let _ = socket.send_to(&bytes, target).await;
                    }
                }
                received = socket.recv_from(&mut buffer) => {
                    let Ok((len, source)) = received else { continue };
                    let Ok(message) = decode(&buffer[..len]) else { continue };
                    let (device_id, name, tcp_port, public_key) = message.fields();
                    if device_id == identity.device_id {
                        continue;
                    }
                    if matches!(message, DiscoveryMessage::Announce { .. }) {
                        if let Ok(bytes) = encode(&DiscoveryMessage::ack(&identity, TCP_PORT)) {
                            let _ = socket.send_to(&bytes, source).await;
                        }
                    }
                    let peer = DiscoveredPeer {
                        device_id: device_id.to_string(),
                        name: name.to_string(),
                        public_key: public_key.to_string(),
                        tcp_port,
                        address: source,
                        last_seen: chrono::Utc::now().timestamp(),
                    };
                    let mut changed = false;
                    if let Ok(mut map) = peers.lock() {
                        match map.get(&peer.device_id) {
                            Some(old) if old.name == peer.name && old.public_key == peer.public_key => {}
                            _ => changed = true,
                        }
                        map.insert(peer.device_id.clone(), peer);
                    }
                    // 设备集合变化（新设备 / 改名 / 换密钥）时推送事件，
                    // 前端据此拉取最新 overview —— 修复"快照停留在启动瞬间"的问题。
                    if changed {
                        let current: Vec<(String, String)> = peers
                            .lock()
                            .ok()
                            .map(|map| {
                                let now = chrono::Utc::now().timestamp();
                                map.values()
                                    .filter(|p| now - p.last_seen <= PEER_TTL_SECS)
                                    .map(|p| (p.device_id.clone(), p.name.clone()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut sorted = current.clone();
                        sorted.sort();
                        if sorted != last_notified {
                            last_notified = sorted;
                            if let Some(app) = &app {
                                let _ = app.emit(PEERS_CHANGED_EVENT, &current);
                            }
                        }
                    }
                }
            }
        }
    }))
}

pub fn is_fresh(peer: &DiscoveredPeer) -> bool {
    chrono::Utc::now().timestamp() - peer.last_seen <= PEER_TTL_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_message_roundtrip() {
        let message = DiscoveryMessage::Announce {
            device_id: "abc".into(),
            name: "desk".into(),
            tcp_port: TCP_PORT,
            public_key: "key".into(),
        };
        let decoded = decode(&encode(&message).unwrap()).unwrap();
        assert_eq!(decoded, message);
    }

    #[test]
    fn rejects_garbage_discovery_packet() {
        assert!(decode(b"not-json").is_err());
    }

    #[tokio::test]
    async fn probe_target_accepts_ip_with_and_without_port() {
        let with_port = resolve_probe_target("127.0.0.1:12345").await.unwrap();
        assert_eq!(with_port.port(), 12345);

        let default_port = resolve_probe_target("127.0.0.1").await.unwrap();
        assert_eq!(default_port.port(), DISCOVERY_PORT);
    }
}
