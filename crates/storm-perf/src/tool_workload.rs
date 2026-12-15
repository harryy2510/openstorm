use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use super::{FRAME_MS_120HZ, SESSION_TIMEOUT, USAGE, flag, percentile, session};

const KEYSTROKE_BUDGET_MS: f64 = 8.;

fn git(root: &Path, args: &[&str]) -> io::Result<()> {
    let result = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "user.name=OpenStorm Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()?;
    if result.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        )))
    }
}

fn fixture(root: &Path, lines: usize) -> io::Result<()> {
    fs::create_dir_all(root)?;
    git(root, &["init", "-q"])?;
    fs::write(root.join("editor.ts"), session::source(lines))?;
    fs::write(root.join("change.ts"), "before\n")?;
    git(root, &["add", "--", "editor.ts", "change.ts"])?;
    git(root, &["commit", "-qm", "Initial fixture"])?;
    fs::write(root.join("change.ts"), "after\n")?;
    fs::write(
        root.join("fixture.mjs"),
        r#"const line = 'output '.repeat(400);
let index = 0;
const parent = process.ppid;
setInterval(() => {
  if (process.ppid !== parent) process.exit(0);
  if (process.stdout.writableNeedDrain) return;
  for (let count = 0; count < 32; count++) {
    if (!process.stdout.write(`${index++} ${line}\n`)) break;
  }
}, 50);
setTimeout(() => process.exit(0), 180_000);
"#,
    )
}

fn sample(
    app: &Path,
    work: &Path,
    mode: &str,
    event: &str,
    lines: usize,
) -> io::Result<(Vec<f64>, f64)> {
    let root = work.join(mode);
    fixture(&root, lines)?;
    let mut run = session::Run::start(app, mode, Some(&root), &work.join(format!("{mode}.log")))?;
    // Make the burst overlap the editor session, after the initial diff is on screen.
    run.wait_for("first_highlight", SESSION_TIMEOUT)?;
    for index in 0..128 {
        fs::write(
            root.join(format!("event-{index}.ts")),
            "// external change\n",
        )?;
    }
    fs::write(root.join("change.ts"), "refreshed\n")?;
    let moments = run.wait_for(event, SESSION_TIMEOUT)?;
    run.wait_for("end", SESSION_TIMEOUT)?;
    Ok((moments.samples_ms(), moments.missed()))
}

pub(super) fn measure(args: &[String]) -> io::Result<bool> {
    let app = fs::canonicalize(flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?)?;
    let out = PathBuf::from(flag(args, "--out").unwrap_or("tools-report.json"));
    let budget_gate = match flag(args, "--budgets").unwrap_or("gate") {
        "gate" => true,
        "show" => false,
        _ => return Err(io::Error::other("--budgets must be gate or show")),
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let work = PathBuf::from(flag(args, "--work").unwrap_or("target/perf/tools"))
        .join(format!("{stamp}-{}", std::process::id()));
    fs::create_dir_all(&work)?;
    let work = work.canonicalize()?;
    let (typed, missed) = sample(&app, &work, "tool_type", "keystrokes", 5_000)?;
    let (scroll, missing_scroll) = sample(&app, &work, "tool_scroll", "scroll", 10_000)?;
    let typed_p99 = percentile(&typed, 0.99)
        .ok_or_else(|| io::Error::other("typing workload produced no frames"))?;
    let scroll_p99 = percentile(&scroll, 0.99)
        .ok_or_else(|| io::Error::other("scroll workload produced no frames"))?;
    let scroll_late = scroll.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
    let ok =
        typed_p99 < KEYSTROKE_BUDGET_MS && missed == 0. && scroll_late == 0 && missing_scroll == 0.;
    let report = serde_json::json!({
        "keystroke_p99_ms": typed_p99,
        "keystroke_frames": typed.len(),
        "keystrokes_missed": missed,
        "scroll_p99_ms": scroll_p99,
        "scroll_frames": scroll.len(),
        "scroll_late_frames": scroll_late,
        "scroll_missing_frames": missing_scroll,
        "budgets_passed": ok,
    });
    fs::write(out, serde_json::to_string_pretty(&report)?)?;
    println!("{report}");
    Ok(ok || !budget_gate)
}
