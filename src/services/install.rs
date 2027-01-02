use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use elemental::{
    core::minecraft::MinecraftVersionId,
    driver::{driver::DriverDescriptor, loader_version::LoaderVersionId},
    infra::downloader::{DownloadProgress, DownloadSession, RetryPolicy},
    launcher::{DriverSpec, PrepareStage},
};
use ratail::Redraw;
use tokio::task::AbortHandle;

use crate::{app::lock_mutex, t};

use super::{
    activity::{ActivityConflict, InstanceActivity},
    config::ConfigService,
    instance::InstanceService,
    launcher::LauncherHandle,
    runtime::options_for_instance,
    ui::Notifier,
};

type SessionStore = Arc<Mutex<BTreeMap<InstallSessionId, InstallSession>>>;
type ControlStore = Arc<Mutex<BTreeMap<InstallSessionId, InstallControl>>>;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct InstallSessionId(u64);

#[derive(Debug, Clone)]
pub struct InstallSession {
    pub id: InstallSessionId,
    pub instance_name: String,
    pub spec: Option<DriverSpec>,
    pub stage: Option<PrepareStage>,
    pub phase: InstallPhase,
    pub progress: DownloadProgress,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallPhase {
    Preparing,
    Cancelling,
    Done,
    Cancelled,
    Failed(String),
}

struct InstallControl {
    cancel_requested: bool,
    cancel_error: Option<String>,
    download: Option<DownloadSession>,
    abort: Option<AbortHandle>,
}

enum InstallRunResult {
    Installed,
    Cancelled,
    Failed(String),
}

struct InstallJob {
    launcher: elemental::launcher::Launcher,
    config: crate::app::config::LauncherConfig,
    parallelism: usize,
    retry_policy: RetryPolicy,
    instance_name: String,
    spec: DriverSpec,
    sessions: SessionStore,
    controls: ControlStore,
    redraw: Redraw,
    id: InstallSessionId,
}

impl InstallPhase {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Preparing)
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Preparing | Self::Cancelling)
    }

    pub fn can_dismiss(&self) -> bool {
        !self.is_running()
    }

    pub fn can_retry(&self) -> bool {
        matches!(self, Self::Failed(_) | Self::Cancelled)
    }
}

pub struct InstallService {
    launcher: LauncherHandle,
    config: ConfigService,
    instances: InstanceService,
    activity: InstanceActivity,
    sessions: SessionStore,
    controls: ControlStore,
    next_session_id: AtomicU64,
    redraw: Redraw,
    notifier: Notifier,
}

impl InstallService {
    pub(super) fn new(
        launcher: LauncherHandle,
        config: ConfigService,
        instances: InstanceService,
        redraw: Redraw,
        notifier: Notifier,
        activity: InstanceActivity,
    ) -> Self {
        Self {
            launcher,
            config,
            instances,
            activity,
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
            controls: Arc::new(Mutex::new(BTreeMap::new())),
            next_session_id: AtomicU64::new(0),
            redraw,
            notifier,
        }
    }

    pub fn sessions(&self) -> Vec<InstallSession> {
        lock_mutex(&self.sessions).values().rev().cloned().collect()
    }

    pub fn is_instance_busy(&self, instance_name: &str) -> bool {
        self.activity.is_installing(instance_name)
            || self.activity.is_launching(instance_name)
            || lock_mutex(&self.sessions)
                .values()
                .any(|session| session.instance_name == instance_name && session.phase.is_running())
    }

    pub fn is_installing(&self, instance_name: &str) -> bool {
        self.activity.is_installing(instance_name)
            || lock_mutex(&self.sessions)
                .values()
                .any(|session| session.instance_name == instance_name && session.phase.is_running())
    }

    pub fn has_running(&self) -> bool {
        self.activity.has_installing()
            || lock_mutex(&self.sessions)
                .values()
                .any(|session| session.phase.is_running())
    }

    pub fn clear_finished(&self) -> usize {
        let removed = {
            let mut sessions = lock_mutex(&self.sessions);
            let before = sessions.len();
            sessions.retain(|_, session| session.phase.is_running());
            before.saturating_sub(sessions.len())
        };
        if removed > 0 {
            self.redraw.trigger();
        }
        removed
    }

    pub fn dismiss(&self, id: InstallSessionId) -> bool {
        let removed = {
            let mut sessions = lock_mutex(&self.sessions);
            match sessions.get(&id) {
                Some(session) if session.phase.can_dismiss() => sessions.remove(&id).is_some(),
                _ => false,
            }
        };
        if removed {
            self.redraw.trigger();
        }
        removed
    }

    pub fn retry(&self, id: InstallSessionId) -> Option<InstallSessionId> {
        let (instance_name, spec) = {
            let sessions = lock_mutex(&self.sessions);
            let session = sessions.get(&id)?;
            if !session.phase.can_retry() {
                return None;
            }
            (session.instance_name.clone(), session.spec.clone()?)
        };
        self.dismiss(id);
        Some(self.start_spec(instance_name, spec))
    }

    pub fn cancel(&self, id: InstallSessionId) -> bool {
        let (download, abort) = {
            let mut sessions = lock_mutex(&self.sessions);
            let Some(session) = sessions.get_mut(&id) else {
                return false;
            };
            if !session.phase.is_active() {
                return false;
            }
            let mut controls = lock_mutex(&self.controls);
            let Some(control) = controls.get_mut(&id) else {
                return false;
            };
            control.cancel_requested = true;
            session.phase = InstallPhase::Cancelling;
            (control.download.take(), control.abort.clone())
        };

        let controls = self.controls.clone();
        let sessions = self.sessions.clone();
        let instances = self.instances.clone();
        let redraw = self.redraw.clone();
        tokio::spawn(async move {
            if let Some(download) = download {
                if let Err(error) = download.cancel().await {
                    set_cancel_error(&controls, id, format!("{error:#}"));
                }
            } else if let Some(abort) = abort {
                abort.abort();
                update_session(&sessions, id, |session| {
                    if session.phase.is_running() {
                        session.phase = InstallPhase::Cancelled;
                    }
                });
                remove_control(&controls, id);
                instances.refresh();
            }
            redraw.trigger();
        });
        self.redraw.trigger();
        true
    }

    pub fn start(
        &self,
        instance_name: String,
        driver: DriverDescriptor,
        game_version: MinecraftVersionId,
        loader_version: Option<LoaderVersionId>,
    ) -> InstallSessionId {
        let spec = match DriverSpec::from_descriptor(driver, game_version, loader_version) {
            Ok(spec) => spec,
            Err(error) => {
                let id = InstallSessionId(self.next_session_id.fetch_add(1, Ordering::Relaxed));
                self.insert_session(InstallSession {
                    id,
                    instance_name,
                    spec: None,
                    stage: None,
                    phase: InstallPhase::Failed(format!("{:#}", anyhow::Error::new(error))),
                    progress: DownloadProgress::default(),
                });
                self.redraw.trigger();
                return id;
            }
        };
        self.start_spec(instance_name, spec)
    }

    pub fn start_spec(&self, instance_name: String, spec: DriverSpec) -> InstallSessionId {
        if let Some(id) = lock_mutex(&self.sessions)
            .values()
            .find(|session| session.instance_name == instance_name && session.phase.is_running())
            .map(|session| session.id)
        {
            return id;
        }
        let id = InstallSessionId(self.next_session_id.fetch_add(1, Ordering::Relaxed));
        let lease = match self.activity.try_acquire_install(&instance_name) {
            Ok(lease) => lease,
            Err(ActivityConflict::Launching) => {
                self.insert_session(InstallSession {
                    id,
                    instance_name: instance_name.clone(),
                    spec: Some(spec),
                    stage: None,
                    phase: InstallPhase::Failed(
                        t!("instances.already_running", instance = instance_name).into_owned(),
                    ),
                    progress: DownloadProgress::default(),
                });
                self.redraw.trigger();
                return id;
            }
            Err(ActivityConflict::Installing) => {
                self.insert_session(InstallSession {
                    id,
                    instance_name: instance_name.clone(),
                    spec: Some(spec),
                    stage: None,
                    phase: InstallPhase::Failed(
                        t!("instances.busy", instance = instance_name).into_owned(),
                    ),
                    progress: DownloadProgress::default(),
                });
                self.redraw.trigger();
                return id;
            }
        };
        if !self.config.snapshot().eula_accepted {
            self.insert_session(InstallSession {
                id,
                instance_name,
                spec: Some(spec),
                stage: None,
                phase: InstallPhase::Failed(t!("compliance.eula_required").into_owned()),
                progress: DownloadProgress::default(),
            });
            self.redraw.trigger();
            return id;
        }

        let config = self.config.snapshot();
        let parallelism = config.download_parallelism;
        let retry_policy = RetryPolicy {
            max_attempts: config.download_retry_attempts,
            initial_backoff: Duration::from_millis(config.download_retry_initial_backoff_ms),
            max_backoff: Duration::from_millis(config.download_retry_max_backoff_ms),
        };
        let launcher = self.launcher.get();
        let sessions = self.sessions.clone();
        let controls = self.controls.clone();
        let redraw = self.redraw.clone();

        lock_mutex(&self.controls).insert(
            id,
            InstallControl {
                cancel_requested: false,
                cancel_error: None,
                download: None,
                abort: None,
            },
        );
        self.insert_session(InstallSession {
            id,
            instance_name: instance_name.clone(),
            spec: Some(spec.clone()),
            stage: Some(PrepareStage::ResolvingMetadata),
            phase: InstallPhase::Preparing,
            progress: DownloadProgress::default(),
        });
        self.redraw.trigger();

        let instances = self.instances.clone();
        let task_controls = controls.clone();
        let notifier = self.notifier.clone();
        let finish_name = instance_name.clone();
        let handle = tokio::spawn(async move {
            let _lease = lease;
            let result = run_install(InstallJob {
                launcher,
                config,
                parallelism,
                retry_policy,
                instance_name,
                spec,
                sessions: sessions.clone(),
                controls: task_controls.clone(),
                redraw: redraw.clone(),
                id,
            })
            .await;
            finish_install(
                &sessions,
                &task_controls,
                &redraw,
                &notifier,
                &instances,
                id,
                &finish_name,
                result,
            );
            remove_control(&task_controls, id);
        });

        if let Some(control) = lock_mutex(&controls).get_mut(&id) {
            control.abort = Some(handle.abort_handle());
        }

        id
    }

    fn insert_session(&self, session: InstallSession) {
        lock_mutex(&self.sessions).insert(session.id, session);
    }
}

async fn run_install(job: InstallJob) -> InstallRunResult {
    let InstallJob {
        launcher,
        config,
        parallelism,
        retry_policy,
        instance_name,
        spec,
        sessions,
        controls,
        redraw,
        id,
    } = job;
    let runtime = match options_for_instance(&config, Some(&instance_name)).await {
        Ok(runtime) => runtime,
        Err(error) => return InstallRunResult::Failed(format!("{error:#}")),
    };

    if is_cancel_requested(&controls, id) {
        return InstallRunResult::Cancelled;
    }

    let session = match launcher
        .env()
        .downloader
        .session(format!("prepare {instance_name}"))
        .parallelism(parallelism)
        .retry(retry_policy)
        .open()
        .await
    {
        Ok(session) => session,
        Err(error) => return InstallRunResult::Failed(format!("{error:#}")),
    };
    if !register_download(&controls, id, session.clone()) {
        return match session.cancel().await {
            Ok(_) => InstallRunResult::Cancelled,
            Err(error) => InstallRunResult::Failed(format!("failed to cancel download: {error:#}")),
        };
    }

    let mut progress = session.progress_receiver();
    let monitor_sessions = sessions.clone();
    let monitor_redraw = redraw.clone();
    let monitor = tokio::spawn(async move {
        while progress.changed().await.is_ok() {
            let next = progress.borrow_and_update().clone();
            update_session(&monitor_sessions, id, |session| {
                if session.phase.is_running() {
                    session.progress = next;
                }
            });
            monitor_redraw.trigger();
        }
    });

    let stage_sessions = sessions.clone();
    let stage_redraw = redraw.clone();
    let result = launcher
        .scope()
        .session(session)
        .runtime_options(&runtime)
        .prepare_instance_with_stage(instance_name, spec, move |stage| {
            update_session(&stage_sessions, id, |session| {
                if session.phase.is_running() {
                    session.stage = Some(stage.clone());
                }
            });
            stage_redraw.trigger();
        })
        .await;
    monitor.abort();
    remove_download(&controls, id);

    match result {
        Ok(_) => InstallRunResult::Installed,
        Err(_) if is_cancel_requested(&controls, id) => InstallRunResult::Cancelled,
        Err(error) => InstallRunResult::Failed(format!("{:#}", anyhow::Error::new(error))),
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_install(
    sessions: &SessionStore,
    controls: &ControlStore,
    redraw: &Redraw,
    notifier: &Notifier,
    instances: &InstanceService,
    id: InstallSessionId,
    instance_name: &str,
    result: InstallRunResult,
) {
    let cancel_error = lock_mutex(controls)
        .get(&id)
        .and_then(|control| control.cancel_error.clone());
    let phase = match result {
        InstallRunResult::Installed => InstallPhase::Done,
        InstallRunResult::Cancelled => cancel_error
            .map(InstallPhase::Failed)
            .unwrap_or(InstallPhase::Cancelled),
        InstallRunResult::Failed(error) => {
            cancel_error.map(InstallPhase::Failed).unwrap_or_else(|| {
                if is_cancel_requested(controls, id) {
                    InstallPhase::Cancelled
                } else {
                    InstallPhase::Failed(error)
                }
            })
        }
    };
    match &phase {
        InstallPhase::Done => {
            notifier.success(t!("downloads.done", instance = instance_name).into_owned());
        }
        InstallPhase::Failed(error) => {
            notifier.error(format!("{}: {error}", t!("downloads.failed")));
        }
        _ => {}
    }
    update_session(sessions, id, |session| {
        if matches!(phase, InstallPhase::Done) {
            session.stage = Some(PrepareStage::Ready);
        }
        session.phase = phase;
    });
    instances.refresh();
    redraw.trigger();
}

fn is_cancel_requested(controls: &ControlStore, id: InstallSessionId) -> bool {
    lock_mutex(controls)
        .get(&id)
        .is_some_and(|control| control.cancel_requested)
}

fn set_cancel_error(controls: &ControlStore, id: InstallSessionId, message: String) {
    if let Some(control) = lock_mutex(controls).get_mut(&id) {
        control.cancel_error = Some(format!("failed to cancel download: {message}"));
    }
}

fn register_download(
    controls: &ControlStore,
    id: InstallSessionId,
    download: DownloadSession,
) -> bool {
    let mut controls = lock_mutex(controls);
    let Some(control) = controls.get_mut(&id) else {
        return false;
    };
    if control.cancel_requested {
        return false;
    }
    control.download = Some(download);
    true
}

fn remove_download(controls: &ControlStore, id: InstallSessionId) {
    if let Some(control) = lock_mutex(controls).get_mut(&id) {
        control.download = None;
    }
}

fn remove_control(controls: &ControlStore, id: InstallSessionId) {
    lock_mutex(controls).remove(&id);
}

fn update_session(
    sessions: &SessionStore,
    id: InstallSessionId,
    update: impl FnOnce(&mut InstallSession),
) {
    if let Some(session) = lock_mutex(sessions).get_mut(&id) {
        update(session);
    }
}
