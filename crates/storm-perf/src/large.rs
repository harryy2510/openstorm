//! Measure actual editor input and paints on the two large-file fixtures.
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

use super::{FRAME_MS_120HZ, SESSION_TIMEOUT, USAGE, flag, percentile, session::Run};
use serde_json::{Value, json};

fn write_fixture(mut out: impl Write, mib: usize, single: bool) -> io::Result<()> {
    let mut block = vec![b'x'; 64 * 1024];
    if !single {
        for line in block.as_chunks_mut::<128>().0 {
            line[..2].copy_from_slice(b"//");
            line[127] = b'\n';
        }
    }
    for _ in 0..mib * 16 {
        out.write_all(&block)?;
    }
    Ok(())
}

fn frames(event: &super::session::Event) -> io::Result<(Vec<f64>, usize)> {
    let missed = event.json["missed"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok());
    let samples = event.samples_ms();
    let Some(missed) = missed.filter(|n| samples.len().checked_add(*n) == Some(1000)) else {
        return Err(io::Error::other("expected exactly 1,000 frame attempts"));
    };
    if samples.is_empty()
        || samples.iter().any(|v| !v.is_finite() || *v < 0.)
        || event.json["samples_us"].as_array().map(Vec::len) != Some(samples.len())
    {
        return Err(io::Error::other("invalid large-file frame samples"));
    }
    Ok((samples, missed))
}

fn measure_file(app: &Path, work: &Path, path: &Path, label: &str) -> io::Result<(Value, bool)> {
    let sample = |mode: &str, event: &str| {
        let log = work.join(format!("{label}-{mode}.log"));
        let mut run = Run::start(app, mode, Some(path), &log)?;
        let result = run.wait_for(event, SESSION_TIMEOUT)?;
        run.wait_for("end", SESSION_TIMEOUT)?;
        frames(&result)
    };
    let (typed, missed) = sample("large_type", "keystrokes")?;
    let (scroll, missing) = sample("large_scroll", "scroll")?;
    let late = scroll.iter().filter(|&&ms| ms > FRAME_MS_120HZ).count();
    let p99 = percentile(&typed, 0.99).ok_or_else(|| io::Error::other("no typing samples"))?;
    let ok = p99 < 8. && missed == 0 && missing == 0 && late == 0;
    Ok((
        json!({
            "bytes": fs::metadata(path)?.len(),
            "keystroke_p99_ms": p99, "keystrokes_missed": missed, "keystroke_frames": typed.len(),
            "scroll_p99_ms": percentile(&scroll, 0.99), "scroll_missing_frames": missing,
            "scroll_late_frames": late, "scroll_frames": scroll.len(), "budgets_passed": ok
        }),
        ok,
    ))
}

pub(super) fn measure(args: &[String]) -> io::Result<bool> {
    let app = fs::canonicalize(flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?)?;
    let gate = match flag(args, "--budgets").unwrap_or("gate") {
        "gate" => true,
        "show" => false,
        _ => return Err(io::Error::other("--budgets must be gate or show")),
    };
    let work = Path::new(flag(args, "--work").unwrap_or("target/perf/large"));
    fs::create_dir_all(work)?;
    let work = work.canonicalize()?;
    let mut report = json!({});
    let mut passed = true;
    for (label, mib, single) in [("many_lines", 100, false), ("minified", 5, true)] {
        let path = work.join(format!("{label}-{}.ts", std::process::id()));
        let file = File::create_new(&path)?;
        let result =
            write_fixture(file, mib, single).and_then(|()| measure_file(&app, &work, &path, label));
        fs::remove_file(&path)?;
        let (metrics, ok) = result?;
        report[label] = metrics;
        passed &= ok;
    }
    let out = flag(args, "--out").unwrap_or("large-report.json");
    fs::write(out, serde_json::to_string_pretty(&report)?)?;
    println!("{report}");
    Ok(passed || !gate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn fixtures_keep_the_requested_size_and_shape() {
        for single in [true, false] {
            let mut data = Vec::new();
            write_fixture(&mut data, 1, single).unwrap();
            assert_eq!(data.len(), 1024 * 1024);
            let lines = data.iter().filter(|&&b| b == b'\n').count();
            assert_eq!(lines, if single { 0 } else { 8192 });
        }
    }

    #[test]
    fn short_or_invalid_runs_cannot_pass_as_fast_paints() {
        let mut event = super::super::session::Event {
            at: Duration::ZERO,
            json: json!({"samples_us": vec![100; 999], "missed": 0}),
        };
        assert!(frames(&event).is_err());
        event.json["missed"] = json!(1);
        assert_eq!(frames(&event).unwrap().1, 1);
        event.json["samples_us"][0] = json!(-1);
        assert!(frames(&event).is_err());
    }
}
