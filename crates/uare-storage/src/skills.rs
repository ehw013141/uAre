use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workspace::{normalize_abs, path_within};
use crate::StorageError;

pub const SKILLS_DIR: &str = "skills";
pub const SKILL_FILE: &str = "SKILL.md";
pub const MAX_SKILL_READ_CHARS: usize = 16_000;
const DESCRIPTION_MAX_CHARS: usize = 80;
const FRONTMATTER_DESCRIPTION_MAX_CHARS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
}

struct ScannedSkill {
    meta: SkillMeta,
    path: PathBuf,
}

pub fn skills_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(SKILLS_DIR)
}

pub fn ensure_skills_dir(data_dir: &Path) -> Result<PathBuf, StorageError> {
    let dir = skills_dir(data_dir);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn safe_skill_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed != name {
        return false;
    }
    if trimmed.starts_with('.') || trimmed.contains("..") {
        return false;
    }
    if trimmed
        .chars()
        .any(|ch| ch == '/' || ch == '\\' || ch == ':' || ch == '\0')
    {
        return false;
    }
    true
}

fn strip_quotes(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0] as char;
        let last = bytes[bytes.len() - 1] as char;
        if (first == '"' && last == '"') || (first == '\'' && last == '\'') {
            return trimmed[1..trimmed.len() - 1].trim().to_string();
        }
    }
    trimmed.to_string()
}

fn frontmatter_bounds(lines: &[&str]) -> Option<(usize, usize)> {
    let first = lines.first()?.trim();
    if first != "---" {
        return None;
    }
    let end = lines
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, line)| line.trim() == "---")
        .map(|(idx, _)| idx)?;
    Some((0, end))
}

fn summary_line(body: &str) -> String {
    let line = body
        .lines()
        .map(|line| line.trim().trim_start_matches('#').trim())
        .find(|line| !line.is_empty())
        .unwrap_or("");
    line.chars().take(DESCRIPTION_MAX_CHARS).collect()
}

fn block_value(lines: &[&str], from: usize, end: usize) -> (String, usize) {
    let mut collected = String::new();
    let mut idx = from;
    while idx < end {
        let next = lines[idx];
        if next.trim().is_empty() {
            idx += 1;
            continue;
        }
        if !next.starts_with(' ') && !next.starts_with('\t') {
            break;
        }
        if !collected.is_empty() {
            collected.push(' ');
        }
        collected.push_str(next.trim());
        idx += 1;
    }
    (collected, idx)
}

pub fn parse_skill_text(dir_name: &str, text: &str) -> (SkillMeta, String) {
    let cleaned = text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut name = String::new();
    let mut description = String::new();
    let body_start = match frontmatter_bounds(&lines) {
        Some((_, end)) => {
            let mut idx = 1;
            while idx < end {
                let line = lines[idx];
                if let Some((key, value)) = line.split_once(':') {
                    let raw = value.trim();
                    let (parsed, next) = if raw.starts_with('>') || raw.starts_with('|') {
                        block_value(&lines, idx + 1, end)
                    } else {
                        (strip_quotes(raw), idx + 1)
                    };
                    match key.trim() {
                        "name" => name = parsed,
                        "description" => {
                            description = parsed
                                .chars()
                                .take(FRONTMATTER_DESCRIPTION_MAX_CHARS)
                                .collect()
                        }
                        _ => {}
                    }
                    idx = next;
                    continue;
                }
                idx += 1;
            }
            end + 1
        }
        None => 0,
    };
    let body = lines[body_start..].join("\n").trim().to_string();
    if name.trim().is_empty() {
        name = dir_name.to_string();
    }
    if description.trim().is_empty() {
        description = summary_line(&body);
    }
    (
        SkillMeta {
            name: name.trim().to_string(),
            description: description.trim().to_string(),
        },
        body,
    )
}

fn find_skill_file(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join(SKILL_FILE);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(dir).ok()?;
    entries.flatten().map(|entry| entry.path()).find(|path| {
        path.is_file()
            && path
                .file_name()
                .map(|name| name.to_string_lossy().eq_ignore_ascii_case(SKILL_FILE))
                .unwrap_or(false)
    })
}

fn scan_entries(data_dir: &Path) -> Vec<ScannedSkill> {
    let root = skills_dir(data_dir);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    let root_norm = normalize_abs(&root);
    let mut out: Vec<ScannedSkill> = Vec::new();
    for item in items {
        let (fallback_name, file) = if item.is_dir() {
            let Some(file) = find_skill_file(&item) else {
                continue;
            };
            let dir_name = item
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            (dir_name, file)
        } else {
            let is_markdown = item
                .extension()
                .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("md"))
                .unwrap_or(false);
            let is_skill_file = item
                .file_name()
                .map(|name| name.to_string_lossy().eq_ignore_ascii_case(SKILL_FILE))
                .unwrap_or(false);
            if !is_markdown || is_skill_file {
                continue;
            }
            let stem = item
                .file_stem()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            (stem, item)
        };
        if fallback_name.is_empty() || !path_within(&root_norm, &normalize_abs(&file)) {
            continue;
        }
        let Ok(bytes) = fs::read(&file) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).to_string();
        let (meta, _) = parse_skill_text(&fallback_name, &text);
        if meta.name.is_empty() {
            continue;
        }
        out.push(ScannedSkill { meta, path: file });
    }
    out.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    out
}

pub fn list_skills(data_dir: &Path) -> Vec<SkillMeta> {
    scan_entries(data_dir)
        .into_iter()
        .map(|item| item.meta)
        .collect()
}

pub fn read_skill(data_dir: &Path, name: &str) -> Result<String, StorageError> {
    if !safe_skill_name(name) {
        return Err(StorageError::PathDenied("这个技能名字不合法。".to_string()));
    }
    let found = scan_entries(data_dir)
        .into_iter()
        .find(|item| item.meta.name == name)
        .ok_or_else(|| StorageError::InvalidConfig(format!("没有找到技能：{name}")))?;
    let text = fs::read_to_string(&found.path)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-skills-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_skill(root: &Path, dir: &str, text: &str) {
        let folder = root.join(SKILLS_DIR).join(dir);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(SKILL_FILE), text).unwrap();
    }

    #[test]
    fn scan_parses_frontmatter_and_falls_back_to_dir_and_first_line() {
        let dir = temp_dir("scan");
        write_skill(
            &dir,
            "writer",
            "---\nname: 写作助手\ndescription: 帮你把草稿改顺\n---\n# 写作助手\n\n正文内容\n",
        );
        write_skill(&dir, "plain", "# 摘要标题\n\n没有 frontmatter 的技能\n");
        fs::create_dir_all(dir.join(SKILLS_DIR).join("empty")).unwrap();
        fs::write(dir.join(SKILLS_DIR).join("loose.md"), "not a skill").unwrap();

        let skills = list_skills(&dir);
        assert_eq!(skills.len(), 3);
        let writer = skills.iter().find(|s| s.name == "写作助手").unwrap();
        assert_eq!(writer.description, "帮你把草稿改顺");
        let plain = skills.iter().find(|s| s.name == "plain").unwrap();
        assert_eq!(plain.description, "摘要标题");
        let loose = skills.iter().find(|s| s.name == "loose").unwrap();
        assert_eq!(loose.description, "not a skill");

        let full = read_skill(&dir, "plain").unwrap();
        assert!(full.contains("没有 frontmatter 的技能"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_handles_crlf_bom_quotes_and_extra_frontmatter_fields() {
        let dir = temp_dir("crlf-bom");
        let text = "\u{feff}---\r\nname: \"PPT 工作台\"\r\ndescription: >\r\n  多行描述第一段\r\n  多行描述第二段\r\nversion: 1.2.3\r\ntags: [ppt, template]\r\n---\r\n# 标题\r\n\r\n正文\r\n";
        write_skill(&dir, "ppt-template-studio", text);

        let skills = list_skills(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "PPT 工作台");
        assert_eq!(skills[0].description, "多行描述第一段 多行描述第二段");

        let full = read_skill(&dir, "PPT 工作台").unwrap();
        assert!(full.contains("正文"));

        let (meta, body) = parse_skill_text("fallback", text);
        assert_eq!(meta.name, "PPT 工作台");
        assert!(body.starts_with("# 标题"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn frontmatter_description_keeps_trigger_words_within_limit() {
        let dir = temp_dir("long-desc");
        let long = format!("{}触发词在最后", "甲".repeat(300));
        write_skill(
            &dir,
            "long",
            &format!("---\nname: 长描述\ndescription: {long}\n---\n正文\n"),
        );

        let skills = list_skills(&dir);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description, long);
        assert!(skills[0].description.chars().count() <= 500);

        let huge = format!(
            "---\nname: 超长\ndescription: {}\n---\n正文\n",
            "乙".repeat(800)
        );
        let (meta, _) = parse_skill_text("huge", &huge);
        assert_eq!(meta.description.chars().count(), 500);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_accepts_lowercase_skill_file_and_flat_markdown() {
        let dir = temp_dir("case-flat");
        let lower = dir.join(SKILLS_DIR).join("lowercase");
        fs::create_dir_all(&lower).unwrap();
        fs::write(
            lower.join("skill.md"),
            "---\nname: 小写文件名\ndescription: 兼容 skill.md\n---\n正文\n",
        )
        .unwrap();
        fs::write(
            dir.join(SKILLS_DIR).join("ppt-template-studio.md"),
            "---\nname: ppt-template-studio\ndescription: 平铺单文件技能\n---\n# 模板\n",
        )
        .unwrap();
        fs::write(dir.join(SKILLS_DIR).join("notes.txt"), "ignored").unwrap();

        let skills = list_skills(&dir);
        assert_eq!(skills.len(), 2);
        let lowercase = skills.iter().find(|s| s.name == "小写文件名").unwrap();
        assert_eq!(lowercase.description, "兼容 skill.md");
        let flat = skills
            .iter()
            .find(|s| s.name == "ppt-template-studio")
            .unwrap();
        assert_eq!(flat.description, "平铺单文件技能");
        assert!(read_skill(&dir, "ppt-template-studio")
            .unwrap()
            .contains("# 模板"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_skill_rejects_unknown_and_traversal_names() {
        let dir = temp_dir("traversal");
        write_skill(&dir, "writer", "---\nname: writer\n---\nbody\n");
        fs::write(dir.join("secret.txt"), "secret").unwrap();
        assert!(read_skill(&dir, "writer").is_ok());
        assert!(read_skill(&dir, "missing").is_err());
        assert!(read_skill(&dir, "../secret").is_err());
        assert!(read_skill(&dir, "..\\secret").is_err());
        assert!(read_skill(&dir, "writer/../writer").is_err());
        assert!(read_skill(&dir, "").is_err());
        assert!(!safe_skill_name(" writer"));
        assert!(safe_skill_name("写作助手"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_skills_dir_creates_missing_folder() {
        let dir = temp_dir("ensure");
        let created = ensure_skills_dir(&dir).unwrap();
        assert!(created.is_dir());
        assert!(list_skills(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
