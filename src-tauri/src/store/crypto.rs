//! 字段级加密（AES-256-GCM）。
//!
//! 布局：`[12 字节 nonce][ciphertext || tag]`。
//! 密钥：首次运行时生成 32 字节随机密钥，落在应用数据目录、权限 0600。
//!
//! 与方案的偏差（已写进 README 待办）：方案要求 Keychain 派生密钥，本版先落
//! 文件级 0600 作为 Task 0 的可用实现；Task 2 换成 Keychain 条目时只改
//! `KeyMaterial::load_or_create` 一处，密文格式不变。

use std::fs;
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};

const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const AAD: &[u8] = b"muse-manager/v1/cookie";

#[derive(Debug)]
pub enum CryptoError {
  Io(String),
  Key(String),
  Open(String),
  Seal(String),
  Malformed,
}

impl std::fmt::Display for CryptoError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::Io(m) => write!(f, "密钥文件读写失败: {m}"),
      Self::Key(m) => write!(f, "密钥无效: {m}"),
      Self::Open(m) => write!(f, "解密失败: {m}"),
      Self::Seal(m) => write!(f, "加密失败: {m}"),
      Self::Malformed => write!(f, "密文格式错误"),
    }
  }
}

impl std::error::Error for CryptoError {}

pub struct FieldCipher {
  cipher: Aes256Gcm,
}

impl FieldCipher {
  pub fn load_or_create(key_path: &Path) -> Result<Self, CryptoError> {
    let raw = read_or_create_key(key_path)?;
    let key = Key::<Aes256Gcm>::from_slice(&raw);
    Ok(Self {
      cipher: Aes256Gcm::new(key),
    })
  }

  pub fn seal(&self, plaintext: &str) -> Result<Vec<u8>, CryptoError> {
    let mut nonce_bytes = [0u8; NONCE_LEN];
    let uuid = uuid::Uuid::new_v4();
    nonce_bytes.copy_from_slice(&uuid.as_bytes()[..NONCE_LEN]);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = self
      .cipher
      .encrypt(
        nonce,
        Payload {
          msg: plaintext.as_bytes(),
          aad: AAD,
        },
      )
      .map_err(|e| CryptoError::Seal(e.to_string()))?;
    let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
  }

  pub fn open(&self, blob: &[u8]) -> Result<String, CryptoError> {
    if blob.len() <= NONCE_LEN {
      return Err(CryptoError::Malformed);
    }
    let (nonce_bytes, ciphertext) = blob.split_at(NONCE_LEN);
    let nonce = Nonce::from_slice(nonce_bytes);
    let plaintext = self
      .cipher
      .decrypt(
        nonce,
        Payload {
          msg: ciphertext,
          aad: AAD,
        },
      )
      .map_err(|e| CryptoError::Open(e.to_string()))?;
    String::from_utf8(plaintext).map_err(|e| CryptoError::Open(e.to_string()))
  }
}

fn read_or_create_key(path: &Path) -> Result<Vec<u8>, CryptoError> {
  match fs::read(path) {
    Ok(bytes) => {
      if bytes.len() == KEY_LEN {
        Ok(bytes)
      } else {
        Err(CryptoError::Key(format!(
          "期望 {KEY_LEN} 字节，实际 {}",
          bytes.len()
        )))
      }
    }
    Err(err) if err.kind() == io::ErrorKind::NotFound => {
      let key = random_key();
      if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| CryptoError::Io(e.to_string()))?;
      }
      let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| CryptoError::Io(e.to_string()))?;
      use std::io::Write;
      file
        .write_all(&key)
        .map_err(|e| CryptoError::Io(e.to_string()))?;
      Ok(key)
    }
    Err(err) => Err(CryptoError::Io(err.to_string())),
  }
}

fn random_key() -> Vec<u8> {
  // uuid v4 提供 122 bit OS 熵；两段拼够 32 字节（Task 2 换 Keychain 后不需要这段）。
  let mut key = Vec::with_capacity(KEY_LEN);
  while key.len() < KEY_LEN {
    key.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
  }
  key.truncate(KEY_LEN);
  key
}

/// 数据目录下的密钥路径。
pub fn default_key_path(data_dir: &Path) -> PathBuf {
  data_dir.join("secrets").join("field.key")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn seal_open_roundtrip() {
    let dir = std::env::temp_dir().join(format!("mm-crypto-{}", uuid::Uuid::new_v4()));
    let path = default_key_path(&dir);
    let cipher = FieldCipher::load_or_create(&path).unwrap();
    let blob = cipher.seal("session=abc; other=1").unwrap();
    assert!(!blob.windows(3).any(|w| w == b"abc"));
    assert_eq!(cipher.open(&blob).unwrap(), "session=abc; other=1");
    let _ = fs::remove_dir_all(&dir);
  }

  #[test]
  fn ciphertext_with_wrong_key_fails() {
    let dir = std::env::temp_dir().join(format!("mm-crypto2-{}", uuid::Uuid::new_v4()));
    let cipher_a = FieldCipher::load_or_create(&default_key_path(&dir.join("a"))).unwrap();
    let cipher_b = FieldCipher::load_or_create(&default_key_path(&dir.join("b"))).unwrap();
    let blob = cipher_a.seal("secret").unwrap();
    assert!(cipher_b.open(&blob).is_err());
    let _ = fs::remove_dir_all(&dir);
  }
}
