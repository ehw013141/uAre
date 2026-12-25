use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workspace::{normalize_abs, path_within};
use crate::{StorageError, Templates};

const DEFAULT_POLICY_TEXT: &str = "scope = \"workspace\"\n\n[global_policy]\nlist_dir = \"auto\"\nread_file = \"auto\"\nsearch_text = \"auto\"\nwrite_file = \"ask\"\ndelete_file = \"ask\"\n";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionScope {
    #[default]
    Workspace,
    Global,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolPolicyAction {
    Auto,
    Ask,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GlobalPolicy {
    pub list_dir: ToolPolicyAction,
    pub read_file: ToolPolicyAction,
    pub search_text: ToolPolicyAction,
    pub write_file: ToolPolicyAction,
    pub delete_file: ToolPolicyAction,
}

impl Default for GlobalPolicy {
    fn default() -> Self {
        Self {
            list_dir: ToolPolicyAction::Auto,
            read_file: ToolPolicyAction::Auto,
            search_text: ToolPolicyAction::Auto,
            write_file: ToolPolicyAction::Ask,
            delete_file: ToolPolicyAction::Ask,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPolicy {
    pub scope: PermissionScope,
    pub global_policy: GlobalPolicy,
}

impl AgentPolicy {
    pub fn action_for(&self, tool: &str) -> ToolPolicyAction {
        match self.scope {
            PermissionScope::Workspace => ToolPolicyAction::Auto,
            PermissionScope::Global => match tool {
                "list_dir" => self.global_policy.list_dir,
                "read_file" => self.global_policy.read_file,
                "search_text" => self.global_policy.search_text,
                "write_file" => self.global_policy.write_file,
                "delete_file" => self.global_policy.delete_file,
                _ => ToolPolicyAction::Ask,
            },
        }
    }

    pub fn needs_approval(&self, tool: &str) -> bool {
        matches!(self.action_for(tool), ToolPolicyAction::Ask)
    }
}

pub fn policy_path(data_dir: &Path, agent_id: &str) -> PathBuf {
    data_dir.join("agents").join(agent_id).join("policy.toml")
}

pub fn default_policy_text() -> String {
    Templates::get("agents/default/policy.toml")
        .map(|file| String::from_utf8_lossy(file.data.as_ref()).to_string())
        .unwrap_or_else(|| DEFAULT_POLICY_TEXT.to_string())
}

pub fn load_policy(data_dir: &Path, agent_id: &str) -> Result<AgentPolicy, StorageError> {
    let path = policy_path(data_dir, agent_id);
    if !path.is_file() {
        return Ok(AgentPolicy::default());
    }
    let text = fs::read_to_string(&path)?;
    if text.trim().is_empty() {
        return Ok(AgentPolicy::default());
    }
    Ok(toml::from_str(&text)?)
}

pub fn save_policy(
    data_dir: &Path,
    agent_id: &str,
    policy: &AgentPolicy,
) -> Result<(), StorageError> {
    let path = policy_path(data_dir, agent_id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, toml::to_string(policy)?)?;
    Ok(())
}

pub fn ensure_policy(data_dir: &Path, agent_id: &str) -> Result<bool, StorageError> {
    let path = policy_path(data_dir, agent_id);
    if path.is_file() {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, default_policy_text())?;
    Ok(true)
}

pub fn set_policy_scope(
    data_dir: &Path,
    agent_id: &str,
    scope: PermissionScope,
) -> Result<AgentPolicy, StorageError> {
    let mut policy = load_policy(data_dir, agent_id)?;
    policy.scope = scope;
    save_policy(data_dir, agent_id, &policy)?;
    Ok(policy)
}

pub fn is_protected_data_path(data_dir: &Path, target: &Path) -> bool {
    let root = normalize_abs(data_dir);
    let workspaces = root.join(crate::workspace::WORKSPACES_DIR);
    if path_within(&workspaces, target) {
        return false;
    }
    path_within(&root, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-policy-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_policy_file_falls_back_to_safe_defaults() {
        let dir = temp_dir("missing");
        let policy = load_policy(&dir, "default").unwrap();
        assert_eq!(policy.scope, PermissionScope::Workspace);
        assert_eq!(policy.global_policy.list_dir, ToolPolicyAction::Auto);
        assert_eq!(policy.global_policy.read_file, ToolPolicyAction::Auto);
        assert_eq!(policy.global_policy.search_text, ToolPolicyAction::Auto);
        assert_eq!(policy.global_policy.write_file, ToolPolicyAction::Ask);
        assert_eq!(policy.global_policy.delete_file, ToolPolicyAction::Ask);
        assert!(!policy.needs_approval("read_file"));
        assert!(!policy.needs_approval("write_file"));
        assert!(!policy.needs_approval("delete_file"));
        assert_eq!(policy.action_for("write_file"), ToolPolicyAction::Auto);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_policy_creates_default_file_and_never_overwrites() {
        let dir = temp_dir("ensure");
        assert!(ensure_policy(&dir, "xiaoman").unwrap());
        let path = policy_path(&dir, "xiaoman");
        assert!(path.is_file());
        let parsed: AgentPolicy = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed, AgentPolicy::default());
        fs::write(&path, "scope = \"global\"\n").unwrap();
        assert!(!ensure_policy(&dir, "xiaoman").unwrap());
        assert_eq!(
            load_policy(&dir, "xiaoman").unwrap().scope,
            PermissionScope::Global
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_roundtrip_switches_between_workspace_and_global() {
        let dir = temp_dir("scope");
        let policy = set_policy_scope(&dir, "default", PermissionScope::Global).unwrap();
        assert_eq!(policy.scope, PermissionScope::Global);
        assert!(policy.needs_approval("write_file"));
        assert!(!policy.needs_approval("list_dir"));
        let reloaded = load_policy(&dir, "default").unwrap();
        assert_eq!(reloaded.scope, PermissionScope::Global);
        let back = set_policy_scope(&dir, "default", PermissionScope::Workspace).unwrap();
        assert_eq!(back.scope, PermissionScope::Workspace);
        assert!(!back.needs_approval("write_file"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_protection_blocks_core_data_but_allows_workspaces() {
        let dir = temp_dir("protect");
        let target = dir.join("config.toml");
        assert!(is_protected_data_path(&dir, &target));
        assert!(is_protected_data_path(
            &dir,
            &dir.join("data").join("chat.db")
        ));
        assert!(is_protected_data_path(
            &dir,
            &dir.join("agents/default/policy.toml")
        ));
        assert!(is_protected_data_path(
            &dir,
            &dir.join("attachments/x/a.png")
        ));
        assert!(!is_protected_data_path(
            &dir,
            &dir.join("workspaces/default/notes.md")
        ));
        assert!(!is_protected_data_path(
            &dir,
            Path::new("D:/somewhere/else.txt")
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
