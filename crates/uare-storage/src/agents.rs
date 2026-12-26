use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};
use serde::{Deserialize, Serialize};

use crate::{StorageError, Templates};

#[cfg(test)]
use crate::config::load_config;

pub const DEFAULT_AGENT_NAME: &str = "小芽";
pub const AGENT_NAME_MAX_CHARS: usize = 20;
pub const AVATAR_SIZE: u32 = 256;
const MAX_AVATAR_SOURCE_BYTES: usize = 20 * 1024 * 1024;
const AVATAR_EXTS: [(&str, &str); 3] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("webp", "image/webp"),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMeta {
    pub id: String,
    pub name: String,
    pub description: String,
    pub greeting: String,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_version: Option<i64>,
}

fn avatar_root(data_dir: &Path, agent_id: &str) -> PathBuf {
    data_dir.join("agents").join(agent_id)
}

/// 读取伙伴头像文件路径与 MIME；只认 `avatar.{png,jpg,webp}` 三个固定文件名。
pub fn avatar_file(data_dir: &Path, agent_id: &str) -> Option<(PathBuf, &'static str)> {
    if !crate::is_safe_id(agent_id) {
        return None;
    }
    let root = avatar_root(data_dir, agent_id);
    for (ext, mime) in AVATAR_EXTS {
        let path = root.join(format!("avatar.{ext}"));
        if path.is_file() {
            return Some((path, mime));
        }
    }
    None
}

/// 供 `uare-asset` 协议读取头像字节。
pub fn read_avatar_bytes(data_dir: &Path, agent_id: &str) -> Option<(String, Vec<u8>)> {
    let (path, mime) = avatar_file(data_dir, agent_id)?;
    let bytes = fs::read(path).ok()?;
    Some((mime.to_string(), bytes))
}

/// 把落盘头像的 mtime 填进 `avatar_version`（不写盘，供前端刷新缓存）。
fn hydrate_avatar(data_dir: &Path, agent_id: &str, meta: &mut AgentMeta) {
    let root = avatar_root(data_dir, agent_id);
    for (ext, _) in AVATAR_EXTS {
        let path = root.join(format!("avatar.{ext}"));
        let Ok(file_meta) = fs::metadata(&path) else {
            continue;
        };
        if !file_meta.is_file() {
            continue;
        }
        if meta.avatar.is_none() {
            meta.avatar = Some(format!("avatar.{ext}"));
        }
        let mtime = file_meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        meta.avatar_version = Some(mtime);
        return;
    }
    meta.avatar = None;
    meta.avatar_version = None;
}

fn ensure_local_meta(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    let local = avatar_root(data_dir, agent_id).join("agent.toml");
    if !local.is_file() {
        instantiate_preset(data_dir, agent_id)?;
    }
    let text = fs::read_to_string(&local)?;
    let mut meta: AgentMeta = toml::from_str(&text)?;
    meta.avatar_version = None;
    Ok(meta)
}

fn write_agent_meta(data_dir: &Path, agent_id: &str, meta: &AgentMeta) -> Result<(), StorageError> {
    let mut stored = meta.clone();
    stored.avatar_version = None;
    let text = toml::to_string(&stored)
        .map_err(|e| StorageError::InvalidConfig(format!("伙伴设定写入失败：{e}")))?;
    let path = avatar_root(data_dir, agent_id).join("agent.toml");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    crate::write_atomic(&path, &text)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path.file_name().and_then(|v| v.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}-{}.tmp", uuid::Uuid::new_v4().simple()));
    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        fs::write(path, bytes)?;
    }
    Ok(())
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, StorageError> {
    let mut out = Cursor::new(Vec::new());
    image
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| StorageError::InvalidConfig(format!("头像保存失败：{e}")))?;
    Ok(out.into_inner())
}

fn encode_jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, StorageError> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    let rgb = image.to_rgb8();
    encoder
        .encode_image(&rgb)
        .map_err(|e| StorageError::InvalidConfig(format!("头像保存失败：{e}")))?;
    Ok(out)
}

/// 读取源图片、中心方裁并缩放到 256×256，原子写入 `agents/<id>/avatar.{png|jpg}`。
pub fn set_agent_avatar(
    data_dir: &Path,
    agent_id: &str,
    source: &Path,
) -> Result<AgentMeta, StorageError> {
    if !crate::is_safe_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    if fs::metadata(source)?.len() > MAX_AVATAR_SOURCE_BYTES as u64 {
        return Err(StorageError::InvalidConfig(
            "这张图片太大了，换一张小一点的再试试。".to_string(),
        ));
    }
    let raw = fs::read(source)?;
    let decoded = image::load_from_memory(&raw)
        .map_err(|_| StorageError::InvalidConfig("这张图片读不出来，换一张试试。".to_string()))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err(StorageError::InvalidConfig(
            "这张图片读不出来，换一张试试。".to_string(),
        ));
    }
    let has_alpha = decoded.color().has_alpha();
    let side = width.min(height);
    let offset_x = (width - side) / 2;
    let offset_y = (height - side) / 2;
    let resized = decoded
        .crop_imm(offset_x, offset_y, side, side)
        .resize_exact(AVATAR_SIZE, AVATAR_SIZE, FilterType::Lanczos3);
    let (file_name, bytes) = if has_alpha {
        ("avatar.png".to_string(), encode_png(&resized)?)
    } else {
        ("avatar.jpg".to_string(), encode_jpeg(&resized, 85)?)
    };

    let root = avatar_root(data_dir, agent_id);
    fs::create_dir_all(&root)?;
    write_bytes_atomic(&root.join(&file_name), &bytes)?;
    for (ext, _) in AVATAR_EXTS {
        let candidate = root.join(format!("avatar.{ext}"));
        if candidate != root.join(&file_name) && candidate.exists() {
            let _ = fs::remove_file(candidate);
        }
    }

    let mut meta = ensure_local_meta(data_dir, agent_id)?;
    meta.avatar = Some(file_name);
    meta.avatar_version = None;
    write_agent_meta(data_dir, agent_id, &meta)?;
    read_agent(data_dir, agent_id)
}

/// 删除伙伴头像文件，并把 `agent.toml` 的 `avatar` 置空。
pub fn clear_agent_avatar(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    if !crate::is_safe_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let root = avatar_root(data_dir, agent_id);
    for (ext, _) in AVATAR_EXTS {
        let candidate = root.join(format!("avatar.{ext}"));
        if candidate.is_file() {
            fs::remove_file(&candidate)?;
        }
    }
    let mut meta = ensure_local_meta(data_dir, agent_id)?;
    meta.avatar = None;
    meta.avatar_version = None;
    write_agent_meta(data_dir, agent_id, &meta)?;
    read_agent(data_dir, agent_id)
}

/// 更新伙伴名字（去首尾空白，最长 20 字），原子写入 `agent.toml`。
pub fn update_agent_name(
    data_dir: &Path,
    agent_id: &str,
    new_name: &str,
) -> Result<AgentMeta, StorageError> {
    if !crate::is_safe_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(StorageError::InvalidConfig("名字不能为空。".to_string()));
    }
    let name: String = trimmed.chars().take(AGENT_NAME_MAX_CHARS).collect();
    let mut meta = ensure_local_meta(data_dir, agent_id)?;
    let old_name = meta.name.clone();
    if !old_name.is_empty() && old_name != name {
        let old_marker = format!("我是{old_name}");
        if meta.greeting.contains(&old_marker) {
            meta.greeting = meta
                .greeting
                .replacen(&old_marker, &format!("我是{name}"), 1);
        }
    }
    meta.name = name;
    write_agent_meta(data_dir, agent_id, &meta)?;
    read_agent(data_dir, agent_id)
}

/// 更新伙伴的打招呼语，原子写入 `agent.toml`。
pub fn update_agent_greeting(
    data_dir: &Path,
    agent_id: &str,
    greeting: &str,
) -> Result<AgentMeta, StorageError> {
    if !crate::is_safe_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let mut meta = ensure_local_meta(data_dir, agent_id)?;
    meta.greeting = greeting.trim().to_string();
    write_agent_meta(data_dir, agent_id, &meta)?;
    read_agent(data_dir, agent_id)
}

fn parse_meta(rel: &str) -> Result<AgentMeta, StorageError> {
    let raw = Templates::get(rel).ok_or_else(|| StorageError::UnknownPreset(rel.to_string()))?;
    let text = std::str::from_utf8(raw.data.as_ref())
        .map_err(|e| StorageError::InvalidConfig(e.to_string()))?;
    Ok(toml::from_str(text)?)
}

fn source_prefix(agent_id: &str) -> Option<String> {
    if !crate::is_safe_id(agent_id) {
        return None;
    }
    if agent_id == "default" {
        Some("agents/default/".to_string())
    } else if Templates::get(&format!("presets/{agent_id}/agent.toml")).is_some() {
        Some(format!("presets/{agent_id}/"))
    } else {
        None
    }
}

pub fn list_agent_ids() -> Vec<String> {
    let mut ids = vec!["default".to_string()];
    for rel in Templates::iter() {
        let rel = rel.as_ref();
        if let Some(rest) = rel.strip_prefix("presets/") {
            if let Some((id, _)) = rest.split_once('/') {
                if !ids.iter().any(|x| x == id) {
                    ids.push(id.to_string());
                }
            }
        }
    }
    ids
}

pub fn list_presets() -> Result<Vec<AgentMeta>, StorageError> {
    list_agent_ids()
        .iter()
        .map(|id| read_preset_meta(id))
        .collect()
}

pub fn list_agents(data_dir: &Path) -> Result<Vec<AgentMeta>, StorageError> {
    let mut ids = list_agent_ids();
    let mut local: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(data_dir.join("agents")) {
        for entry in entries.flatten() {
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if crate::workspace::safe_agent_id(&name) && !ids.iter().any(|x| x == &name) {
                local.push(name);
            }
        }
    }
    local.sort();
    ids.extend(local);
    Ok(ids
        .iter()
        .filter_map(|id| read_agent(data_dir, id).ok())
        .collect())
}

pub fn read_preset_meta(agent_id: &str) -> Result<AgentMeta, StorageError> {
    let prefix =
        source_prefix(agent_id).ok_or_else(|| StorageError::UnknownPreset(agent_id.to_string()))?;
    parse_meta(&format!("{prefix}agent.toml"))
}

pub fn instantiate_preset(data_dir: &Path, agent_id: &str) -> Result<(), StorageError> {
    if !crate::workspace::safe_agent_id(agent_id) {
        return Err(StorageError::UnknownPreset(agent_id.to_string()));
    }
    let Some(prefix) = source_prefix(agent_id) else {
        if data_dir
            .join("agents")
            .join(agent_id)
            .join("agent.toml")
            .is_file()
        {
            crate::workspace::ensure_agent_ready(data_dir, agent_id)?;
            return Ok(());
        }
        return Err(StorageError::UnknownPreset(agent_id.to_string()));
    };
    let target_root = data_dir.join("agents").join(agent_id);
    fs::create_dir_all(&target_root)?;

    for rel in Templates::iter() {
        let rel = rel.as_ref();
        let Some(rest) = rel.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        let target = target_root.join(rest);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let Some(content) = Templates::get(rel) else {
            continue;
        };
        fs::write(&target, content.data.as_ref())?;
    }
    crate::workspace::ensure_agent_ready(data_dir, agent_id)?;
    Ok(())
}

pub fn read_agent(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    let local = data_dir.join("agents").join(agent_id).join("agent.toml");
    if local.is_file() {
        let text = fs::read_to_string(&local)?;
        let mut meta: AgentMeta = toml::from_str(&text)?;
        hydrate_avatar(data_dir, agent_id, &mut meta);
        return Ok(meta);
    }
    read_preset_meta(agent_id)
}

pub fn read_active_agent(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    read_agent(data_dir, agent_id)
}

pub fn switch_agent(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    instantiate_preset(data_dir, agent_id)?;
    crate::workspace::ensure_agent_ready(data_dir, agent_id)?;
    crate::config::update_config(data_dir, |cfg| {
        cfg.active.agent_id = agent_id.to_string();
    })?;
    read_agent(data_dir, agent_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-agents-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn presets_only_include_default() {
        let presets = list_presets().unwrap();
        let ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["default"]);
        assert_eq!(presets[0].name, "伙伴");
        assert!(!presets[0].greeting.is_empty());
        assert!(!presets[0].tags.is_empty());
    }

    fn write_png(path: &Path, width: u32, height: u32) {
        image::RgbImage::from_pixel(width, height, image::Rgb([200, 80, 40]))
            .save(path)
            .unwrap();
    }

    #[test]
    fn set_agent_avatar_crops_and_scales_to_256() {
        let dir = temp_dir("avatar-jpg");
        crate::bootstrap::bootstrap(&dir).unwrap();
        let src = dir.join("source.png");
        write_png(&src, 600, 400);

        let meta = set_agent_avatar(&dir, "default", &src).unwrap();
        assert_eq!(meta.avatar.as_deref(), Some("avatar.jpg"));
        assert!(meta.avatar_version.is_some());

        let avatar_path = dir.join("agents/default/avatar.jpg");
        assert!(avatar_path.is_file());
        assert!(!dir.join("agents/default/avatar.png").exists());
        let decoded = image::open(&avatar_path).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 256));

        let toml_text = fs::read_to_string(dir.join("agents/default/agent.toml")).unwrap();
        assert!(toml_text.contains("avatar = \"avatar.jpg\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_agent_avatar_keeps_transparent_png_and_cleans_old_file() {
        let dir = temp_dir("avatar-png");
        crate::bootstrap::bootstrap(&dir).unwrap();
        let src = dir.join("source.png");
        image::RgbaImage::from_pixel(300, 300, image::Rgba([10, 120, 200, 128]))
            .save(&src)
            .unwrap();

        let meta = set_agent_avatar(&dir, "default", &src).unwrap();
        assert_eq!(meta.avatar.as_deref(), Some("avatar.png"));
        let png_path = dir.join("agents/default/avatar.png");
        let decoded = image::open(&png_path).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (256, 256));
        assert!(decoded.color().has_alpha());

        let opaque = dir.join("opaque.png");
        write_png(&opaque, 120, 120);
        let meta = set_agent_avatar(&dir, "default", &opaque).unwrap();
        assert_eq!(meta.avatar.as_deref(), Some("avatar.jpg"));
        assert!(!png_path.exists());
        assert!(dir.join("agents/default/avatar.jpg").is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_agent_avatar_rejects_bad_input_and_unsafe_ids() {
        let dir = temp_dir("avatar-bad");
        crate::bootstrap::bootstrap(&dir).unwrap();
        let junk = dir.join("junk.png");
        fs::write(&junk, b"not an image").unwrap();
        assert!(set_agent_avatar(&dir, "default", &junk).is_err());
        assert!(set_agent_avatar(&dir, "../evil", &junk).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_agent_avatar_removes_file_and_field() {
        let dir = temp_dir("avatar-clear");
        crate::bootstrap::bootstrap(&dir).unwrap();
        let src = dir.join("source.png");
        write_png(&src, 100, 100);
        set_agent_avatar(&dir, "default", &src).unwrap();

        let meta = clear_agent_avatar(&dir, "default").unwrap();
        assert_eq!(meta.avatar, None);
        assert_eq!(meta.avatar_version, None);
        assert!(!dir.join("agents/default/avatar.jpg").exists());
        assert!(!dir.join("agents/default/avatar.png").exists());
        let toml_text = fs::read_to_string(dir.join("agents/default/agent.toml")).unwrap();
        assert!(!toml_text.contains("avatar"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_agent_name_trims_truncates_and_rejects_empty() {
        let dir = temp_dir("rename");
        crate::bootstrap::bootstrap(&dir).unwrap();

        let old_name = read_agent(&dir, "default").unwrap().name;
        update_agent_greeting(
            &dir,
            "default",
            &format!("嗨，我是{old_name}！今天也来陪你一起把想做的事理清楚～"),
        )
        .unwrap();

        let meta = update_agent_name(&dir, "default", "  阿团  ").unwrap();
        assert_eq!(meta.name, "阿团");
        assert_eq!(
            meta.greeting,
            "嗨，我是阿团！今天也来陪你一起把想做的事理清楚～"
        );
        assert_eq!(read_agent(&dir, "default").unwrap().name, "阿团");

        let long = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸多余的字";
        let meta = update_agent_name(&dir, "default", long).unwrap();
        assert_eq!(meta.name.chars().count(), AGENT_NAME_MAX_CHARS);

        assert!(update_agent_name(&dir, "default", "   ").is_err());
        assert!(update_agent_name(&dir, "../evil", "阿团").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    fn write_local_agent(dir: &Path, id: &str, name: &str) {
        let root = dir.join("agents").join(id);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("agent.toml"),
            format!(
                "id = \"{id}\"\nname = \"{name}\"\ndescription = \"本地伙伴\"\ngreeting = \"你好\"\ntags = [\"本地\"]\n"
            ),
        )
        .unwrap();
        fs::write(root.join("SOUL.md"), format!("我是{name}")).unwrap();
    }

    #[test]
    fn list_agents_keeps_existing_local_partners() {
        let dir = temp_dir("local-agents");
        crate::bootstrap::bootstrap(&dir).unwrap();
        write_local_agent(&dir, "writer", "写作搭子");

        let agents = list_agents(&dir).unwrap();
        let ids: Vec<&str> = agents.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["default", "writer"]);
        assert_eq!(agents[1].name, "写作搭子");
        assert!(list_presets().unwrap().iter().all(|p| p.id != "writer"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn switch_agent_instantiates_preset_and_persists_active_id() {
        let dir = temp_dir("switch");
        crate::bootstrap::bootstrap(&dir).unwrap();
        write_local_agent(&dir, "writer", "写作搭子");

        let active = switch_agent(&dir, "writer").unwrap();
        assert_eq!(active.id, "writer");
        assert_eq!(active.name, "写作搭子");
        assert!(dir.join("agents/writer/SOUL.md").is_file());

        let cfg = load_config(&dir).unwrap();
        assert_eq!(cfg.active.agent_id, "writer");

        let active_meta = read_active_agent(&dir, &cfg.active.agent_id).unwrap();
        assert_eq!(active_meta.greeting, active.greeting);

        assert!(switch_agent(&dir, "../evil").is_err());
        assert!(switch_agent(&dir, "xiaoman").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
