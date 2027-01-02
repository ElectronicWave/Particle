use std::sync::{Arc, Mutex, RwLock};

use elemental::core::http::SwappableClient;
use ratail::Redraw;
use tokio::sync::Mutex as AsyncMutex;

use crate::app::{
    config::{
        ConfigStore, LauncherConfig, build_http_client_config, build_launcher,
        simplify_config_paths, validate_download_config, validate_launch_config,
        validate_storage_root,
    },
    lock_mutex,
    mirrors::{self, MirrorProfile},
    read_lock, write_lock,
};

use crate::t;

use super::{launcher::LauncherHandle, ui::Notifier};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ConfigChange {
    pub(super) storage_root: bool,
    pub(super) runtime_providers: bool,
    pub(super) network_or_mirrors: bool,
}

#[derive(Clone)]
pub struct ConfigService {
    config: Arc<RwLock<LauncherConfig>>,
    mirrors: Arc<RwLock<Vec<MirrorProfile>>>,
    store: Arc<ConfigStore>,
    http_client: SwappableClient,
    error: Arc<Mutex<Option<String>>>,
    save_lock: Arc<AsyncMutex<()>>,
    launcher: LauncherHandle,
    redraw: Redraw,
    notifier: Notifier,
}

impl ConfigService {
    pub(super) fn new(
        config: LauncherConfig,
        store: ConfigStore,
        http_client: SwappableClient,
        launcher: LauncherHandle,
        redraw: Redraw,
        notifier: Notifier,
    ) -> Self {
        let mirrors = mirrors::discover_mirrors(&config.storage_root);
        Self {
            config: Arc::new(RwLock::new(config)),
            mirrors: Arc::new(RwLock::new(mirrors)),
            store: Arc::new(store),
            http_client,
            error: Arc::new(Mutex::new(None)),
            save_lock: Arc::new(AsyncMutex::new(())),
            launcher,
            redraw,
            notifier,
        }
    }

    pub fn snapshot(&self) -> LauncherConfig {
        read_lock(&self.config).clone()
    }

    pub fn mirrors(&self) -> Vec<MirrorProfile> {
        read_lock(&self.mirrors).clone()
    }

    pub fn active_mirror(&self) -> Option<MirrorProfile> {
        let id = read_lock(&self.config).mirror.clone()?;
        read_lock(&self.mirrors)
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    }

    pub fn error(&self) -> Option<String> {
        lock_mutex(&self.error).clone()
    }

    pub(super) fn reload_mirrors(&self) -> Result<bool, String> {
        let current = self.snapshot();
        let discovered = mirrors::discover_mirrors(&current.storage_root);
        let previous_active = current.mirror.as_deref().and_then(|id| {
            read_lock(&self.mirrors)
                .iter()
                .find(|profile| profile.id == id)
                .cloned()
        });
        let next_active = current
            .mirror
            .as_deref()
            .and_then(|id| discovered.iter().find(|profile| profile.id == id).cloned());
        let active_changed = previous_active != next_active;
        if active_changed {
            let launcher = build_launcher(&current, self.http_client.clone())
                .map_err(|error| format!("{error:#}"))?;
            self.launcher.replace(launcher);
        }
        *write_lock(&self.mirrors) = discovered;
        Ok(active_changed)
    }

    pub(super) fn update(&self, mut next: LauncherConfig) -> Result<ConfigChange, String> {
        simplify_config_paths(&mut next);
        validate_launch_config(&next).map_err(|error| format!("{error:#}"))?;
        validate_download_config(&next).map_err(|error| format!("{error:#}"))?;
        let previous = self.snapshot();
        let storage_changed = previous.storage_root != next.storage_root;
        if storage_changed {
            validate_storage_root(&next.storage_root).map_err(|error| format!("{error:#}"))?;
        }
        let providers_changed = previous.custom_runtime_paths != next.custom_runtime_paths;
        let http_changed = previous.download_connect_timeout_secs
            != next.download_connect_timeout_secs
            || previous.download_read_timeout_secs != next.download_read_timeout_secs
            || previous.proxy_url != next.proxy_url;
        let mirrors_changed =
            previous.mirror != next.mirror || previous.origin_overrides != next.origin_overrides;
        let downloader_changed =
            previous.download_parallelism != next.download_parallelism || http_changed;

        if http_changed {
            let next_http =
                build_http_client_config(&next).map_err(|error| format!("{error:#}"))?;
            self.http_client
                .swap(next_http)
                .map_err(|error| format!("{error:#}"))?;
        }

        if storage_changed || providers_changed || downloader_changed || mirrors_changed {
            let launcher = build_launcher(&next, self.http_client.clone())
                .map_err(|error| format!("{error:#}"))?;
            self.launcher.replace(launcher);
        }
        if storage_changed {
            *write_lock(&self.mirrors) = mirrors::discover_mirrors(&next.storage_root);
        }

        *write_lock(&self.config) = next;

        let store = self.store.clone();
        let error = self.error.clone();
        let redraw = self.redraw.clone();
        let notifier = self.notifier.clone();
        let save_lock = self.save_lock.clone();
        let config = self.config.clone();
        tokio::spawn(async move {
            let _guard = save_lock.lock().await;
            let latest = read_lock(&config).clone();
            let result = store
                .save(&latest)
                .await
                .map_err(|error| format!("{error:#}"));

            if let Err(err) = result {
                notifier.error(t!("settings.save_failed", error = err.as_str()).into_owned());
                *lock_mutex(&error) = Some(err);
            } else {
                *lock_mutex(&error) = None;
            }
            redraw.trigger();
        });

        Ok(ConfigChange {
            storage_root: storage_changed,
            runtime_providers: providers_changed,
            network_or_mirrors: http_changed || mirrors_changed,
        })
    }
}
