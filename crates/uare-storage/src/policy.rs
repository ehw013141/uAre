use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};

use crate::workspace::{normalize_abs, path_within};
use crate::{StorageError, Templates};

static POLICY_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn policy_lock() -> MutexGuard<'static, ()> {
    POLICY_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

const DEFAULT_POLICY_TEXT: &str = "scope = \"workspace\"\nenabled_skills = []\n\n[global_policy]\nlist_dir = \"auto\"\nread_file = \"auto\"\nsearch_text = \"auto\"\nfetch_url = \"auto\"\nwrite_file = \"ask\"\ndelete_file = \"ask\"\nrun_shell = \"ask\"\n";

pub const ASKABLE_TOOLS: [&str; 3] = ["write_file", "delete_file", "run_shell"];

pub fn is_askable_tool(tool: &str) -> bool {
    ASKABLE_TOOLS.contains(&tool)
}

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
    pub fetch_url: ToolPolicyAction,
    pub write_file: ToolPolicyAction,
    pub delete_file: ToolPolicyAction,
    pub run_shell: ToolPolicyAction,
}

impl Default for GlobalPolicy {
    fn default() -> Self {
        Self {
            list_dir: ToolPolicyAction::Auto,
            read_file: ToolPolicyAction::Auto,
            search_text: ToolPolicyAction::Auto,
            fetch_url: ToolPolicyAction::Auto,
            write_file: ToolPolicyAction::Ask,
            delete_file: ToolPolicyAction::Ask,
            run_shell: ToolPolicyAction::Ask,
        }
    }
}

impl GlobalPolicy {
    pub fn action_for(&self, tool: &str) -> ToolPolicyAction {
        match tool {
            "list_dir" => self.list_dir,
            "read_file" => self.read_file,
            "search_text" => self.search_text,
            "fetch_url" => self.fetch_url,
            "write_file" => self.write_file,
            "delete_file" => self.delete_file,
            "run_shell" => self.run_shell,
            // 技能保存无论何种模式都必须由用户当面确认，永不自动放行。
            "save_skill" => ToolPolicyAction::Ask,
            // 只读免批的 recall、受控免弹窗的 remember 与只读沙箱 run_script 永不走审批卡。
            "read_skill" | "recall" | "remember" | "run_script" => ToolPolicyAction::Auto,
            _ => ToolPolicyAction::Ask,
        }
    }

    pub fn has_custom_approvals(&self) -> bool {
        ASKABLE_TOOLS
            .iter()
            .any(|tool| self.action_for(tool) == ToolPolicyAction::Auto)
    }

    pub fn set_always(&mut self, tool: &str) -> bool {
        match tool {
            "write_file" => self.write_file = ToolPolicyAction::Auto,
            "delete_file" => self.delete_file = ToolPolicyAction::Auto,
            "run_shell" => self.run_shell = ToolPolicyAction::Auto,
            _ => return false,
        }
        true
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPolicy {
    pub scope: PermissionScope,
    pub enabled_skills: Vec<String>,
    pub global_policy: GlobalPolicy,
}

impl AgentPolicy {
    pub fn action_for(&self, tool: &str) -> ToolPolicyAction {
        if tool == "save_skill" {
            return ToolPolicyAction::Ask;
        }
        match self.scope {
            PermissionScope::Workspace => ToolPolicyAction::Auto,
            PermissionScope::Global => self.global_policy.action_for(tool),
        }
    }

    pub fn needs_approval(&self, tool: &str) -> bool {
        matches!(self.action_for(tool), ToolPolicyAction::Ask)
    }

    pub fn allows_skill(&self, name: &str) -> bool {
        self.enabled_skills.iter().any(|item| item == name)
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
    let _guard = policy_lock();
    load_policy_unlocked(data_dir, agent_id)
}

fn load_policy_unlocked(data_dir: &Path, agent_id: &str) -> Result<AgentPolicy, StorageError> {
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
    let _guard = policy_lock();
    save_policy_unlocked(data_dir, agent_id, policy)
}

fn save_policy_unlocked(
    data_dir: &Path,
    agent_id: &str,
    policy: &AgentPolicy,
) -> Result<(), StorageError> {
    let text = toml::to_string(policy)?;
    crate::write_atomic(&policy_path(data_dir, agent_id), &text)
}

pub fn ensure_policy(data_dir: &Path, agent_id: &str) -> Result<bool, StorageError> {
    let _guard = policy_lock();
    let path = policy_path(data_dir, agent_id);
    if path.is_file() {
        return Ok(false);
    }
    crate::write_atomic(&path, &default_policy_text())?;
    Ok(true)
}

pub fn set_policy_scope(
    data_dir: &Path,
    agent_id: &str,
    scope: PermissionScope,
) -> Result<AgentPolicy, StorageError> {
    let _guard = policy_lock();
    let mut policy = load_policy_unlocked(data_dir, agent_id)?;
    policy.scope = scope;
    save_policy_unlocked(data_dir, agent_id, &policy)?;
    Ok(policy)
}

pub fn allow_tool_always(
    data_dir: &Path,
    agent_id: &str,
    tool: &str,
) -> Result<AgentPolicy, StorageError> {
    if !is_askable_tool(tool) {
        return Err(StorageError::InvalidConfig(
            "这个操作不支持「总是允许」。".to_string(),
        ));
    }
    let _guard = policy_lock();
    let mut policy = load_policy_unlocked(data_dir, agent_id)?;
    policy.global_policy.set_always(tool);
    save_policy_unlocked(data_dir, agent_id, &policy)?;
    Ok(policy)
}

pub fn reset_agent_policy_defaults(
    data_dir: &Path,
    agent_id: &str,
) -> Result<AgentPolicy, StorageError> {
    let _guard = policy_lock();
    let mut policy = load_policy_unlocked(data_dir, agent_id)?;
    policy.global_policy = GlobalPolicy::default();
    save_policy_unlocked(data_dir, agent_id, &policy)?;
    Ok(policy)
}

pub fn set_enabled_skills(
    data_dir: &Path,
    agent_id: &str,
    enabled_skills: &[String],
) -> Result<AgentPolicy, StorageError> {
    let _guard = policy_lock();
    let mut policy = load_policy_unlocked(data_dir, agent_id)?;
    policy.enabled_skills = enabled_skills.to_vec();
    save_policy_unlocked(data_dir, agent_id, &policy)?;
    Ok(policy)
}

pub fn enable_skill(
    data_dir: &Path,
    agent_id: &str,
    skill_name: &str,
) -> Result<AgentPolicy, StorageError> {
    if !crate::skills::safe_skill_name(skill_name) {
        return Err(StorageError::InvalidConfig("技能名称不合法。".to_string()));
    }
    let _guard = policy_lock();
    let mut policy = load_policy_unlocked(data_dir, agent_id)?;
    if !policy.allows_skill(skill_name) {
        policy.enabled_skills.push(skill_name.to_string());
        save_policy_unlocked(data_dir, agent_id, &policy)?;
    }
    Ok(policy)
}

pub fn disable_skill(
    data_dir: &Path,
    agent_id: &str,
    skill_name: &str,
) -> Result<AgentPolicy, StorageError> {
    if !crate::skills::safe_skill_name(skill_name) {
        return Err(StorageError::InvalidConfig("技能名称不合法。".to_string()));
    }
    let _guard = policy_lock();
    let mut policy = load_policy_unlocked(data_dir, agent_id)?;
    let before = policy.enabled_skills.len();
    policy.enabled_skills.retain(|item| item != skill_name);
    if policy.enabled_skills.len() != before {
        save_policy_unlocked(data_dir, agent_id, &policy)?;
    }
    Ok(policy)
}

pub fn is_protected_data_path(data_dir: &Path, target: &Path) -> bool {
    is_core_data_path(data_dir, target)
}

/// 核心数据自保范围：data_dir 内除 `workspaces/` 之外的一切路径，明确覆盖
/// `agents/{id}/MEMORY.md`、`agents/{id}/notes/` 目录及其下所有 `.md` 文件，
/// 确保 `write_file` / `delete_file` 无法绕过 `remember` 护栏。
pub fn is_core_data_path(data_dir: &Path, target: &Path) -> bool {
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
        assert_eq!(policy.global_policy.fetch_url, ToolPolicyAction::Auto);
        assert_eq!(policy.global_policy.write_file, ToolPolicyAction::Ask);
        assert_eq!(policy.global_policy.delete_file, ToolPolicyAction::Ask);
        assert_eq!(policy.global_policy.run_shell, ToolPolicyAction::Ask);
        assert!(policy.enabled_skills.is_empty());
        assert!(!policy.needs_approval("read_file"));
        assert!(!policy.needs_approval("write_file"));
        assert!(!policy.needs_approval("delete_file"));
        assert!(!policy.needs_approval("run_shell"));
        assert!(!policy.needs_approval("fetch_url"));
        assert!(!policy.needs_approval("read_skill"));
        assert_eq!(policy.action_for("recall"), ToolPolicyAction::Auto);
        assert_eq!(policy.action_for("remember"), ToolPolicyAction::Auto);
        assert_eq!(
            GlobalPolicy::default().action_for("recall"),
            ToolPolicyAction::Auto
        );
        assert_eq!(
            GlobalPolicy::default().action_for("remember"),
            ToolPolicyAction::Auto
        );
        assert_eq!(policy.action_for("write_file"), ToolPolicyAction::Auto);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_policy_file_defaults_new_fields() {
        let dir = temp_dir("legacy");
        let path = policy_path(&dir, "xiaoman");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "scope = \"global\"\n\n[global_policy]\nlist_dir = \"auto\"\nread_file = \"auto\"\nsearch_text = \"auto\"\nwrite_file = \"ask\"\ndelete_file = \"ask\"\n",
        )
        .unwrap();
        let policy = load_policy(&dir, "xiaoman").unwrap();
        assert_eq!(policy.scope, PermissionScope::Global);
        assert_eq!(policy.global_policy.fetch_url, ToolPolicyAction::Auto);
        assert_eq!(policy.global_policy.run_shell, ToolPolicyAction::Ask);
        assert!(policy.enabled_skills.is_empty());
        assert!(policy.needs_approval("run_shell"));
        assert!(!policy.needs_approval("fetch_url"));
        assert!(!policy.global_policy.has_custom_approvals());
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
        assert!(policy.needs_approval("run_shell"));
        assert!(!policy.needs_approval("list_dir"));
        let reloaded = load_policy(&dir, "default").unwrap();
        assert_eq!(reloaded.scope, PermissionScope::Global);
        let back = set_policy_scope(&dir, "default", PermissionScope::Workspace).unwrap();
        assert_eq!(back.scope, PermissionScope::Workspace);
        assert!(!back.needs_approval("write_file"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn allow_always_persists_auto_and_reset_restores_defaults() {
        let dir = temp_dir("always");
        set_policy_scope(&dir, "default", PermissionScope::Global).unwrap();
        let skills = vec!["writer".to_string()];
        set_enabled_skills(&dir, "default", &skills).unwrap();
        assert!(allow_tool_always(&dir, "default", "read_file").is_err());
        let updated = allow_tool_always(&dir, "xiaoman", "run_shell").unwrap();
        assert_eq!(updated.global_policy.run_shell, ToolPolicyAction::Auto);
        let reloaded = load_policy(&dir, "xiaoman").unwrap();
        assert_eq!(reloaded.global_policy.run_shell, ToolPolicyAction::Auto);
        assert!(reloaded.global_policy.has_custom_approvals());
        assert!(!reloaded.needs_approval("run_shell"));
        let text = fs::read_to_string(policy_path(&dir, "xiaoman")).unwrap();
        assert!(text.contains("run_shell = \"auto\""));

        let updated = allow_tool_always(&dir, "default", "write_file").unwrap();
        assert_eq!(updated.global_policy.write_file, ToolPolicyAction::Auto);
        assert_eq!(updated.enabled_skills, skills);
        let reset = reset_agent_policy_defaults(&dir, "default").unwrap();
        assert_eq!(reset.scope, PermissionScope::Global);
        assert_eq!(reset.enabled_skills, skills);
        assert_eq!(reset.global_policy, GlobalPolicy::default());
        assert!(reset.needs_approval("write_file"));
        let reloaded = load_policy(&dir, "default").unwrap();
        assert_eq!(reloaded.global_policy.write_file, ToolPolicyAction::Ask);
        assert_eq!(reloaded.global_policy.run_shell, ToolPolicyAction::Ask);
        assert_eq!(reloaded.enabled_skills, skills);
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
        assert!(is_core_data_path(&dir, &dir.join("agents/default/notes")));
        for page in [
            "agents/default/notes/journal.md",
            "agents/default/notes/lessons.md",
            "agents/default/notes/ideas.md",
        ] {
            assert!(
                is_core_data_path(&dir, &dir.join(page)),
                "{page} should be core-protected"
            );
        }
        assert!(is_core_data_path(
            &dir,
            &dir.join("agents/default/MEMORY.md")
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

    #[test]
    fn save_skill_always_requires_ask_in_both_scopes() {
        let dir = temp_dir("save-skill-ask");
        let workspace = load_policy(&dir, "default").unwrap();
        assert_eq!(workspace.scope, PermissionScope::Workspace);
        assert_eq!(workspace.action_for("save_skill"), ToolPolicyAction::Ask);
        assert!(workspace.needs_approval("save_skill"));

        set_policy_scope(&dir, "default", PermissionScope::Global).unwrap();
        let need_ask = allow_tool_always(&dir, "default", "save_skill").unwrap_err();
        assert!(need_ask.to_string().contains("总是允许"));
        let global = load_policy(&dir, "default").unwrap();
        assert_eq!(global.action_for("save_skill"), ToolPolicyAction::Ask);
        assert!(global.needs_approval("save_skill"));

        let mut hostile = GlobalPolicy::default();
        for tool in ["write_file", "delete_file", "run_shell"] {
            assert!(hostile.set_always(tool));
        }
        assert_eq!(hostile.action_for("save_skill"), ToolPolicyAction::Ask);
        assert!(!is_askable_tool("save_skill"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_script_is_always_auto_and_never_askable() {
        let dir = temp_dir("run-script-auto");
        let workspace = load_policy(&dir, "default").unwrap();
        assert_eq!(workspace.action_for("run_script"), ToolPolicyAction::Auto);
        assert!(!workspace.needs_approval("run_script"));

        set_policy_scope(&dir, "default", PermissionScope::Global).unwrap();
        let global = load_policy(&dir, "default").unwrap();
        assert_eq!(global.action_for("run_script"), ToolPolicyAction::Auto);
        assert!(!global.needs_approval("run_script"));

        // 就算把三个可审批工具都设成「总是允许」，run_script 也依旧不是审批类工具。
        let mut hostile = GlobalPolicy::default();
        for tool in ["write_file", "delete_file", "run_shell"] {
            assert!(hostile.set_always(tool));
        }
        assert_eq!(hostile.action_for("run_script"), ToolPolicyAction::Auto);
        assert!(!is_askable_tool("run_script"));
        assert!(allow_tool_always(&dir, "default", "run_script").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enable_and_disable_skill_are_idempotent() {
        let dir = temp_dir("enable-skill");
        let first = enable_skill(&dir, "default", "写作助手").unwrap();
        assert_eq!(first.enabled_skills, vec!["写作助手".to_string()]);
        let again = enable_skill(&dir, "default", "写作助手").unwrap();
        assert_eq!(again.enabled_skills, vec!["写作助手".to_string()]);
        let second = enable_skill(&dir, "default", "周报整理").unwrap();
        assert_eq!(
            second.enabled_skills,
            vec!["写作助手".to_string(), "周报整理".to_string()]
        );
        assert_eq!(
            load_policy(&dir, "default").unwrap().enabled_skills,
            second.enabled_skills
        );

        let removed = disable_skill(&dir, "default", "写作助手").unwrap();
        assert_eq!(removed.enabled_skills, vec!["周报整理".to_string()]);
        let removed_again = disable_skill(&dir, "default", "写作助手").unwrap();
        assert_eq!(removed_again.enabled_skills, vec!["周报整理".to_string()]);
        assert_eq!(
            load_policy(&dir, "default").unwrap().enabled_skills,
            vec!["周报整理".to_string()]
        );
        assert!(enable_skill(&dir, "default", "../evil").is_err());
        assert!(disable_skill(&dir, "default", "").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_policy_updates_keep_valid_toml_and_no_temp_files() {
        let dir = temp_dir("concurrent");
        ensure_policy(&dir, "default").unwrap();

        let mut handles = Vec::new();
        {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for round in 0..15 {
                    let scope = if round % 2 == 0 {
                        PermissionScope::Global
                    } else {
                        PermissionScope::Workspace
                    };
                    set_policy_scope(&dir, "default", scope).unwrap();
                }
            }));
        }
        {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..15 {
                    allow_tool_always(&dir, "default", "run_shell").unwrap();
                    allow_tool_always(&dir, "default", "write_file").unwrap();
                }
            }));
        }
        {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for round in 0..15 {
                    set_enabled_skills(&dir, "default", &[format!("skill-{round}")]).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let reloaded = load_policy(&dir, "default").unwrap();
        assert_eq!(reloaded.global_policy.run_shell, ToolPolicyAction::Auto);
        assert_eq!(reloaded.global_policy.write_file, ToolPolicyAction::Auto);
        assert_eq!(reloaded.enabled_skills.len(), 1);
        let text = fs::read_to_string(policy_path(&dir, "default")).unwrap();
        let parsed: AgentPolicy = toml::from_str(&text).unwrap();
        assert_eq!(parsed, reloaded);

        let agent_dir = dir.join("agents").join("default");
        let leftovers: Vec<String> = fs::read_dir(&agent_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name != "policy.toml")
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
