use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::workspace::safe_agent_id;
use crate::{StorageError, Templates};

pub const GUIDED_ID: &str = "guided";
pub const BLANK_ID: &str = "blank";
pub const SOUL_MAX_CHARS: usize = 3_000;

const BLANK_SOUL: &str = "# 人设\n\n在这里写下你希望这位伙伴是什么样的人：怎么称呼自己、说话风格、擅长什么、有哪些边界。\n";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SoulTemplate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub content: String,
}

fn guided_soul() -> String {
    Templates::get("agents/default/SOUL.md")
        .and_then(|file| {
            std::str::from_utf8(file.data.as_ref())
                .ok()
                .map(str::to_string)
        })
        .unwrap_or_default()
}

pub fn list_soul_templates() -> Vec<SoulTemplate> {
    vec![
        SoulTemplate {
            id: GUIDED_ID.to_string(),
            name: "引导学习型".to_string(),
            description: "默认推荐：保留亲切的成长搭子底色，干活时顺手点拨一句 Agent 用法"
                .to_string(),
            content: guided_soul(),
        },
        SoulTemplate {
            id: BLANK_ID.to_string(),
            name: "空白自定义".to_string(),
            description: "极简底板：适合直接写一份自己的人设".to_string(),
            content: BLANK_SOUL.to_string(),
        },
    ]
}

pub fn apply_soul_template(
    data_dir: &Path,
    agent_id: &str,
    template_id: &str,
) -> Result<(), StorageError> {
    if !safe_agent_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let template = list_soul_templates()
        .into_iter()
        .find(|item| item.id == template_id)
        .ok_or_else(|| StorageError::UnknownTemplate(template_id.to_string()))?;
    let root = data_dir.join("agents").join(agent_id);
    if !root.is_dir() {
        return Err(StorageError::UnknownPreset(agent_id.to_string()));
    }
    crate::write_atomic(&root.join("SOUL.md"), &template.content)?;
    Ok(())
}

pub fn read_soul(data_dir: &Path, agent_id: &str) -> Result<String, StorageError> {
    if !safe_agent_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let path = data_dir.join("agents").join(agent_id).join("SOUL.md");
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(StorageError::Io(err)),
    }
}

pub fn save_soul(data_dir: &Path, agent_id: &str, content: &str) -> Result<String, StorageError> {
    if !safe_agent_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(StorageError::InvalidConfig(
            "人设内容不能为空。".to_string(),
        ));
    }
    if trimmed.chars().count() > SOUL_MAX_CHARS {
        return Err(StorageError::InvalidConfig(format!(
            "人设内容超过 {SOUL_MAX_CHARS} 字上限，建议精简，具体流程可沉淀到技能里。"
        )));
    }
    let root = data_dir.join("agents").join(agent_id);
    if !root.is_dir() {
        return Err(StorageError::UnknownPreset(agent_id.to_string()));
    }
    crate::write_atomic(&root.join("SOUL.md"), trimmed)?;
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-soul-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn list_returns_guided_and_blank() {
        let templates = list_soul_templates();
        let ids: Vec<&str> = templates.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["guided", "blank"]);

        let guided = &templates[0];
        assert_eq!(guided.name, "引导学习型");
        assert!(guided.content.contains("成长搭子"));
        assert!(!guided.content.contains("小芽"));
        assert!(guided.content.contains("Agent"));
        assert!(!guided.content.is_empty());

        let blank = &templates[1];
        assert_eq!(blank.name, "空白自定义");
        assert!(!blank.content.trim().is_empty());
        assert_ne!(guided.content, blank.content);
    }

    #[test]
    fn apply_template_writes_target_soul_and_rejects_unknown_id() {
        let dir = temp_dir("apply");
        crate::bootstrap::bootstrap(&dir).unwrap();
        fs::write(dir.join("agents/default/SOUL.md"), "手写人设\n").unwrap();

        apply_soul_template(&dir, "default", BLANK_ID).unwrap();
        let blank = read_soul(&dir, "default").unwrap();
        assert_eq!(blank, BLANK_SOUL);

        apply_soul_template(&dir, "default", GUIDED_ID).unwrap();
        let guided = read_soul(&dir, "default").unwrap();
        assert_eq!(guided, guided_soul());

        let err = apply_soul_template(&dir, "default", "nope").unwrap_err();
        assert!(matches!(err, StorageError::UnknownTemplate(_)));
        assert_eq!(read_soul(&dir, "default").unwrap(), guided);

        assert!(apply_soul_template(&dir, "../evil", GUIDED_ID).is_err());
        assert!(apply_soul_template(&dir, "ghost", GUIDED_ID).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_soul_writes_atomically_and_rejects_empty_or_over_limit() {
        let dir = temp_dir("save");
        crate::bootstrap::bootstrap(&dir).unwrap();
        let saved = save_soul(&dir, "default", "  我是小助手\n喜欢把话说清楚。\n").unwrap();
        assert_eq!(saved, "我是小助手\n喜欢把话说清楚。");
        assert_eq!(read_soul(&dir, "default").unwrap(), saved);
        let entries: Vec<_> = fs::read_dir(dir.join("agents/default"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert!(
            entries.iter().all(|name| !name.contains("tmp")),
            "{entries:?}"
        );

        assert!(save_soul(&dir, "default", "   ").is_err());
        let exact = "字".repeat(SOUL_MAX_CHARS);
        assert_eq!(save_soul(&dir, "default", &exact).unwrap(), exact);
        let err = save_soul(&dir, "default", &"字".repeat(SOUL_MAX_CHARS + 1))
            .unwrap_err()
            .to_string();
        assert!(err.contains("3000"), "{err}");
        assert_eq!(read_soul(&dir, "default").unwrap(), exact);
        assert!(save_soul(&dir, "../evil", "内容").is_err());
        assert!(save_soul(&dir, "ghost", "内容").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
