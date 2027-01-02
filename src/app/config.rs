use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::app::mirrors;
use crate::t;
use anyhow::{Context, Result, bail};
use elemental::{
    core::auth::accounts::AccountId,
    core::http::{HttpClientConfig, SwappableClient},
    core::runtime::{RuntimeValidationMode, default_providers, providers::custom::CustomProvider},
    infra::downloader::{ElementalDownloader, ElementalDownloaderConfig},
    launcher::{Launcher, RuntimeOptions},
};
use serde::{Deserialize, Serialize};

pub const DEFAULT_STORAGE_ROOT: &str = ".minecraft";
const CONFIG_ID: &str = "particle";
const CONFIG_DIR: &str = ".elemental";
const CONFIG_EXTENSION: &str = "toml";
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn microsoft_client_id() -> Option<&'static str> {
    option_env!("PARTICLE_MICROSOFT_CLIENT_ID").filter(|value| !value.is_empty())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeValidation {
    #[default]
    Strict,
    Disabled,
}

impl RuntimeValidation {
    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Strict => t!("settings.runtime_strict"),
            Self::Disabled => t!("settings.runtime_disabled"),
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Strict => Self::Disabled,
            Self::Disabled => Self::Strict,
        }
    }

    pub const fn mode(self) -> RuntimeValidationMode {
        match self {
            Self::Strict => RuntimeValidationMode::Strict,
            Self::Disabled => RuntimeValidationMode::Disabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherConfig {
    pub storage_root: PathBuf,
    pub java_runtime_path: Option<PathBuf>,
    pub runtime_validation: RuntimeValidation,
    /// Optional ID (file stem) of an external mirror profile loaded from `mirrors/<id>.toml`.
    pub mirror: Option<String>,
    /// Optional direct upstream-to-mirror origin overrides applied on top of any mirror profile.
    pub origin_overrides: BTreeMap<String, String>,
    pub download_parallelism: usize,
    pub download_connect_timeout_secs: u64,
    pub download_read_timeout_secs: u64,
    pub download_retry_attempts: usize,
    pub download_retry_initial_backoff_ms: u64,
    pub download_retry_max_backoff_ms: u64,
    pub proxy_url: Option<String>,
    pub custom_runtime_paths: Vec<PathBuf>,
    pub language: Option<String>,
    pub eula_accepted: bool,
    pub third_party_acknowledged: bool,
    pub allow_third_party_auth: bool,
    pub heap_min_mb: Option<usize>,
    pub heap_max_mb: Option<usize>,
    pub extra_jvm_arguments: Vec<String>,
    pub extra_game_arguments: Vec<String>,
    pub window_width: Option<u32>,
    pub window_height: Option<u32>,
    pub quick_play_server: Option<String>,
    pub quick_play_world: Option<String>,
    pub quick_play_realm: Option<String>,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            storage_root: PathBuf::from(DEFAULT_STORAGE_ROOT),
            java_runtime_path: None,
            runtime_validation: RuntimeValidation::Strict,
            mirror: None,
            origin_overrides: BTreeMap::new(),
            download_parallelism: 16,
            download_connect_timeout_secs: 10,
            download_read_timeout_secs: 30,
            download_retry_attempts: 3,
            download_retry_initial_backoff_ms: 500,
            download_retry_max_backoff_ms: 8_000,
            proxy_url: None,
            custom_runtime_paths: Vec::new(),
            language: None,
            eula_accepted: false,
            third_party_acknowledged: false,
            allow_third_party_auth: false,
            heap_min_mb: None,
            heap_max_mb: None,
            extra_jvm_arguments: Vec::new(),
            extra_game_arguments: Vec::new(),
            window_width: None,
            window_height: None,
            quick_play_server: None,
            quick_play_world: None,
            quick_play_realm: None,
        }
    }
}

impl LauncherConfig {
    pub(crate) fn base_runtime_options(&self) -> RuntimeOptions {
        RuntimeOptions {
            runtime_major_version: None,
            runtime_override: None,
            runtime_validation: self.runtime_validation.mode(),
        }
    }
}

/// Per-instance settings loaded from `<storage_root>/versions/<name>/.elemental/particle.toml`.
///
/// Every field is optional so an instance only overrides what it needs. Heap bounds
/// inherit independently; window dimensions are overridden as a pair. Other omitted
/// fields inherit the launcher-wide configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstanceConfig {
    pub account_id: Option<AccountId>,
    pub runtime: InstanceRuntimeConfig,
    pub launch: InstanceLaunchConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstanceRuntimeConfig {
    pub java_major_version: Option<usize>,
    pub path: Option<PathBuf>,
    pub validation: Option<RuntimeValidation>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstanceLaunchConfig {
    pub heap_min_mb: Option<usize>,
    pub heap_max_mb: Option<usize>,
    pub extra_jvm_arguments: Option<Vec<String>>,
    pub extra_game_arguments: Option<Vec<String>>,
    pub window_width: Option<u32>,
    pub window_height: Option<u32>,
    pub quick_play_server: Option<String>,
    pub quick_play_world: Option<String>,
    pub quick_play_realm: Option<String>,
    pub quick_play_disabled: bool,
}

pub fn validate_instance_name(name: &str) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed != name {
        bail!("instance name must not be empty or have leading/trailing whitespace");
    }
    if name == "." || name == ".." {
        bail!("invalid instance name: {name:?}");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        bail!("instance name must not end with a dot or space: {name:?}");
    }
    if name.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        bail!("instance name contains unsupported path characters: {name:?}");
    }
    let stem = name.split('.').next().unwrap_or(name);
    if WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        bail!("instance name uses a reserved device name: {name:?}");
    }
    Ok(())
}

pub fn validate_launch_config(config: &LauncherConfig) -> Result<()> {
    validate_heap(config.heap_min_mb, config.heap_max_mb)?;
    validate_window(config.window_width, config.window_height)?;
    let quick_play_targets = quick_play_target_count(
        config.quick_play_server.as_ref(),
        config.quick_play_world.as_ref(),
        config.quick_play_realm.as_ref(),
    );
    if quick_play_targets > 1 {
        bail!("{}", t!("settings.quick_play_one"));
    }
    Ok(())
}

pub fn validate_instance_launch_config(config: &InstanceLaunchConfig) -> Result<()> {
    validate_heap(config.heap_min_mb, config.heap_max_mb)?;
    validate_window(config.window_width, config.window_height)?;
    let quick_play_targets = quick_play_target_count(
        config.quick_play_server.as_ref(),
        config.quick_play_world.as_ref(),
        config.quick_play_realm.as_ref(),
    );
    if quick_play_targets > 1 {
        bail!("{}", t!("settings.quick_play_one"));
    }
    if config.quick_play_disabled && quick_play_targets > 0 {
        bail!("{}", t!("settings.quick_play_disabled_conflict"));
    }
    Ok(())
}

fn validate_heap(minimum: Option<usize>, maximum: Option<usize>) -> Result<()> {
    if minimum.is_some_and(|value| value == 0) || maximum.is_some_and(|value| value == 0) {
        bail!("{}", t!("settings.positive_number"));
    }
    if let (Some(minimum), Some(maximum)) = (minimum, maximum)
        && minimum > maximum
    {
        bail!("{}", t!("settings.heap_order"));
    }
    Ok(())
}

fn validate_window(width: Option<u32>, height: Option<u32>) -> Result<()> {
    if width.is_some() != height.is_some() {
        bail!("{}", t!("settings.window_pair"));
    }
    if width.is_some_and(|value| value == 0) || height.is_some_and(|value| value == 0) {
        bail!("{}", t!("settings.positive_number"));
    }
    Ok(())
}

fn quick_play_target_count(
    server: Option<&String>,
    world: Option<&String>,
    realm: Option<&String>,
) -> usize {
    [server, world, realm].into_iter().flatten().count()
}

pub fn validate_download_config(config: &LauncherConfig) -> Result<()> {
    if config.download_parallelism == 0 {
        bail!("{}", t!("settings.download_parallelism_min"));
    }
    if config.download_connect_timeout_secs == 0 || config.download_read_timeout_secs == 0 {
        bail!("{}", t!("settings.download_timeout_positive"));
    }
    if config.download_retry_attempts == 0 {
        bail!("{}", t!("settings.download_retry_attempts_min"));
    }
    if config.download_retry_initial_backoff_ms > config.download_retry_max_backoff_ms {
        bail!("{}", t!("settings.download_backoff_order"));
    }
    if let Some(proxy) = &config.proxy_url {
        reqwest::Proxy::all(proxy).with_context(|| t!("settings.invalid_proxy").into_owned())?;
    }
    if !config.origin_overrides.is_empty() {
        mirrors::validate_origin_overrides(&config.origin_overrides)
            .with_context(|| t!("settings.invalid_mirror").into_owned())?;
    }
    Ok(())
}

pub fn validate_storage_root(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        bail!("{}", t!("settings.invalid_storage_root"));
    }
    if let Ok(metadata) = fs::metadata(path)
        && !metadata.is_dir()
    {
        bail!("{}", t!("settings.invalid_storage_root"));
    }
    Ok(())
}

pub fn config_path(storage_root: &Path) -> PathBuf {
    storage_root
        .join(CONFIG_DIR)
        .join(CONFIG_ID)
        .with_extension(CONFIG_EXTENSION)
}

/// Validate a user-supplied Java home and return its canonical path.
pub fn validate_custom_runtime(path: &Path) -> Result<PathBuf> {
    CustomProvider::new(vec![path.to_path_buf()])
        .with_context(|| format!("invalid runtime path: {}", path.display()))?;
    let canonical = path
        .canonicalize()
        .with_context(|| format!("could not canonicalize runtime path: {}", path.display()))?;
    Ok(simplified_path(&canonical).to_path_buf())
}

/// Removes the Windows verbatim prefix when the simplified path is safe to use.
pub fn simplified_path(path: &Path) -> &Path {
    #[cfg(windows)]
    if let Some(text) = path.to_str()
        && let Some(stripped) = text.strip_prefix(r"\\?\")
        && stripped.as_bytes().get(1) == Some(&b':')
        && stripped.encode_utf16().count() < 260
    {
        return Path::new(stripped);
    }
    path
}

pub fn build_http_client_config(config: &LauncherConfig) -> Result<HttpClientConfig> {
    let mut http_client_config = HttpClientConfig::new()
        .connect_timeout(Some(Duration::from_secs(
            config.download_connect_timeout_secs,
        )))
        .read_timeout(Some(Duration::from_secs(config.download_read_timeout_secs)));
    if let Some(proxy) = &config.proxy_url {
        http_client_config = http_client_config.proxy(
            reqwest::Proxy::all(proxy)
                .with_context(|| t!("settings.invalid_proxy").into_owned())?,
        );
    }
    Ok(http_client_config)
}

pub fn build_launcher(config: &LauncherConfig, http_client: SwappableClient) -> Result<Launcher> {
    validate_launch_config(config)?;
    validate_download_config(config)?;
    let mut providers = default_providers();
    let valid_custom_paths: Vec<PathBuf> = config
        .custom_runtime_paths
        .iter()
        .filter(|path| path.is_dir())
        .cloned()
        .collect();
    if !valid_custom_paths.is_empty()
        && let Ok(custom) = CustomProvider::new(valid_custom_paths)
    {
        providers.push(Arc::new(custom));
    }
    let parallelism = config.download_parallelism;
    let downloader_config = ElementalDownloaderConfig {
        max_concurrent_downloads: parallelism,
        default_session_parallelism: parallelism,
        session_queue_capacity: parallelism.saturating_mul(32).max(128),
        connect_timeout: Duration::from_secs(config.download_connect_timeout_secs),
        read_timeout: Duration::from_secs(config.download_read_timeout_secs),
        ..ElementalDownloaderConfig::default()
    };
    let downloader = ElementalDownloader::builder()
        .config(downloader_config)
        .http_client(http_client.clone())
        .build()
        .context("failed to build downloader")?;

    let mut builder = Launcher::builder()
        .storage_root(config.storage_root.clone())
        .http_client(http_client)
        .downloader(downloader)
        .runtime_providers(providers);

    let active_mirror = config
        .mirror
        .as_deref()
        .and_then(|id| mirrors::find_mirror(&config.storage_root, id));
    if active_mirror.is_some() || !config.origin_overrides.is_empty() {
        let mut applied_error = None;
        builder = builder
            .origin_overrides(|origins| {
                if let Err(error) = mirrors::apply_overrides(
                    origins,
                    active_mirror.as_ref(),
                    &config.origin_overrides,
                ) {
                    applied_error = Some(error);
                }
                Ok(())
            })
            .context("failed to apply mirror origin overrides")?;
        if let Some(error) = applied_error {
            return Err(error).context("failed to apply mirror origin overrides");
        }
    }

    Ok(builder.build())
}

pub struct ConfigStore;

impl ConfigStore {
    pub async fn save(&self, config: &LauncherConfig) -> Result<()> {
        save_config(config).await
    }
}

pub async fn load() -> Result<(ConfigStore, LauncherConfig)> {
    let default_root = PathBuf::from(DEFAULT_STORAGE_ROOT);
    let seed = read_config(&default_root).await?.unwrap_or_default();

    let mut config = if seed.storage_root == default_root {
        seed
    } else {
        read_config(&seed.storage_root).await?.unwrap_or(seed)
    };
    simplify_config_paths(&mut config);
    Ok((ConfigStore, config))
}

pub fn simplify_config_paths(config: &mut LauncherConfig) {
    config.storage_root = simplified_path(&config.storage_root).to_path_buf();
    config.java_runtime_path = config
        .java_runtime_path
        .as_deref()
        .map(|path| simplified_path(path).to_path_buf());
    config.custom_runtime_paths = config
        .custom_runtime_paths
        .iter()
        .map(|path| simplified_path(path).to_path_buf())
        .collect();
}

pub async fn load_instance_config(
    storage_root: &Path,
    instance_name: &str,
) -> Result<Option<InstanceConfig>> {
    let root = instance_root(storage_root, instance_name)?;
    let path = config_path(&root);
    if !tokio::fs::try_exists(&path).await? {
        return Ok(None);
    }

    let content = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read instance config: {}", path.display()))?;
    parse_instance_config(&content, &path).map(Some)
}

pub async fn save_instance_config(
    storage_root: &Path,
    instance_name: &str,
    config: &InstanceConfig,
) -> Result<()> {
    validate_instance_launch_config(&config.launch)?;
    let root = instance_root(storage_root, instance_name)?;
    let path = config_path(&root);
    if config == &InstanceConfig::default() {
        match tokio::fs::remove_file(&path).await {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "failed to remove default instance config: {}",
                        path.display()
                    )
                });
            }
        }
    }
    let mut normalized = config.clone();
    normalized.runtime.path = normalized
        .runtime
        .path
        .as_deref()
        .map(|path| simplified_path(path).to_path_buf());
    let content =
        toml::to_string_pretty(&normalized).context("failed to serialize instance config")?;
    write_atomic(&path, &content).await
}

fn parse_instance_config(content: &str, path: &Path) -> Result<InstanceConfig> {
    let mut config: InstanceConfig = toml::from_str(content)
        .with_context(|| format!("failed to parse instance config: {}", path.display()))?;
    config.runtime.path = config
        .runtime
        .path
        .as_deref()
        .map(|path| simplified_path(path).to_path_buf());
    Ok(config)
}

async fn save_config(config: &LauncherConfig) -> Result<()> {
    write_config(&config.storage_root, config).await?;

    let default_root = PathBuf::from(DEFAULT_STORAGE_ROOT);
    if config.storage_root != default_root {
        write_config(&default_root, config).await?;
    }

    Ok(())
}

async fn read_config(storage_root: &Path) -> Result<Option<LauncherConfig>> {
    let path = config_path(storage_root);
    if !tokio::fs::try_exists(&path).await? {
        return Ok(None);
    }

    let content = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("failed to read config: {}", path.display()))?;
    let config = toml::from_str(&content)
        .with_context(|| format!("failed to parse config: {}", path.display()))?;
    Ok(Some(config))
}

async fn write_config(storage_root: &Path, config: &LauncherConfig) -> Result<()> {
    let path = config_path(storage_root);
    let content = toml::to_string_pretty(config).context("failed to serialize launcher config")?;
    write_atomic(&path, &content).await
}

async fn write_atomic(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("config path has no parent directory: {}", path.display()))?;
    tokio::fs::create_dir_all(parent)
        .await
        .with_context(|| format!("failed to create config directory: {}", parent.display()))?;

    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(
        ".{}.{}.{seq}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("particle"),
        std::process::id()
    );
    let temp_path = parent.join(temp_name);
    tokio::fs::write(&temp_path, content)
        .await
        .with_context(|| format!("failed to write temp config: {}", temp_path.display()))?;
    if let Err(error) = tokio::fs::rename(&temp_path, path).await {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return Err(error)
            .with_context(|| format!("failed to commit config file: {}", path.display()));
    }
    Ok(())
}

pub fn instance_root(storage_root: &Path, instance_name: &str) -> Result<PathBuf> {
    validate_instance_name(instance_name)?;
    Ok(storage_root.join("versions").join(instance_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_instance_name_rejects_unsafe_and_reserved_names() {
        assert!(validate_instance_name("1.21.4-fabric").is_ok());
        assert!(validate_instance_name("我的世界").is_ok());

        for bad in [
            "", " ", " lead", "trail ", ".", "..", "a/b", "a\\b", "a:b", "foo.", "CON", "con.txt",
            "NUL", "COM1", "LPT9",
        ] {
            assert!(
                validate_instance_name(bad).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn build_launcher_applies_inline_origin_overrides_cleanly() {
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "mojang.launcher_meta".to_owned(),
            "https://mirror.example.org".to_owned(),
        );
        let config = LauncherConfig {
            origin_overrides: overrides,
            ..Default::default()
        };
        assert!(validate_download_config(&config).is_ok());
        let client = SwappableClient::new(build_http_client_config(&config).unwrap()).unwrap();
        assert!(build_launcher(&config, client).is_ok());
    }
}
