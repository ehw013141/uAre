use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::workspace::safe_agent_id;
use crate::{StorageError, Templates};

pub const GUIDED_ID: &str = "guided";
pub const BLANK_ID: &str = "blank";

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
            description: "极简底板：适合直接写一份自己的 SOUL.md".to_string(),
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
    fs::write(root.join("SOUL.md"), template.content)?;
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
}
