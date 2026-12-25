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
pub const STAGING_DIR: &str = "_staging";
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedMeta {
    id: String,
    kind: String,
    original_name: String,
    mime_type: String,
    ext: String,
    byte_size: i64,
    extracted_text: Option<String>,
    width: Option<i64>,
    height: Option<i64>,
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

pub fn is_safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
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
    if !is_safe_id(conversation_id) || !is_safe_id(attachment_id) {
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
    if !is_safe_id(conversation_id) {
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

pub fn stage_bytes(
    data_dir: &Path,
    original_name: &str,
    bytes: &[u8],
) -> Result<StagedAttachment, StorageError> {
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
    let root = staging_root(data_dir);
    fs::create_dir_all(&root)?;
    let file_path = root.join(format!("{id}.{}", processed.ext));
    fs::write(&file_path, &processed.bytes)?;
    let meta = StagedMeta {
        id: id.clone(),
        kind: processed.kind.clone(),
        original_name: name,
        mime_type: processed.mime_type.clone(),
        ext: processed.ext.clone(),
        byte_size: processed.bytes.len() as i64,
        extracted_text: processed.extracted_text.clone(),
        width: processed.width,
        height: processed.height,
    };
    let meta_path = root.join(format!("{id}.json"));
    let meta_json = serde_json::to_vec(&meta)
        .map_err(|e| StorageError::InvalidConfig(format!("附件暂存失败：{e}")))?;
    fs::write(&meta_path, meta_json)?;
    let preview_data_url = if processed.kind == "image" {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&processed.bytes);
        Some(format!("data:{};base64,{b64}", processed.mime_type))
    } else {
        None
    };
    Ok(StagedAttachment {
        id,
        kind: processed.kind,
        original_name: meta.original_name,
        mime_type: processed.mime_type,
        byte_size: meta.byte_size,
        extracted_text: processed.extracted_text,
        width: processed.width,
        height: processed.height,
        preview_data_url,
    })
}

pub fn stage_file(data_dir: &Path, source: &Path) -> Result<StagedAttachment, StorageError> {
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
    stage_bytes(data_dir, name, &bytes)
}

fn read_meta(data_dir: &Path, id: &str) -> Result<StagedMeta, StorageError> {
    if !is_safe_id(id) {
        return Err(StorageError::InvalidConfig(
            "这个附件编号不合法，已经拦下来了。".to_string(),
        ));
    }
    let meta_path = staging_root(data_dir).join(format!("{id}.json"));
    let raw = fs::read(&meta_path)
        .map_err(|_| StorageError::InvalidConfig("这个附件已失效，重新拖进来试试。".to_string()))?;
    serde_json::from_slice(&raw)
        .map_err(|e| StorageError::InvalidConfig(format!("附件信息读不出来：{e}")))
}

pub fn validate_staged(data_dir: &Path, ids: &[String]) -> Result<(), StorageError> {
    if ids.len() > MAX_ATTACHMENTS {
        return Err(StorageError::InvalidConfig(format!(
            "每条消息最多带 {MAX_ATTACHMENTS} 个附件，分几条发吧。"
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            return Err(StorageError::InvalidConfig(
                "同一个附件重复带了，检查一下再发。".to_string(),
            ));
        }
        let meta = read_meta(data_dir, id)?;
        let file_path = staging_root(data_dir).join(format!("{id}.{}", meta.ext));
        if !file_path.is_file() {
            return Err(StorageError::InvalidConfig(
                "这个附件已失效，重新拖进来试试。".to_string(),
            ));
        }
    }
    Ok(())
}

pub fn bind_attachments(
    data_dir: &Path,
    db: &ChatDb,
    conversation_id: &str,
    message_id: i64,
    ids: &[String],
) -> Result<Vec<Attachment>, StorageError> {
    validate_staged(data_dir, ids)?;
    if !is_safe_id(conversation_id) {
        return Err(StorageError::InvalidConfig(
            "这个对话编号不合法，已经拦下来了。".to_string(),
        ));
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let target_dir = attachments_root(data_dir).join(conversation_id);
    fs::create_dir_all(&target_dir)?;
    let mut out = Vec::new();
    let created_at = now_ms();
    for id in ids {
        let meta = read_meta(data_dir, id)?;
        let src = staging_root(data_dir).join(format!("{id}.{}", meta.ext));
        let dst = target_dir.join(format!("{id}.{}", meta.ext));
        if fs::rename(&src, &dst).is_err() {
            fs::copy(&src, &dst)?;
            let _ = fs::remove_file(&src);
        }
        let rel_path = format!("data/{ATTACHMENTS_DIR}/{conversation_id}/{id}.{}", meta.ext);
        let item = Attachment {
            id: id.clone(),
            message_id,
            conversation_id: conversation_id.to_string(),
            kind: meta.kind,
            original_name: meta.original_name,
            mime_type: meta.mime_type,
            rel_path,
            byte_size: meta.byte_size,
            extracted_text: meta.extracted_text,
            width: meta.width,
            height: meta.height,
            created_at,
        };
        if let Err(err) = db.insert_attachment(&item) {
            let _ = fs::remove_file(&dst);
            return Err(err);
        }
        let _ = fs::remove_file(staging_root(data_dir).join(format!("{id}.json")));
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

pub fn stage_data_url(data_dir: &Path, data_url: &str) -> Result<StagedAttachment, StorageError> {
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
    stage_bytes(data_dir, &name, &bytes)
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
        let dir = TempDir::new("resize");
        let bytes = png_bytes(2400, 1200);
        let staged = stage_bytes(&dir.0, "big.png", &bytes).unwrap();
        assert_eq!(staged.kind, "image");
        assert!(staged.width.unwrap() <= MAX_IMAGE_EDGE as i64);
        assert!(staged.height.unwrap() <= MAX_IMAGE_EDGE as i64);
        assert_eq!(staged.width.unwrap(), 1568);
        assert_eq!(staged.height.unwrap(), 784);
        let file = staging_root(&dir.0).join(format!("{}.jpg", staged.id));
        let saved = image::open(file).unwrap();
        assert!(saved.width().max(saved.height()) <= MAX_IMAGE_EDGE);
        assert!(
            (fs::metadata(
                attachments_root(&dir.0)
                    .join(STAGING_DIR)
                    .join(format!("{}.jpg", staged.id))
            )
            .map(|m| m.len() as usize)
            .unwrap_or(0))
                > 0
        );
        assert!(staged
            .preview_data_url
            .unwrap()
            .starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn transparent_png_keeps_png_format() {
        let dir = TempDir::new("alpha");
        let img = image::RgbaImage::from_pixel(10, 10, image::Rgba([10, 20, 30, 128]));
        let mut buf = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        let staged = stage_bytes(&dir.0, "alpha.png", &buf).unwrap();
        assert_eq!(staged.mime_type, "image/png");
        assert!(staged
            .preview_data_url
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn long_text_is_truncated_with_notice() {
        let dir = TempDir::new("text");
        let content = "甲".repeat(13_000);
        let staged = stage_bytes(&dir.0, "notes.md", content.as_bytes()).unwrap();
        assert_eq!(staged.kind, "text_file");
        let extracted = staged.extracted_text.unwrap();
        assert!(extracted.contains("已截取前 12,000 字"));
        assert_eq!(
            extracted.chars().filter(|c| *c == '甲').count(),
            MAX_EXTRACTED_CHARS
        );
    }

    #[test]
    fn scanned_pdf_without_text_layer_is_rejected() {
        let dir = TempDir::new("pdf");
        let bytes = minimal_pdf();
        let err = stage_bytes(&dir.0, "scan.pdf", &bytes).unwrap_err();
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
        let bad = ["../x".to_string()];
        assert!(validate_staged(&dir.0, &bad).is_err());
    }

    #[test]
    fn deleting_conversation_removes_attachment_files() {
        let dir = TempDir::new("delete");
        let data_dir = dir.0.join("data-root");
        fs::create_dir_all(data_dir.join("data")).unwrap();
        let db = ChatDb::open(&data_dir).unwrap();
        let conv = db.create_conversation("default", "小芽", "").unwrap();
        let (msg, _) = db.add_user_message(&conv.id, "看这张图", "小芽").unwrap();
        let staged = stage_bytes(&data_dir, "pic.png", &png_bytes(40, 40)).unwrap();
        let bound =
            bind_attachments(&data_dir, &db, &conv.id, msg.id, &[staged.id.clone()]).unwrap();
        assert_eq!(bound.len(), 1);
        let file = data_dir.join(&bound[0].rel_path);
        assert!(file.is_file());
        assert_eq!(db.messages(&conv.id).unwrap()[0].attachments.len(), 1);
        db.delete_conversation(&conv.id).unwrap();
        assert!(!data_dir
            .join("data")
            .join("attachments")
            .join(&conv.id)
            .exists());
        assert!(!file.exists());
        assert!(db.get_attachment(&staged.id).unwrap().is_none());
    }

    #[test]
    fn staging_cleanup_removes_leftovers() {
        let dir = TempDir::new("cleanup");
        let staged = stage_bytes(&dir.0, "pic.png", &png_bytes(20, 20)).unwrap();
        assert!(staging_root(&dir.0)
            .join(format!("{}.json", staged.id))
            .exists());
        cleanup_staging(&dir.0);
        assert!(!staging_root(&dir.0)
            .join(format!("{}.json", staged.id))
            .exists());
    }
}
