use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};

use crate::StorageError;

static CONFIG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn config_lock() -> MutexGuard<'static, ()> {
    CONFIG_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub const DEFAULT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub active: ActiveConfig,
    #[serde(default)]
    pub provider: ProviderConfig,
    #[serde(default)]
    pub notifications: NotificationsConfig,
    #[serde(default)]
    pub memory: MemoryConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub engine: EngineConfig,
    #[serde(default)]
    pub provider_profiles: BTreeMap<String, ProviderProfile>,
}

fn default_schema_version() -> u32 {
    DEFAULT_SCHEMA_VERSION
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: DEFAULT_SCHEMA_VERSION,
            active: ActiveConfig::default(),
            provider: ProviderConfig::default(),
            notifications: NotificationsConfig::default(),
            memory: MemoryConfig::default(),
            ui: UiConfig::default(),
            engine: EngineConfig::default(),
            provider_profiles: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ActiveConfig {
    #[serde(default = "default_agent_id")]
    pub agent_id: String,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default)]
    pub setup_completed: bool,
}

fn default_agent_id() -> String {
    "default".to_string()
}

impl Default for ActiveConfig {
    fn default() -> Self {
        Self {
            agent_id: default_agent_id(),
            onboarding_completed: false,
            setup_completed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    None,
    #[default]
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

impl fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ReasoningEffort {
    type Err = StorageError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            other => Err(StorageError::InvalidConfig(format!(
                "不支持的思考深度：{other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default = "default_base_url")]
    pub base_url: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
}

fn default_preset() -> String {
    "deepseek".to_string()
}

fn default_base_url() -> String {
    "https://api.deepseek.com".to_string()
}

fn default_model() -> String {
    "deepseek-flash".to_string()
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            preset: default_preset(),
            base_url: default_base_url(),
            model: default_model(),
            reasoning_effort: ReasoningEffort::Low,
        }
    }
}

/// 各服务商上次保存的连接配置（只记地址与模型，严禁明文密钥）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProviderProfile {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NotificationsConfig {
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_true")]
    pub flash_enabled: bool,
    #[serde(default = "default_true")]
    pub toast_enabled: bool,
}

fn default_true() -> bool {
    true
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            sound_enabled: true,
            flash_enabled: true,
            toast_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryConfig {
    #[serde(default = "default_true")]
    pub auto_remember: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            auto_remember: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    #[serde(default)]
    pub last_upload_dir: Option<String>,
}

pub const MIN_MAX_TOOL_STEPS: usize = 1;
pub const MIN_MAX_CONTEXT_TOKENS: usize = 4096;
pub const MIN_CIRCUIT_BREAKER_LIMIT: usize = 1;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    #[serde(default = "default_max_tool_steps")]
    pub max_tool_steps: usize,
    #[serde(default = "default_max_context_tokens")]
    pub max_context_tokens: usize,
    #[serde(default = "default_circuit_breaker_limit")]
    pub circuit_breaker_limit: usize,
}

fn default_max_tool_steps() -> usize {
    60
}

fn default_max_context_tokens() -> usize {
    110_000
}

fn default_circuit_breaker_limit() -> usize {
    3
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            max_tool_steps: default_max_tool_steps(),
            max_context_tokens: default_max_context_tokens(),
            circuit_breaker_limit: default_circuit_breaker_limit(),
        }
    }
}

impl EngineConfig {
    pub fn clamped(self) -> Self {
        Self {
            max_tool_steps: self.max_tool_steps.max(MIN_MAX_TOOL_STEPS),
            max_context_tokens: self.max_context_tokens.max(MIN_MAX_CONTEXT_TOKENS),
            circuit_breaker_limit: self.circuit_breaker_limit.max(MIN_CIRCUIT_BREAKER_LIMIT),
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.toml")
}

pub fn load_config(data_dir: &Path) -> Result<Config, StorageError> {
    let _guard = config_lock();
    load_config_unlocked(data_dir)
}

fn load_config_unlocked(data_dir: &Path) -> Result<Config, StorageError> {
    let path = config_path(data_dir);
    if !path.exists() {
        let cfg = Config::default();
        save_config_unlocked(data_dir, &cfg)?;
        return Ok(cfg);
    }
    let text = fs::read_to_string(&path)?;
    let mut cfg: Config = toml::from_str(&text)?;
    cfg.engine = cfg.engine.clamped();
    Ok(cfg)
}

pub fn save_config(data_dir: &Path, cfg: &Config) -> Result<(), StorageError> {
    let _guard = config_lock();
    save_config_unlocked(data_dir, cfg)
}

fn save_config_unlocked(data_dir: &Path, cfg: &Config) -> Result<(), StorageError> {
    let text = toml::to_string_pretty(cfg)?;
    if text.contains("api_key") {
        return Err(StorageError::InvalidConfig(
            "配置中禁止写入访问密钥明文".to_string(),
        ));
    }
    crate::write_atomic(&config_path(data_dir), &text)
}

/// 读-改-写事务：整个过程只持一次配置锁，避免并发写入互相覆盖。
pub fn update_config<F>(data_dir: &Path, mutate: F) -> Result<Config, StorageError>
where
    F: FnOnce(&mut Config),
{
    let _guard = config_lock();
    let mut cfg = load_config_unlocked(data_dir)?;
    mutate(&mut cfg);
    cfg.engine = cfg.engine.clamped();
    save_config_unlocked(data_dir, &cfg)?;
    Ok(cfg)
}

pub fn update_preferences(
    data_dir: &Path,
    reasoning_effort: ReasoningEffort,
    notifications: NotificationsConfig,
) -> Result<Config, StorageError> {
    let _guard = config_lock();
    let mut cfg = load_config_unlocked(data_dir)?;
    cfg.provider.reasoning_effort = reasoning_effort;
    cfg.notifications = notifications;
    save_config_unlocked(data_dir, &cfg)?;
    Ok(cfg)
}

pub fn update_auto_remember(data_dir: &Path, enabled: bool) -> Result<Config, StorageError> {
    let _guard = config_lock();
    let mut cfg = load_config_unlocked(data_dir)?;
    cfg.memory.auto_remember = enabled;
    save_config_unlocked(data_dir, &cfg)?;
    Ok(cfg)
}

pub fn update_last_upload_dir(data_dir: &Path, dir: &str) -> Result<Config, StorageError> {
    let _guard = config_lock();
    let mut cfg = load_config_unlocked(data_dir)?;
    cfg.ui.last_upload_dir = Some(dir.to_string());
    save_config_unlocked(data_dir, &cfg)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Templates;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-config-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_template_deserializes_with_safe_defaults() {
        let template = Templates::get("config.toml").unwrap();
        let raw = std::str::from_utf8(template.data.as_ref()).unwrap();
        let cfg: Config = toml::from_str(raw).unwrap();

        assert_eq!(cfg.schema_version, 1);
        assert_eq!(cfg.active.agent_id, "default");
        assert!(!cfg.active.onboarding_completed);
        assert_eq!(cfg.provider.reasoning_effort, ReasoningEffort::Low);
        assert_eq!(cfg.provider.reasoning_effort.as_str(), "low");
        assert_eq!(cfg.provider.preset, "deepseek");
        assert_eq!(cfg.provider.base_url, "https://api.deepseek.com");
        assert_eq!(cfg.provider.model, "deepseek-flash");
        assert!(cfg.notifications.sound_enabled);
        assert!(cfg.notifications.flash_enabled);
        assert!(cfg.notifications.toast_enabled);

        let serialized = toml::to_string_pretty(&cfg).unwrap();
        assert!(!serialized.contains("api_key"));
        assert!(serialized.contains("reasoning_effort = \"low\""));
        assert!(serialized.contains("sound_enabled = true"));
        assert!(serialized.contains("flash_enabled = true"));
        assert!(serialized.contains("toast_enabled = true"));
    }

    #[test]
    fn config_rejects_plaintext_api_key_and_roundtrips() {
        let dir = temp_dir("reject-key");
        let cfg = Config::default();
        save_config(&dir, &cfg).unwrap();
        let loaded = load_config(&dir).unwrap();
        assert_eq!(loaded, cfg);

        let tampered = fs::read_to_string(config_path(&dir)).unwrap().replace(
            "model = \"deepseek-flash\"",
            "model = \"deepseek-flash\"\napi_key = \"sk-should-not-be-here\"",
        );
        fs::write(config_path(&dir), tampered).unwrap();
        assert!(load_config(&dir).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_preferences_persists_effort_and_notifications() {
        let dir = temp_dir("prefs");
        save_config(&dir, &Config::default()).unwrap();

        let updated = update_preferences(
            &dir,
            ReasoningEffort::High,
            NotificationsConfig {
                sound_enabled: false,
                flash_enabled: true,
                toast_enabled: false,
            },
        )
        .unwrap();

        let reloaded = load_config(&dir).unwrap();
        assert_eq!(reloaded, updated);
        assert_eq!(reloaded.provider.reasoning_effort, ReasoningEffort::High);
        assert!(!reloaded.notifications.sound_enabled);
        assert!(reloaded.notifications.flash_enabled);
        assert!(!reloaded.notifications.toast_enabled);
        assert_eq!(reloaded.provider.model, "deepseek-flash");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_last_upload_dir_defaults_for_legacy_config_and_roundtrips() {
        let legacy = r#"
schema_version = 1

[active]
agent_id = "default"
onboarding_completed = false

[provider]
preset = "deepseek"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
reasoning_effort = "low"

[notifications]
sound_enabled = true
flash_enabled = true
toast_enabled = true

[memory]
auto_remember = true
"#;
        let parsed: Config = toml::from_str(legacy).unwrap();
        assert!(parsed.ui.last_upload_dir.is_none());
        assert_eq!(parsed, Config::default());

        let dir = temp_dir("upload-dir");
        save_config(&dir, &parsed).unwrap();
        let updated = update_last_upload_dir(&dir, "D:\\pics").unwrap();
        assert_eq!(updated.ui.last_upload_dir.as_deref(), Some("D:\\pics"));

        let reloaded = load_config(&dir).unwrap();
        assert_eq!(reloaded.ui.last_upload_dir.as_deref(), Some("D:\\pics"));
        assert_eq!(reloaded, updated);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_config_without_setup_completed_deserializes_as_incomplete() {
        let legacy = r#"
schema_version = 1

[active]
agent_id = "default"
onboarding_completed = true

[provider]
preset = "deepseek"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
reasoning_effort = "low"
"#;
        let parsed: Config = toml::from_str(legacy).unwrap();
        assert!(!parsed.active.setup_completed);
        assert!(parsed.active.onboarding_completed);

        let dir = temp_dir("legacy-setup");
        fs::write(config_path(&dir), legacy).unwrap();
        let loaded = load_config(&dir).unwrap();
        assert!(!loaded.active.setup_completed);
        assert!(loaded.active.onboarding_completed);

        let updated = crate::config::update_config(&dir, |cfg| {
            cfg.active.setup_completed = true;
        })
        .unwrap();
        assert!(updated.active.setup_completed);
        assert!(load_config(&dir).unwrap().active.setup_completed);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_section_defaults_when_missing_in_legacy_config() {
        let legacy = r#"
schema_version = 1

[active]
agent_id = "default"
onboarding_completed = true

[provider]
preset = "deepseek"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
reasoning_effort = "low"
"#;
        let parsed: Config = toml::from_str(legacy).unwrap();
        assert_eq!(parsed.engine, EngineConfig::default());
        assert_eq!(parsed.engine.max_tool_steps, 60);
        assert_eq!(parsed.engine.max_context_tokens, 110_000);
        assert_eq!(parsed.engine.circuit_breaker_limit, 3);

        let dir = temp_dir("engine-legacy");
        fs::write(config_path(&dir), legacy).unwrap();
        let loaded = load_config(&dir).unwrap();
        assert_eq!(loaded.engine, EngineConfig::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_section_loads_custom_values() {
        let custom = r#"
schema_version = 1

[engine]
max_tool_steps = 12
max_context_tokens = 64000
circuit_breaker_limit = 5
"#;
        let parsed: Config = toml::from_str(custom).unwrap();
        assert_eq!(parsed.engine.max_tool_steps, 12);
        assert_eq!(parsed.engine.max_context_tokens, 64_000);
        assert_eq!(parsed.engine.circuit_breaker_limit, 5);

        let dir = temp_dir("engine-custom");
        fs::write(config_path(&dir), custom).unwrap();
        let loaded = load_config(&dir).unwrap();
        assert_eq!(loaded.engine.max_tool_steps, 12);
        assert_eq!(loaded.engine.max_context_tokens, 64_000);
        assert_eq!(loaded.engine.circuit_breaker_limit, 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_section_clamps_zero_and_tiny_values() {
        let broken = r#"
schema_version = 1

[engine]
max_tool_steps = 0
max_context_tokens = 100
circuit_breaker_limit = 0
"#;
        let parsed: Config = toml::from_str(broken).unwrap();
        assert_eq!(parsed.engine.max_tool_steps, 0);
        let clamped = parsed.engine.clamped();
        assert_eq!(clamped.max_tool_steps, MIN_MAX_TOOL_STEPS);
        assert_eq!(clamped.max_context_tokens, MIN_MAX_CONTEXT_TOKENS);
        assert_eq!(clamped.circuit_breaker_limit, MIN_CIRCUIT_BREAKER_LIMIT);
        assert_eq!(clamped.max_tool_steps, 1);
        assert_eq!(clamped.max_context_tokens, 4096);
        assert_eq!(clamped.circuit_breaker_limit, 1);

        let dir = temp_dir("engine-clamp");
        fs::write(config_path(&dir), broken).unwrap();
        let loaded = load_config(&dir).unwrap();
        assert_eq!(loaded.engine, clamped);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_updates_keep_valid_toml_and_leave_no_temp_files() {
        let dir = temp_dir("concurrent");
        save_config(&dir, &Config::default()).unwrap();

        let mut handles = Vec::new();
        for worker in 0..4 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                for round in 0..12 {
                    update_auto_remember(&dir, (worker + round) % 2 == 0).unwrap();
                    update_last_upload_dir(&dir, &format!("D:\\work-{worker}-{round}")).unwrap();
                    update_preferences(
                        &dir,
                        if round % 2 == 0 {
                            ReasoningEffort::High
                        } else {
                            ReasoningEffort::Low
                        },
                        NotificationsConfig {
                            sound_enabled: round % 2 == 0,
                            flash_enabled: true,
                            toast_enabled: false,
                        },
                    )
                    .unwrap();
                    let cfg = load_config(&dir).unwrap();
                    assert_eq!(cfg.schema_version, DEFAULT_SCHEMA_VERSION);
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }

        let reloaded = load_config(&dir).unwrap();
        assert!(reloaded.notifications.flash_enabled);
        assert!(!reloaded.notifications.toast_enabled);
        let text = fs::read_to_string(config_path(&dir)).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed, reloaded);

        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name != "config.toml")
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_config_without_provider_profiles_deserializes_to_empty_map() {
        let legacy = r#"
schema_version = 1

[provider]
preset = "deepseek"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
reasoning_effort = "low"
"#;
        let parsed: Config = toml::from_str(legacy).unwrap();
        assert!(parsed.provider_profiles.is_empty());
        assert_eq!(parsed, Config::default());

        let dir = temp_dir("profiles-legacy");
        fs::write(config_path(&dir), legacy).unwrap();
        let loaded = load_config(&dir).unwrap();
        assert!(loaded.provider_profiles.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn provider_profiles_rejects_unknown_api_key_field() {
        let tampered = r#"
schema_version = 1

[provider]
preset = "deepseek"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
reasoning_effort = "low"

[provider_profiles.deepseek]
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
api_key = "should-be-rejected"
"#;
        let err = toml::from_str::<Config>(tampered)
            .expect_err("provider_profiles 中出现 api_key 必须被 deny_unknown_fields 硬拒");
        assert!(err.to_string().contains("api_key"), "{err}");
    }

    #[test]
    fn provider_profiles_roundtrip_without_plaintext_key() {
        let dir = temp_dir("profiles-roundtrip");
        let mut cfg = Config::default();
        cfg.provider_profiles.insert(
            "deepseek".to_string(),
            ProviderProfile {
                base_url: "https://api.deepseek.com".to_string(),
                model: "deepseek-chat".to_string(),
            },
        );
        cfg.provider_profiles.insert(
            "openai".to_string(),
            ProviderProfile {
                base_url: "https://api.openai.com/v1".to_string(),
                model: "gpt-4o-mini".to_string(),
            },
        );
        save_config(&dir, &cfg).unwrap();

        let text = fs::read_to_string(config_path(&dir)).unwrap();
        assert!(!text.contains("api_key"), "{text}");
        assert!(text.contains("[provider_profiles.deepseek]"), "{text}");

        let reloaded = load_config(&dir).unwrap();
        assert_eq!(reloaded, cfg);
        assert_eq!(
            reloaded
                .provider_profiles
                .get("deepseek")
                .map(|profile| profile.model.as_str()),
            Some("deepseek-chat")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
