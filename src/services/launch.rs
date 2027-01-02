use std::{
    collections::{BTreeMap, HashMap},
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use anyhow::Result;
use elemental::{
    addon::AUTHLIB_INJECTOR_ADDON_ID,
    core::auth::{
        accounts::AccountId, authorizers::offline::OFFLINE_AUTHORIZER_ID,
        credential::CredentialKind, texture::SkinModel,
    },
    infra::downloader::RetryPolicy,
    launcher::{
        AccountStore, AddonSpec, CapeStore, LaunchOptions, LaunchResolution, SkinStore,
        offline_server::{OfflineProfile, OfflineServer},
    },
};
use ratail::Redraw;
use tokio::sync::oneshot;

use crate::app::{
    config::{
        InstanceLaunchConfig, load_instance_config, simplified_path,
        validate_instance_launch_config, validate_launch_config,
    },
    launch::{
        self, LaunchPhase, LaunchSession, LaunchSessionId, LaunchSessionInfo, LaunchState,
        LaunchTracker, SuperviseJob,
    },
    lock_mutex, logs,
};
use crate::t;

use super::{
    activity::{ActivityConflict, InstanceActivity},
    config::ConfigService,
    launcher::LauncherHandle,
    runtime::options_for,
    ui::Notifier,
};

pub struct LaunchService {
    accounts: Arc<AccountStore>,
    launcher: LauncherHandle,
    config: ConfigService,
    skins: Arc<SkinStore>,
    capes: Arc<CapeStore>,
    tracker: Arc<LaunchTracker>,
    activity: InstanceActivity,
    next_session_id: AtomicU64,
    redraw: Redraw,
    notifier: Notifier,
}

impl LaunchService {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        accounts: Arc<AccountStore>,
        launcher: LauncherHandle,
        config: ConfigService,
        skins: Arc<SkinStore>,
        capes: Arc<CapeStore>,
        redraw: Redraw,
        notifier: Notifier,
        activity: InstanceActivity,
    ) -> Result<Self> {
        let last_launches = logs::latest_launches(&config.snapshot().storage_root)?;
        Ok(Self {
            accounts,
            launcher,
            config,
            skins,
            capes,
            tracker: Arc::new(LaunchTracker {
                state: Mutex::new(LaunchState {
                    sessions: BTreeMap::new(),
                    stop_handles: HashMap::new(),
                    last_launches,
                }),
            }),
            activity,
            next_session_id: AtomicU64::new(0),
            redraw,
            notifier,
        })
    }

    pub fn tracker_handle(&self) -> Arc<LaunchTracker> {
        self.tracker.clone()
    }

    pub fn sessions(&self) -> Vec<LaunchSessionInfo> {
        lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .rev()
            .cloned()
            .collect()
    }

    pub fn sessions_for(&self, instance_name: &str) -> Vec<LaunchSessionInfo> {
        lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .rev()
            .filter(|session| session.instance_name == instance_name)
            .cloned()
            .collect()
    }

    pub fn running_sessions(&self) -> Vec<LaunchSessionInfo> {
        lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .rev()
            .filter(|session| session.phase.is_active())
            .cloned()
            .collect()
    }

    pub fn running_sessions_for(&self, instance_name: &str) -> Vec<LaunchSessionInfo> {
        lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .rev()
            .filter(|session| session.instance_name == instance_name && session.phase.is_active())
            .cloned()
            .collect()
    }

    pub fn latest_session(&self) -> Option<LaunchSessionInfo> {
        lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .next_back()
            .cloned()
    }

    pub fn latest_session_for(&self, instance_name: &str) -> Option<LaunchSessionInfo> {
        lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .rev()
            .find(|session| session.instance_name == instance_name)
            .cloned()
    }

    pub fn last_launches(&self) -> HashMap<String, SystemTime> {
        lock_mutex(&self.tracker.state).last_launches.clone()
    }

    pub fn running_count(&self, instance_name: &str) -> usize {
        self.activity.running_count(instance_name)
    }

    pub fn is_running(&self, instance_name: &str) -> bool {
        self.activity.is_launching(instance_name)
    }

    pub fn has_running(&self) -> bool {
        self.activity.has_launching()
    }

    pub fn has_offline_server_running(&self) -> bool {
        lock_mutex(&self.tracker.state).sessions.values().any(|s| {
            matches!(
                s.phase,
                LaunchPhase::Running {
                    uses_offline_server: true,
                    ..
                }
            )
        })
    }

    pub fn stop_session(&self, id: LaunchSessionId) -> bool {
        let sender = lock_mutex(&self.tracker.state).stop_handles.remove(&id);
        if let Some(sender) = sender {
            let _ = sender.send(());
            self.redraw.trigger();
            return true;
        }
        false
    }

    pub fn stop_instance(&self, instance_name: &str) -> usize {
        let ids: Vec<LaunchSessionId> = lock_mutex(&self.tracker.state)
            .sessions
            .values()
            .filter(|s| s.instance_name == instance_name && s.phase.is_running())
            .map(|s| s.id)
            .collect();
        let mut stopped = 0;
        for id in ids {
            if self.stop_session(id) {
                stopped += 1;
            }
        }
        stopped
    }

    pub fn dismiss_session(&self, id: LaunchSessionId) -> bool {
        let removed = {
            let mut state = lock_mutex(&self.tracker.state);
            match state.sessions.get(&id) {
                Some(session) if !session.phase.is_active() => state.sessions.remove(&id).is_some(),
                _ => false,
            }
        };
        if removed {
            self.redraw.trigger();
        }
        removed
    }

    pub fn replace_last_launches(&self, last_launches: HashMap<String, SystemTime>) {
        let mut state = lock_mutex(&self.tracker.state);
        state.last_launches = last_launches;
        state
            .sessions
            .retain(|_, session| session.phase.is_active());
    }

    pub fn launch_instance(&self, instance_name: String) -> LaunchSessionId {
        self.launch_instance_with_account(instance_name, None)
    }

    pub fn launch_instance_with_account(
        &self,
        instance_name: String,
        account_override: Option<AccountId>,
    ) -> LaunchSessionId {
        let id = LaunchSessionId(self.next_session_id.fetch_add(1, Ordering::Relaxed));
        let config = self.config.snapshot();
        if !config.eula_accepted {
            self.insert_failed(
                id,
                instance_name,
                t!("compliance.eula_required").into_owned(),
            );
            return id;
        }
        let lease = match self.activity.try_acquire_launch(&instance_name) {
            Ok(lease) => lease,
            Err(ActivityConflict::Installing | ActivityConflict::Launching) => {
                self.insert_failed(
                    id,
                    instance_name.clone(),
                    t!("instances.busy", instance = instance_name).into_owned(),
                );
                return id;
            }
        };

        {
            let mut state = lock_mutex(&self.tracker.state);
            state.sessions.insert(
                id,
                LaunchSessionInfo {
                    id,
                    instance_name: instance_name.clone(),
                    account_name: None,
                    phase: LaunchPhase::Preparing,
                },
            );
            prune_finished_sessions(&mut state.sessions);
        }
        self.redraw.trigger();

        let store = self.accounts.clone();
        let launcher = self.launcher.get();
        let skins = self.skins.clone();
        let capes = self.capes.clone();
        let redraw = self.redraw.clone();
        let notifier = self.notifier.clone();
        let tracker = self.tracker.clone();

        tokio::spawn(async move {
            let outcome = prepare_and_spawn(LaunchJob {
                id,
                instance_name: instance_name.clone(),
                account_override,
                store,
                launcher,
                config,
                skins,
                capes,
                tracker: tracker.clone(),
                redraw: redraw.clone(),
                notifier: notifier.clone(),
                lease,
            })
            .await;

            if let Err(error) = outcome {
                let message = format!("{error:#}");
                notifier.error(t!("instances.failed", error = message.as_str()).into_owned());
                let mut state = lock_mutex(&tracker.state);
                if let Some(info) = state.sessions.get_mut(&id) {
                    info.phase = LaunchPhase::Failed(message);
                }
                drop(state);
                redraw.trigger();
            }
        });

        id
    }

    fn insert_failed(&self, id: LaunchSessionId, instance_name: String, message: String) {
        self.notifier
            .error(t!("instances.failed", error = message.as_str()).into_owned());
        let mut state = lock_mutex(&self.tracker.state);
        state.sessions.insert(
            id,
            LaunchSessionInfo {
                id,
                instance_name,
                account_name: None,
                phase: LaunchPhase::Failed(message),
            },
        );
        prune_finished_sessions(&mut state.sessions);
        drop(state);
        self.redraw.trigger();
    }
}

struct LaunchJob {
    id: LaunchSessionId,
    instance_name: String,
    account_override: Option<AccountId>,
    store: Arc<AccountStore>,
    launcher: elemental::launcher::Launcher,
    config: crate::app::config::LauncherConfig,
    skins: Arc<SkinStore>,
    capes: Arc<CapeStore>,
    tracker: Arc<LaunchTracker>,
    redraw: Redraw,
    notifier: Notifier,
    lease: super::activity::InstanceLease,
}

async fn prepare_and_spawn(job: LaunchJob) -> Result<()> {
    let LaunchJob {
        id,
        instance_name,
        account_override,
        store,
        launcher,
        config,
        skins,
        capes,
        tracker,
        redraw,
        notifier,
        lease,
    } = job;

    let instance_config = load_instance_config(&config.storage_root, &instance_name).await?;
    if let Some(instance_config) = &instance_config {
        validate_instance_launch_config(&instance_config.launch)?;
    }
    let launch_config = merge_launch_config(
        &config,
        instance_config.as_ref().map(|config| &config.launch),
    );
    validate_launch_config(&launch_config)?;
    let runtime = options_for(&launch_config, instance_config.as_ref()).await?;

    let target_account_id =
        account_override.or_else(|| instance_config.as_ref().and_then(|cfg| cfg.account_id));
    let Some(account) = (match target_account_id {
        Some(account_id) => Some(store.account(account_id).await?),
        None => store.selected().await?,
    }) else {
        anyhow::bail!("{}", t!("instances.launch_no_account"));
    };
    let account = if account.needs_refresh() {
        store.refresh(account.account_id()).await?
    } else {
        account
    };

    {
        let mut state = lock_mutex(&tracker.state);
        if let Some(info) = state.sessions.get_mut(&id) {
            info.account_name = Some(account.display_name().to_owned());
        }
    }
    redraw.trigger();

    let Some(instance) = launcher.inspect_instance(instance_name.clone()).await? else {
        anyhow::bail!(
            "{}",
            t!("instances.launch_not_found", instance = instance_name)
        );
    };
    let prepared = launcher.load_instance(instance).await?;

    let is_plain_offline = account.authorizer_id() == OFFLINE_AUTHORIZER_ID;
    let mut credential = account.credential();

    // Gate third-party authentication (`authlib-injector`) behind explicit user opt-in.
    if credential.auth_server.is_some() && !config.allow_third_party_auth {
        anyhow::bail!("{}", t!("accounts.third_party_disabled"));
    }

    let offline_server = if credential.kind == CredentialKind::Legacy {
        let selected = skins.selected(account.account_id()).await?;
        let selected_cape = capes.selected(account.account_id()).await?;
        let needs_loopback = if is_plain_offline {
            // Plain offline accounts only need the loopback server when local skin/cape
            // injection is both configured and opted in.
            (selected.is_some() || selected_cape.is_some()) && config.allow_third_party_auth
        } else {
            if !config.allow_third_party_auth {
                anyhow::bail!("{}", t!("accounts.third_party_disabled"));
            }
            true
        };

        if needs_loopback {
            let mut profile =
                OfflineProfile::new(credential.username.clone()).with_uuid(credential.uuid.clone());
            if let Some(selected) = selected {
                profile = profile
                    .with_skin(selected.path)
                    .with_skin_model(server_skin_model(selected.model));
            }
            if let Some(selected_cape) = selected_cape {
                profile = profile.with_cape(selected_cape.path);
            }
            let server = OfflineServer::builder()
                .server_name("Particle".to_owned())
                .profile(profile)
                .start(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
            credential = credential.with_auth_server(server.base_url.to_string());
            Some(server)
        } else {
            None
        }
    } else {
        None
    };

    let mut scope = launcher.scope().runtime_options(&runtime);
    if credential.auth_server.is_some() {
        let retry_policy = RetryPolicy {
            max_attempts: config.download_retry_attempts,
            initial_backoff: Duration::from_millis(config.download_retry_initial_backoff_ms),
            max_backoff: Duration::from_millis(config.download_retry_max_backoff_ms),
        };
        let dl_session = launcher
            .env()
            .downloader
            .session(format!("launch {instance_name}"))
            .parallelism(config.download_parallelism)
            .retry(retry_policy)
            .open()
            .await?;
        scope = scope
            .session(dl_session)
            .addon(AddonSpec::new(AUTHLIB_INJECTOR_ADDON_ID));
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
    if let (Some(width), Some(height)) = (launch_config.window_width, launch_config.window_height) {
        options.resolution = Some(LaunchResolution::new(width.to_string(), height.to_string()));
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
    let session = LaunchSession::create(
        config.storage_root.clone(),
        instance_name.clone(),
        command.clone(),
    )
    .await?;
    let child = session.spawn(&command)?;
    let pid = child.id();
    let uses_offline_server = offline_server.is_some();

    let (stop_tx, stop_rx) = oneshot::channel();
    {
        let mut state = lock_mutex(&tracker.state);
        state
            .last_launches
            .insert(instance_name.clone(), session.started_at);
        state.stop_handles.insert(id, stop_tx);
        if let Some(info) = state.sessions.get_mut(&id) {
            info.phase = LaunchPhase::Running {
                pid,
                executable,
                log_path: session.log_path.clone(),
                started_at: session.started_at,
                uses_offline_server,
            };
        }
    }
    redraw.trigger();

    launch::supervise(SuperviseJob {
        session_id: id,
        instance_name,
        child,
        pid,
        session,
        redraw,
        notifier,
        offline_server,
        tracker,
        lease,
        stop_rx,
    });
    Ok(())
}

fn prune_finished_sessions(sessions: &mut BTreeMap<LaunchSessionId, LaunchSessionInfo>) {
    const MAX_FINISHED: usize = 32;
    let finished: Vec<LaunchSessionId> = sessions
        .iter()
        .filter(|(_, info)| !info.phase.is_active())
        .map(|(id, _)| *id)
        .collect();
    let excess = finished.len().saturating_sub(MAX_FINISHED);
    for id in finished.into_iter().take(excess) {
        sessions.remove(&id);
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
