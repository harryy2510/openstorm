"""Mount T170 in a disposable tree. Only Scroll gets journal settings."""
from hashlib import sha1
from pathlib import Path
import secrets
import sys
import tempfile

HERE = Path(__file__).resolve().parent
TYPING = HERE.parent / "typing-pairs"
sys.path.insert(0, str(TYPING))
import driver
from git_ready import edit

PINS = {"driver.py": "e089a0e00ddb31cf240735324388c74180a18148",
        "driver.rs": "beb44a5ca50eeca7e6a6d51cf0ca2abb130e18e2",
        "preflight.rs": "daee43a9cd5e8fb304ad879e4382b29ed5971275"}


def reserve(parent):
    """Retain this invocation directory on failure. The harness creates work."""
    root = Path(tempfile.mkdtemp(dir=parent.resolve(), prefix="round-"))
    return root / "work", secrets.token_hex(16)


def mount(root):
    for name, pin in PINS.items():
        data = (TYPING / name).read_bytes()
        if sha1(f"blob {len(data)}\0".encode() + data).hexdigest() != pin:
            raise ValueError("changed T170 mount")
    driver.mount(root)
    src = Path(root).resolve() / "crates/storm-perf/src"
    main = (src / "main.rs").read_text()
    preflight = (TYPING / "preflight.rs").read_text()
    clock = preflight[preflight.index("    #[derive(Default)]"):preflight.index("    const CHILD")]
    main = edit(main, preflight, edit((HERE / "preflight.rs").read_text(), "// CLOCK", clock))
    main = edit(main, 'flag(args, "--mode").unwrap_or("")', 'flag(args, "--namespace").unwrap_or("")')
    main = edit(main, 'if analysis_only || search_only', '''if analysis_only || search_only
        || args.iter().any(|a| a == "--mode")
        || out.as_os_str() != work.join("pr.json").as_os_str()
        || base_out.as_os_str() != work.join("main.json").as_os_str()''')
    main = main.replace("invalid typing pair", "invalid scroll pair")
    main = edit(main, 'const TRACE: &str = "OPENSTORM_TYPE_TRACE";', '''
const TRACE: &str = "OPENSTORM_SCROLL_OUTPUT";
const TICKET: &str = "OPENSTORM_SCROLL_TICKET";
const JOURNAL_LIMIT: u64 = 128 << 20;
fn ticket(j: &Journal, sequence: usize) -> String {
    format!("{}-{}-{sequence}", j.namespace, j.invocation)
}''')
    main = edit(main, '&& [TRACE,', '''&& std::env::vars_os().all(|(k, _)| {
            let key = k.to_string_lossy();
            !key.starts_with("OPENSTORM_SCROLL") && !key.starts_with("OPENSTORM_TYPE_TRACE")
                && !key.starts_with("OPENSTORM_PERF") && !key.starts_with("ISOLATED_")
                && !matches!(&*key, "SYNTAX_SLOT" | "REUSE_PATH" | "REUSE_SLOT" | "REPLAY_FILE")
        })
        && [TRACE,''')
    main = edit(main, 'mode: String,', 'namespace: String,')
    main = edit(main, 'invocation: u64, mode: &str', 'invocation: u64, namespace: &str')
    main = edit(main, '(1..=8).contains(&invocation) && mode == if invocation <= 4 { "off" } else { "on" }',
                '''(1..=9).contains(&invocation) && namespace.len() == 32
        && namespace.bytes().all(|b| b.is_ascii_hexdigit())''')
    main = edit(main, '"mode":mode,', '"mode":"on",')
    main = edit(main, 'mode: mode.into(),', 'namespace: namespace.into(),')
    # T165 scans pr/ and main/ for warmup and indexed logs only.
    main = edit(main, 'let mut events = Log::new(work.join("events.jsonl"))?;', '''let measured = work.join("measured");
    fs::DirBuilder::new().mode(0o700).create(&measured)?;
    for role in ["pr", "main"] {
        fs::DirBuilder::new().mode(0o700).create(measured.join(role))?;
    }
    let mut events = Log::new(work.join("events.jsonl"))?;''')
    main = edit(main, 'let sequence = n + 1;', '''let sequence = n + 1;
        let measured_log;
        let log = if matches!(session, "startup" | "open") {
            let directory = j.work.join("measured").join(name);
            check(directory.canonicalize()? == directory)?;
            measured_log = directory.join(format!("{session}-{sequence}.log"));
            measured_log.as_path()
        } else {
            log
        };''')
    main = edit(main, 'if session == "type" {', 'if session == "scroll" {')
    main = edit(main, '''            if j.mode == "on" {
                settings.push((TRACE.to_owned(), dest.display().to_string()));
            }''', '''            settings.push((TRACE.to_owned(), dest.display().to_string()));
            settings.push((TICKET.to_owned(), ticket(j, sequence)));''')
    main = edit(main, 'if kind == "type" {', 'if kind == "scroll" {')
    main = edit(main, '''let mut row = json!({"path":dest, "frames":raw.ok_or_else(|| io::Error::other("lost frames"))?});''',
                '''let mut row = raw.ok_or_else(|| io::Error::other("lost frames"))?;
                    row["path"] = json!(dest);
                    row["ticket"] = json!(ticket(j, j.pids.len()));
                    row["bytes"] = json!(dest.symlink_metadata()?.len());''')
    main = edit(main, '(1..=LIMIT as u64)', '(1..=JOURNAL_LIMIT)')
    main = edit(main, 'if j.mode == "on" { 6 } else { 0 }', '6')
    main = edit(main, 'if j.mode == "on" {', '{')
    main = main.replace("typing.jsonl", "scroll.jsonl").replace("typing:", "scroll:")
    main = main.replace("j.typing.", "j.scroll.")
    # Record the first failure inside the freshly reserved work directory.
    main = edit(main, "driver::private_work(&work)?;", """driver::private_work(&work)?;
    let result: io::Result<bool> = (|| {""")
    main = edit(main, "    Ok(true)\n}\n\nfn measure_sessions(", """
    Ok(true)
    })();
    if let Err(error) = &result {
        use std::io::Write as _;
        let mut file = std::fs::File::create_new(work.join("failure.txt"))?;
        writeln!(file, "{:.4096}", error.to_string())?;
    }
    result
}

fn measure_sessions(""")
    (src / "main.rs").write_text(main)

    logs = (src / "editor_logs.rs").read_text()
    logs = edit(logs, "File::create(&path)", "File::create_new(&path)")
    logs = edit(logs, "File::create(path)", "File::create_new(path)")
    (src / "editor_logs.rs").write_text(logs)

    session = (src / "session.rs").read_text()
    session = edit(session, "Ok((samples, missed, event.json))",
                   '''Ok((samples, missed, serde_json::json!({"frames":event.json, "end":end.json})))''')
    # A missing newline is a truncated record, including at the final end.
    session = edit(session, '''let (send, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };''', '''let (send, lines) = mpsc::sync_channel(16);
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                let Ok(len) = reader.by_ref().take(65537).read_line(&mut line) else { break };
                if len > 65536 || !line.ends_with('\\n') { break; }''')
    (src / "session.rs").write_text(session)


if __name__ == "__main__":
    mount(sys.argv[1])
