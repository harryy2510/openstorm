// One reference stays with the foreground future and another with the scan
// closure. Cancelling either one cannot retire the other one's queued work.
pub(crate) struct Lease {
    observer: Observer,
    pub(crate) generation: u64,
}

impl Observer {
    pub(crate) fn scheduled(self) -> Option<std::sync::Arc<Lease>> {
        let generation = self.jobs()?.lock().unwrap().schedule();
        Some(std::sync::Arc::new(Lease { observer: self, generation }))
    }
}

impl Lease {
    pub(crate) fn delivered<T>(&self, result: &Result<T, storm_git::Error>) {
        let accepted = matches!(result, Ok(_) | Err(storm_git::Error::NotRepository));
        self.observer.jobs().unwrap().lock().unwrap().deliver(self.generation, accepted);
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.observer.jobs().unwrap().lock().unwrap().release();
    }
}

// Mount the real startup and watcher paths on the test timeline. Each
// background worker owns its observer before leaving the foreground.
#[cfg(test)]
thread_local! {
    static MOUNTED: std::cell::RefCell<Option<std::sync::Arc<tests::Timeline>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
impl Default for Observer {
    fn default() -> Self {
        Self { isolated: MOUNTED.with(|t| t.borrow().clone()) }
    }
}

pub(super) fn ready(project: Option<u64>, expired: bool) -> std::io::Result<bool> {
    let observer = Observer::default();
    let mut jobs = observer.jobs().unwrap().lock().unwrap();
    jobs.ready(project, expired)
}

pub(super) fn returned(project: Option<u64>) -> std::io::Result<()> {
    let observer = Observer::default();
    let line = observer.jobs().unwrap().lock().unwrap().returned(project)?;
    eprintln!("{line}");
    Ok(())
}
