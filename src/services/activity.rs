use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use crate::app::lock_mutex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ActivityConflict {
    Launching,
    Installing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ActivityKind {
    Launch,
    Install,
}

/// RWLock-style activity tracker per instance:
/// - Multiple concurrent launches share a reference count (`launching`).
/// - Install / repair / rename / duplicate / remove acquire an exclusive lock (`installing`).
#[derive(Clone, Default)]
pub(super) struct InstanceActivity {
    launching: Arc<Mutex<HashMap<String, usize>>>,
    installing: Arc<Mutex<HashSet<String>>>,
}

pub(crate) struct InstanceLease {
    activity: InstanceActivity,
    instance_name: String,
    kind: ActivityKind,
}

impl InstanceActivity {
    pub(super) fn try_acquire_launch(
        &self,
        instance_name: &str,
    ) -> Result<InstanceLease, ActivityConflict> {
        let mut launching = lock_mutex(&self.launching);
        let installing = lock_mutex(&self.installing);
        if installing.contains(instance_name) {
            return Err(ActivityConflict::Installing);
        }
        *launching.entry(instance_name.to_owned()).or_insert(0) += 1;
        Ok(InstanceLease {
            activity: self.clone(),
            instance_name: instance_name.to_owned(),
            kind: ActivityKind::Launch,
        })
    }

    pub(super) fn try_acquire_install(
        &self,
        instance_name: &str,
    ) -> Result<InstanceLease, ActivityConflict> {
        let launching = lock_mutex(&self.launching);
        let mut installing = lock_mutex(&self.installing);
        if launching.get(instance_name).copied().unwrap_or(0) > 0 {
            return Err(ActivityConflict::Launching);
        }
        if installing.contains(instance_name) {
            return Err(ActivityConflict::Installing);
        }
        installing.insert(instance_name.to_owned());
        Ok(InstanceLease {
            activity: self.clone(),
            instance_name: instance_name.to_owned(),
            kind: ActivityKind::Install,
        })
    }

    pub(super) fn running_count(&self, instance_name: &str) -> usize {
        lock_mutex(&self.launching)
            .get(instance_name)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn is_launching(&self, instance_name: &str) -> bool {
        self.running_count(instance_name) > 0
    }

    pub(super) fn is_installing(&self, instance_name: &str) -> bool {
        lock_mutex(&self.installing).contains(instance_name)
    }

    pub(super) fn has_launching(&self) -> bool {
        !lock_mutex(&self.launching).is_empty()
    }

    pub(super) fn has_installing(&self) -> bool {
        !lock_mutex(&self.installing).is_empty()
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        match self.kind {
            ActivityKind::Launch => {
                let mut launching = lock_mutex(&self.activity.launching);
                if let Some(count) = launching.get_mut(&self.instance_name) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        launching.remove(&self.instance_name);
                    }
                }
            }
            ActivityKind::Install => {
                lock_mutex(&self.activity.installing).remove(&self.instance_name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rwlock_allows_concurrent_launches_and_blocks_exclusive_install() {
        let activity = InstanceActivity::default();

        let lease1 = activity.try_acquire_launch("demo").unwrap();
        let lease2 = activity.try_acquire_launch("demo").unwrap();
        assert_eq!(activity.running_count("demo"), 2);
        assert!(activity.is_launching("demo"));

        // Exclusive install is rejected while any launch lease is active.
        assert_eq!(
            activity.try_acquire_install("demo").err(),
            Some(ActivityConflict::Launching)
        );
        // Independent instance is unaffected.
        let other_install = activity.try_acquire_install("other").unwrap();
        assert_eq!(
            activity.try_acquire_launch("other").err(),
            Some(ActivityConflict::Installing)
        );
        drop(other_install);

        drop(lease1);
        assert_eq!(activity.running_count("demo"), 1);
        assert_eq!(
            activity.try_acquire_install("demo").err(),
            Some(ActivityConflict::Launching)
        );

        drop(lease2);
        assert_eq!(activity.running_count("demo"), 0);
        assert!(!activity.is_launching("demo"));

        let install = activity.try_acquire_install("demo").unwrap();
        assert!(activity.is_installing("demo"));
        assert_eq!(
            activity.try_acquire_launch("demo").err(),
            Some(ActivityConflict::Installing)
        );
        drop(install);
        assert!(!activity.is_installing("demo"));
    }
}
