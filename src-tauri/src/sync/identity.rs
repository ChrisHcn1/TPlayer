//! 无网同步 Phase 2：设备长期身份
//!
//! 每台设备生成一次 Ed25519 密钥对并持久化 PKCS#8，设备 ID = 公钥 SHA-256 前 16 字节十六进制。
//! 长期私钥只在本机内存 / 应用数据目录中出现，局域网内只传公钥与签名。

use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceIdentityDto {
    pub device_id: String,
    pub name: String,
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredIdentity {
    pkcs8: String,
    name: String,
}

#[derive(Clone)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub name: String,
    pub public_key: Vec<u8>,
    key_pair: Arc<Ed25519KeyPair>,
}

impl DeviceIdentity {
    /// 读取已保存身份；文件缺失 / 损坏时生成新身份并原子落盘。
    pub fn load_or_create(path: &Path) -> AppResult<Self> {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(stored) = serde_json::from_slice::<StoredIdentity>(&bytes) {
                if let Ok(pkcs8) = STANDARD.decode(stored.pkcs8.as_bytes()) {
                    if let Ok(key_pair) = Ed25519KeyPair::from_pkcs8(&pkcs8) {
                        return Ok(Self::from_key_pair(key_pair, stored.name));
                    }
                }
            }
        }

        let rng = SystemRandom::new();
        let document = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|e| AppError::Sync(format!("生成设备密钥失败: {e:?}")))?;
        let pkcs8 = document.as_ref().to_vec();
        let key_pair = Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map_err(|e| AppError::Sync(format!("解析新设备密钥失败: {e:?}")))?;
        let name = default_device_name();
        let stored = StoredIdentity {
            pkcs8: STANDARD.encode(&pkcs8),
            name: name.clone(),
        };
        let json = serde_json::to_vec(&stored)
            .map_err(|e| AppError::Sync(format!("序列化设备身份失败: {e}")))?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &json)
            .map_err(|e| AppError::Sync(format!("写入设备身份临时文件失败: {e}")))?;
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path)
            .map_err(|e| AppError::Sync(format!("保存设备身份失败: {e}")))?;
        Ok(Self::from_key_pair(key_pair, name))
    }

    fn from_key_pair(key_pair: Ed25519KeyPair, name: String) -> Self {
        let public_key = key_pair.public_key().as_ref().to_vec();
        let device_id = device_id_from_public_key(&public_key);
        Self {
            device_id,
            name,
            public_key,
            key_pair: Arc::new(key_pair),
        }
    }

    pub fn dto(&self) -> DeviceIdentityDto {
        DeviceIdentityDto {
            device_id: self.device_id.clone(),
            name: self.name.clone(),
            public_key: STANDARD.encode(&self.public_key),
        }
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.key_pair.sign(message).as_ref().to_vec()
    }

    /// 验签：只接受 32 字节原始 Ed25519 公钥。
    pub fn verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
        if public_key.len() != 32 {
            return false;
        }
        UnparsedPublicKey::new(&ED25519, public_key)
            .verify(message, signature)
            .is_ok()
    }
}

fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "TPlayer".to_string())
}

pub fn device_id_from_public_key(public_key: &[u8]) -> String {
    let digest = Sha256::digest(public_key);
    digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_identity_path(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "tplayer-sync-identity-{name}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn identity_is_stable_after_reload() {
        let path = temp_identity_path("stable");
        let first = DeviceIdentity::load_or_create(&path).unwrap();
        let second = DeviceIdentity::load_or_create(&path).unwrap();
        assert_eq!(first.device_id, second.device_id);
        assert_eq!(first.public_key, second.public_key);
        assert_eq!(first.device_id.len(), 32);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn ed25519_signature_verifies_and_rejects_tampering() {
        let path = temp_identity_path("signature");
        let identity = DeviceIdentity::load_or_create(&path).unwrap();
        let message = b"handshake";
        let signature = identity.sign(message);
        assert!(DeviceIdentity::verify(
            &identity.public_key,
            message,
            &signature
        ));
        assert!(!DeviceIdentity::verify(
            &identity.public_key,
            b"tampered",
            &signature
        ));
        std::fs::remove_file(path).unwrap();
    }
}
