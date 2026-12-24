use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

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
    pub fn runtime_options(&self) -> RuntimeOptions {
        RuntimeOptions {
            runtime_major_version: None,
            runtime_override: None,
            runtime_validation: self.runtime_validation.mode(),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        config_path(&self.storage_root)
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

pub fn build_launcher(config: &LauncherConfig) -> Result<Launcher> {
    validate_launch_config(config)?;
    validate_download_config(config)?;
    let mut providers = default_providers();
    if !config.custom_runtime_paths.is_empty() {
        let custom = CustomProvider::new(config.custom_runtime_paths.clone())
            .context("invalid custom runtime path in configuration")?;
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
    let http_client = SwappableClient::new(http_client_config)?;
    let downloader = ElementalDownloader::builder()
        .config(downloader_config)
        .http_client(http_client.clone())
        .build()
        .context("failed to build downloader")?;

    Ok(Launcher::builder()
        .storage_root(config.storage_root.clone())
        .http_client(http_client)
        .downloader(downloader)
        .runtime_providers(providers)
        .build())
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

    save_config(&config).await?;
    Ok((ConfigStore, config))
}

fn simplify_config_paths(config: &mut LauncherConfig) {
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

pub fn load_instance_config_sync(
    storage_root: &Path,
    instance_name: &str,
) -> Result<Option<InstanceConfig>> {
    let root = instance_root(storage_root, instance_name)?;
    let path = config_path(&root);
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(&path)
        .with_context(|| format!("failed to read instance config: {}", path.display()))?;
    parse_instance_config(&content, &path).map(Some)
}

fn parse_instance_config(content: &str, path: &Path) -> Result<InstanceConfig> {
    let config = toml::from_str(content)
        .with_context(|| format!("failed to parse instance config: {}", path.display()))?;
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
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create config directory: {}", parent.display()))?;
    }

    let content = toml::to_string_pretty(config).context("failed to serialize launcher config")?;
    tokio::fs::write(&path, content)
        .await
        .with_context(|| format!("failed to write config: {}", path.display()))
}

pub fn instance_root(storage_root: &Path, instance_name: &str) -> Result<PathBuf> {
    if instance_name.is_empty()
        || instance_name == "."
        || instance_name == ".."
        || instance_name.contains(['/', '\\'])
    {
        bail!("invalid instance name: {instance_name:?}");
    }

    Ok(storage_root.join("versions").join(instance_name))
}
