use super::{Run, editor_logs};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

const TRACE: &str = "OPENSTORM_TYPE_TRACE";
const LIMIT: usize = 1 << 20;

fn check(ok: bool) -> io::Result<()> {
    ok.then_some(()).ok_or_else(|| io::Error::other("invalid typing pair evidence"))
}

pub fn private_work(work: &Path) -> io::Result<()> {
    check(work.is_absolute() && work.to_str().is_some()
        && [TRACE, "OPENSTORM_PERF_DELAY_US", "OPENSTORM_PERF_IDLE_FOCUS",
            "OPENSTORM_PERF_SEARCH_DELAY_US", "OPENSTORM_PERF_ANALYSIS_DELAY_US"]
            .iter().all(|key| std::env::var_os(key).is_none()))?;
    fs::DirBuilder::new().mode(0o700).create(work)?;
    check(work.canonicalize()? == work)
}

pub fn write_report(work: &Path, path: &Path, json: &str) -> io::Result<()> {
    // Even an unused name in traces would invalidate the verified file set.
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let dir = parent.metadata()?;
    let traces = work.join("traces").metadata()?;
    check((dir.dev(), dir.ino()) != (traces.dev(), traces.ino()))?;
    writeln!(File::create_new(path)?, "{json}")
}

// Keep a bounded independent copy so a dropped, replaced or truncated line
// cannot produce a successful invocation, including during the later probes.
struct Log {
    path: PathBuf,
    file: File,
    saved: Vec<u8>,
}

impl Log {
    fn new(path: PathBuf) -> io::Result<Self> {
        Ok(Self { file: File::create_new(&path)?, path, saved: Vec::new() })
    }

    fn append(&mut self, value: &Value) -> io::Result<()> {
        let start = self.saved.len();
        check(self.file.metadata()?.len() == start as u64)?;
        serde_json::to_writer(&mut self.saved, value).map_err(io::Error::other)?;
        self.saved.push(b'\n');
        check(self.saved.len() <= LIMIT && self.saved.len() - start <= 65536)?;
        self.file.write_all(&self.saved[start..])
    }

    fn verify(&self) -> io::Result<()> {
        let meta = self.path.symlink_metadata()?;
        check(meta.is_file() && meta.nlink() == 1 && meta.ino() == self.file.metadata()?.ino())?;
        let mut bytes = vec![];
        File::open(&self.path)?.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        check(bytes == self.saved)
    }
}

struct Journal {
    work: PathBuf,
    fixture: PathBuf,
    mode: String,
    invocation: u64,
    events: Log,
    typing: Log,
    pending: Option<(Value, PathBuf)>,
    pids: Vec<u32>,
    traces: Vec<PathBuf>,
}

thread_local! {
    static JOURNAL: RefCell<Option<Journal>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Journal) -> io::Result<T>) -> io::Result<T> {
    JOURNAL.with_borrow_mut(|j| f(j.as_mut().ok_or_else(|| io::Error::other("not prepared"))?))
}

pub fn prepare(work: &Path, fixture: &Path, invocation: u64, mode: &str) -> io::Result<()> {
    check((1..=8).contains(&invocation) && mode == if invocation <= 4 { "off" } else { "on" }
        && fixture.is_absolute() && fixture.canonicalize()? == fixture
        && JOURNAL.with_borrow(Option::is_none))?;
    fs::DirBuilder::new().mode(0o700).create(work.join("traces"))?;
    let mut events = Log::new(work.join("events.jsonl"))?;
    events.append(&json!({"event":"prepared", "condition":"E", "mode":mode,
                         "invocation":invocation, "input":fixture}))?;
    JOURNAL.set(Some(Journal {
        work: work.into(), fixture: fixture.into(), mode: mode.into(), invocation, events,
        typing: Log::new(work.join("typing.jsonl"))?, pending: None, pids: vec![], traces: vec![],
    }));
    Ok(())
}

// Independently check the observed session and target, including pair parity
// across rounds. For the first picker only the launch belongs to T165.
fn slot(n: usize) -> (&'static str, usize, usize, &'static str) {
    let (kind, round, position, baseline) = if n == 74 {
        ("search", 1, 1, false)
    } else if n < 2 {
        ("warmup", 0, n + 1, n == 1)
    } else {
        let (r, i) = ((n-2) / 24, (n-2) % 24);
        if i < 20 {
            let open = i >= 10;
            (if open { "open" } else { "startup" }, r+1, i%2+1,
                ((r*5 + i%10/2) % 2 == 1) ^ open ^ (i%2 == 1))
        } else {
            (if i%2 == 0 { "type" } else { "scroll" }, r+1, (i-20)/2+1,
                (r == 1) ^ (i >= 22))
        }
    };
    (kind, round, position, if baseline { "main" } else { "pr" })
}

pub fn child<T>(
    name: &str, app: &Path, env: &[(String, String)], session: &str,
    input: Option<&Path>, place: Option<(usize, usize)>, log: &Path,
    measure: impl FnOnce(&mut Run) -> io::Result<T>,
) -> io::Result<T> {
    with(|j| {
        let n = j.pids.len();
        check(env.is_empty() && j.pending.is_none() && app.to_str().is_some())?;
        let (kind, round, position, target) = slot(n);
        if n < 75 {
            let expected = match kind {
                "open" | "type" => Some(j.work.join("5000.ts")),
                "scroll" => Some(j.work.join("10000.ts")),
                "search" => Some(j.fixture.clone()),
                _ => None,
            };
            check(name == target && kind == session && input == expected.as_deref()
                && place.is_none_or(|p| p == (round, position)))?;
        } else {
            check(matches!(session, "search" | "find_in_files" | "analysis"))?;
        }
        let sequence = n + 1;
        let dest = j.work.join(format!("traces/{sequence}.json"));
        let mut settings = vec![];
        if session == "type" {
            check(dest.parent().unwrap().canonicalize()? == dest.parent().unwrap()
                && matches!(dest.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound))?;
            if j.mode == "on" {
                settings.push((TRACE.to_owned(), dest.display().to_string()));
            }
        }
        // No journal work between spawn and measurement. Run owns reaping.
        let actual = if session == "warmup" { "startup" } else { session };
        let mut pid = None;
        let result = editor_logs::capture(log, |stderr| {
            let mut run = Run::start_with_stderr(app, &settings, actual, input, stderr)?;
            let result = measure(&mut run);
            pid = Some(run.pid());
            result
        });
        if n >= 75 { return result; }
        let Some(pid) = pid else { return Err(result.err().unwrap_or_else(|| io::Error::other("lost child"))); };
        let role = if name == "pr" { "candidate" } else { "baseline" };
        let identity = json!({"invocation":j.invocation, "sequence":sequence, "role":role,
            "executable":app, "pid":pid, "round":round, "position":position});
        let mut launch = identity.clone();
        launch["event"] = json!("launch");
        launch["session"] = json!(session);
        launch["input"] = json!(input);
        j.events.append(&launch)?;
        check(pid > 0 && !j.pids.contains(&pid))?;
        j.pids.push(pid);
        if session != "search" {
            j.pending = Some((launch, dest));
        }
        result
    })
}

pub fn complete(samples: &[f64], missed: Option<u64>, raw: Option<Value>) -> io::Result<()> {
    with(|j| {
        let (mut event, dest) = j.pending.take().ok_or_else(|| io::Error::other("lost launch"))?;
        let (kind, _, _, _) = slot(j.pids.len()-1);
        match (kind, samples, missed) {
            ("warmup", [], None) => {}
            ("startup" | "open", [v], None) => event["value_ms"] = json!(v),
            ("type" | "scroll", values, Some(m)) if !values.is_empty()
                && m.checked_add(values.len() as u64) == Some(1000) => {
                event["samples_ms"] = json!(values);
                event["missed"] = json!(m);
                if kind == "type" {
                    let mut row = json!({"path":dest, "frames":raw.ok_or_else(|| io::Error::other("lost frames"))?});
                    for key in ["invocation", "sequence", "role", "executable", "pid", "round", "position"] {
                        row[key] = event[key].clone();
                    }
                    j.typing.append(&row)?;
                    if j.mode == "on" {
                        let meta = dest.symlink_metadata()?;
                        check(meta.is_file() && meta.nlink() == 1 && (1..=LIMIT as u64).contains(&meta.len()))?;
                        j.traces.push(dest);
                    }
                }
            }
            _ => return Err(io::Error::other("invalid completion")),
        }
        if matches!(kind, "open" | "type" | "scroll") {
            event["milestone"] = json!("first_highlight");
        }
        event["event"] = json!("complete");
        event["success"] = json!(true);
        j.events.append(&event)
    })
}

pub fn finish() -> io::Result<()> {
    with(|j| {
        check(j.pids.len() == 75 && j.pending.is_none()
            && j.traces.len() == if j.mode == "on" { 6 } else { 0 })?;
        let dir = j.work.join("traces");
        check(dir.canonicalize()? == dir)?;
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            check(j.traces.contains(&path) && path.symlink_metadata()?.is_file())?;
            j.traces.retain(|p| p != &path);
        }
        check(j.traces.is_empty())?;
        j.events.verify()?;
        j.typing.verify()
    })?;
    JOURNAL.set(None);
    Ok(())
}
