//! 无网同步 Phase 2：TCP 帧协议
//!
//! 固定 16 字节头 + 长度受限的 payload：
//!   magic(4) = "TPL1" | version(1) | kind(1) | flags(1) | reserved(1)
//!   seq(4, 大端) | payload_len(4, 大端)
//!
//! `FrameCodec` 支持 TCP 流式粘包 / 半包；单帧上限 1 MiB，超限直接拒绝，
//! 防止对端声明一个巨大长度把接收缓冲区撑爆。

use crate::error::{AppError, AppResult};

/// 当前协议版本：版本协商失败时连接直接拒绝，不做隐式降级。
pub const PROTOCOL_VERSION: u8 = 1;
/// 单帧 payload 上限（1 MiB）
pub const MAX_FRAME_LEN: usize = 1 << 20;

const MAGIC: &[u8; 4] = b"TPL1";
const HEADER_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    /// 明文握手：长期公钥 + 临时公钥 + 签名
    Hello = 1,
    /// 首次配对：需要 6 位码确认
    PairRequired = 2,
    /// 已配对设备重连：长期身份签名通过，直接建立会话
    SessionReady = 3,
    /// 心跳（加密帧）
    Heartbeat = 4,
    /// 协议 / 身份错误
    Error = 5,
    /// 加密承载帧：payload[0] 是内层 FrameKind
    Encrypted = 6,
}

impl FrameKind {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Hello),
            2 => Some(Self::PairRequired),
            3 => Some(Self::SessionReady),
            4 => Some(Self::Heartbeat),
            5 => Some(Self::Error),
            6 => Some(Self::Encrypted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub encrypted: bool,
    pub seq: u32,
    pub payload: Vec<u8>,
}

/// 编码一帧。在线歌词 / 播放快照等后续阶段的数据都放进 payload。
pub fn encode_frame(
    kind: FrameKind,
    encrypted: bool,
    seq: u32,
    payload: &[u8],
) -> AppResult<Vec<u8>> {
    if payload.len() > MAX_FRAME_LEN {
        return Err(AppError::Sync(format!(
            "协议帧超过 {MAX_FRAME_LEN} 字节上限"
        )));
    }
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(PROTOCOL_VERSION);
    out.push(kind as u8);
    out.push(u8::from(encrypted));
    out.push(0);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// 增量解码器：`push()` 可反复喂入 TCP 分片，返回当前已完整收到的帧。
#[derive(Default)]
pub struct FrameCodec {
    buf: Vec<u8>,
}

impl FrameCodec {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> AppResult<Vec<Frame>> {
        self.buf.extend_from_slice(chunk);
        // 正常情况下缓冲区不会超过一帧；只允许少量跨帧余量，避免内存被恶意长度拖垮。
        if self.buf.len() > MAX_FRAME_LEN * 2 {
            return Err(AppError::Sync("协议接收缓冲区超限".to_string()));
        }
        let mut frames = Vec::new();
        loop {
            if self.buf.len() < HEADER_LEN {
                break;
            }
            if &self.buf[..4] != MAGIC {
                return Err(AppError::Sync("协议帧魔数不匹配".to_string()));
            }
            if self.buf[4] != PROTOCOL_VERSION {
                return Err(AppError::Sync(format!("不支持的协议版本: {}", self.buf[4])));
            }
            let Some(kind) = FrameKind::from_u8(self.buf[5]) else {
                return Err(AppError::Sync(format!("未知协议帧类型: {}", self.buf[5])));
            };
            let encrypted = self.buf[6] & 0x01 != 0;
            let seq = u32::from_be_bytes([self.buf[8], self.buf[9], self.buf[10], self.buf[11]]);
            let len = u32::from_be_bytes([self.buf[12], self.buf[13], self.buf[14], self.buf[15]])
                as usize;
            if len > MAX_FRAME_LEN {
                return Err(AppError::Sync("协议帧长度声明超限".to_string()));
            }
            if self.buf.len() < HEADER_LEN + len {
                break;
            }
            let payload = self.buf[HEADER_LEN..HEADER_LEN + len].to_vec();
            self.buf.drain(..HEADER_LEN + len);
            frames.push(Frame {
                kind,
                encrypted,
                seq,
                payload,
            });
        }
        Ok(frames)
    }

    pub fn pending_len(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_across_tcp_chunks() {
        let bytes = encode_frame(FrameKind::Heartbeat, true, 42, b"hello").unwrap();
        let mut codec = FrameCodec::new();
        assert!(codec.push(&bytes[..5]).unwrap().is_empty());
        assert!(codec.push(&bytes[5..17]).unwrap().is_empty());
        let frames = codec.push(&bytes[17..]).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].kind, FrameKind::Heartbeat);
        assert!(frames[0].encrypted);
        assert_eq!(frames[0].seq, 42);
        assert_eq!(frames[0].payload, b"hello");
        assert_eq!(codec.pending_len(), 0);
    }

    #[test]
    fn rejects_bad_magic_and_oversized_length() {
        let mut bytes = encode_frame(FrameKind::Hello, false, 0, b"x").unwrap();
        bytes[0] = b'X';
        assert!(FrameCodec::new().push(&bytes).is_err());

        let mut bytes = encode_frame(FrameKind::Hello, false, 0, b"x").unwrap();
        bytes[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(FrameCodec::new().push(&bytes).is_err());
    }
}
