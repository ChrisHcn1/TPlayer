//! 无网同步 Phase 2：X25519 + HKDF + AES-GCM
//!
//! 首次握手用临时 X25519 密钥交换出共享秘密：
//!   - SAS = HKDF(共享秘密, 排序后的双方临时公钥, "tplayer-sas-v1") 前 64 位取 6 位十进制；
//!   - 会话密钥 = HKDF(共享秘密, 排序后的双方临时公钥, 双方设备 ID + 方向)。
//!
//! 配对成功后只保留会话密钥，临时私钥立即丢弃；重连时重新协商新的临时密钥。

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::agreement::{self, EphemeralPrivateKey, UnparsedPublicKey};
use ring::hkdf;
use ring::rand::SystemRandom;

use crate::error::{AppError, AppResult};

pub const EPHEMERAL_PUBLIC_LEN: usize = 32;

pub fn decode_b64(value: &str, label: &str) -> AppResult<Vec<u8>> {
    STANDARD
        .decode(value.as_bytes())
        .map_err(|e| AppError::Sync(format!("{label} 解码失败: {e}")))
}

pub struct EphemeralKeyPair {
    private: EphemeralPrivateKey,
    public: Vec<u8>,
}

impl EphemeralKeyPair {
    pub fn generate() -> AppResult<Self> {
        let private = EphemeralPrivateKey::generate(&agreement::X25519, &SystemRandom::new())
            .map_err(|e| AppError::Sync(format!("生成临时密钥失败: {e:?}")))?;
        let public = private
            .compute_public_key()
            .map_err(|e| AppError::Sync(format!("计算临时公钥失败: {e:?}")))?
            .as_ref()
            .to_vec();
        Ok(Self { private, public })
    }

    pub fn public(&self) -> &[u8] {
        &self.public
    }

    pub fn public_b64(&self) -> String {
        STANDARD.encode(&self.public)
    }

    /// 消费临时私钥完成 ECDH，避免同一私钥被重用。
    pub fn into_shared_secret(self, peer_public: &[u8]) -> AppResult<Vec<u8>> {
        if peer_public.len() != EPHEMERAL_PUBLIC_LEN {
            return Err(AppError::Sync("对端临时公钥长度无效".to_string()));
        }
        agreement::agree_ephemeral(
            self.private,
            &UnparsedPublicKey::new(&agreement::X25519, peer_public),
            |secret| Ok::<_, AppError>(secret.to_vec()),
        )
        .map_err(|e| AppError::Sync(format!("X25519 密钥协商失败: {e}")))?
    }
}

fn hkdf32(shared: &[u8], salt: &[u8], info: &[u8]) -> AppResult<[u8; 32]> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(shared);
    let info_parts = [info];
    let okm = prk
        .expand(&info_parts, &AES_256_GCM)
        .map_err(|e| AppError::Sync(format!("HKDF 展开失败: {e:?}")))?;
    let mut key = [0u8; 32];
    okm.fill(&mut key)
        .map_err(|e| AppError::Sync(format!("HKDF 填充失败: {e:?}")))?;
    Ok(key)
}

fn sorted_pair<T: Ord + Copy>(a: T, b: T) -> (T, T) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

/// 派生 6 位 SAS 码（人类可读，仅用于配对确认，不作为加密密钥）。
pub fn derive_sas(shared: &[u8], my_public: &[u8], peer_public: &[u8]) -> AppResult<String> {
    let (low, high) = sorted_pair(my_public, peer_public);
    let mut salt = Vec::with_capacity(low.len() + high.len());
    salt.extend_from_slice(low);
    salt.extend_from_slice(high);
    let material = hkdf32(shared, &salt, b"tplayer-sas-v1")?;
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&material[..8]);
    let value = u64::from_be_bytes(bytes) % 1_000_000;
    Ok(format!("{value:06}"))
}

#[derive(Debug, Clone)]
pub struct SessionKeys {
    /// 发起方 → 接收方
    pub client_to_server: [u8; 32],
    /// 接收方 → 发起方
    pub server_to_client: [u8; 32],
}

/// 双方用同一共享秘密 + 临时公钥 + 设备 ID 得到同一对方向密钥。
pub fn derive_session_keys(
    shared: &[u8],
    my_public: &[u8],
    peer_public: &[u8],
    my_id: &str,
    peer_id: &str,
) -> AppResult<SessionKeys> {
    let (low_pub, high_pub) = sorted_pair(my_public, peer_public);
    let mut salt = Vec::with_capacity(low_pub.len() + high_pub.len());
    salt.extend_from_slice(low_pub);
    salt.extend_from_slice(high_pub);

    let (low_id, high_id) = sorted_pair(my_id, peer_id);
    let mut info = format!("tplayer-session-v1|{low_id}|{high_id}|").into_bytes();
    let c2s_info = [info.clone(), b"client-to-server".to_vec()].concat();
    let c2s = hkdf32(shared, &salt, &c2s_info)?;
    info.push(b'|');
    let s2c_info = [info, b"server-to-client".to_vec()].concat();
    let s2c = hkdf32(shared, &salt, &s2c_info)?;
    Ok(SessionKeys {
        client_to_server: c2s,
        server_to_client: s2c,
    })
}

fn nonce(seq: u32, from_initiator: bool) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&seq.to_be_bytes());
    bytes[4] = u8::from(from_initiator);
    Nonce::try_assume_unique_for_key(&bytes).expect("12 字节 nonce 长度固定合法")
}

/// 已建立会话的 AES-256-GCM 加解密器。
/// 每个方向独立递增序号；AAD 绑定序号，重放旧帧会被拒绝。
pub struct SessionCipher {
    send_key: LessSafeKey,
    recv_key: LessSafeKey,
    send_seq: u32,
    recv_seq: Option<u32>,
    send_from_initiator: bool,
}

impl SessionCipher {
    pub fn new(keys: &SessionKeys, is_initiator: bool) -> AppResult<Self> {
        let (send, recv) = if is_initiator {
            (keys.client_to_server, keys.server_to_client)
        } else {
            (keys.server_to_client, keys.client_to_server)
        };
        let send_key = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &send)
                .map_err(|e| AppError::Sync(format!("创建发送密钥失败: {e:?}")))?,
        );
        let recv_key = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &recv)
                .map_err(|e| AppError::Sync(format!("创建接收密钥失败: {e:?}")))?,
        );
        Ok(Self {
            send_key,
            recv_key,
            send_seq: 0,
            recv_seq: None,
            send_from_initiator: is_initiator,
        })
    }

    /// 返回帧头要写的序号与加密后的 payload（首字节为内层 FrameKind）。
    pub fn encrypt(&mut self, inner_kind: u8, payload: &[u8]) -> AppResult<(u32, Vec<u8>)> {
        let seq = self.send_seq;
        let mut data = Vec::with_capacity(1 + payload.len() + 16);
        data.push(inner_kind);
        data.extend_from_slice(payload);
        self.send_key
            .seal_in_place_append_tag(
                nonce(seq, self.send_from_initiator),
                Aad::from(seq.to_be_bytes().to_vec()),
                &mut data,
            )
            .map_err(|e| AppError::Sync(format!("AES-GCM 加密失败: {e:?}")))?;
        self.send_seq = self.send_seq.wrapping_add(1);
        Ok((seq, data))
    }

    pub fn decrypt(&mut self, seq: u32, ciphertext: &[u8]) -> AppResult<Vec<u8>> {
        if self.recv_seq.is_some_and(|last| seq <= last) {
            return Err(AppError::Sync("收到重复或乱序的加密帧".to_string()));
        }
        let mut data = ciphertext.to_vec();
        let plaintext_len = self
            .recv_key
            .open_in_place(
                nonce(seq, !self.send_from_initiator),
                Aad::from(seq.to_be_bytes().to_vec()),
                &mut data,
            )
            .map_err(|e| AppError::Sync(format!("AES-GCM 解密失败: {e:?}")))?
            .len();
        // open_in_place 只返回明文切片，不会缩短传入的 Vec；尾部仍是 GCM 标签。
        data.truncate(plaintext_len);
        self.recv_seq = Some(seq);
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecdh_sas_and_session_keys_agree() {
        let a = EphemeralKeyPair::generate().unwrap();
        let b = EphemeralKeyPair::generate().unwrap();
        let a_pub = a.public().to_vec();
        let b_pub = b.public().to_vec();
        let a_shared = a.into_shared_secret(&b_pub).unwrap();
        let b_shared = b.into_shared_secret(&a_pub).unwrap();
        assert_eq!(a_shared, b_shared);

        let sas_a = derive_sas(&a_shared, &a_pub, &b_pub).unwrap();
        let sas_b = derive_sas(&b_shared, &b_pub, &a_pub).unwrap();
        assert_eq!(sas_a, sas_b);
        assert_eq!(sas_a.len(), 6);
        assert!(sas_a.bytes().all(|b| b.is_ascii_digit()));

        let keys_a = derive_session_keys(&a_shared, &a_pub, &b_pub, "dev-a", "dev-b").unwrap();
        let keys_b = derive_session_keys(&b_shared, &b_pub, &a_pub, "dev-b", "dev-a").unwrap();
        assert_eq!(keys_a.client_to_server, keys_b.client_to_server);
        assert_eq!(keys_a.server_to_client, keys_b.server_to_client);
    }

    #[test]
    fn encrypted_frames_roundtrip_and_reject_replay() {
        let a = EphemeralKeyPair::generate().unwrap();
        let b = EphemeralKeyPair::generate().unwrap();
        let a_pub = a.public().to_vec();
        let b_pub = b.public().to_vec();
        let shared = a.into_shared_secret(&b_pub).unwrap();
        let keys = derive_session_keys(&shared, &a_pub, &b_pub, "a", "b").unwrap();

        let mut initiator = SessionCipher::new(&keys, true).unwrap();
        let mut responder = SessionCipher::new(&keys, false).unwrap();
        let (seq, ciphertext) = initiator.encrypt(4, b"ping").unwrap();
        let data = responder.decrypt(seq, &ciphertext).unwrap();
        assert_eq!(data[0], 4);
        assert_eq!(&data[1..], b"ping");
        assert!(responder.decrypt(seq, &ciphertext).is_err());

        let (seq, ciphertext) = responder.encrypt(4, b"pong").unwrap();
        let data = initiator.decrypt(seq, &ciphertext).unwrap();
        assert_eq!(&data[1..], b"pong");
    }
}
