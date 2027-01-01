// This module is also compiled by itself for the offline agent-scripts controls.
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

type Env = Vec<(String, String)>;
const KEYS: [&str; 3] = ["ISOLATED_TICKET", "ISOLATED_MODE", "ISOLATED_SIDECAR"];
const LIMIT: usize = 1 << 20;

fn check(ok: bool) -> io::Result<()> {
    ok.then_some(()).ok_or_else(|| io::Error::other("invalid paired driver evidence"))
}

// Keep the wire format usable by the standalone tests without a JSON dependency.
// Paths in this private tree are absolute, printable and need no JSON escapes.
fn path(p: &Path) -> io::Result<String> {
    let s = p.to_str().ok_or_else(|| io::Error::other("non-UTF8 input"))?;
    check(p.is_absolute() && s.len() <= 1024 &&
        s.bytes().all(|b| (32..127).contains(&b) && !matches!(b, b'"' | b'\\')))?;
    Ok(format!("\"{s}\""))
}

struct Journal {
    file: File,
    work: PathBuf,
    root: PathBuf,
    invocation: u64,
    tickets: Vec<String>,
    mode: String,
    editor: usize,
    done: usize,
    saved: Vec<u8>,
    pending: Option<String>,
    pids: Vec<u32>,
}

thread_local! {
    static JOURNAL: RefCell<Option<Journal>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Journal) -> io::Result<T>) -> io::Result<T> {
    JOURNAL.with_borrow_mut(|j| f(j.as_mut().ok_or_else(|| io::Error::other("not prepared"))?))
}

impl Journal {
    fn append(&mut self, line: String) -> io::Result<()> {
        check(line.len() < 65536 && self.saved.len() + line.len() + 1 <= LIMIT)?;
        // Detect removed or appended events, including the final truncated write.
        check(self.file.metadata()?.len() == self.saved.len() as u64)?;
        writeln!(self.file, "{line}")?;
        self.saved.extend_from_slice(line.as_bytes());
        self.saved.push(b'\n');
        Ok(())
    }

    // Validate the observed session and target against the next legal position.
    fn slot(&self) -> io::Result<(&'static str, usize, usize, &'static str)> {
        let n = self.done;
        check(n < self.editor + 12)?;
        let (kind, round, position, baseline) = if n >= self.editor {
            let i = (n - self.editor) / 2;
            (if n % 2 == 0 { "search" } else { "find_in_files" },
                i/2 + 1, i%2 + 1, matches!(i, 1 | 2 | 5))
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
        Ok((kind, round, position, if baseline { "main" } else { "pr" }))
    }
}

pub fn prepare(work: &Path, root: &Path, editor: bool, invocation: u64,
               mode: &str, tickets: &str) -> io::Result<()> {
    check((1..=32).contains(&invocation) && matches!(mode, "on" | "off"))?;
    path(work)?;
    let mut keys: Vec<String> = Vec::new();
    for ticket in tickets.split(',') {
        check(ticket.parse::<u64>().is_ok_and(|v| v > 0 && v.to_string() == ticket)
            && !keys.iter().any(|k| k == ticket) && keys.len() < 6)?;
        keys.push(ticket.to_string());
    }
    check(keys.len() == 6 && JOURNAL.with_borrow(Option::is_none))?;
    let condition = if editor { "E" } else { "S" };
    let mut j = Journal {
        file: File::create_new(work.join("children.jsonl"))?, work: work.into(), root: root.into(),
        invocation, tickets: keys, mode: mode.into(), editor: if editor { 74 } else { 0 },
        done: 0, saved: Vec::new(), pending: None, pids: Vec::new(),
    };
    j.append(format!(r#"{{"event":"prepared","invocation":{invocation},"condition":"{condition}","mode":"{mode}","input":{}}}"#, path(root)?))?;
    JOURNAL.set(Some(j));
    Ok(())
}

// The closure starts one child and returns its PID and its validated result.
// Do no journal work between spawn and measurement. Even a failed read leaves
// the launch in the journal and never supplies a successful completion.
pub fn observe<T>(name: &str, app: &Path, session: &str, input: Option<&Path>,
                  coordinates: Option<(usize, usize)>, env: &Env,
                  run: impl FnOnce(&Env) -> io::Result<(u32, io::Result<T>)>) -> io::Result<T> {
    with(|j| {
        let (kind, round, position, target) = j.slot()?;
        check(j.pending.is_none() && name == target && kind == session && env.is_empty()
            && KEYS.iter().all(|key| std::env::var_os(key).is_none()))?;
        let expected = match kind {
            "search" | "find_in_files" => Some(j.root.clone()),
            "type" | "open" => Some(j.work.join("5000.ts")),
            "scroll" => Some(j.work.join("10000.ts")),
            _ => None,
        };
        check(input == expected.as_deref() && coordinates.is_none_or(|p| p == (round, position)))?;
        let role = if name == "pr" { "candidate" } else { "baseline" };
        let input = input.map(path).transpose()?.unwrap_or_else(|| "null".into());
        let executable = path(app)?;
        let (sequence, invocation) = (j.done + 1, j.invocation);
        let mut settings = Vec::new();
        let mut extra = String::new();
        if kind == "find_in_files" {
            let i = (j.done - j.editor) / 2;
            let ticket = &j.tickets[i];
            let mode = &j.mode;
            let dest = j.work.join(format!("visits-{}.txt", i+1));
            check(matches!(dest.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound))?;
            extra = format!(r#","ticket":"{ticket}","mode":"{mode}","sidecar":{}"#, path(&dest)?);
            settings = KEYS.into_iter().map(String::from)
                .zip([ticket.clone(), mode.clone(), dest.display().to_string()]).collect();
        }
        let (pid, result) = run(&settings)?;
        let fields = format!(r#""invocation":{invocation},"sequence":{sequence},"role":"{role}","executable":{executable},"pid":{pid},"session":"{kind}","input":{input},"round":{round},"position":{position}{extra}"#);
        j.append(format!(r#"{{"event":"launch",{fields}}}"#))?;
        j.pending = Some(fields);
        check(pid > 0 && !j.pids.contains(&pid))?;
        j.pids.push(pid);
        result
    })
}

pub fn complete(samples: &[f64], missed: Option<u64>) -> io::Result<()> {
    with(|j| {
        let (kind, _, _, _) = j.slot()?;
        let fields = j.pending.as_ref().ok_or_else(|| io::Error::other("missing launch"))?;
        check(samples.iter().all(|x| x.is_finite() && *x >= 0.))?;
        let extra = match (kind, samples, missed) {
            ("warmup", [], None) => String::new(),
            ("startup", [v], None) => format!(r#","value_ms":{v:?}"#),
            ("open", [v], None) => format!(r#","value_ms":{v:?},"milestone":"first_highlight""#),
            ("type" | "scroll", values, Some(m)) if !values.is_empty()
                && m.checked_add(values.len() as u64) == Some(1000) =>
                format!(r#","milestone":"first_highlight","samples_ms":{values:?},"missed":{m}"#),
            ("search" | "find_in_files", values, None)
                if values.len() == if kind == "search" { 100 } else { 1 } =>
                format!(r#","samples_ms":{values:?}"#),
            _ => return Err(io::Error::other("invalid completion")),
        };
        j.append(format!(r#"{{"event":"complete",{fields},"success":true{extra}}}"#))?;
        j.pending = None;
        j.done += 1;
        Ok(())
    })
}

pub fn finish() -> io::Result<()> {
    with(|j| {
        check(j.done == j.editor + 12 && j.pending.is_none())?;
        let mut observed = Vec::new();
        File::open(j.work.join("children.jsonl"))?.take(LIMIT as u64 + 1)
            .read_to_end(&mut observed)?;
        check(observed == j.saved)
    })?;
    JOURNAL.set(None);
    Ok(())
}
