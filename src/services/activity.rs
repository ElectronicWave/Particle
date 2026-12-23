use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};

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

#[derive(Clone, Default)]
pub(super) struct InstanceActivity {
    launching: Arc<Mutex<HashSet<String>>>,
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
        self.try_acquire(instance_name, ActivityKind::Launch)
    }

    pub(super) fn try_acquire_install(
        &self,
        instance_name: &str,
    ) -> Result<InstanceLease, ActivityConflict> {
        self.try_acquire(instance_name, ActivityKind::Install)
    }

    pub(super) fn is_launching(&self, instance_name: &str) -> bool {
        self.launching
            .lock()
            .expect("instance launch activity lock poisoned")
            .contains(instance_name)
    }

    pub(super) fn is_installing(&self, instance_name: &str) -> bool {
        self.installing
            .lock()
            .expect("instance install activity lock poisoned")
            .contains(instance_name)
    }

    pub(super) fn has_launching(&self) -> bool {
        !self
            .launching
            .lock()
            .expect("instance launch activity lock poisoned")
            .is_empty()
    }

    pub(super) fn has_installing(&self) -> bool {
        !self
            .installing
            .lock()
            .expect("instance install activity lock poisoned")
            .is_empty()
    }

    fn try_acquire(
        &self,
        instance_name: &str,
        kind: ActivityKind,
    ) -> Result<InstanceLease, ActivityConflict> {
        let mut launching = self
            .launching
            .lock()
            .expect("instance launch activity lock poisoned");
        let mut installing = self
            .installing
            .lock()
            .expect("instance install activity lock poisoned");
        if launching.contains(instance_name) {
            return Err(ActivityConflict::Launching);
        }
        if installing.contains(instance_name) {
            return Err(ActivityConflict::Installing);
        }
        match kind {
            ActivityKind::Launch => {
                launching.insert(instance_name.to_owned());
            }
            ActivityKind::Install => {
                installing.insert(instance_name.to_owned());
            }
        }
        Ok(InstanceLease {
            activity: self.clone(),
            instance_name: instance_name.to_owned(),
            kind,
        })
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        let set = match self.kind {
            ActivityKind::Launch => &self.activity.launching,
            ActivityKind::Install => &self.activity.installing,
        };
        set.lock()
            .expect("instance activity lock poisoned")
            .remove(&self.instance_name);
    }
}
