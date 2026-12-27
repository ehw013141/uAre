use keyring::Entry;

use crate::StorageError;

pub const KEYRING_SERVICE: &str = "uAre.desktop";
pub const KEYRING_ACCOUNT: &str = "provider.default.api_key";

/// 旧版单一全局槽位：升级前所有服务商共用这一个槽。
fn legacy_slot() -> &'static str {
    KEYRING_ACCOUNT
}

/// 服务商 ID 规范化：直接复用全仓唯一的 ASCII 安全 ID 校验，空或非法时回退 `custom`。
pub fn normalize_preset(preset: &str) -> String {
    let trimmed = preset.trim();
    if crate::is_safe_id(trimmed) {
        trimmed.to_string()
    } else {
        "custom".to_string()
    }
}

fn slot_account(preset: &str) -> String {
    format!("provider.{}.api_key", normalize_preset(preset))
}

fn entry_for(account: &str) -> Result<Entry, StorageError> {
    Ok(Entry::new(KEYRING_SERVICE, account)?)
}

fn read_slot(account: &str) -> Result<Option<String>, StorageError> {
    match entry_for(account)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

fn write_slot(account: &str, api_key: &str) -> Result<(), StorageError> {
    entry_for(account)?.set_password(api_key)?;
    Ok(())
}

fn delete_slot(account: &str) -> Result<(), StorageError> {
    match entry_for(account)?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn has_non_empty(key: &Option<String>) -> bool {
    matches!(key, Some(key) if !key.trim().is_empty())
}

/// 槽位存储抽象：生产走系统凭据管理器，单测用纯内存实现验证迁移与隔离逻辑。
trait SlotBackend {
    fn read(&self, account: &str) -> Result<Option<String>, StorageError>;
    fn write(&self, account: &str, api_key: &str) -> Result<(), StorageError>;
    fn delete(&self, account: &str) -> Result<(), StorageError>;
}

struct KeyringBackend;

impl SlotBackend for KeyringBackend {
    fn read(&self, account: &str) -> Result<Option<String>, StorageError> {
        read_slot(account)
    }

    fn write(&self, account: &str, api_key: &str) -> Result<(), StorageError> {
        write_slot(account, api_key)
    }

    fn delete(&self, account: &str) -> Result<(), StorageError> {
        delete_slot(account)
    }
}

/// 一次性迁移旧全局槽到当前活跃服务商槽位：写新槽失败直接返回 Err 且保留旧槽；
/// 确认新槽已非空后立即删除旧槽，杜绝后续跨服务商读取或删键复活。
fn migrate_legacy_impl<B: SlotBackend + ?Sized>(
    backend: &B,
    active_preset: &str,
) -> Result<(), StorageError> {
    let account = slot_account(active_preset);
    if account == legacy_slot() {
        return Ok(());
    }
    let legacy = backend.read(legacy_slot())?;
    let Some(legacy_key) = legacy.filter(|key| !key.trim().is_empty()) else {
        return Ok(());
    };
    let current = backend.read(&account)?;
    if !has_non_empty(&current) {
        backend.write(&account, legacy_key.trim())?;
    }
    if !has_non_empty(&backend.read(&account)?) {
        return Ok(());
    }
    backend.delete(legacy_slot())?;
    Ok(())
}

fn load_impl<B: SlotBackend + ?Sized>(
    backend: &B,
    preset: &str,
) -> Result<Option<String>, StorageError> {
    backend.read(&slot_account(preset))
}

fn has_impl<B: SlotBackend + ?Sized>(backend: &B, preset: &str) -> bool {
    matches!(backend.read(&slot_account(preset)), Ok(Some(key)) if !key.trim().is_empty())
}

fn delete_impl<B: SlotBackend + ?Sized>(backend: &B, preset: &str) -> Result<(), StorageError> {
    backend.delete(&slot_account(preset))
}

fn list_saved_impl<B: SlotBackend + ?Sized>(
    backend: &B,
    known_presets: &[&str],
    active_preset: &str,
) -> Vec<String> {
    let _ = migrate_legacy_impl(backend, active_preset);
    let active = normalize_preset(active_preset);
    let mut out: Vec<String> = Vec::new();
    for preset in known_presets {
        let id = normalize_preset(preset);
        if has_impl(backend, &id) && !out.contains(&id) {
            out.push(id);
        }
    }
    if has_impl(backend, &active) && !out.contains(&active) {
        out.push(active);
    }
    out
}

/// 按服务商分槽保存访问密钥：`provider.<preset>.api_key`。
pub fn save_provider_api_key(preset: &str, api_key: &str) -> Result<(), StorageError> {
    write_slot(&slot_account(preset), api_key.trim())
}

/// 严格只读 `provider.<preset>.api_key` 单槽，绝不回退旧槽。
pub fn load_provider_api_key(preset: &str) -> Result<Option<String>, StorageError> {
    load_impl(&KeyringBackend, preset)
}

/// 严格只删除 `provider.<preset>.api_key` 单槽，绝不牵连旧槽或其他服务商。
pub fn delete_provider_api_key(preset: &str) -> Result<(), StorageError> {
    delete_impl(&KeyringBackend, preset)
}

/// 严格只查目标单槽，绝不回退旧槽。
pub fn has_provider_api_key(preset: &str) -> bool {
    has_impl(&KeyringBackend, preset)
}

/// 一次性迁移旧全局槽到活跃服务商槽位；已无旧槽或已是旧槽本身时为 no-op。
pub fn migrate_legacy_api_key(active_preset: &str) -> Result<(), StorageError> {
    migrate_legacy_impl(&KeyringBackend, active_preset)
}

/// 活跃服务商入口：先触发一次旧槽迁移，再严格读活跃单槽。
pub fn load_active_provider_api_key(active_preset: &str) -> Result<Option<String>, StorageError> {
    let _ = migrate_legacy_api_key(active_preset);
    load_provider_api_key(active_preset)
}

/// 活跃服务商入口：先触发一次旧槽迁移，再严格查活跃单槽。
pub fn has_active_provider_api_key(active_preset: &str) -> bool {
    let _ = migrate_legacy_api_key(active_preset);
    has_provider_api_key(active_preset)
}

/// 列出所有已保存密钥的服务商 ID；入口先按活跃服务商完成一次旧槽迁移，再逐槽精确收集。
pub fn list_saved_presets(known_presets: &[&str], active_preset: &str) -> Vec<String> {
    list_saved_impl(&KeyringBackend, known_presets, active_preset)
}

pub fn save_api_key(api_key: &str) -> Result<(), StorageError> {
    write_slot(legacy_slot(), api_key)
}

pub fn load_api_key() -> Result<Option<String>, StorageError> {
    read_slot(legacy_slot())
}

pub fn has_api_key() -> bool {
    matches!(load_api_key(), Ok(Some(key)) if !key.trim().is_empty())
}

pub fn delete_api_key() -> Result<(), StorageError> {
    delete_slot(legacy_slot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    struct MemoryBackend {
        slots: RefCell<HashMap<String, String>>,
        fail_writes: bool,
        fail_deletes: bool,
    }

    impl MemoryBackend {
        fn new() -> Self {
            Self {
                slots: RefCell::new(HashMap::new()),
                fail_writes: false,
                fail_deletes: false,
            }
        }

        fn with(&self, account: &str, value: &str) {
            self.slots
                .borrow_mut()
                .insert(account.to_string(), value.to_string());
        }

        fn get(&self, account: &str) -> Option<String> {
            self.slots.borrow().get(account).cloned()
        }
    }

    impl SlotBackend for MemoryBackend {
        fn read(&self, account: &str) -> Result<Option<String>, StorageError> {
            Ok(self.slots.borrow().get(account).cloned())
        }

        fn write(&self, account: &str, api_key: &str) -> Result<(), StorageError> {
            if self.fail_writes {
                return Err(StorageError::Provider("模拟写入失败".to_string()));
            }
            self.slots
                .borrow_mut()
                .insert(account.to_string(), api_key.to_string());
            Ok(())
        }

        fn delete(&self, account: &str) -> Result<(), StorageError> {
            if self.fail_deletes {
                return Err(StorageError::Provider("模拟删除失败".to_string()));
            }
            self.slots.borrow_mut().remove(account);
            Ok(())
        }
    }

    #[test]
    fn normalize_preset_falls_back_to_custom_for_invalid_values() {
        assert_eq!(normalize_preset("deepseek"), "deepseek");
        assert_eq!(normalize_preset("my-provider_1"), "my-provider_1");
        assert_eq!(normalize_preset("  ark  "), "ark");
        assert_eq!(normalize_preset(""), "custom");
        assert_eq!(normalize_preset("   "), "custom");
        assert_eq!(normalize_preset("../evil"), "custom");
        assert_eq!(normalize_preset("a/b"), "custom");
        assert_eq!(normalize_preset("中文"), "custom");
        assert_eq!(normalize_preset("has space"), "custom");
        assert_eq!(normalize_preset(&"a".repeat(65)), "custom");
    }

    #[test]
    fn slot_accounts_are_namespaced_per_preset() {
        assert_eq!(slot_account("deepseek"), "provider.deepseek.api_key");
        assert_eq!(slot_account(""), "provider.custom.api_key");
        assert_eq!(slot_account("default"), KEYRING_ACCOUNT);
    }

    #[test]
    fn legacy_slot_migrates_to_active_preset_and_is_cleaned() {
        let backend = MemoryBackend::new();
        backend.with(legacy_slot(), "sk-legacy");

        migrate_legacy_impl(&backend, "deepseek").unwrap();

        assert_eq!(
            backend.get("provider.deepseek.api_key").as_deref(),
            Some("sk-legacy")
        );
        assert!(backend.get(legacy_slot()).is_none());
    }

    #[test]
    fn legacy_slot_is_kept_when_new_slot_write_fails() {
        let backend = MemoryBackend {
            fail_writes: true,
            ..MemoryBackend::new()
        };
        backend.with(legacy_slot(), "sk-legacy");

        let result = migrate_legacy_impl(&backend, "deepseek");
        assert!(result.is_err(), "写新槽失败必须返回 Err");

        assert_eq!(backend.get(legacy_slot()).as_deref(), Some("sk-legacy"));
        assert!(backend.get("provider.deepseek.api_key").is_none());
    }

    #[test]
    fn non_active_presets_never_read_legacy_and_delete_does_not_revive() {
        let backend = MemoryBackend::new();
        backend.with(legacy_slot(), "sk-legacy");

        // 非活跃服务商绝不读取旧槽。
        assert_eq!(load_impl(&backend, "ark").unwrap(), None);
        assert!(!has_impl(&backend, "ark"));

        // 活跃服务商完成一次迁移并清理旧槽。
        migrate_legacy_impl(&backend, "deepseek").unwrap();
        assert!(backend.get(legacy_slot()).is_none());

        // 迁移后删除另一服务商槽位不会让旧槽复活，也不会影响已迁移的活跃槽。
        backend.with("provider.ark.api_key", "sk-ark");
        delete_impl(&backend, "ark").unwrap();
        assert_eq!(load_impl(&backend, "ark").unwrap(), None);
        assert!(!has_impl(&backend, "ark"));
        assert_eq!(
            load_impl(&backend, "deepseek").unwrap().as_deref(),
            Some("sk-legacy")
        );
        assert!(backend.get(legacy_slot()).is_none());
    }

    #[test]
    fn delete_impl_only_deletes_target_slot() {
        let backend = MemoryBackend::new();
        backend.with("provider.deepseek.api_key", "sk-deepseek");
        backend.with("provider.ark.api_key", "sk-ark");

        delete_impl(&backend, "ark").unwrap();

        assert_eq!(load_impl(&backend, "ark").unwrap(), None);
        assert_eq!(
            load_impl(&backend, "deepseek").unwrap().as_deref(),
            Some("sk-deepseek")
        );
    }

    #[test]
    fn list_saved_triggers_migration_and_collects_per_slot() {
        let backend = MemoryBackend::new();
        backend.with(legacy_slot(), "sk-legacy");

        let saved = list_saved_impl(&backend, &["deepseek", "ark"], "ark");

        assert_eq!(saved, vec!["ark".to_string()]);
        assert_eq!(
            backend.get("provider.ark.api_key").as_deref(),
            Some("sk-legacy")
        );
        assert!(backend.get(legacy_slot()).is_none());
    }
}
