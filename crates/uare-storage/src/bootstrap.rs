use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{StorageError, Templates};

pub const SKILLS_DIR: &str = "skills";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootstrapReport {
    pub data_dir: PathBuf,
    pub created: Vec<String>,
    pub skipped: Vec<String>,
}

pub fn bootstrap(data_dir: &Path) -> Result<BootstrapReport, StorageError> {
    fs::create_dir_all(data_dir)?;
    for dir in [SKILLS_DIR, "agents", crate::workspace::WORKSPACES_DIR] {
        fs::create_dir_all(data_dir.join(dir))?;
    }

    let mut report = BootstrapReport {
        data_dir: data_dir.to_path_buf(),
        ..Default::default()
    };

    for rel in Templates::iter() {
        let rel = rel.as_ref();
        let target = data_dir.join(rel);
        if target.exists() {
            report.skipped.push(rel.to_string());
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let Some(content) = Templates::get(rel) else {
            continue;
        };
        fs::write(&target, content.data.as_ref())?;
        report.created.push(rel.to_string());
    }

    crate::workspace::ensure_workspace(data_dir, "default")?;
    if let Ok(entries) = fs::read_dir(data_dir.join("agents")) {
        for entry in entries.flatten() {
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if crate::workspace::safe_agent_id(&name) {
                crate::workspace::ensure_agent_ready(data_dir, &name)?;
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-bootstrap-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn first_bootstrap_expands_single_default_agent() {
        let dir = temp_dir("first");
        let report = bootstrap(&dir).unwrap();

        for rel in [
            "config.toml",
            "agents/default/agent.toml",
            "agents/default/SOUL.md",
            "agents/default/onboarding.md",
            "agents/default/MEMORY.md",
            "agents/default/policy.toml",
        ] {
            assert!(dir.join(rel).is_file(), "missing {rel}");
            assert!(report.created.iter().any(|c| c == rel), "not created {rel}");
        }
        assert!(dir.join("skills").is_dir());
        assert!(!dir.join("workspace").exists());
        assert!(dir.join("workspaces/default").is_dir());
        assert!(!dir.join("presets").exists());
        assert!(report.skipped.is_empty());

        let agent_ids: Vec<String> = fs::read_dir(dir.join("agents"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(agent_ids, vec!["default".to_string()]);
        assert!(!dir.join("agents/xiaoman").exists());

        let default_soul = fs::read_to_string(dir.join("agents/default/SOUL.md")).unwrap();
        assert!(default_soul.contains("我是一个元气、轻快的成长搭子"));
        assert!(default_soul.contains("干活永远排第一"));
        assert!(default_soul.contains("SKILL.md"));
        assert!(!default_soul.contains("小满"));
        assert!(!default_soul.contains("小芽"));
        let default_onboarding =
            fs::read_to_string(dir.join("agents/default/onboarding.md")).unwrap();
        assert!(!default_onboarding.contains("小芽"));

        let policy = crate::policy::load_policy(&dir, "default").unwrap();
        assert_eq!(policy.scope, crate::policy::PermissionScope::Workspace);
        assert!(policy.enabled_skills.is_empty());

        let cfg = crate::config::load_config(&dir).unwrap();
        assert_eq!(cfg.active.agent_id, "default");
        assert_eq!(
            cfg.provider.reasoning_effort,
            crate::config::ReasoningEffort::Low
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rebootstrap_keeps_existing_custom_partners_intact() {
        let dir = temp_dir("legacy");
        let legacy = dir.join("agents/xiaoman");
        let writer = dir.join("agents/writer");
        fs::create_dir_all(&legacy).unwrap();
        fs::create_dir_all(&writer).unwrap();
        fs::write(
            legacy.join("agent.toml"),
            "id = \"xiaoman\"\nname = \"小满\"\ndescription = \"老伙伴\"\ngreeting = \"你好\"\ntags = [\"老用户\"]\n",
        )
        .unwrap();
        fs::write(legacy.join("SOUL.md"), "老配置的小满人设\n").unwrap();
        fs::write(
            legacy.join("policy.toml"),
            "scope = \"global\"\nenabled_skills = []\n",
        )
        .unwrap();
        fs::write(
            writer.join("agent.toml"),
            "id = \"writer\"\nname = \"写作搭子\"\ndescription = \"自定义\"\ngreeting = \"嗨\"\ntags = [\"写作\"]\n",
        )
        .unwrap();
        fs::write(writer.join("SOUL.md"), "自定义写作人设\n").unwrap();

        bootstrap(&dir).unwrap();

        assert_eq!(
            fs::read_to_string(legacy.join("SOUL.md")).unwrap(),
            "老配置的小满人设\n"
        );
        assert_eq!(
            fs::read_to_string(legacy.join("policy.toml")).unwrap(),
            "scope = \"global\"\nenabled_skills = []\n"
        );
        assert_eq!(
            fs::read_to_string(writer.join("SOUL.md")).unwrap(),
            "自定义写作人设\n"
        );
        assert!(dir.join("agents/default/SOUL.md").is_file());
        assert!(legacy.join("agent.toml").is_file());
        assert!(writer.join("agent.toml").is_file());

        let ids: Vec<String> = crate::agents::list_agents(&dir)
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(ids, vec!["default", "writer", "xiaoman"]);
        assert_eq!(
            crate::agents::switch_agent(&dir, "xiaoman").unwrap().name,
            "小满"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_bootstrap_never_overwrites_user_files() {
        let dir = temp_dir("idempotent");
        bootstrap(&dir).unwrap();

        let memory = dir.join("agents/default/MEMORY.md");
        let soul = dir.join("agents/default/SOUL.md");
        let config = dir.join("config.toml");
        fs::write(&memory, "用户改过的记忆\n").unwrap();
        fs::write(&soul, "用户定制的性格\n").unwrap();
        fs::write(&config, "schema_version = 1\n").unwrap();

        let report = bootstrap(&dir).unwrap();

        assert_eq!(fs::read_to_string(&memory).unwrap(), "用户改过的记忆\n");
        assert_eq!(fs::read_to_string(&soul).unwrap(), "用户定制的性格\n");
        assert_eq!(fs::read_to_string(&config).unwrap(), "schema_version = 1\n");
        assert!(report.created.is_empty());
        assert!(report
            .skipped
            .iter()
            .any(|c| c == "agents/default/MEMORY.md"));
        assert!(report.skipped.iter().any(|c| c == "agents/default/SOUL.md"));
        assert!(report.skipped.iter().any(|c| c == "config.toml"));

        let _ = fs::remove_dir_all(&dir);
    }
}
