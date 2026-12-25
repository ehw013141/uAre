use std::path::{Path, PathBuf};

use directories::BaseDirs;

use crate::StorageError;

pub const PORTABLE_FLAG: &str = "portable.flag";
pub const APP_DIR_NAME: &str = "uAre";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub is_portable: bool,
}

impl AppPaths {
    pub fn resolve() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let appdata = BaseDirs::new().map(|b| b.data_dir().to_path_buf());
        Self::resolve_from(exe_dir.as_deref(), appdata.as_deref())
    }

    pub fn resolve_from(exe_dir: Option<&Path>, appdata_dir: Option<&Path>) -> Self {
        if let Some(dir) = exe_dir {
            if dir.join(PORTABLE_FLAG).is_file() {
                return Self {
                    data_dir: dir.join("data"),
                    is_portable: true,
                };
            }
        }
        let root = appdata_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            data_dir: root.join(APP_DIR_NAME),
            is_portable: false,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.data_dir.join("config.toml")
    }

    pub fn ensure_data_dir(&self) -> Result<(), StorageError> {
        std::fs::create_dir_all(&self.data_dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-paths-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn standard_mode_uses_appdata_uare() {
        let exe_dir = temp_dir("std-exe");
        let appdata = temp_dir("std-appdata");

        let paths = AppPaths::resolve_from(Some(&exe_dir), Some(&appdata));

        assert!(!paths.is_portable);
        assert_eq!(paths.data_dir, appdata.join("uAre"));
        assert_eq!(
            paths.config_file(),
            appdata.join("uAre").join("config.toml")
        );

        let _ = fs::remove_dir_all(&exe_dir);
        let _ = fs::remove_dir_all(&appdata);
    }

    #[test]
    fn portable_flag_switches_to_sibling_data_dir() {
        let exe_dir = temp_dir("portable-exe");
        let appdata = temp_dir("portable-appdata");
        fs::write(exe_dir.join(PORTABLE_FLAG), b"").unwrap();

        let paths = AppPaths::resolve_from(Some(&exe_dir), Some(&appdata));

        assert!(paths.is_portable);
        assert_eq!(paths.data_dir, exe_dir.join("data"));

        let _ = fs::remove_dir_all(&exe_dir);
        let _ = fs::remove_dir_all(&appdata);
    }
}
