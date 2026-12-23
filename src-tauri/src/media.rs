//! 媒体落盘缓存：把上游回复里的图/视频从内存（data URL）或 CDN（http）搬到本机磁盘，
//! 前端再用 Tauri 的 asset 协议（`convertFileSrc`）渲染。
//!
//! 为什么要落盘而不是直接把 data URL 塞进 <img>：
//! 1) 一条回复里可能有 12MB 的图，塞进 DOM 属性会把内存和 IPC 一起撑爆；
//! 2) 历史消息要能重开应用后还看得见 —— DOM 里的 data URL 不落库就没了；
//! 3) http 媒体需要带 cookie 和同一条出口去取，浏览器 `<img>` 取不了。
//!
//! 路径规则：`<data_dir>/media/<account_id>/<sha256 前 16 hex>.<ext>`
//! —— 内容寻址，同一张图重复出现只会存一份。

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use url::Url;

use crate::muse::http::{classify_media_kind, fetch_media_as_data_url};
use crate::muse::types::{GroupMediaAttachment, ProviderId};
use crate::store::db::MediaItem;

/// 一条回复最多留几个媒体（上游一轮最多也就几张图 + 一个视频）。
pub const MAX_ITEMS: usize = 12;
/// 单个媒体上限：视频给到 25MB，图片 12MB。
const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
const MAX_VIDEO_BYTES: usize = 25 * 1024 * 1024;

pub fn cache_dir(data_dir: &Path, account_id: &str) -> PathBuf {
  data_dir.join("media").join(account_id)
}

fn max_bytes_for(kind: &str) -> usize {
  if kind == "image" {
    MAX_IMAGE_BYTES
  } else {
    MAX_VIDEO_BYTES
  }
}

/// 从 mime / 文件名推扩展名。只为了在磁盘上能双击打开，不影响渲染。
fn ext_for(mime: Option<&str>, name: Option<&str>, kind: &str) -> String {
  if let Some(mime) = mime {
    let base = mime
      .split(';')
      .next()
      .unwrap_or("")
      .trim()
      .to_ascii_lowercase();
    let mapped = match base.as_str() {
      "image/png" => Some("png"),
      "image/jpeg" | "image/jpg" => Some("jpg"),
      "image/webp" => Some("webp"),
      "image/gif" => Some("gif"),
      "image/avif" => Some("avif"),
      "image/heic" => Some("heic"),
      "video/mp4" => Some("mp4"),
      "video/webm" => Some("webm"),
      "video/quicktime" => Some("mov"),
      "audio/mpeg" => Some("mp3"),
      "audio/wav" | "audio/x-wav" => Some("wav"),
      "application/pdf" => Some("pdf"),
      _ => None,
    };
    if let Some(ext) = mapped {
      return ext.to_string();
    }
  }
  if let Some(name) = name {
    if let Some(ext) = name.rsplit('.').next() {
      let ext = ext.trim().to_ascii_lowercase();
      if (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return ext;
      }
    }
  }
  match kind {
    "image" => "png".to_string(),
    "video" => "mp4".to_string(),
    "audio" => "mp3".to_string(),
    _ => "bin".to_string(),
  }
}

/// `data:<mime>;base64,<payload>` → (mime, bytes)
pub fn decode_data_url(raw: &str) -> Option<(Option<String>, Vec<u8>)> {
  let rest = raw.strip_prefix("data:")?;
  let (meta, payload) = rest.split_once(',')?;
  if !meta.to_ascii_lowercase().contains(";base64") {
    return None;
  }
  let mime = meta
    .split(';')
    .next()
    .map(str::trim)
    .filter(|m| !m.is_empty())
    .map(ToString::to_string);
  use base64::Engine;
  let bytes = base64::engine::general_purpose::STANDARD
    .decode(payload.trim())
    .ok()?;
  if bytes.is_empty() {
    return None;
  }
  Some((mime, bytes))
}

fn content_path(dir: &Path, bytes: &[u8], ext: &str) -> PathBuf {
  let mut hasher = Sha256::new();
  hasher.update(bytes);
  let digest = hasher.finalize();
  let stem: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
  dir.join(format!("{stem}.{ext}"))
}

fn entry(item: &GroupMediaAttachment, error: Option<String>) -> MediaItem {
  let kind = if item.kind.trim().is_empty() {
    classify_media_kind(&item.url, item.mime_type.as_deref(), item.name.as_deref()).to_string()
  } else {
    item.kind.clone()
  };
  MediaItem {
    kind,
    mime: item.mime_type.clone(),
    name: item.name.clone(),
    size_bytes: item.size_bytes,
    path: None,
    url: item.url.starts_with("http").then(|| item.url.clone()),
    error,
  }
}

/// 落盘一批媒体。永远返回和输入等长的列表：失败的那条带 `error`，不影响其它条。
pub async fn persist(
  data_dir: &Path,
  account_id: &str,
  proxy: Option<&Url>,
  cookie_header: &str,
  items: &[GroupMediaAttachment],
) -> Vec<MediaItem> {
  let dir = cache_dir(data_dir, account_id);
  if let Err(err) = std::fs::create_dir_all(&dir) {
    return items
      .iter()
      .take(MAX_ITEMS)
      .map(|item| entry(item, Some(format!("创建媒体目录失败: {err}"))))
      .collect();
  }
  let provider = ProviderId::muse();
  let mut out = Vec::new();
  for item in items.iter().take(MAX_ITEMS) {
    let mut slot = entry(item, None);

    // 1) data URL：字节已经在内存里（协议层为了判类型把它解出来了）。
    // 2) http(s)：用同一条出口 + 同一份 cookie 去取，转成 data URL 再解码。
    let decoded = if item.url.starts_with("data:") {
      decode_data_url(&item.url)
    } else if item.url.starts_with("http") {
      let fallback_mime = item
        .mime_type
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());
      match fetch_media_as_data_url(
        proxy,
        &provider,
        cookie_header,
        &item.url,
        &fallback_mime,
        max_bytes_for(&slot.kind),
      )
      .await
      {
        Some(data_url) => decode_data_url(&data_url),
        None => None,
      }
    } else {
      None
    };

    let Some((detected_mime, bytes)) = decoded else {
      slot.error = Some(if item.url.starts_with("http") {
        "下载失败（出口/鉴权/体积超限）".to_string()
      } else {
        "无法解码媒体数据".to_string()
      });
      out.push(slot);
      continue;
    };

    if bytes.len() > max_bytes_for(&slot.kind) {
      slot.error = Some(format!(
        "超过 {} MB 上限",
        max_bytes_for(&slot.kind) / 1024 / 1024
      ));
      out.push(slot);
      continue;
    }
    let mime = slot.mime.clone().or(detected_mime);
    let ext = ext_for(mime.as_deref(), slot.name.as_deref(), &slot.kind);
    let path = content_path(&dir, &bytes, &ext);
    if !path.exists() {
      if let Err(err) = std::fs::write(&path, &bytes) {
        slot.error = Some(format!("写盘失败: {err}"));
        out.push(slot);
        continue;
      }
    }
    slot.mime = mime;
    slot.size_bytes = Some(bytes.len() as u64);
    slot.path = Some(path.to_string_lossy().to_string());
    out.push(slot);
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  fn att(url: &str, kind: &str, mime: Option<&str>) -> GroupMediaAttachment {
    GroupMediaAttachment {
      kind: kind.to_string(),
      url: url.to_string(),
      mime_type: mime.map(ToString::to_string),
      name: None,
      local_path: None,
      text_preview: None,
      size_bytes: None,
      sync_blob_sha256: None,
    }
  }

  fn png_data_url() -> String {
    // 1x1 透明 PNG
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFAAH/q842iQAAAABJRU5ErkJggg==".to_string()
  }

  #[test]
  fn decodes_data_url_mime_and_bytes() {
    let (mime, bytes) = decode_data_url(&png_data_url()).expect("decode");
    assert_eq!(mime.as_deref(), Some("image/png"));
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(decode_data_url("data:text/plain,hi").is_none());
    assert!(decode_data_url("https://x/y.png").is_none());
  }

  #[test]
  fn ext_follows_mime_then_name_then_kind() {
    assert_eq!(
      ext_for(Some("image/jpeg; charset=binary"), None, "image"),
      "jpg"
    );
    assert_eq!(
      ext_for(None, Some("a/b/Clip.MOV"), "video"),
      "MOV".to_lowercase()
    );
    assert_eq!(ext_for(None, None, "image"), "png");
    assert_eq!(ext_for(None, None, "file"), "bin");
  }

  #[tokio::test]
  async fn same_bytes_land_on_the_same_path() {
    let dir = std::env::temp_dir().join(format!("mm-media-{}", uuid::Uuid::new_v4()));
    let items = vec![
      att(&png_data_url(), "image", None),
      att(&png_data_url(), "image", None),
    ];
    let got = persist(&dir, "acc-1", None, "", &items).await;
    assert_eq!(got.len(), 2);
    let a = got[0].path.clone().expect("path");
    let b = got[1].path.clone().expect("path");
    assert_eq!(a, b, "同一份字节必须落在同一个内容寻址路径");
    assert!(a.ends_with(".png"));
    let bytes = std::fs::read(&a).expect("read");
    assert!(bytes.starts_with(b"\x89PNG"));
    assert_eq!(got[0].size_bytes, Some(bytes.len() as u64));
    assert!(got[0].error.is_none());
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[tokio::test]
  async fn unsupported_source_is_reported_not_fatal() {
    let dir = std::env::temp_dir().join(format!("mm-media-{}", uuid::Uuid::new_v4()));
    let items = vec![
      att("ftp://example.com/x.png", "image", None),
      att(&png_data_url(), "image", None),
    ];
    let got = persist(&dir, "acc-2", None, "", &items).await;
    assert!(got[0].error.is_some());
    assert!(got[0].path.is_none());
    assert!(got[1].path.is_some());
    let _ = std::fs::remove_dir_all(&dir);
  }
}
