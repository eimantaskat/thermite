use std::mem;

use super::{BackgroundTasks, State};

// a request or response carrying a list, counted so the last one dropped with the tasks not taken finishes it
pub(super) struct Carrier(BackgroundTasks);

impl Carrier {
    pub(super) fn new(tasks: BackgroundTasks) -> Self {
        tasks.shared().carriers += 1;
        Self(tasks)
    }

    pub(super) fn tasks(&self) -> &BackgroundTasks {
        &self.0
    }
}

// http's extensions are cloned with a request, and each clone carries the list too
impl Clone for Carrier {
    fn clone(&self) -> Self {
        Self::new(self.0.clone())
    }
}

impl Drop for Carrier {
    fn drop(&mut self) {
        let unrun = {
            let mut shared = self.0.shared();
            shared.carriers -= 1;
            let unclaimed = shared.carriers == 0 && matches!(shared.state, State::Collecting(_));
            unclaimed.then(|| mem::replace(&mut shared.state, State::Finished))
        };
        // dropped once the lock is released, as a task's own drop may add to the list
        drop(unrun);
    }
}
