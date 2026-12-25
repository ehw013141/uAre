use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{StorageError, Templates};

pub const SKILLS_DIR: &str = "skills";
pub const WORKSPACE_DIR: &str = "workspace";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootstrapReport {
    pub data_dir: PathBuf,
    pub created: Vec<String>,
    pub skipped: Vec<String>,
}

pub fn bootstrap(data_dir: &Path) -> Result<BootstrapReport, StorageError> {
    fs::create_dir_all(data_dir)?;
    for dir in [SKILLS_DIR, WORKSPACE_DIR, "agents", "presets"] {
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
    fn first_bootstrap_expands_full_kit() {
        let dir = temp_dir("first");
        let report = bootstrap(&dir).unwrap();

        for rel in [
            "config.toml",
            "agents/default/agent.toml",
            "agents/default/SOUL.md",
            "agents/default/onboarding.md",
            "agents/default/MEMORY.md",
            "presets/xiaoman/agent.toml",
            "presets/xiaoman/SOUL.md",
        ] {
            assert!(dir.join(rel).is_file(), "missing {rel}");
            assert!(report.created.iter().any(|c| c == rel), "not created {rel}");
        }
        assert!(dir.join("skills").is_dir());
        assert!(dir.join("workspace").is_dir());
        assert!(report.skipped.is_empty());

        let default_soul = fs::read_to_string(dir.join("agents/default/SOUL.md")).unwrap();
        let xiaoman_soul = fs::read_to_string(dir.join("presets/xiaoman/SOUL.md")).unwrap();
        assert!(default_soul.contains("小芽"));
        assert!(xiaoman_soul.contains("小满"));

        let cfg = crate::config::load_config(&dir).unwrap();
        assert_eq!(
            cfg.provider.reasoning_effort,
            crate::config::ReasoningEffort::Low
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
