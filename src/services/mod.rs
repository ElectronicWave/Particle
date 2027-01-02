use std::{
    collections::HashMap,
    future::Future,
    hash::Hash,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use elemental::{
    core::http::SwappableClient,
    launcher::{AccountStore, CapeStore, SkinStore},
    shared::scope::Scope,
};
use ratail::{Context, Redraw, SnapshotStatus, Task, TaskCache};

use crate::app::{
    config::{
        ConfigStore, LauncherConfig, build_http_client_config, build_launcher,
        validate_download_config, validate_launch_config,
    },
    lock_mutex, logs,
};
use crate::pages::route::Route;
use crate::t;

mod account;
mod activity;
mod cape;
mod catalog;
mod config;
mod install;
mod instance;
mod launch;
mod launcher;
mod runtime;
mod skin;
mod ui;

pub use crate::app::launch::{LaunchPhase, LaunchSessionInfo};
pub use account::{AccountService, AccountState, AccountSummary, AuthorizationState};
pub use cape::{CapeAccountKind, CapeService, CapeState, OnlineCape};
pub use catalog::CatalogService;
pub use config::ConfigService;
pub use install::{InstallPhase, InstallService, InstallSession, InstallSessionId};
pub use instance::InstanceService;
pub use launch::LaunchService;
pub use runtime::RuntimeService;
pub use skin::{AccountPreview, PreviewSource, SkinService, SkinState};
pub(crate) use ui::Notifier;
pub use ui::{Toast, ToastKind, UiService};

use self::activity::InstanceActivity;
pub(crate) use self::activity::InstanceLease;
use self::launcher::LauncherHandle;

const PREVIEW_RETRY_DELAY: Duration = Duration::from_secs(5);

async fn fetch_texture(client: &SwappableClient, url: &str) -> anyhow::Result<Vec<u8>> {
    Ok(client
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?
        .to_vec())
}

struct RetryGate<K>(Mutex<HashMap<K, Instant>>);

impl<K: Eq + Hash + Clone> RetryGate<K> {
    fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    fn allow(&self, key: &K) -> bool {
        let now = Instant::now();
        let mut map = lock_mutex(&self.0);
        map.retain(|_, next| *next > now);
        if map.contains_key(key) {
            return false;
        }
        map.insert(key.clone(), now + PREVIEW_RETRY_DELAY);
        true
    }
}

fn ensure_cached<K, T, E, F, Fut>(
    cache: &TaskCache<K, T, E>,
    retry: &RetryGate<K>,
    key: K,
    make: F,
) -> Task<T, E>
where
    K: Eq + Hash + Clone + Send + 'static,
    T: Send + Sync + 'static,
    E: Send + Sync + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, E>> + Send + 'static,
{
    match cache.snapshot(&key).map(|snapshot| snapshot.view().status) {
        Some(SnapshotStatus::Error) => {
            if retry.allow(&key) {
                cache.remove(&key);
                cache.spawn_once(key.clone(), move |_| make());
            }
        }
        None => {
            cache.spawn_once(key.clone(), move |_| make());
        }
        Some(_) => {}
    }
    cache.get_or_create(&key)
}

pub struct Services {
    ui: UiService,
    config: ConfigService,
    accounts: AccountService,
    catalog: CatalogService,
    instances: InstanceService,
    runtimes: RuntimeService,
    skins: Arc<SkinService>,
    capes: Arc<CapeService>,
    install: InstallService,
    launch: LaunchService,
}

impl Services {
    pub async fn new(config_store: ConfigStore, config: LauncherConfig) -> anyhow::Result<Self> {
        validate_launch_config(&config)?;
        validate_download_config(&config)?;
        let ui = UiService::new();
        let http_client = SwappableClient::new(build_http_client_config(&config)?)?;
        let launcher = LauncherHandle::new(build_launcher(&config, http_client.clone())?);
        let accounts = Arc::new(
            AccountStore::open_with_http_client(Scope::Config, http_client.clone()).await?,
        );
        let skin_store = Arc::new(SkinStore::open(Scope::Config).await?);
        let cape_store = Arc::new(CapeStore::open(Scope::Config).await?);
        let activity = InstanceActivity::default();

        let notifier = ui.notifier();
        let config_service = ConfigService::new(
            config,
            config_store,
            http_client.clone(),
            launcher.clone(),
            ui.redraw().clone(),
            notifier.clone(),
        );
        let runtimes = RuntimeService::new(config_service.clone(), ui.redraw().clone());
        let skins = Arc::new(SkinService::new(
            skin_store.clone(),
            accounts.clone(),
            http_client.clone(),
            ui.redraw().clone(),
            notifier.clone(),
        ));
        let capes = Arc::new(CapeService::new(
            cape_store.clone(),
            accounts.clone(),
            http_client.clone(),
            ui.redraw().clone(),
            notifier.clone(),
        ));
        let launch = LaunchService::new(
            accounts.clone(),
            launcher.clone(),
            config_service.clone(),
            skin_store.clone(),
            cape_store.clone(),
            ui.redraw().clone(),
            notifier.clone(),
            activity.clone(),
        )?;
        let instances = InstanceService::new(
            launcher.clone(),
            config_service.clone(),
            ui.redraw().clone(),
            notifier.clone(),
            activity.clone(),
            launch.tracker_handle(),
        );
        let install = InstallService::new(
            launcher.clone(),
            config_service.clone(),
            instances.clone(),
            ui.redraw().clone(),
            notifier.clone(),
            activity,
        );
        let account_service = AccountService::new(
            accounts.clone(),
            skin_store,
            cape_store,
            skins.clone(),
            capes.clone(),
            http_client,
            ui.redraw().clone(),
            notifier,
        );
        let catalog_service = CatalogService::new(launcher.clone(), ui.redraw());

        Ok(Self {
            ui,
            config: config_service,
            accounts: account_service,
            catalog: catalog_service,
            instances,
            runtimes,
            skins,
            capes,
            install,
            launch,
        })
    }

    pub fn ui(&self) -> &UiService {
        &self.ui
    }

    pub fn config(&self) -> &ConfigService {
        &self.config
    }

    pub fn accounts(&self) -> &AccountService {
        &self.accounts
    }

    pub fn catalog(&self) -> &CatalogService {
        &self.catalog
    }

    pub fn instances(&self) -> &InstanceService {
        &self.instances
    }

    pub fn runtimes(&self) -> &RuntimeService {
        &self.runtimes
    }

    pub fn skins(&self) -> &SkinService {
        self.skins.as_ref()
    }

    pub fn capes(&self) -> &CapeService {
        self.capes.as_ref()
    }

    pub fn install(&self) -> &InstallService {
        &self.install
    }

    pub fn launch(&self) -> &LaunchService {
        &self.launch
    }

    pub fn reload_mirrors(&self) -> Result<(), String> {
        let active_changed = self.config.reload_mirrors()?;
        if active_changed {
            self.catalog.clear();
        }
        Ok(())
    }

    pub fn clear_download_cache(&self) -> Result<(), String> {
        if self.install.has_running() {
            return Err(t!("settings.cache_busy").into_owned());
        }
        self.config.clear_download_cache()
    }

    pub fn update_config(&self, next: LauncherConfig) -> Result<(), String> {
        let storage_changed = next.storage_root != self.config.snapshot().storage_root;
        if storage_changed && (self.launch.has_running() || self.install.has_running()) {
            return Err(t!("settings.storage_root_busy").into_owned());
        }
        let next_last_launches = if storage_changed {
            Some(logs::latest_launches(&next.storage_root).map_err(|error| format!("{error:#}"))?)
        } else {
            None
        };
        let change = self.config.update(next)?;
        if change.runtime_providers {
            self.runtimes.refresh();
        }
        if change.network_or_mirrors || change.storage_root {
            self.catalog.clear();
        }
        if change.storage_root || change.cache {
            self.config.refresh_cache_stats();
        }
        if change.storage_root
            && let Some(last_launches) = next_last_launches
        {
            self.instances.reset_and_load();
            self.launch.replace_last_launches(last_launches);
            self.install.clear_finished();
        }
        Ok(())
    }
}

impl Context for Services {
    type Route = Route;

    fn redraw(&self) -> &Redraw {
        self.ui.redraw()
    }
}
