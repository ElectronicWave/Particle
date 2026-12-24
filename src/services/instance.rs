use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Error, bail};
use elemental::launcher::InspectReport;
use ratail::{Redraw, Snapshot, Task};

use crate::app::{config::instance_root, launch::LaunchTracker, logs};

use super::{activity::InstanceActivity, config::ConfigService, launcher::LauncherHandle};

#[derive(Clone)]
pub struct InstanceService {
    launcher: LauncherHandle,
    config: ConfigService,
    instances: Task<InspectReport, Error>,
    activity: InstanceActivity,
    tracker: Arc<LaunchTracker>,
}

impl InstanceService {
    pub(super) fn new(
        launcher: LauncherHandle,
        config: ConfigService,
        redraw: Redraw,
        activity: InstanceActivity,
        tracker: Arc<LaunchTracker>,
    ) -> Self {
        Self {
            launcher,
            config,
            instances: Task::with_redraw(&redraw),
            activity,
            tracker,
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot<InspectReport, Error>> {
        self.instances.snapshot()
    }

    pub fn load(&self) -> bool {
        let launcher = self.launcher.get();
        self.instances.spawn_once(move || async move {
            launcher.inspect_instances().await.map_err(Error::from)
        })
    }

    pub fn remove(&self, instance_name: String) -> bool {
        let Ok(lease) = self.activity.try_acquire_install(&instance_name) else {
            return false;
        };
        let launcher = self.launcher.get();
        let tracker = self.tracker.clone();
        self.instances.spawn_once(move || async move {
            let _lease = lease;
            let tracker_name = instance_name.clone();
            launcher.remove_instance(instance_name).await?;
            tracker
                .state
                .lock()
                .expect("launch state lock poisoned")
                .last_launches
                .remove(&tracker_name);
            launcher.inspect_instances().await.map_err(Error::from)
        })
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
        let launcher = self.launcher.get();
        let storage_root = self.config.snapshot().storage_root;
        let tracker = self.tracker.clone();
        self.instances.spawn_once(move || async move {
            let _current_lease = current_lease;
            let _next_lease = next_lease;
            let worker_root = storage_root.clone();
            let worker_current = current_name.clone();
            let worker_next = next_name.clone();
            tokio::task::spawn_blocking(move || {
                rename_instance(&worker_root, &worker_current, &worker_next)
            })
            .await
            .context("instance rename worker failed")??;
            {
                let mut state = tracker.state.lock().expect("launch state lock poisoned");
                if let Some(started_at) = state.last_launches.remove(&current_name) {
                    state.last_launches.insert(next_name.clone(), started_at);
                }
            }
            launcher.inspect_instances().await.map_err(Error::from)
        })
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
        let launcher = self.launcher.get();
        let storage_root = self.config.snapshot().storage_root;
        let tracker = self.tracker.clone();
        self.instances.spawn_once(move || async move {
            let _source_lease = source_lease;
            let _target_lease = target_lease;
            let worker_target = target_name.clone();
            tokio::task::spawn_blocking(move || {
                duplicate_instance(&storage_root, &source_name, &worker_target)
            })
            .await
            .context("instance duplicate worker failed")??;
            tracker
                .state
                .lock()
                .expect("launch state lock poisoned")
                .last_launches
                .remove(&target_name);
            launcher.inspect_instances().await.map_err(Error::from)
        })
    }

    pub(super) fn reset_and_load(&self) -> bool {
        self.instances.reset();
        self.load()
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
    if target.exists() {
        bail!("an instance named '{next_name}' already exists");
    }
    let layout_moves = rename_layout_entries(&source, current_name, next_name)?;
    if let Err(error) = fs::rename(&source, &target) {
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
        if let Err(rollback_error) = fs::rename(&target, &source) {
            eprintln!(
                "warning: failed to restore instance directory '{}': {rollback_error}",
                source.display()
            );
        }
        revert_renames(&layout_moves);
        return Err(error);
    }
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

    let temporary = storage_root
        .join(".elemental")
        .join(format!("instance-copy-{}", unique_suffix()));
    if temporary.exists() {
        bail!(
            "temporary duplicate directory already exists: {}",
            temporary.display()
        );
    }
    let result = copy_tree(&source, &temporary).and_then(|()| {
        rename_layout_entries(&temporary, source_name, target_name)?;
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

fn rename_layout_entries(
    root: &Path,
    current_name: &str,
    next_name: &str,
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
        if fs::symlink_metadata(&to_path).is_ok() {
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
        if let Err(error) = fs::rename(&from, &to) {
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

fn revert_renames(renames: &[(PathBuf, PathBuf)]) {
    for (from, to) in renames.iter().rev() {
        if let Err(error) = fs::rename(to, from) {
            eprintln!(
                "warning: failed to restore instance file '{}': {error}",
                from.display()
            );
        }
    }
}

fn copy_tree(source: &Path, target: &Path) -> anyhow::Result<()> {
    let metadata = fs::symlink_metadata(source)
        .with_context(|| format!("failed to inspect instance path: {}", source.display()))?;
    if metadata.file_type().is_symlink() {
        bail!(
            "cannot duplicate instance containing a symbolic link: {}",
            source.display()
        );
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
        bail!("unsupported instance entry: {}", source.display());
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

fn unique_suffix() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
