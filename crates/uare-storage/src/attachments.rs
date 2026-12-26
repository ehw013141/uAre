use std::fs;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{Attachment, ChatDb};
use crate::StorageError;

pub const MAX_ATTACHMENTS: usize = 4;
pub const MAX_IMAGE_EDGE: u32 = 1568;
pub const MAX_IMAGE_OUTPUT_BYTES: usize = 1_534_000;
pub const MAX_IMAGE_SOURCE_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_TEXT_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_EXTRACTED_CHARS: usize = 12_000;
pub const ATTACHMENTS_DIR: &str = "attachments";
pub const BLOBS_DIR: &str = "blobs";
/// 旧版本磁盘暂存目录：仅保留启动时静默清理。
pub const STAGING_DIR: &str = "_staging";
/// 进程内暂存队列上限，超出时淘汰最旧一条。
pub const MAX_STAGED_BLOBS: usize = 16;
pub const SCANNED_PDF_MESSAGE: &str =
    "这份 PDF 像是纯图片扫描件，暂时读不出文字，建议把关键页截图粘贴给我看";

pub const TEXT_EXTENSIONS: &[&str] = &[
    "md", "txt", "csv", "json", "toml", "yaml", "yml", "log", "rs", "ts", "tsx", "js", "jsx",
    "vue", "py", "java", "c", "h", "cpp", "hpp", "cs", "go", "rb", "php", "sh", "ps1", "bat",
    "html", "css", "scss", "xml", "sql", "ini", "cfg", "conf",
];
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedAttachment {
    pub id: String,
    pub kind: String,
    pub original_name: String,
    pub mime_type: String,
    pub byte_size: i64,
    pub extracted_text: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub preview_data_url: Option<String>,
}

/// 进程内暂存的附件：元信息 + 原始字节 + 内容哈希，发送前不落盘。
#[derive(Debug, Clone)]
pub struct StagedBlob {
    pub meta: StagedAttachment,
    pub bytes: Vec<u8>,
    pub ext: String,
    pub sha256: String,
}

struct Processed {
    kind: String,
    mime_type: String,
    ext: String,
    bytes: Vec<u8>,
    extracted_text: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn attachments_root(data_dir: &Path) -> PathBuf {
    data_dir.join("data").join(ATTACHMENTS_DIR)
}

fn staging_root(data_dir: &Path) -> PathBuf {
    attachments_root(data_dir).join(STAGING_DIR)
}

pub fn is_safe_rel_path(rel_path: &str) -> bool {
    if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.starts_with('\\') {
        return false;
    }
    let path = Path::new(rel_path);
    let mut parts = path.components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(first)), Some(Component::Normal(second)))
            if first == "data" && second == ATTACHMENTS_DIR => {}
        _ => return false,
    }
    let mut extra = 0;
    for part in parts {
        if !matches!(part, Component::Normal(_)) {
            return false;
        }
        extra += 1;
    }
    extra >= 1
}

pub fn resolve_controlled_path(data_dir: &Path, rel_path: &str) -> Result<PathBuf, StorageError> {
    if !is_safe_rel_path(rel_path) {
        return Err(StorageError::InvalidConfig(
            "这个附件路径不合法，已经拦下来了。".to_string(),
        ));
    }
    let path = data_dir.join(rel_path);
    let root = attachments_root(data_dir);
    if !path.starts_with(&root) {
        return Err(StorageError::InvalidConfig(
            "这个附件路径不合法，已经拦下来了。".to_string(),
        ));
    }
    Ok(path)
}

pub fn copy_attachment_file(
    data_dir: &Path,
    source_rel_path: &str,
    conversation_id: &str,
    attachment_id: &str,
) -> Result<String, StorageError> {
    if !crate::is_safe_id(conversation_id) || !crate::is_safe_id(attachment_id) {
        return Err(StorageError::InvalidConfig(
            "这个附件路径不合法，已经拦下来了。".to_string(),
        ));
    }
    let src = resolve_controlled_path(data_dir, source_rel_path)?;
    let ext = src
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "bin".to_string());
    let target_dir = attachments_root(data_dir).join(conversation_id);
    fs::create_dir_all(&target_dir)?;
    let file_name = format!("{attachment_id}.{ext}");
    fs::copy(&src, target_dir.join(&file_name))?;
    Ok(format!(
        "data/{ATTACHMENTS_DIR}/{conversation_id}/{file_name}"
    ))
}

pub fn remove_conversation_attachments(data_dir: &Path, conversation_id: &str) {
    if !crate::is_safe_id(conversation_id) {
        return;
    }
    let dir = attachments_root(data_dir).join(conversation_id);
    if dir.is_dir() {
        let _ = fs::remove_dir_all(dir);
    }
}

pub fn cleanup_staging(data_dir: &Path) {
    let dir = staging_root(data_dir);
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }
}

pub fn truncate_text(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    let label = if limit == 12_000 {
        "12,000".to_string()
    } else {
        limit.to_string()
    };
    out.push_str(&format!("\n（已截取前 {label} 字）"));
    out
}

fn sanitize_name(original_name: &str) -> String {
    let base = Path::new(original_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let trimmed = base.trim();
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, StorageError> {
    let rgb = image.to_rgb8();
    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut Cursor::new(&mut buf), quality)
        .encode_image(&rgb)
        .map_err(|e| StorageError::InvalidConfig(format!("图片处理失败：{e}")))?;
    Ok(buf)
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, StorageError> {
    let mut buf = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .map_err(|e| StorageError::InvalidConfig(format!("图片处理失败：{e}")))?;
    Ok(buf)
}

fn process_image(bytes: &[u8]) -> Result<Processed, StorageError> {
    if bytes.len() > MAX_IMAGE_SOURCE_BYTES {
        return Err(StorageError::InvalidConfig(
            "图片太大了，先压缩或换一张小一点的再试试。".to_string(),
        ));
    }
    let decoded = image::load_from_memory(bytes)
        .map_err(|_| StorageError::InvalidConfig("这张图片读不出来，换一张试试。".to_string()))?;
    let has_alpha = decoded.color().has_alpha();
    let mut image = decoded;
    if image.width().max(image.height()) > MAX_IMAGE_EDGE {
        image = image.resize(MAX_IMAGE_EDGE, MAX_IMAGE_EDGE, FilterType::Lanczos3);
    }
    let width = image.width() as i64;
    let height = image.height() as i64;

    if has_alpha {
        let out = encode_png(&image)?;
        return Ok(Processed {
            kind: "image".to_string(),
            mime_type: "image/png".to_string(),
            ext: "png".to_string(),
            bytes: out,
            extracted_text: None,
            width: Some(width),
            height: Some(height),
        });
    }

    let mut quality = 85u8;
    let mut out = encode_jpeg(&image, quality)?;
    while out.len() > MAX_IMAGE_OUTPUT_BYTES && quality > 45 {
        quality -= 10;
        out = encode_jpeg(&image, quality)?;
    }
    if out.len() > MAX_IMAGE_OUTPUT_BYTES && image.width().max(image.height()) > 1024 {
        image = image.resize(1024, 1024, FilterType::Lanczos3);
        out = encode_jpeg(&image, 75)?;
    }
    let width = image.width() as i64;
    let height = image.height() as i64;
    Ok(Processed {
        kind: "image".to_string(),
        mime_type: "image/jpeg".to_string(),
        ext: "jpg".to_string(),
        bytes: out,
        extracted_text: None,
        width: Some(width),
        height: Some(height),
    })
}

fn process_text(bytes: &[u8]) -> Processed {
    let raw = String::from_utf8_lossy(bytes);
    let extracted = truncate_text(raw.trim(), MAX_EXTRACTED_CHARS);
    Processed {
        kind: "text_file".to_string(),
        mime_type: "text/plain".to_string(),
        ext: "txt".to_string(),
        bytes: bytes.to_vec(),
        extracted_text: Some(extracted),
        width: None,
        height: None,
    }
}

fn process_pdf(bytes: &[u8]) -> Result<Processed, StorageError> {
    let text = pdf_extract::extract_text_from_mem(bytes).map_err(|_| {
        StorageError::InvalidConfig(
            "这份 PDF 没能读出文字，换一份试试，或者把关键页截图发给我。".to_string(),
        )
    })?;
    if text.trim().is_empty() {
        return Err(StorageError::InvalidConfig(SCANNED_PDF_MESSAGE.to_string()));
    }
    let extracted = truncate_text(text.trim(), MAX_EXTRACTED_CHARS);
    Ok(Processed {
        kind: "pdf".to_string(),
        mime_type: "application/pdf".to_string(),
        ext: "pdf".to_string(),
        bytes: bytes.to_vec(),
        extracted_text: Some(extracted),
        width: None,
        height: None,
    })
}

fn classify_and_process(original_name: &str, bytes: &[u8]) -> Result<Processed, StorageError> {
    let ext = extension_of(original_name);
    if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        process_image(bytes)
    } else if TEXT_EXTENSIONS.contains(&ext.as_str()) {
        Ok(process_text(bytes))
    } else if ext == "pdf" {
        process_pdf(bytes)
    } else {
        Err(StorageError::InvalidConfig(
            "这个文件类型暂时还不支持，可以发图片、文本或 PDF。".to_string(),
        ))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// 新附件的去重落盘相对路径：`data/attachments/blobs/{sha256}.{ext}`。
pub fn blob_rel_path(sha256: &str, ext: &str) -> String {
    format!("data/{ATTACHMENTS_DIR}/{BLOBS_DIR}/{sha256}.{ext}")
}

/// 判断是否为新版内容寻址 blob 路径（区别于旧版 `{conversation_id}/` 路径）。
pub fn is_blob_rel_path(rel_path: &str) -> bool {
    rel_path.starts_with(&format!("data/{ATTACHMENTS_DIR}/{BLOBS_DIR}/"))
}

/// 纯内存暂存：不写磁盘，返回带原始字节与内容哈希的 `StagedBlob`。
pub fn stage_bytes(original_name: &str, bytes: &[u8]) -> Result<StagedBlob, StorageError> {
    let name = sanitize_name(original_name);
    let ext = extension_of(&name);
    if !matches!(ext.as_str(), "pdf") && TEXT_EXTENSIONS.contains(&ext.as_str()) {
        if bytes.len() as u64 > MAX_TEXT_SOURCE_BYTES {
            return Err(StorageError::InvalidConfig(
                "这个文本文件超过 2 MB 了，先精简一下再发给我吧。".to_string(),
            ));
        }
    }
    let processed = classify_and_process(&name, bytes)?;
    let id = Uuid::new_v4().to_string();
    let sha256 = sha256_hex(&processed.bytes);
    let preview_data_url = if processed.kind == "image" {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&processed.bytes);
        Some(format!("data:{};base64,{b64}", processed.mime_type))
    } else {
        None
    };
    let meta = StagedAttachment {
        id,
        kind: processed.kind,
        original_name: name,
        mime_type: processed.mime_type,
        byte_size: processed.bytes.len() as i64,
        extracted_text: processed.extracted_text,
        width: processed.width,
        height: processed.height,
        preview_data_url,
    };
    Ok(StagedBlob {
        meta,
        bytes: processed.bytes,
        ext: processed.ext,
        sha256,
    })
}

pub fn stage_file(source: &Path) -> Result<StagedBlob, StorageError> {
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| StorageError::InvalidConfig("这个文件读不出来。".to_string()))?;
    let meta = fs::metadata(source)?;
    if meta.is_dir() {
        return Err(StorageError::InvalidConfig(
            "文件夹暂时拖不进来，拖单个文件试试。".to_string(),
        ));
    }
    let ext = extension_of(name);
    if TEXT_EXTENSIONS.contains(&ext.as_str()) && meta.len() > MAX_TEXT_SOURCE_BYTES {
        return Err(StorageError::InvalidConfig(
            "这个文本文件超过 2 MB 了，先精简一下再发给我吧。".to_string(),
        ));
    }
    if !matches!(ext.as_str(), "pdf") && IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        if meta.len() as u64 > MAX_IMAGE_SOURCE_BYTES as u64 {
            return Err(StorageError::InvalidConfig(
                "图片太大了，先压缩或换一张小一点的再试试。".to_string(),
            ));
        }
    }
    let bytes = fs::read(source)?;
    stage_bytes(name, &bytes)
}

/// 写 blob：已存在直接复用（零重复写入）；首次写入走临时文件 + rename。
/// 返回 (路径, 本次是否新建)。
fn write_blob(
    data_dir: &Path,
    sha256: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<(PathBuf, bool), StorageError> {
    let dir = attachments_root(data_dir).join(BLOBS_DIR);
    fs::create_dir_all(&dir)?;
    let target = dir.join(format!("{sha256}.{ext}"));
    if target.is_file() {
        return Ok((target, false));
    }
    let tmp = dir.join(format!(".{sha256}.{ext}.{}.tmp", Uuid::new_v4().simple()));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if fs::rename(&tmp, &target).is_err() {
        let _ = fs::remove_file(&tmp);
        if !target.is_file() {
            fs::write(&target, bytes)?;
        }
    }
    Ok((target, true))
}

/// 按引用计数清理后由调用方决定删除的物理文件（内部校验受控路径）。
pub fn remove_rel_file(data_dir: &Path, rel_path: &str) {
    if let Ok(path) = resolve_controlled_path(data_dir, rel_path) {
        let _ = fs::remove_file(path);
    }
}

pub fn max_attachments_error() -> StorageError {
    StorageError::InvalidConfig(format!(
        "每条消息最多带 {MAX_ATTACHMENTS} 个附件，分几条发吧。"
    ))
}

pub fn bind_attachments(
    data_dir: &Path,
    db: &ChatDb,
    conversation_id: &str,
    message_id: i64,
    blobs: &[StagedBlob],
) -> Result<Vec<Attachment>, StorageError> {
    if blobs.len() > MAX_ATTACHMENTS {
        return Err(max_attachments_error());
    }
    if !crate::is_safe_id(conversation_id) {
        return Err(StorageError::InvalidConfig(
            "这个对话编号不合法，已经拦下来了。".to_string(),
        ));
    }
    if blobs.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = std::collections::HashSet::new();
    for blob in blobs {
        if !crate::is_safe_id(&blob.meta.id) {
            return Err(StorageError::InvalidConfig(
                "这个附件编号不合法，已经拦下来了。".to_string(),
            ));
        }
        if !seen.insert(blob.meta.id.as_str()) {
            return Err(StorageError::InvalidConfig(
                "同一个附件重复带了，检查一下再发。".to_string(),
            ));
        }
    }
    let mut out = Vec::new();
    let created_at = now_ms();
    for blob in blobs {
        let (path, created_now) = write_blob(data_dir, &blob.sha256, &blob.ext, &blob.bytes)?;
        let rel_path = blob_rel_path(&blob.sha256, &blob.ext);
        let item = Attachment {
            id: blob.meta.id.clone(),
            message_id,
            conversation_id: conversation_id.to_string(),
            kind: blob.meta.kind.clone(),
            original_name: blob.meta.original_name.clone(),
            mime_type: blob.meta.mime_type.clone(),
            rel_path,
            byte_size: blob.meta.byte_size,
            extracted_text: blob.meta.extracted_text.clone(),
            width: blob.meta.width,
            height: blob.meta.height,
            created_at,
        };
        if let Err(err) = db.insert_attachment(&item) {
            if created_now {
                let _ = fs::remove_file(&path);
            }
            return Err(err);
        }
        out.push(item);
    }
    Ok(out)
}

pub fn read_attachment_bytes(
    data_dir: &Path,
    attachment: &Attachment,
) -> Result<Vec<u8>, StorageError> {
    let path = resolve_controlled_path(data_dir, &attachment.rel_path)?;
    Ok(fs::read(path)?)
}

pub fn stage_data_url(data_url: &str) -> Result<StagedBlob, StorageError> {
    let trimmed = data_url.trim();
    let rest = trimmed.strip_prefix("data:").ok_or_else(|| {
        StorageError::InvalidConfig("这张图片的格式没认出来，重新粘贴试试。".to_string())
    })?;
    let (meta, payload) = rest.split_once(',').ok_or_else(|| {
        StorageError::InvalidConfig("这张图片的格式没认出来，重新粘贴试试。".to_string())
    })?;
    let mime = meta.split(';').next().unwrap_or("");
    let ext = match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        _ => {
            return Err(StorageError::InvalidConfig(
                "只支持 PNG、JPG、WebP 图片。".to_string(),
            ))
        }
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|_| {
            StorageError::InvalidConfig("这张图片没读出来，重新复制后再粘贴试试。".to_string())
        })?;
    let name = format!("粘贴的图片.{ext}");
    stage_bytes(&name, &bytes)
}

pub fn read_attachment_base64(
    data_dir: &Path,
    attachment: &Attachment,
) -> Result<String, StorageError> {
    let bytes = read_attachment_bytes(data_dir, attachment)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub fn read_attachment_data_url(
    data_dir: &Path,
    attachment: &Attachment,
) -> Result<String, StorageError> {
    let bytes = read_attachment_bytes(data_dir, attachment)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(format!("data:{};base64,{b64}", attachment.mime_type))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::ChatDb;
    use image::{Rgb, RgbImage};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "uare-attachments-{name}-{}-{}",
                std::process::id(),
                Uuid::new_v4()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let img = RgbImage::from_pixel(width, height, Rgb([120, 180, 200]));
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        buf
    }

    fn minimal_pdf() -> Vec<u8> {
        let mut body = String::new();
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
        ];
        body.push_str("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (idx, obj) in objects.iter().enumerate() {
            offsets.push(body.len());
            body.push_str(&format!("{} 0 obj\n{}\nendobj\n", idx + 1, obj));
        }
        let xref_pos = body.len();
        body.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
        body.push_str("0000000000 65535 f \n");
        for off in offsets {
            body.push_str(&format!("{off:010} 00000 n \n"));
        }
        body.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF",
            objects.len() + 1,
            xref_pos
        ));
        body.into_bytes()
    }

    #[test]
    fn large_image_is_scaled_to_edge_limit() {
        let bytes = png_bytes(2400, 1200);
        let staged = stage_bytes("big.png", &bytes).unwrap();
        assert_eq!(staged.meta.kind, "image");
        assert!(staged.meta.width.unwrap() <= MAX_IMAGE_EDGE as i64);
        assert!(staged.meta.height.unwrap() <= MAX_IMAGE_EDGE as i64);
        assert_eq!(staged.meta.width.unwrap(), 1568);
        assert_eq!(staged.meta.height.unwrap(), 784);
        assert_eq!(staged.ext, "jpg");
        let saved = image::load_from_memory(&staged.bytes).unwrap();
        assert!(saved.width().max(saved.height()) <= MAX_IMAGE_EDGE);
        assert!(staged.bytes.len() as i64 == staged.meta.byte_size);
        assert!(staged
            .meta
            .preview_data_url
            .as_ref()
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn transparent_png_keeps_png_format() {
        let img = image::RgbaImage::from_pixel(10, 10, image::Rgba([10, 20, 30, 128]));
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        let staged = stage_bytes("alpha.png", &buf).unwrap();
        assert_eq!(staged.meta.mime_type, "image/png");
        assert!(staged
            .meta
            .preview_data_url
            .as_ref()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn long_text_is_truncated_with_notice() {
        let content = "甲".repeat(13_000);
        let staged = stage_bytes("notes.md", content.as_bytes()).unwrap();
        assert_eq!(staged.meta.kind, "text_file");
        let extracted = staged.meta.extracted_text.unwrap();
        assert!(extracted.contains("已截取前 12,000 字"));
        assert_eq!(
            extracted.chars().filter(|c| *c == '甲').count(),
            MAX_EXTRACTED_CHARS
        );
    }

    #[test]
    fn scanned_pdf_without_text_layer_is_rejected() {
        let bytes = minimal_pdf();
        let err = stage_bytes("scan.pdf", &bytes).unwrap_err();
        assert_eq!(err.to_string(), SCANNED_PDF_MESSAGE);
        assert_eq!(
            SCANNED_PDF_MESSAGE,
            "这份 PDF 像是纯图片扫描件，暂时读不出文字，建议把关键页截图粘贴给我看"
        );
    }

    #[test]
    fn path_traversal_is_rejected() {
        let dir = TempDir::new("traversal");
        assert!(resolve_controlled_path(&dir.0, "../evil.png").is_err());
        assert!(resolve_controlled_path(&dir.0, "attachments/../../evil.png").is_err());
        assert!(resolve_controlled_path(&dir.0, "/etc/passwd").is_err());
        assert!(resolve_controlled_path(&dir.0, "data/attachments/ok/file.png").is_ok());
        assert!(!crate::is_safe_id("../x"));
        assert!(!crate::is_safe_id("conv/sub"));
    }

    #[test]
    fn same_image_submitted_twice_shares_one_blob_file() {
        let dir = TempDir::new("dedupe");
        let data_dir = dir.0.join("data-root");
        fs::create_dir_all(data_dir.join("data")).unwrap();
        let db = ChatDb::open(&data_dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "").unwrap();
        let pic = png_bytes(40, 40);
        let staged_a = stage_bytes("pic.png", &pic).unwrap();
        let staged_b = stage_bytes("copy.png", &pic).unwrap();
        assert_eq!(staged_a.sha256, staged_b.sha256);
        let (msg_a, _) = db.add_user_message(&conv.id, "第一次", "小芽").unwrap();
        let bound_a = bind_attachments(
            &data_dir,
            &db,
            &conv.id,
            msg_a.id,
            std::slice::from_ref(&staged_a),
        )
        .unwrap();
        let (msg_b, _) = db.add_user_message(&conv.id, "第二次", "小芽").unwrap();
        let bound_b = bind_attachments(&data_dir, &db, &conv.id, msg_b.id, &[staged_b]).unwrap();
        assert_eq!(bound_a[0].rel_path, bound_b[0].rel_path);
        assert!(is_blob_rel_path(&bound_a[0].rel_path));
        assert!(data_dir.join(&bound_a[0].rel_path).is_file());
        let blob_dir = attachments_root(&data_dir).join(BLOBS_DIR);
        let file_count = fs::read_dir(&blob_dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_file())
            .count();
        assert_eq!(file_count, 1);
    }

    #[test]
    fn deleting_conversation_removes_zero_ref_blobs() {
        let dir = TempDir::new("delete");
        let data_dir = dir.0.join("data-root");
        fs::create_dir_all(data_dir.join("data")).unwrap();
        let db = ChatDb::open(&data_dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "").unwrap();
        let (msg, _) = db.add_user_message(&conv.id, "看这张图", "小芽").unwrap();
        let staged = stage_bytes("pic.png", &png_bytes(40, 40)).unwrap();
        let staged_id = staged.meta.id.clone();
        let bound = bind_attachments(&data_dir, &db, &conv.id, msg.id, &[staged]).unwrap();
        assert_eq!(bound.len(), 1);
        let file = data_dir.join(&bound[0].rel_path);
        assert!(file.is_file());
        assert_eq!(db.messages(&conv.id).unwrap()[0].attachments.len(), 1);
        db.delete_conversation(&conv.id).unwrap();
        assert!(!file.exists());
        assert!(db.get_attachment(&staged_id).unwrap().is_none());
    }

    #[test]
    fn deleting_conversation_keeps_legacy_attachment_cleanup() {
        let dir = TempDir::new("legacy-delete");
        let data_dir = dir.0.join("data-root");
        fs::create_dir_all(data_dir.join("data")).unwrap();
        let db = ChatDb::open(&data_dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "").unwrap();
        let (msg, _) = db.add_user_message(&conv.id, "老附件", "小芽").unwrap();
        let legacy_dir = attachments_root(&data_dir).join(&conv.id);
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(legacy_dir.join("old.png"), png_bytes(10, 10)).unwrap();
        let item = Attachment {
            id: "old-att-1".to_string(),
            message_id: msg.id,
            conversation_id: conv.id.clone(),
            kind: "image".to_string(),
            original_name: "old.png".to_string(),
            mime_type: "image/png".to_string(),
            rel_path: format!("data/attachments/{}/old.png", conv.id),
            byte_size: 10,
            extracted_text: None,
            width: None,
            height: None,
            created_at: now_ms(),
        };
        db.insert_attachment(&item).unwrap();
        let bytes = read_attachment_bytes(&data_dir, &item).unwrap();
        assert!(!bytes.is_empty());
        db.delete_conversation(&conv.id).unwrap();
        assert!(!legacy_dir.exists());
    }

    #[test]
    fn staging_cleanup_removes_leftovers() {
        let dir = TempDir::new("cleanup");
        let root = staging_root(&dir.0);
        fs::create_dir_all(&root).unwrap();
        let leftover = root.join("legacy-id.json");
        fs::write(&leftover, b"{}").unwrap();
        cleanup_staging(&dir.0);
        assert!(!leftover.exists());
    }
}
