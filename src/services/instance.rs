use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Error, bail};
use elemental::launcher::InspectReport;
use ratail::{Redraw, Snapshot, Task};

use crate::app::{
    config::{InstanceConfig, instance_root, save_instance_config},
    launch::LaunchTracker,
    lock_mutex, logs,
};

use super::{
    activity::InstanceActivity, config::ConfigService, launcher::LauncherHandle, ui::Notifier,
};

static COPY_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct InstanceService {
    launcher: LauncherHandle,
    config: ConfigService,
    instances: Task<InspectReport, Error>,
    activity: InstanceActivity,
    tracker: Arc<LaunchTracker>,
    mutation_error: Arc<Mutex<Option<String>>>,
    redraw: Redraw,
    notifier: Notifier,
}

impl InstanceService {
    pub(super) fn new(
        launcher: LauncherHandle,
        config: ConfigService,
        redraw: Redraw,
        notifier: Notifier,
        activity: InstanceActivity,
        tracker: Arc<LaunchTracker>,
    ) -> Self {
        Self {
            launcher,
            config,
            instances: Task::with_redraw(&redraw),
            activity,
            tracker,
            mutation_error: Arc::new(Mutex::new(None)),
            redraw,
            notifier,
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot<InspectReport, Error>> {
        self.instances.snapshot()
    }

    pub fn mutation_error(&self) -> Option<String> {
        lock_mutex(&self.mutation_error).clone()
    }

    pub fn clear_mutation_error(&self) {
        *lock_mutex(&self.mutation_error) = None;
    }

    pub fn load(&self) -> bool {
        let launcher = self.launcher.get();
        self.instances.spawn_once(move || async move {
            launcher.inspect_instances().await.map_err(Error::from)
        })
    }

    /// Re-inspects instances immediately, superseding any in-flight list scan while
    /// keeping existing instances visible.
    pub fn refresh(&self) {
        let launcher = self.launcher.get();
        self.instances.spawn_latest(move || async move {
            launcher.inspect_instances().await.map_err(Error::from)
        });
    }

    pub fn save_config(&self, instance_name: String, config: InstanceConfig) {
        let storage_root = self.config.snapshot().storage_root;
        let mutation_error = self.mutation_error.clone();
        let notifier = self.notifier.clone();
        let redraw = self.redraw.clone();
        tokio::spawn(async move {
            if let Err(error) = save_instance_config(&storage_root, &instance_name, &config).await {
                let message = format!("{error:#}");
                notifier.error(message.clone());
                *lock_mutex(&mutation_error) = Some(message);
            } else {
                *lock_mutex(&mutation_error) = None;
            }
            redraw.trigger();
        });
    }

    pub fn remove(&self, instance_name: String) -> bool {
        let Ok(lease) = self.activity.try_acquire_install(&instance_name) else {
            return false;
        };
        *lock_mutex(&self.mutation_error) = None;
        let this = self.clone();
        let launcher = self.launcher.get();
        let storage_root = self.config.snapshot().storage_root;
        let tracker = self.tracker.clone();
        let mutation_error = self.mutation_error.clone();
        let notifier = self.notifier.clone();
        let redraw = self.redraw.clone();
        tokio::spawn(async move {
            let _lease = lease;
            let tracker_name = instance_name.clone();
            if let Err(error) = launcher.remove_instance(instance_name.clone()).await {
                let message = format!("{error:#}");
                notifier.error(message.clone());
                *lock_mutex(&mutation_error) = Some(message);
            } else {
                let log_root = storage_root.clone();
                let log_name = instance_name.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    logs::remove_instance_logs(&log_root, &log_name)
                })
                .await;
                lock_mutex(&tracker.state)
                    .last_launches
                    .remove(&tracker_name);
            }
            this.refresh();
            redraw.trigger();
        });
        true
    }

    pub fn rename(&self, current_name: String, next_name: String) -> bool {
        let Ok(current_lease) = self.activity.try_acquire_install(&current_name) else {
            return false;
        };
        let next_lease = if next_name == current_name {
            None
        } else {
            let Ok(lease) = self.activity.try_acquire_install(&next_name) else {
                return false;
            };
            Some(lease)
        };
        *lock_mutex(&self.mutation_error) = None;
        let this = self.clone();
        let storage_root = self.config.snapshot().storage_root;
        let tracker = self.tracker.clone();
        let mutation_error = self.mutation_error.clone();
        let notifier = self.notifier.clone();
        let redraw = self.redraw.clone();
        tokio::spawn(async move {
            let _current_lease = current_lease;
            let _next_lease = next_lease;
            let worker_root = storage_root.clone();
            let worker_current = current_name.clone();
            let worker_next = next_name.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                rename_instance(&worker_root, &worker_current, &worker_next)
            })
            .await
            .context("instance rename worker failed")
            .and_then(|res| res);
            match outcome {
                Ok(()) => {
                    let mut state = lock_mutex(&tracker.state);
                    if let Some(started_at) = state.last_launches.remove(&current_name) {
                        state.last_launches.insert(next_name, started_at);
                    }
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    notifier.error(message.clone());
                    *lock_mutex(&mutation_error) = Some(message);
                }
            }
            this.refresh();
            redraw.trigger();
        });
        true
    }

    pub fn duplicate(&self, source_name: String, target_name: String) -> bool {
        let Ok(source_lease) = self.activity.try_acquire_install(&source_name) else {
            return false;
        };
        let target_lease = if target_name == source_name {
            None
        } else {
            let Ok(lease) = self.activity.try_acquire_install(&target_name) else {
                return false;
            };
            Some(lease)
        };
        *lock_mutex(&self.mutation_error) = None;
        let this = self.clone();
        let storage_root = self.config.snapshot().storage_root;
        let tracker = self.tracker.clone();
        let mutation_error = self.mutation_error.clone();
        let notifier = self.notifier.clone();
        let redraw = self.redraw.clone();
        tokio::spawn(async move {
            let _source_lease = source_lease;
            let _target_lease = target_lease;
            let worker_target = target_name.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                duplicate_instance(&storage_root, &source_name, &worker_target)
            })
            .await
            .context("instance duplicate worker failed")
            .and_then(|res| res);
            match outcome {
                Ok(()) => {
                    lock_mutex(&tracker.state)
                        .last_launches
                        .remove(&target_name);
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    notifier.error(message.clone());
                    *lock_mutex(&mutation_error) = Some(message);
                }
            }
            this.refresh();
            redraw.trigger();
        });
        true
    }

    pub(super) fn reset_and_load(&self) {
        *lock_mutex(&self.mutation_error) = None;
        self.instances.reset();
        self.refresh();
    }
}

fn rename_instance(storage_root: &Path, current_name: &str, next_name: &str) -> anyhow::Result<()> {
    if current_name == next_name {
        bail!("the new instance name is unchanged");
    }
    let source = instance_root(storage_root, current_name)?;
    let target = instance_root(storage_root, next_name)?;
    if !source.is_dir() {
        bail!("instance does not exist: {current_name}");
    }
    let case_only = current_name.eq_ignore_ascii_case(next_name);
    if !case_only && target.exists() {
        bail!("an instance named '{next_name}' already exists");
    }

    let layout_moves = rename_layout_entries(&source, current_name, next_name, case_only)?;
    let rename_dir_result = if case_only {
        let staging = staging_dir(storage_root, "rename");
        fs::rename(&source, &staging).and_then(|()| {
            if let Err(error) = fs::rename(&staging, &target) {
                let _ = fs::rename(&staging, &source);
                return Err(error);
            }
            Ok(())
        })
    } else {
        fs::rename(&source, &target)
    };
    if let Err(error) = rename_dir_result {
        revert_renames(&layout_moves);
        return Err(error).with_context(|| {
            format!(
                "failed to rename instance '{}' to '{}'",
                source.display(),
                target.display()
            )
        });
    }
    if let Err(error) = logs::rename_instance_logs(storage_root, current_name, next_name) {
        let _ = fs::rename(&target, &source);
        revert_renames(&layout_moves);
        return Err(error);
    }
    let _ = update_metadata_id(
        &target.join(format!("{next_name}.json")),
        current_name,
        next_name,
    );
    Ok(())
}

fn duplicate_instance(
    storage_root: &Path,
    source_name: &str,
    target_name: &str,
) -> anyhow::Result<()> {
    if source_name == target_name {
        bail!("the duplicate must have a different name");
    }
    let source = instance_root(storage_root, source_name)?;
    let target = instance_root(storage_root, target_name)?;
    if !source.is_dir() {
        bail!("instance does not exist: {source_name}");
    }
    if target.exists() {
        bail!("an instance named '{target_name}' already exists");
    }

    // Stage inside `versions/` so the final rename stays on the same filesystem/mount.
    let temporary = staging_dir(storage_root, "copy");
    if temporary.exists() {
        bail!(
            "temporary duplicate directory already exists: {}",
            temporary.display()
        );
    }
    let result = copy_tree(&source, &temporary).and_then(|()| {
        rename_layout_entries(&temporary, source_name, target_name, false)?;
        let _ = update_metadata_id(
            &temporary.join(format!("{target_name}.json")),
            source_name,
            target_name,
        );
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create instance directory: {}", parent.display())
            })?;
        }
        fs::rename(&temporary, &target).with_context(|| {
            format!(
                "failed to move duplicated instance into place: {}",
                target.display()
            )
        })
    });
    if result.is_err() && temporary.exists() {
        let _ = fs::remove_dir_all(&temporary);
    }
    result
}

fn staging_dir(storage_root: &Path, tag: &str) -> PathBuf {
    let seq = COPY_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    storage_root
        .join("versions")
        .join(format!(".particle-{tag}-{}-{seq}", std::process::id()))
}

fn rename_layout_entries(
    root: &Path,
    current_name: &str,
    next_name: &str,
    case_only: bool,
) -> anyhow::Result<Vec<(PathBuf, PathBuf)>> {
    let candidates = [
        (format!("{current_name}.json"), format!("{next_name}.json")),
        (format!("{current_name}.jar"), format!("{next_name}.jar")),
        (
            format!("{current_name}-natives"),
            format!("{next_name}-natives"),
        ),
    ];
    let mut moves = Vec::new();
    for (from, to) in candidates {
        let from_path = root.join(&from);
        let to_path = root.join(&to);
        if fs::symlink_metadata(&from_path).is_err() {
            continue;
        }
        if !case_only && fs::symlink_metadata(&to_path).is_ok() {
            bail!(
                "cannot rename instance layout entry '{}' because '{}' already exists",
                from,
                to
            );
        }
        moves.push((from_path, to_path));
    }
    let mut performed = Vec::new();
    for (from, to) in moves {
        let res = if case_only {
            let seq = COPY_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let temp = root.join(format!(".particle-entry-{}-{seq}", std::process::id()));
            fs::rename(&from, &temp).and_then(|()| {
                if let Err(error) = fs::rename(&temp, &to) {
                    let _ = fs::rename(&temp, &from);
                    return Err(error);
                }
                Ok(())
            })
        } else {
            fs::rename(&from, &to)
        };
        if let Err(error) = res {
            revert_renames(&performed);
            return Err(error).with_context(|| {
                format!(
                    "failed to rename instance file '{}' to '{}'",
                    from.display(),
                    to.display()
                )
            });
        }
        performed.push((from, to));
    }
    Ok(performed)
}

fn update_metadata_id(json_path: &Path, old_name: &str, new_name: &str) -> anyhow::Result<()> {
    let Ok(raw) = fs::read_to_string(json_path) else {
        return Ok(());
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(());
    };
    let Some(object) = value.as_object_mut() else {
        return Ok(());
    };
    if object.get("id").and_then(serde_json::Value::as_str) == Some(old_name) {
        object.insert(
            "id".to_owned(),
            serde_json::Value::String(new_name.to_owned()),
        );
        if let Ok(serialized) = serde_json::to_string_pretty(&value) {
            let _ = fs::write(json_path, serialized);
        }
    }
    Ok(())
}

fn revert_renames(renames: &[(PathBuf, PathBuf)]) {
    for (from, to) in renames.iter().rev() {
        let _ = fs::rename(to, from);
    }
}

fn copy_tree(source: &Path, target: &Path) -> anyhow::Result<()> {
    let metadata = fs::symlink_metadata(source)
        .with_context(|| format!("failed to inspect instance path: {}", source.display()))?;
    if metadata.file_type().is_symlink() {
        // Skip symlinks safely so symlinked mods/saves do not abort duplication or loop.
        return Ok(());
    }
    if metadata.is_file() {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory: {}", parent.display()))?;
        }
        fs::copy(source, target).with_context(|| {
            format!(
                "failed to copy instance file '{}' to '{}'",
                source.display(),
                target.display()
            )
        })?;
        return Ok(());
    }
    if !metadata.is_dir() {
        return Ok(());
    }

    fs::create_dir_all(target)
        .with_context(|| format!("failed to create directory: {}", target.display()))?;
    for entry in fs::read_dir(source)
        .with_context(|| format!("failed to list instance directory: {}", source.display()))?
    {
        let entry = entry.with_context(|| {
            format!(
                "failed to read instance directory entry: {}",
                source.display()
            )
        })?;
        copy_tree(&entry.path(), &target.join(entry.file_name()))?;
    }
    Ok(())
}
