use std::sync::{Arc, RwLock};

use elemental::launcher::Launcher;

use crate::app::{read_lock, write_lock};

#[derive(Clone)]
pub(super) struct LauncherHandle {
    inner: Arc<RwLock<Launcher>>,
}

impl LauncherHandle {
    pub(super) fn new(launcher: Launcher) -> Self {
        Self {
            inner: Arc::new(RwLock::new(launcher)),
        }
    }

    pub(super) fn get(&self) -> Launcher {
        read_lock(&self.inner).clone()
    }

    pub(super) fn replace(&self, launcher: Launcher) {
        *write_lock(&self.inner) = launcher;
    }
}
