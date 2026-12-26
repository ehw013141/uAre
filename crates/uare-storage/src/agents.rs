use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::{load_config, save_config};
use crate::{StorageError, Templates};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMeta {
    pub id: String,
    pub name: String,
    pub description: String,
    pub greeting: String,
    pub tags: Vec<String>,
}

fn parse_meta(rel: &str) -> Result<AgentMeta, StorageError> {
    let raw = Templates::get(rel).ok_or_else(|| StorageError::UnknownPreset(rel.to_string()))?;
    let text = std::str::from_utf8(raw.data.as_ref())
        .map_err(|e| StorageError::InvalidConfig(e.to_string()))?;
    Ok(toml::from_str(text)?)
}

fn source_prefix(agent_id: &str) -> Option<String> {
    if agent_id.is_empty()
        || agent_id.contains('/')
        || agent_id.contains('\\')
        || agent_id.contains("..")
    {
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
        return Ok(toml::from_str(&text)?);
    }
    read_preset_meta(agent_id)
}

pub fn read_active_agent(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    read_agent(data_dir, agent_id)
}

pub fn switch_agent(data_dir: &Path, agent_id: &str) -> Result<AgentMeta, StorageError> {
    instantiate_preset(data_dir, agent_id)?;
    crate::workspace::ensure_agent_ready(data_dir, agent_id)?;
    let mut cfg = load_config(data_dir)?;
    cfg.active.agent_id = agent_id.to_string();
    save_config(data_dir, &cfg)?;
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
        assert_eq!(presets[0].name, "小芽");
        assert!(!presets[0].greeting.is_empty());
        assert!(!presets[0].tags.is_empty());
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
