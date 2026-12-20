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

pub(super) fn ready(project: Option<u64>, expired: bool) -> std::io::Result<bool> {
    JOBS.lock().unwrap().ready(project, expired)
}

pub(super) fn returned(project: Option<u64>) -> std::io::Result<()> {
    let line = JOBS.lock().unwrap().returned(project)?;
    eprintln!("{line}");
    Ok(())
}
