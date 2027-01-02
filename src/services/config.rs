use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, Ordering},
};

use elemental::core::http::SwappableClient;
use ratail::{Redraw, Task};
use tokio::sync::Mutex as AsyncMutex;

use crate::app::{
    config::{
        ConfigStore, DownloadCacheStats, LauncherConfig, build_http_client_config, build_launcher,
        clear_download_cache, effective_download_cache_dir, inspect_download_cache,
        simplify_config_paths, validate_download_config, validate_launch_config,
        validate_storage_root,
    },
    format_bytes, lock_mutex,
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
    pub(super) cache: bool,
}

#[derive(Clone)]
pub struct ConfigService {
    config: Arc<RwLock<LauncherConfig>>,
    mirrors: Arc<RwLock<Vec<MirrorProfile>>>,
    cache_stats: Task<DownloadCacheStats, String>,
    clearing_cache: Arc<AtomicBool>,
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
        let cache_stats = Task::with_redraw(&redraw);
        Self {
            config: Arc::new(RwLock::new(config)),
            mirrors: Arc::new(RwLock::new(mirrors)),
            cache_stats,
            clearing_cache: Arc::new(AtomicBool::new(false)),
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

    pub fn cache_stats(&self) -> &Task<DownloadCacheStats, String> {
        &self.cache_stats
    }

    pub fn is_clearing_cache(&self) -> bool {
        self.clearing_cache.load(Ordering::Acquire)
    }

    pub fn refresh_cache_stats(&self) {
        let dir = effective_download_cache_dir(&self.snapshot());
        self.cache_stats.spawn_latest(move || async move {
            tokio::task::spawn_blocking(move || inspect_download_cache(&dir))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error| format!("{error:#}"))
        });
    }

    pub(super) fn clear_download_cache(&self) -> Result<(), String> {
        if self
            .clearing_cache
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let dir = effective_download_cache_dir(&self.snapshot());
        let service = self.clone();
        self.redraw.trigger();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || clear_download_cache(&dir))
                .await
                .map_err(|error| error.to_string())
                .and_then(|inner| inner.map_err(|error| format!("{error:#}")));
            service.clearing_cache.store(false, Ordering::Release);
            match result {
                Ok(stats) if stats.files == 0 => {
                    service
                        .notifier
                        .success(t!("settings.cache_already_empty").into_owned());
                }
                Ok(stats) => {
                    service.notifier.success(
                        t!(
                            "settings.cache_cleared",
                            files = stats.files,
                            size = format_bytes(stats.bytes)
                        )
                        .into_owned(),
                    );
                }
                Err(error) => {
                    service.notifier.error(error);
                }
            }
            service.refresh_cache_stats();
            service.redraw.trigger();
        });
        Ok(())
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
        let cache_changed = previous.download_cache != next.download_cache
            || previous.download_cache_dir != next.download_cache_dir;
        let downloader_changed = previous.download_parallelism != next.download_parallelism
            || http_changed
            || cache_changed;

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
            cache: cache_changed,
        })
    }
}
