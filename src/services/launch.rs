use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::SystemTime,
};

use anyhow::{Error, Result};
use elemental::{
    addon::AUTHLIB_INJECTOR_ADDON_ID,
    core::auth::{credential::CredentialKind, texture::SkinModel},
    launcher::{
        AccountStore, AddonSpec, CapeStore, LaunchOptions, LaunchResolution, SkinStore,
        offline_server::{OfflineProfile, OfflineServer},
    },
};
use ratail::{Redraw, Snapshot, Task};

use crate::app::config::{
    InstanceLaunchConfig, load_instance_config, simplified_path, validate_instance_launch_config,
    validate_launch_config,
};
use crate::app::launch::{
    self, LaunchHistoryEntry, LaunchSession, LaunchState, LaunchTracker, ProcessCompletion,
};
use crate::app::logs::{self, LogFile};

use super::activity::{ActivityConflict, InstanceActivity};
use super::{config::ConfigService, launcher::LauncherHandle, runtime::options_for};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchReport {
    pub instance_name: String,
    pub executable: PathBuf,
    pub pid: Option<u32>,
    pub log_path: PathBuf,
    pub started_at: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    Started(LaunchReport),
    NoAccount,
    InstanceNotFound(String),
    EulaNotAccepted,
    AlreadyRunning(String),
    Busy(String),
}

pub struct LaunchService {
    accounts: Arc<AccountStore>,
    launcher: LauncherHandle,
    config: ConfigService,
    skins: Arc<SkinStore>,
    capes: Arc<CapeStore>,
    launch: Task<LaunchOutcome, Error>,
    tracker: Arc<LaunchTracker>,
    activity: InstanceActivity,
    redraw: Redraw,
}

impl LaunchService {
    pub(super) fn new(
        accounts: Arc<AccountStore>,
        launcher: LauncherHandle,
        config: ConfigService,
        skins: Arc<SkinStore>,
        capes: Arc<CapeStore>,
        redraw: Redraw,
        activity: InstanceActivity,
    ) -> Self {
        let (history, history_error) = match launch::load_history(&config.snapshot().storage_root) {
            Ok(history) => (history, None),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        };
        Self {
            accounts,
            launcher,
            config,
            skins,
            capes,
            launch: Task::with_redraw(&redraw),
            tracker: Arc::new(LaunchTracker {
                state: Mutex::new(LaunchState {
                    completion: None,
                    history_error,
                    history,
                }),
            }),
            activity,
            redraw,
        }
    }

    pub fn tracker_handle(&self) -> Arc<LaunchTracker> {
        self.tracker.clone()
    }

    pub fn snapshot(&self) -> Arc<Snapshot<LaunchOutcome, Error>> {
        self.launch.snapshot()
    }

    pub fn completion(&self) -> Option<ProcessCompletion> {
        self.tracker
            .state
            .lock()
            .expect("launch state lock poisoned")
            .completion
            .clone()
    }

    pub fn history_error(&self) -> Option<String> {
        self.tracker
            .state
            .lock()
            .expect("launch state lock poisoned")
            .history_error
            .clone()
    }

    pub fn history(&self) -> Vec<LaunchHistoryEntry> {
        self.tracker
            .state
            .lock()
            .expect("launch state lock poisoned")
            .history
            .clone()
    }

    pub fn is_running(&self, instance_name: &str) -> bool {
        self.activity.is_launching(instance_name)
    }

    pub fn has_running(&self) -> bool {
        self.activity.has_launching() || self.launch.is_running()
    }

    pub fn reload_history(&self) {
        let (history, history_error) =
            match launch::load_history(&self.config.snapshot().storage_root) {
                Ok(history) => (history, None),
                Err(error) => (Vec::new(), Some(format!("{error:#}"))),
            };
        let mut state = self
            .tracker
            .state
            .lock()
            .expect("launch state lock poisoned");
        state.history = history;
        state.history_error = history_error;
        state.completion = None;
    }

    pub fn logs(&self, instance_name: &str) -> Result<Vec<LogFile>> {
        logs::list_logs(&self.config.snapshot().storage_root, instance_name)
    }

    pub fn launch_instance(&self, instance_name: String) -> bool {
        let store = self.accounts.clone();
        let launcher = self.launcher.get();
        let config = self.config.snapshot();
        let skins = self.skins.clone();
        let capes = self.capes.clone();
        let redraw = self.redraw.clone();
        let tracker = self.tracker.clone();
        let activity = self.activity.clone();

        self.launch.spawn_once(move || async move {
            if !config.eula_accepted {
                return Ok(LaunchOutcome::EulaNotAccepted);
            }
            let lease = match activity.try_acquire_launch(&instance_name) {
                Ok(lease) => lease,
                Err(ActivityConflict::Launching) => {
                    return Ok(LaunchOutcome::AlreadyRunning(instance_name));
                }
                Err(ActivityConflict::Installing) => {
                    return Ok(LaunchOutcome::Busy(instance_name));
                }
            };
            let instance_config =
                load_instance_config(&config.storage_root, &instance_name).await?;
            if let Some(instance_config) = &instance_config {
                validate_instance_launch_config(&instance_config.launch)?;
            }
            let launch_config = merge_launch_config(
                &config,
                instance_config.as_ref().map(|config| &config.launch),
            );
            validate_launch_config(&launch_config)?;
            let runtime = options_for(&launch_config, Some(&instance_name)).await?;
            let Some(account) = (match instance_config
                .as_ref()
                .and_then(|instance| instance.account_id)
            {
                Some(account_id) => Some(store.account(account_id).await?),
                None => store.selected().await?,
            }) else {
                return Ok(LaunchOutcome::NoAccount);
            };
            let account = if account.needs_refresh() {
                store.refresh(account.account_id()).await?
            } else {
                account
            };
            let mut credential = account.credential();

            let offline_server = if credential.kind == CredentialKind::Legacy {
                let selected = skins.selected(account.account_id()).await?;
                let selected_cape = capes.selected(account.account_id()).await?;
                let mut profile = OfflineProfile::new(credential.username.clone())
                    .with_uuid(credential.uuid.clone());
                if let Some(selected) = selected {
                    profile = profile
                        .with_skin(selected.path)
                        .with_skin_model(server_skin_model(selected.model));
                }
                if let Some(selected) = selected_cape {
                    profile = profile.with_cape(selected.path);
                }
                let server = OfflineServer::builder()
                    .server_name("Particle".to_owned())
                    .profile(profile)
                    .start(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
                credential = credential.with_auth_server(server.base_url.to_string());
                Some(server)
            } else {
                None
            };
            let Some(instance) = launcher.inspect_instance(instance_name.clone()).await? else {
                return Ok(LaunchOutcome::InstanceNotFound(instance_name));
            };

            let prepared = launcher.load_instance(instance).await?;

            let mut scope = launcher.scope().runtime_options(&runtime);
            if credential.auth_server.is_some() {
                scope = scope.addon(AddonSpec::new(AUTHLIB_INJECTOR_ADDON_ID));
            }
            let mut options = LaunchOptions::default()
                .set_extra_jvm_arguments(launch_config.extra_jvm_arguments.clone())
                .set_extra_game_arguments(launch_config.extra_game_arguments.clone());
            if let Some(minimum) = launch_config.heap_min_mb {
                options.extra_jvm_arguments.push(format!("-Xms{minimum}M"));
            }
            if let Some(maximum) = launch_config.heap_max_mb {
                options.extra_jvm_arguments.push(format!("-Xmx{maximum}M"));
            }
            if let (Some(width), Some(height)) =
                (launch_config.window_width, launch_config.window_height)
            {
                options.resolution =
                    Some(LaunchResolution::new(width.to_string(), height.to_string()));
            }
            let quick_play = elemental::launcher::QuickPlayOptions::new(
                None,
                launch_config.quick_play_server.clone(),
                launch_config.quick_play_world.clone(),
                launch_config.quick_play_realm.clone(),
            );
            if quick_play.path.is_some()
                || quick_play.multiplayer.is_some()
                || quick_play.singleplayer.is_some()
                || quick_play.realms.is_some()
            {
                options.quick_play = Some(quick_play);
            }
            let command = scope
                .build_launch_command(&prepared, &credential, &options)
                .await?;
            let program = command.program();
            let executable = simplified_path(&program).to_path_buf();
            let session = LaunchSession::create(&config.storage_root, &instance_name, &command)?;
            let report = LaunchReport {
                instance_name: instance_name.clone(),
                executable,
                pid: None,
                log_path: session.log_path.clone(),
                started_at: session.started_at,
            };
            {
                let mut state = tracker.state.lock().expect("launch state lock poisoned");
                let record_error = launch::record_started(
                    &config.storage_root,
                    &mut state.history,
                    &instance_name,
                    &report.log_path,
                    report.started_at,
                )
                .err()
                .map(|error| format!("{error:#}"));
                state.history_error = record_error;
            }
            let child = match session.spawn(&command) {
                Ok(child) => child,
                Err(error) => {
                    let duration_millis = SystemTime::now()
                        .duration_since(session.started_at)
                        .unwrap_or_default()
                        .as_millis();
                    let mut state = tracker.state.lock().expect("launch state lock poisoned");
                    let history_error = launch::record_finished(
                        &config.storage_root,
                        &mut state.history,
                        &session.log_path,
                        format!("spawn failed: {error}"),
                        duration_millis,
                    )
                    .err()
                    .map(|history_error| format!("{history_error:#}"));
                    state.history_error = history_error;
                    return Err(error);
                }
            };
            let report = LaunchReport {
                pid: child.id(),
                ..report
            };
            launch::supervise(
                child,
                session,
                redraw,
                offline_server,
                tracker,
                config.storage_root.clone(),
                lease,
            );

            Ok(LaunchOutcome::Started(report))
        })
    }
}

fn merge_launch_config(
    global: &crate::app::config::LauncherConfig,
    instance: Option<&InstanceLaunchConfig>,
) -> crate::app::config::LauncherConfig {
    let Some(instance) = instance else {
        return global.clone();
    };
    let mut merged = global.clone();
    if let Some(value) = instance.heap_min_mb {
        merged.heap_min_mb = Some(value);
    }
    if let Some(value) = instance.heap_max_mb {
        merged.heap_max_mb = Some(value);
    }
    if let Some(value) = &instance.extra_jvm_arguments {
        merged.extra_jvm_arguments = value.clone();
    }
    if let Some(value) = &instance.extra_game_arguments {
        merged.extra_game_arguments = value.clone();
    }
    if instance.window_width.is_some() || instance.window_height.is_some() {
        merged.window_width = instance.window_width;
        merged.window_height = instance.window_height;
    }
    let overrides_quick_play = instance.quick_play_disabled
        || instance.quick_play_server.is_some()
        || instance.quick_play_world.is_some()
        || instance.quick_play_realm.is_some();
    if overrides_quick_play {
        merged.quick_play_server = None;
        merged.quick_play_world = None;
        merged.quick_play_realm = None;
        if !instance.quick_play_disabled {
            merged.quick_play_server = instance.quick_play_server.clone();
            merged.quick_play_world = instance.quick_play_world.clone();
            merged.quick_play_realm = instance.quick_play_realm.clone();
        }
    }
    merged
}

fn server_skin_model(model: SkinModel) -> elemental::launcher::offline_server::SkinModel {
    match model {
        SkinModel::Classic => elemental::launcher::offline_server::SkinModel::Classic,
        SkinModel::Slim => elemental::launcher::offline_server::SkinModel::Slim,
    }
}
