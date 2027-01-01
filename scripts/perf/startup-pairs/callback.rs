use std::cell::Cell;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::PathBuf;
use super::Startup;

thread_local! {
    // All window creation runs on the GPUI thread. Never restart on reopen.
    static WINDOWS: Cell<u8> = const { Cell::new(0) };
}

struct Destination {
    path: PathBuf,
    ticket: u64,
}

impl Destination {
    fn parse(path: PathBuf, value: &str) -> Option<Self> {
        if !path.is_absolute() || value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self { path, ticket: value.parse().ok()? })
    }

    fn configured() -> Option<Self> {
        #[cfg(test)]
        if let Some(settings) = mounted::settings() {
            return settings;
        }
        Self::parse(
            std::env::var_os("OPENSTORM_STARTUP_RECORD")?.into(),
            &std::env::var("OPENSTORM_STARTUP_TICKET").ok()?,
        )
    }

    fn publish(self, offsets: [u64; 8]) -> io::Result<()> {
        let [zero, a, b, c, d, e, f, g] = offsets;
        let line = format!("[1,{},{},{zero},{a},{b},{c},{d},{e},{f},{g}]\n",
                           self.ticket, std::process::id());
        let mut part = self.path.as_os_str().to_owned();
        part.push(".part");
        let mut file = File::create_new(&part)?;
        file.write_all(line.as_bytes())?;
        file.flush()?;
        drop(file);
        fs::hard_link(&part, self.path)?;
        fs::remove_file(part)
    }
}

fn now() -> Instant {
    #[cfg(test)]
    if let Some(at) = mounted::tick() {
        return at;
    }
    Instant::now()
}

pub(super) struct Probe {
    target: Destination,
    timeline: Timeline,
}

impl Probe {
    pub(super) fn register(startup: &Startup) -> Option<Self> {
        if !matches!(startup, Startup::Ordinary) {
            return None;
        }
        let target = Destination::configured()?;
        WINDOWS.set(WINDOWS.get().saturating_add(1));
        if WINDOWS.get() != 1 {
            return None;
        }
        Some(Self { target, timeline: Timeline::new(now()) })
    }

    pub(super) fn first(&mut self) {
        self.timeline.mark(Point::FirstEntry, now());
    }

    pub(super) fn frame(&mut self, json: &str) {
        self.timeline.emit(Point::FrameBefore, Point::FrameAfter, now, || super::try_emit(json));
    }

    pub(super) fn nested(&mut self) {
        self.timeline.mark(Point::Nested, now());
    }

    pub(super) fn second(&mut self) {
        self.timeline.mark(Point::SecondEntry, now());
    }

    pub(super) fn announce(&mut self, json: &str) {
        self.timeline.emit(Point::AnnouncementBefore, Point::AnnouncementAfter, now,
                           || super::try_emit(json));
    }

    pub(super) fn finish(self, cx: &gpui_kit::App) {
        // A competing startup could have supplied either stdout line.
        if WINDOWS.get() != 1 {
            return;
        }
        if let Some(offsets) = self.timeline.complete() {
            cx.background_executor().spawn(async move {
                // Publication failure leaves the driver's required record absent.
                let _ = self.target.publish(offsets);
            }).detach();
        }
    }
}
