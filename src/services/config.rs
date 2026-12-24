use std::sync::{Arc, Mutex, RwLock};

use ratail::Redraw;
use tokio::sync::Mutex as AsyncMutex;

use crate::app::config::{
    ConfigStore, LauncherConfig, build_launcher, validate_download_config, validate_launch_config,
};

use super::launcher::LauncherHandle;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ConfigChange {
    pub(super) storage_root: bool,
    pub(super) runtime_providers: bool,
}

#[derive(Clone)]
pub struct ConfigService {
    config: Arc<RwLock<LauncherConfig>>,
    store: Arc<ConfigStore>,
    error: Arc<Mutex<Option<String>>>,
    save_lock: Arc<AsyncMutex<()>>,
    launcher: LauncherHandle,
    redraw: Redraw,
}

impl ConfigService {
    pub(super) fn new(
        config: LauncherConfig,
        store: ConfigStore,
        launcher: LauncherHandle,
        redraw: Redraw,
    ) -> Self {
        Self {
            config: Arc::new(RwLock::new(config)),
            store: Arc::new(store),
            error: Arc::new(Mutex::new(None)),
            save_lock: Arc::new(AsyncMutex::new(())),
            launcher,
            redraw,
        }
    }

    pub fn snapshot(&self) -> LauncherConfig {
        self.config.read().expect("config lock poisoned").clone()
    }

    pub fn error(&self) -> Option<String> {
        self.error
            .lock()
            .expect("config error lock poisoned")
            .clone()
    }

    pub(super) fn update(&self, next: LauncherConfig) -> Result<ConfigChange, String> {
        validate_launch_config(&next).map_err(|error| format!("{error:#}"))?;
        validate_download_config(&next).map_err(|error| format!("{error:#}"))?;
        let previous = self.snapshot();
        let storage_changed = previous.storage_root != next.storage_root;
        let providers_changed = previous.custom_runtime_paths != next.custom_runtime_paths;
        let downloader_changed = previous.download_parallelism != next.download_parallelism
            || previous.download_connect_timeout_secs != next.download_connect_timeout_secs
            || previous.download_read_timeout_secs != next.download_read_timeout_secs
            || previous.proxy_url != next.proxy_url;

        if storage_changed || providers_changed || downloader_changed {
            let launcher = build_launcher(&next).map_err(|error| format!("{error:#}"))?;
            self.launcher.replace(launcher);
        }

        *self.config.write().expect("config lock poisoned") = next.clone();

        let store = self.store.clone();
        let error = self.error.clone();
        let redraw = self.redraw.clone();
        let save_lock = self.save_lock.clone();
        let config = self.config.clone();
        tokio::spawn(async move {
            let _guard = save_lock.lock().await;
            let latest = config.read().expect("config lock poisoned").clone();
            let result = store.save(&latest).await.map_err(|error| error.to_string());

            *error.lock().expect("config error lock poisoned") = result.err();
            redraw.trigger();
        });

        Ok(ConfigChange {
            storage_root: storage_changed,
            runtime_providers: providers_changed,
        })
    }
}
