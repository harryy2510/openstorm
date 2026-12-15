use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use serde_json::json;
use storm_perf::{Budgets, process, session::Run};

use crate::{SESSION_TIMEOUT, USAGE, budget_mode, flag, number};

const PROJECTS: usize = 5;
const FILES: usize = 5_000;
const MIB: f64 = 1024. * 1024.;

fn fixture(root: &Path) -> io::Result<()> {
    for project in 0..PROJECTS {
        let directory = root.join(format!("project-{project}"));
        fs::create_dir_all(&directory)?;
        fs::write(
            directory.join("tsconfig.json"),
            "{\"include\":[\"entry.ts\"]}\n",
        )?;
        fs::write(
            directory.join("entry.ts"),
            "import { value } from './model-0';\nexport const answer = value;\n",
        )?;
        for file in 0..FILES - 1 {
            fs::write(
                directory.join(format!("model-{file}.ts")),
                format!("export const value = {file};\n"),
            )?;
        }
    }
    Ok(())
}

// Keep tracking previously sampled servers even if they are reparented on shutdown.
fn servers_in(table: &str, app: u32, known: &BTreeSet<u32>) -> io::Result<BTreeSet<u32>> {
    let mut found = BTreeSet::new();
    let mut app_alive = false;
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        let mut number = || {
            fields
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .ok_or_else(|| io::Error::other("invalid ps process table"))
        };
        let pid = number()?;
        let parent = number()?;
        app_alive |= pid == app;
        if parent == app || known.contains(&pid) {
            found.insert(pid);
        }
    }
    if !app_alive {
        return Err(io::Error::other("app exited before project cleanup"));
    }
    Ok(found)
}

fn next_server(run: &mut Run, event: &str, known: &mut BTreeSet<u32>) -> io::Result<u32> {
    let message = run.wait_for(event, SESSION_TIMEOUT)?;
    let server = message.json["server"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|&pid| pid != 0 && pid != run.pid() && known.insert(pid))
        .ok_or_else(|| io::Error::other(format!("missing or reused server PID at {event}")))?;
    Ok(server)
}

fn servers_at(app: u32, known: &BTreeSet<u32>, expected: &BTreeSet<u32>) -> io::Result<usize> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ps = Command::new("ps").args(["-axo", "pid=,ppid="]).output()?;
        if !ps.status.success() {
            return Err(io::Error::other("could not read the app's child processes"));
        }
        let current = servers_in(&String::from_utf8_lossy(&ps.stdout), app, known)?;
        if &current == expected {
            return Ok(current.len());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "expected TypeScript processes {expected:?}, observed {current:?}"
            )));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn cpu_percent(pid: u32, idle: Duration) -> io::Result<f64> {
    let before = process::cpu_time(pid)?;
    let start = Instant::now();
    thread::sleep(idle);
    let consumed = process::cpu_time(pid)?.saturating_sub(before);
    Ok(consumed.as_secs_f64() / start.elapsed().as_secs_f64() * 100.)
}

pub(super) fn measure(args: &[String]) -> io::Result<bool> {
    let budgets = budget_mode(args)?;
    let app = fs::canonicalize(flag(args, "--app").ok_or_else(|| io::Error::other(USAGE))?)?;
    let typescript = flag(args, "--typescript")
        .map(fs::canonicalize)
        .transpose()?
        .map(|path| {
            vec![(
                "OPENSTORM_TYPESCRIPT7".to_owned(),
                path.to_string_lossy().into_owned(),
            )]
        })
        .unwrap_or_default();
    let work = PathBuf::from(flag(args, "--work").unwrap_or("target/perf/projects"));
    let out = PathBuf::from(flag(args, "--out").unwrap_or("projects-report.json"));
    let idle = Duration::from_secs(number(args, "--idle-secs", 60)?.max(1));
    let root = work.join("fixture-v1");
    fixture(&root)?;

    let mut run = Run::start_with(
        &app,
        &typescript,
        "projects",
        Some(&root.canonicalize()?),
        &work.join("projects.log"),
    )?;
    let pid = run.pid();
    run.wait_for("projects_baseline", SESSION_TIMEOUT)?;
    let empty = process::rss_bytes(pid)? as f64 / MIB;
    run.continue_projects()?;
    let mut rss = Vec::with_capacity(PROJECTS);
    let mut servers = Vec::with_capacity(PROJECTS);
    let mut known = BTreeSet::new();
    let mut opened = Vec::with_capacity(PROJECTS);
    for index in 0..PROJECTS {
        opened.push(next_server(&mut run, "project_opened", &mut known)?);
        rss.push(process::rss_bytes(pid)? as f64 / MIB);
        servers.push(servers_at(pid, &known, &known)?);
        eprintln!(
            "storm-perf: project {} opened, {:.2} MiB in app, {} TypeScript processes",
            index + 1,
            rss[index],
            servers[index]
        );
        run.continue_projects()?;
    }
    run.wait_for("projects_one_server", Duration::from_secs(335))?;
    let focused = BTreeSet::from([opened[PROJECTS - 1]]);
    let remaining_servers = servers_at(pid, &known, &focused)?;
    let focused_cpu = cpu_percent(pid, idle)?;
    run.continue_projects()?;
    let resumed = next_server(&mut run, "projects_after_pressure", &mut known)?;
    let pressure_servers = servers_at(pid, &known, &BTreeSet::from([resumed]))?;
    run.continue_projects()?;
    let reopened = next_server(&mut run, "project_reopened", &mut known)?;
    let reopened_servers = servers_at(pid, &known, &BTreeSet::from([reopened]))?;
    run.continue_projects()?;
    run.wait_for("projects_inactive", SESSION_TIMEOUT)?;
    let idle_cpu = cpu_percent(pid, idle)?;
    run.continue_projects()?;
    run.wait_for("projects_closed", SESSION_TIMEOUT)?;
    let closed_servers = servers_at(pid, &known, &BTreeSet::new())?;
    run.continue_projects()?;
    run.wait_for("cleanup_confirmed", SESSION_TIMEOUT)?;
    let increments: Vec<_> = rss
        .iter()
        .zip(std::iter::once(&empty).chain(rss.iter()))
        .map(|(now, previous)| now - previous)
        .collect();
    let within_budget = increments.iter().all(|increment| *increment < 60.);
    let report = json!({
        "projects_under_60_mib_each": within_budget,
        "focused_cpu_under_0_5_percent": focused_cpu < 0.5,
        "empty_window_under_150_mib": empty < 150.,
        "empty_window_rss_mib": empty,
        "rss_after_each_project_mib": rss,
        "incremental_project_rss_mib": increments,
        "files_per_project": FILES,
        "type_servers_after_each_project": servers,
        "opened_server_pids": opened,
        "resumed_server_pid": resumed,
        "reopened_server_pid": reopened,
        "type_servers_after_background_grace": remaining_servers,
        "type_servers_after_pressure": pressure_servers,
        "type_servers_after_reopen": reopened_servers,
        "type_servers_after_close": closed_servers,
        "focused_app_cpu_percent": focused_cpu,
        "focused_sample_seconds": idle.as_secs(),
        "inactive_app_cpu_percent": idle_cpu,
        "inactive_sample_seconds": idle.as_secs(),
    });
    fs::write(
        out,
        serde_json::to_string_pretty(&report).map_err(io::Error::other)?,
    )?;
    eprintln!("storm-perf: {report}");
    Ok(budgets == Budgets::Show || (focused_cpu < 0.5 && empty < 150. && within_budget))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_projects_cannot_hide_orphans_or_an_app_exit() {
        let known = BTreeSet::from([42, 43]);
        let table = "  40  1\n  42  1\n  44  40\n  45  2\n";
        assert_eq!(
            servers_in(table, 40, &known).unwrap(),
            BTreeSet::from([42, 44])
        );
        assert!(servers_in("42 1", 40, &known).is_err());
        assert!(servers_in("40 1\ninvalid", 40, &known).is_err());
        assert!(servers_in("40 1", 40, &known).unwrap().is_empty());
    }
}
