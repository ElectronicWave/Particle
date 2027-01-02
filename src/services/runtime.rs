use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Error, anyhow};
use elemental::{
    core::runtime::{
        default_providers, distribution::Distribution, providers::custom::new_custom_provider,
    },
    launcher::RuntimeOptions,
};
use ratail::{Redraw, Snapshot, Task};

use crate::app::{
    config::{InstanceConfig, LauncherConfig, load_instance_config, simplified_path},
    lock_mutex,
};

use super::config::ConfigService;

pub struct RuntimeService {
    config: ConfigService,
    runtimes: Task<Vec<Distribution>, Error>,
    invalid_custom_paths: Arc<Mutex<Vec<PathBuf>>>,
}

impl RuntimeService {
    pub(super) fn new(config: ConfigService, redraw: Redraw) -> Self {
        Self {
            config,
            runtimes: Task::with_redraw(&redraw),
            invalid_custom_paths: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot<Vec<Distribution>, Error>> {
        self.runtimes.snapshot()
    }

    pub fn invalid_custom_paths(&self) -> Vec<PathBuf> {
        lock_mutex(&self.invalid_custom_paths).clone()
    }

    pub fn load(&self) -> bool {
        let custom_paths = self.config.snapshot().custom_runtime_paths;
        let invalid_store = self.invalid_custom_paths.clone();
        self.runtimes.spawn_once(move || async move {
            let (distributions, invalid) = detect_runtimes(custom_paths).await?;
            *lock_mutex(&invalid_store) = invalid;
            Ok(distributions)
        })
    }

    pub fn refresh(&self) {
        let custom_paths = self.config.snapshot().custom_runtime_paths;
        let invalid_store = self.invalid_custom_paths.clone();
        self.runtimes.spawn_latest(move || async move {
            let (distributions, invalid) = detect_runtimes(custom_paths).await?;
            *lock_mutex(&invalid_store) = invalid;
            Ok(distributions)
        });
    }
}

pub(super) async fn options_for_instance(
    config: &LauncherConfig,
    instance_name: Option<&str>,
) -> Result<RuntimeOptions, Error> {
    let instance = match instance_name {
        Some(name) => load_instance_config(&config.storage_root, name).await?,
        None => None,
    };
    options_for(config, instance.as_ref()).await
}

pub(super) async fn options_for(
    config: &LauncherConfig,
    instance: Option<&InstanceConfig>,
) -> Result<RuntimeOptions, Error> {
    let mut options = config.base_runtime_options();
    if let Some(path) = &config.java_runtime_path {
        options.runtime_override = Some(resolve_runtime(path.clone()).await?);
    }
    let Some(instance) = instance else {
        return Ok(options);
    };

    if let Some(major) = instance.runtime.java_major_version {
        options.runtime_major_version = Some(major);
        if instance.runtime.path.is_none() {
            options.runtime_override = None;
        }
    }
    if let Some(validation) = instance.runtime.validation {
        options.runtime_validation = validation.mode();
    }
    if let Some(path) = &instance.runtime.path {
        options.runtime_override = Some(resolve_runtime(path.clone()).await?);
    }

    Ok(options)
}

async fn detect_runtimes(
    custom_paths: Vec<PathBuf>,
) -> Result<(Vec<Distribution>, Vec<PathBuf>), Error> {
    let (valid_paths, invalid_paths) = tokio::task::spawn_blocking(move || {
        let mut valid = Vec::new();
        let mut invalid = Vec::new();
        for path in custom_paths {
            if path.is_dir() && new_custom_provider(vec![path.clone()]).is_ok() {
                valid.push(path);
            } else {
                invalid.push(path);
            }
        }
        (valid, invalid)
    })
    .await
    .context("runtime validation worker failed")?;

    let mut providers = default_providers();
    if !valid_paths.is_empty()
        && let Ok(custom) = new_custom_provider(valid_paths)
    {
        providers.push(Arc::new(custom));
    }

    Ok((
        Distribution::from_providers::<Vec<_>>(providers).await,
        invalid_paths,
    ))
}

async fn resolve_runtime(path: PathBuf) -> Result<Distribution, Error> {
    let (canonical, provider) = tokio::task::spawn_blocking(move || -> Result<_, Error> {
        let canonical = path
            .canonicalize()
            .with_context(|| format!("Java runtime path not found: {}", path.display()))?;
        let provider = new_custom_provider(vec![canonical.clone()])
            .map_err(|error| anyhow!("invalid custom runtime path: {error}"))?;
        Ok((canonical, provider))
    })
    .await
    .context("runtime resolve worker failed")??;
    let distributions = Distribution::from_providers::<Vec<_>>(vec![Arc::new(provider)]).await;
    distributions.into_iter().next().ok_or_else(|| {
        anyhow!(
            "could not detect a Java runtime at {}",
            simplified_path(&canonical).display()
        )
    })
}
