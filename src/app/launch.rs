use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use elemental::launcher::{LaunchCommand, offline_server::RunningOfflineServer};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use ratail::Redraw;
use serde::{Deserialize, Serialize};

use crate::app::{config::simplified_path, logs};
use crate::services::InstanceLease;

#[cfg(windows)]
use process_wrap::tokio::CreationFlags;
#[cfg(unix)]
use process_wrap::tokio::ProcessSession;
#[cfg(windows)]
use windows::Win32::System::Threading::DETACHED_PROCESS;

const LAUNCH_HISTORY_FILE: &str = "particle-launch-history.toml";
const REDACTED: &str = "***";
const SECRET_ARGUMENTS: &[&str] = &["--accessToken", "--clientId", "--xuid", "--uuid"];

pub struct LaunchSession {
    pub log_path: PathBuf,
    pub started_at: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessCompletion {
    pub log_path: PathBuf,
    pub status: String,
    pub duration_millis: u128,
}

pub struct LaunchTracker {
    pub state: Mutex<LaunchState>,
}

pub struct LaunchState {
    pub completion: Option<ProcessCompletion>,
    pub history_error: Option<String>,
    pub history: Vec<LaunchHistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchHistoryEntry {
    pub instance_name: String,
    pub started_at_millis: u128,
    pub finished_at_millis: Option<u128>,
    pub status: String,
    pub duration_millis: Option<u128>,
    pub log_path: PathBuf,
}

impl Default for LaunchHistoryEntry {
    fn default() -> Self {
        Self {
            instance_name: String::new(),
            started_at_millis: 0,
            finished_at_millis: None,
            status: "unknown".to_owned(),
            duration_millis: None,
            log_path: PathBuf::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct LaunchHistory {
    entries: Vec<LaunchHistoryEntry>,
}

pub fn load_history(storage_root: &Path) -> Result<Vec<LaunchHistoryEntry>> {
    let path = history_path(storage_root);
    if !path.exists() {
        let backup = backup_history_path(storage_root);
        if backup.exists() {
            return read_history_file(&backup);
        }
        return Ok(Vec::new());
    }
    match read_history_file(&path) {
        Ok(entries) => Ok(entries),
        Err(primary_error) => {
            let backup = backup_history_path(storage_root);
            read_history_file(&backup).map_err(|backup_error| {
                primary_error.context(format!(
                    "failed to load launch history backup {}: {backup_error:#}",
                    backup.display()
                ))
            })
        }
    }
}

fn read_history_file(path: &Path) -> Result<Vec<LaunchHistoryEntry>> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("failed to read launch history: {}", path.display()))?;
    let history = toml::from_str::<LaunchHistory>(&content)
        .with_context(|| format!("failed to parse launch history: {}", path.display()))?;
    Ok(history.entries)
}

fn save_history(storage_root: &Path, entries: &[LaunchHistoryEntry]) -> Result<()> {
    let path = history_path(storage_root);
    let backup = backup_history_path(storage_root);
    let temporary = path.with_extension("toml.tmp");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create launch history directory: {}",
                parent.display()
            )
        })?;
    }
    let content = toml::to_string_pretty(&LaunchHistory {
        entries: entries.to_vec(),
    })
    .context("failed to serialize launch history")?;
    let mut file = File::create(&temporary).with_context(|| {
        format!(
            "failed to create launch history temp file: {}",
            temporary.display()
        )
    })?;
    file.write_all(content.as_bytes()).with_context(|| {
        format!(
            "failed to write launch history temp file: {}",
            temporary.display()
        )
    })?;
    file.sync_all().with_context(|| {
        format!(
            "failed to sync launch history temp file: {}",
            temporary.display()
        )
    })?;

    if backup.exists() {
        fs::remove_file(&backup).with_context(|| {
            format!(
                "failed to remove previous launch history backup: {}",
                backup.display()
            )
        })?;
    }
    let had_primary = path.exists();
    if had_primary {
        fs::rename(&path, &backup).with_context(|| {
            format!(
                "failed to move launch history to backup: {}",
                path.display()
            )
        })?;
    }
    if let Err(error) = fs::rename(&temporary, &path) {
        if had_primary {
            let _ = fs::rename(&backup, &path);
        }
        return Err(error)
            .with_context(|| format!("failed to replace launch history: {}", path.display()));
    }
    if had_primary {
        let _ = fs::remove_file(backup);
    }
    Ok(())
}

fn history_path(storage_root: &Path) -> PathBuf {
    storage_root.join(".elemental").join(LAUNCH_HISTORY_FILE)
}

fn backup_history_path(storage_root: &Path) -> PathBuf {
    history_path(storage_root).with_extension("toml.bak")
}

fn epoch_millis(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[allow(clippy::ptr_arg)]
pub fn record_started(
    storage_root: &Path,
    entries: &mut Vec<LaunchHistoryEntry>,
    instance_name: &str,
    log_path: &Path,
    started_at: SystemTime,
) -> Result<()> {
    entries.push(LaunchHistoryEntry {
        instance_name: instance_name.to_owned(),
        started_at_millis: epoch_millis(started_at),
        finished_at_millis: None,
        status: "running".to_owned(),
        duration_millis: None,
        log_path: log_path.to_path_buf(),
    });
    if entries.len() > 50 {
        let remove_count = entries.len() - 50;
        entries.drain(..remove_count);
    }
    save_history(storage_root, entries)
}

pub fn record_finished(
    storage_root: &Path,
    entries: &mut [LaunchHistoryEntry],
    log_path: &Path,
    status: String,
    duration_millis: u128,
) -> Result<()> {
    if let Some(entry) = entries
        .iter_mut()
        .rev()
        .find(|entry| entry.log_path == log_path)
    {
        entry.finished_at_millis = Some(epoch_millis(SystemTime::now()));
        entry.status = status;
        entry.duration_millis = Some(duration_millis);
    }
    save_history(storage_root, entries)
}

pub fn rename_instance_history(
    storage_root: &Path,
    entries: &mut [LaunchHistoryEntry],
    current_name: &str,
    next_name: &str,
    current_log_dir: &Path,
    next_log_dir: &Path,
) -> Result<()> {
    let mut changed = false;
    for entry in entries
        .iter_mut()
        .filter(|entry| entry.instance_name == current_name)
    {
        entry.instance_name = next_name.to_owned();
        if current_log_dir != next_log_dir
            && let Ok(relative) = entry.log_path.strip_prefix(current_log_dir)
        {
            entry.log_path = next_log_dir.join(relative);
        }
        changed = true;
    }
    if changed {
        save_history(storage_root, entries)?;
    }
    Ok(())
}

impl LaunchSession {
    pub fn create(
        storage_root: &Path,
        instance_name: &str,
        command: &LaunchCommand,
    ) -> Result<Self> {
        let started_at = SystemTime::now();
        let (log_path, mut file) = logs::create_log_file(storage_root, instance_name, started_at)?;
        write_header(&mut file, instance_name, started_at, command)?;

        Ok(Self {
            log_path,
            started_at,
        })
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

pub fn supervise(
    mut child: Box<dyn ChildWrapper>,
    session: LaunchSession,
    redraw: Redraw,
    offline_server: Option<RunningOfflineServer>,
    tracker: Arc<LaunchTracker>,
    storage_root: PathBuf,
    lease: InstanceLease,
) {
    tokio::spawn(async move {
        let status = child.wait().await;
        drop(offline_server);
        if let Err(error) = append_footer(&session.log_path, &status) {
            eprintln!("warning: failed to append launch log footer: {error:#}");
        }
        let duration_millis = SystemTime::now()
            .duration_since(session.started_at)
            .unwrap_or_default()
            .as_millis();
        let status_text = match &status {
            Ok(status) => status.to_string(),
            Err(error) => format!("wait failed: {error}"),
        };
        {
            let mut state = tracker.state.lock().expect("launch state lock poisoned");
            let record_error = record_finished(
                &storage_root,
                &mut state.history,
                &session.log_path,
                status_text.clone(),
                duration_millis,
            )
            .err()
            .map(|error| format!("{error:#}"));
            state.history_error = record_error;
            state.completion = Some(ProcessCompletion {
                log_path: session.log_path.clone(),
                status: status_text,
                duration_millis,
            });
        }
        drop(lease);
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
    writeln!(file, "jvm_arguments: {}", command.jvm_arguments.join(" "))?;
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

fn append_footer(
    log_path: &Path,
    status: &std::io::Result<std::process::ExitStatus>,
) -> Result<()> {
    let mut file = OpenOptions::new()
        .append(true)
        .open(log_path)
        .with_context(|| format!("failed to open launch log: {}", log_path.display()))?;
    match status {
        Ok(status) => writeln!(file, "--- process exited: {status} ---")?,
        Err(error) => writeln!(file, "--- process wait failed: {error} ---")?,
    }
    file.flush().context("failed to flush launch log footer")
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
        redacted.push(argument.clone());
        hide_next = SECRET_ARGUMENTS.contains(&argument.as_str());
    }
    redacted
}
