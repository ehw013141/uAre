use std::fs;
use std::path::{Component, Path, PathBuf};

use uuid::Uuid;

use crate::policy::{ensure_policy, PermissionScope};
use crate::{StorageError, Templates};

pub const WORKSPACES_DIR: &str = "workspaces";
pub const BUILTIN_AGENTS: [&str; 1] = ["default"];

pub fn safe_agent_id(agent_id: &str) -> bool {
    if agent_id.is_empty() || agent_id.len() > 64 {
        return false;
    }
    if agent_id.starts_with('.') || agent_id.contains("..") {
        return false;
    }
    agent_id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

pub fn workspaces_root(data_dir: &Path) -> PathBuf {
    data_dir.join(WORKSPACES_DIR)
}

pub fn workspace_dir(data_dir: &Path, agent_id: &str) -> PathBuf {
    workspaces_root(data_dir).join(agent_id)
}

pub fn ensure_workspace(data_dir: &Path, agent_id: &str) -> Result<PathBuf, StorageError> {
    if !safe_agent_id(agent_id) {
        return Err(StorageError::InvalidConfig("伙伴标识不合法。".to_string()));
    }
    let dir = workspace_dir(data_dir, agent_id);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn ensure_agent_ready(data_dir: &Path, agent_id: &str) -> Result<PathBuf, StorageError> {
    ensure_policy(data_dir, agent_id)?;
    ensure_workspace(data_dir, agent_id)
}

pub fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub fn display_path(path: &Path) -> String {
    strip_verbatim(path).to_string_lossy().to_string()
}

fn clean_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn canonical_with_missing_tail(path: &Path) -> Result<PathBuf, StorageError> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path.to_path_buf();
    loop {
        if cursor.exists() {
            let base = fs::canonicalize(&cursor).map_err(StorageError::Io)?;
            let mut resolved = strip_verbatim(&base);
            for name in tail.iter().rev() {
                resolved.push(name);
            }
            return Ok(clean_lexical(&resolved));
        }
        match (
            cursor.file_name().map(|n| n.to_os_string()),
            cursor.parent().map(|p| p.to_path_buf()),
        ) {
            (Some(name), Some(parent)) if !parent.as_os_str().is_empty() => {
                tail.push(name);
                cursor = parent;
            }
            _ => return Ok(clean_lexical(&absolute_path(path))),
        }
    }
}

pub fn normalize_abs(path: &Path) -> PathBuf {
    canonical_with_missing_tail(path).unwrap_or_else(|_| clean_lexical(&absolute_path(path)))
}

pub fn compare_key(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    raw.trim_end_matches('\\').to_lowercase()
}

pub fn path_within(parent: &Path, child: &Path) -> bool {
    let p = compare_key(parent);
    let c = compare_key(child);
    c == p || c.starts_with(&format!("{p}\\"))
}

pub fn resolve_workspace_path(
    data_dir: &Path,
    agent_id: &str,
    raw: &str,
) -> Result<PathBuf, StorageError> {
    let root = ensure_workspace(data_dir, agent_id)?;
    let root_canon = canonical_with_missing_tail(&root)?;
    let input = raw.trim();
    if input.is_empty() {
        return Err(StorageError::PathDenied("没有提供路径。".to_string()));
    }
    let candidate = PathBuf::from(input);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        root_canon.join(&candidate)
    };
    let resolved = canonical_with_missing_tail(&joined)?;
    if !path_within(&root_canon, &resolved) {
        return Err(StorageError::PathDenied(
            "这个路径不在该伙伴的专属空间里，不能访问。".to_string(),
        ));
    }
    Ok(resolved)
}

pub fn resolve_global_path(
    data_dir: &Path,
    agent_id: &str,
    raw: &str,
) -> Result<PathBuf, StorageError> {
    let root = ensure_workspace(data_dir, agent_id)?;
    let root_canon = canonical_with_missing_tail(&root)?;
    let input = raw.trim();
    if input.is_empty() {
        return Err(StorageError::PathDenied("没有提供路径。".to_string()));
    }
    let candidate = PathBuf::from(input);
    let joined = if candidate.is_absolute() {
        candidate
    } else {
        root_canon.join(&candidate)
    };
    canonical_with_missing_tail(&joined)
}

pub fn resolve_tool_path(
    data_dir: &Path,
    agent_id: &str,
    scope: PermissionScope,
    raw: &str,
) -> Result<PathBuf, StorageError> {
    match scope {
        PermissionScope::Workspace => resolve_workspace_path(data_dir, agent_id, raw),
        PermissionScope::Global => resolve_global_path(data_dir, agent_id, raw),
    }
}

pub fn sanitize_slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch == ' ' {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "agent".to_string()
    } else {
        trimmed.chars().take(32).collect()
    }
}

pub fn agent_id_exists(data_dir: &Path, agent_id: &str) -> bool {
    if BUILTIN_AGENTS.contains(&agent_id) {
        return true;
    }
    if Templates::get(&format!("presets/{agent_id}/agent.toml")).is_some() {
        return true;
    }
    data_dir.join("agents").join(agent_id).exists()
        || workspaces_root(data_dir).join(agent_id).exists()
}

pub fn generate_agent_id(data_dir: &Path, name: &str) -> String {
    let base = sanitize_slug(name);
    if !agent_id_exists(data_dir, &base) {
        return base;
    }
    loop {
        let token = Uuid::new_v4().simple().to_string();
        let candidate = format!("{base}_{}", &token[..4]);
        if !agent_id_exists(data_dir, &candidate) {
            return candidate;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-workspace-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ensure_workspace_creates_dir_silently() {
        let dir = temp_dir("create");
        let created = ensure_workspace(&dir, "default").unwrap();
        assert!(created.is_dir());
        assert_eq!(
            display_path(&created),
            display_path(&dir.join("workspaces").join("default"))
        );
        assert!(ensure_workspace(&dir, "../escape").is_err());
        assert!(ensure_workspace(&dir, "bad/id").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_scope_blocks_parent_traversal_and_outside_absolute() {
        let dir = temp_dir("traversal");
        ensure_workspace(&dir, "xiaoman").unwrap();
        let inside = resolve_workspace_path(&dir, "xiaoman", "notes/a.txt").unwrap();
        assert!(path_within(&workspace_dir(&dir, "xiaoman"), &inside));
        assert!(resolve_workspace_path(&dir, "xiaoman", "../escape.txt").is_err());
        assert!(resolve_workspace_path(&dir, "xiaoman", "notes/../../escape.txt").is_err());
        let outside = dir.join("config.toml");
        assert!(resolve_workspace_path(&dir, "xiaoman", &outside.to_string_lossy()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn workspace_scope_blocks_symlink_pointing_outside() {
        let dir = temp_dir("symlink");
        let root = ensure_workspace(&dir, "xiaoman").unwrap();
        let outside = dir.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "top secret").unwrap();
        let link = root.join("link");
        let created = std::os::windows::fs::symlink_dir(&outside, &link).is_ok();
        if created {
            assert!(resolve_workspace_path(&dir, "xiaoman", "link/secret.txt").is_err());
            assert!(resolve_workspace_path(&dir, "xiaoman", "link").is_err());
        } else {
            assert!(resolve_workspace_path(&dir, "xiaoman", "../outside/secret.txt").is_err());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_within_handles_drive_root_and_case_variants() {
        assert!(path_within(
            Path::new("C:\\"),
            Path::new("c:\\Windows\\x.txt")
        ));
        assert!(path_within(
            Path::new("C:\\Users\\Ethan\\AppData"),
            Path::new("c:\\users\\ethan\\appdata\\Roaming\\file.txt")
        ));
        assert!(!path_within(
            Path::new("C:\\Users\\Ethan"),
            Path::new("C:\\Users\\Ethan2\\file.txt")
        ));
        assert!(!path_within(
            Path::new("C:\\Users\\Ethan"),
            Path::new("C:\\")
        ));
    }

    #[test]
    fn generate_agent_id_appends_short_random_suffix_on_conflict() {
        let dir = temp_dir("slug");
        assert_eq!(generate_agent_id(&dir, "小满"), "agent");
        assert_eq!(generate_agent_id(&dir, "Xiao Man"), "xiao_man");
        fs::create_dir_all(dir.join("agents").join("xiaoman")).unwrap();
        let conflicted = generate_agent_id(&dir, "xiaoman");
        assert_ne!(conflicted, "xiaoman");
        assert!(conflicted.starts_with("xiaoman_"));
        assert_eq!(conflicted.len(), "xiaoman_".len() + 4);
        assert!(conflicted["xiaoman_".len()..]
            .chars()
            .all(|c| c.is_ascii_hexdigit()));
        fs::create_dir_all(dir.join("agents").join("writer")).unwrap();
        let second = generate_agent_id(&dir, "writer");
        assert!(second.starts_with("writer_"));
        assert!(generate_agent_id(&dir, "default").starts_with("default_"));
        let _ = fs::remove_dir_all(&dir);
    }
}
