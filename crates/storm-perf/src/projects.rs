use std::{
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

fn children(pid: u32) -> io::Result<usize> {
    let ps = Command::new("ps").args(["-axo", "ppid="]).output()?;
    if !ps.status.success() {
        return Err(io::Error::other(
            "could not count the app's TypeScript child processes",
        ));
    }
    Ok(String::from_utf8_lossy(&ps.stdout)
        .split_whitespace()
        .filter(|value| value.parse() == Ok(pid))
        .count())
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
    for index in 0..PROJECTS {
        run.wait_for("project_opened", SESSION_TIMEOUT)?;
        rss.push(process::rss_bytes(pid)? as f64 / MIB);
        servers.push(children(pid)?);
        if servers[index] != index + 1 {
            return Err(io::Error::other(format!(
                "expected {} TypeScript processes after opening project {}, found {}",
                index + 1,
                index + 1,
                servers[index]
            )));
        }
        eprintln!(
            "storm-perf: project {} opened, {:.2} MiB in app, {} TypeScript processes",
            index + 1,
            rss[index],
            servers[index]
        );
        run.continue_projects()?;
    }
    run.wait_for("projects_one_server", Duration::from_secs(335))?;
    let remaining_servers = children(pid)?;
    run.continue_projects()?;
    run.wait_for("projects_inactive", SESSION_TIMEOUT)?;
    let before = process::cpu_time(pid)?;
    let start = Instant::now();
    thread::sleep(idle);
    let idle_cpu = process::cpu_time(pid)?.saturating_sub(before).as_secs_f64()
        / start.elapsed().as_secs_f64()
        * 100.;
    run.continue_projects()?;
    let increments: Vec<_> = rss
        .iter()
        .zip(std::iter::once(&empty).chain(rss.iter()))
        .map(|(now, previous)| now - previous)
        .collect();
    let within_budget = increments.iter().all(|increment| *increment < 60.);
    let report = json!({
        "projects_under_60_mib_each": within_budget,
        "empty_window_rss_mib": empty,
        "rss_after_each_project_mib": rss,
        "incremental_project_rss_mib": increments,
        "files_per_project": FILES,
        "type_servers_after_each_project": servers,
        "type_servers_after_background_grace": remaining_servers,
        "inactive_app_cpu_percent": idle_cpu,
        "inactive_sample_seconds": idle.as_secs(),
    });
    fs::write(
        out,
        serde_json::to_string_pretty(&report).map_err(io::Error::other)?,
    )?;
    eprintln!("storm-perf: {report}");
    Ok(remaining_servers == 1 && (budgets == Budgets::Show || within_budget))
}
