use std::{
    collections::{BTreeMap, HashMap},
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::SystemTime,
};

use anyhow::{Context, Result};
use elemental::launcher::{LaunchCommand, offline_server::RunningOfflineServer};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use ratail::Redraw;
use tokio::sync::oneshot;

use crate::app::{config::simplified_path, lock_mutex, logs};
use crate::services::{InstanceLease, Notifier};
use crate::t;

#[cfg(windows)]
use process_wrap::tokio::CreationFlags;
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
#[cfg(windows)]
use windows::Win32::System::Threading::DETACHED_PROCESS;

const REDACTED: &str = "***";
const SECRET_ARGUMENTS: &[&str] = &["--accessToken", "--clientId", "--xuid", "--uuid"];
const SECRET_JVM_SUBSTRINGS: &[&str] = &["password=", "token=", "secret="];

#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct LaunchSessionId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPhase {
    Preparing,
    Running {
        pid: Option<u32>,
        executable: PathBuf,
        log_path: PathBuf,
        started_at: SystemTime,
        uses_offline_server: bool,
    },
    Exited {
        pid: Option<u32>,
        log_path: PathBuf,
        started_at: SystemTime,
        status: String,
        duration_millis: u128,
        killed: bool,
    },
    Failed(String),
}

impl LaunchPhase {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::Preparing | Self::Running { .. })
    }

    pub fn log_path(&self) -> Option<&Path> {
        match self {
            Self::Running { log_path, .. } | Self::Exited { log_path, .. } => Some(log_path),
            Self::Preparing | Self::Failed(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSessionInfo {
    pub id: LaunchSessionId,
    pub instance_name: String,
    pub account_name: Option<String>,
    pub phase: LaunchPhase,
}

pub struct LaunchSession {
    pub log_path: PathBuf,
    pub started_at: SystemTime,
}

pub struct LaunchTracker {
    pub state: Mutex<LaunchState>,
}

pub struct LaunchState {
    pub sessions: BTreeMap<LaunchSessionId, LaunchSessionInfo>,
    pub stop_handles: HashMap<LaunchSessionId, oneshot::Sender<()>>,
    pub last_launches: HashMap<String, SystemTime>,
}

impl LaunchSession {
    pub async fn create(
        storage_root: PathBuf,
        instance_name: String,
        command: LaunchCommand,
    ) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let started_at = SystemTime::now();
            let (log_path, mut file) =
                logs::create_log_file(&storage_root, &instance_name, started_at)?;
            write_header(&mut file, &instance_name, started_at, &command)?;

            Ok(Self {
                log_path,
                started_at,
            })
        })
        .await
        .context("launch log header task failed")?
    }

    pub fn spawn(&self, command: &LaunchCommand) -> Result<Box<dyn ChildWrapper>> {
        let stdout = OpenOptions::new()
            .append(true)
            .open(&self.log_path)
            .with_context(|| format!("failed to open launch log: {}", self.log_path.display()))?;
        let stderr = stdout
            .try_clone()
            .context("failed to clone launch log handle")?;

        let mut process = CommandWrap::with_new(command.program(), |process| {
            process
                .args(command.arguments())
                .stdin(Stdio::null())
                .stdout(Stdio::from(stdout))
                .stderr(Stdio::from(stderr))
                .kill_on_drop(false);

            if let Some(cwd) = &command.cwd {
                process.current_dir(cwd);
            }
            for (key, value) in &command.env {
                process.env(key, value);
            }
        });

        // Detach from the launcher's console so the game keeps running after
        // the launcher exits.
        #[cfg(windows)]
        process.wrap(CreationFlags(DETACHED_PROCESS));

        // Start a new session so the game is not tied to the launcher's
        // controlling terminal and survives its exit.
        #[cfg(unix)]
        process.wrap(ProcessSession);

        let program = command.program();
        process.spawn().with_context(|| {
            format!(
                "failed to spawn {} for instance",
                simplified_path(&program).display()
            )
        })
    }
}

pub struct SuperviseJob {
    pub session_id: LaunchSessionId,
    pub instance_name: String,
    pub child: Box<dyn ChildWrapper>,
    pub pid: Option<u32>,
    pub session: LaunchSession,
    pub redraw: Redraw,
    pub notifier: Notifier,
    pub offline_server: Option<RunningOfflineServer>,
    pub tracker: Arc<LaunchTracker>,
    pub lease: InstanceLease,
    pub stop_rx: oneshot::Receiver<()>,
}

pub fn supervise(job: SuperviseJob) {
    let SuperviseJob {
        session_id,
        instance_name,
        mut child,
        pid,
        session,
        redraw,
        notifier,
        offline_server,
        tracker,
        lease,
        stop_rx,
    } = job;
    tokio::spawn(async move {
        let (status, killed) = tokio::select! {
            status = child.wait() => (status, false),
            _ = stop_rx => {
                let _ = Box::into_pin(child.kill()).await;
                let status = child.wait().await;
                (status, true)
            }
        };
        drop(offline_server);
        let log_path = session.log_path.clone();
        let crashed = !killed && !matches!(&status, Ok(exit) if exit.success());
        let status_text = match &status {
            Ok(status) => status.to_string(),
            Err(error) => format!("wait failed: {error}"),
        };
        let footer_text = if killed {
            format!("terminated by user ({status_text})")
        } else {
            status_text.clone()
        };
        let _ = tokio::task::spawn_blocking(move || append_footer(&log_path, &footer_text)).await;

        let duration_millis = SystemTime::now()
            .duration_since(session.started_at)
            .unwrap_or_default()
            .as_millis();
        {
            let mut state = lock_mutex(&tracker.state);
            state.stop_handles.remove(&session_id);
            if let Some(info) = state.sessions.get_mut(&session_id) {
                info.phase = LaunchPhase::Exited {
                    pid,
                    log_path: session.log_path.clone(),
                    started_at: session.started_at,
                    status: status_text.clone(),
                    duration_millis,
                    killed,
                };
            }
        }
        drop(lease);
        if crashed {
            notifier.error(
                t!(
                    "instances.crashed_toast",
                    instance = instance_name.as_str(),
                    status = status_text.as_str()
                )
                .into_owned(),
            );
        }
        redraw.trigger();
    });
}

fn write_header(
    file: &mut File,
    instance_name: &str,
    started_at: SystemTime,
    command: &LaunchCommand,
) -> Result<()> {
    writeln!(file, "Particle launch session")?;
    writeln!(file, "instance: {instance_name}")?;
    let started_at = logs::format_timestamp(started_at)?;
    writeln!(file, "started_at: {started_at}")?;
    let program = command.program();
    writeln!(file, "program: {}", simplified_path(&program).display())?;
    if let Some(cwd) = &command.cwd {
        writeln!(file, "cwd: {}", simplified_path(cwd).display())?;
    }
    writeln!(file, "main_class: {}", command.main_class)?;
    writeln!(
        file,
        "jvm_arguments: {}",
        redact_jvm_arguments(&command.jvm_arguments).join(" ")
    )?;
    writeln!(
        file,
        "game_arguments: {}",
        redact_arguments(&command.game_arguments).join(" ")
    )?;
    writeln!(
        file,
        "env_keys: {}",
        command
            .env
            .keys()
            .map(String::as_str)
            .collect::<Vec<&str>>()
            .join(",")
    )?;
    writeln!(file, "--- process output ---")?;
    file.flush().context("failed to flush launch log header")
}

fn append_footer(log_path: &Path, status_text: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .append(true)
        .open(log_path)
        .with_context(|| format!("failed to open launch log: {}", log_path.display()))?;
    writeln!(file, "--- process exited: {status_text} ---")?;
    file.flush().context("failed to flush launch log footer")
}

fn redact_jvm_arguments(arguments: &[String]) -> Vec<String> {
    arguments
        .iter()
        .map(|arg| {
            let lower = arg.to_ascii_lowercase();
            for marker in SECRET_JVM_SUBSTRINGS {
                if let Some(pos) = lower.find(marker) {
                    let prefix_end = pos + marker.len();
                    return format!("{}{REDACTED}", &arg[..prefix_end]);
                }
            }
            arg.clone()
        })
        .collect()
}

fn redact_arguments(arguments: &[String]) -> Vec<String> {
    let mut redacted = Vec::with_capacity(arguments.len());
    let mut hide_next = false;
    for argument in arguments {
        if hide_next {
            redacted.push(REDACTED.to_owned());
            hide_next = false;
            continue;
        }
        if let Some((flag, _)) = argument.split_once('=')
            && SECRET_ARGUMENTS.contains(&flag)
        {
            redacted.push(format!("{flag}={REDACTED}"));
            continue;
        }
        redacted.push(argument.clone());
        hide_next = SECRET_ARGUMENTS.contains(&argument.as_str());
    }
    redacted
}
