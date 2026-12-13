//! Repo tasks, run as `cargo xtask <task>`.

mod fixtures;

use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask fixtures";

/// Overrides the workspace root search. Used by tests and by odd layouts.
const ROOT_ENV: &str = "OPENSTORM_ROOT";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["fixtures"] => {
            workspace_root().and_then(|root| fixtures::sync_all(&root.join("fixtures")))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Finds the workspace root at run time: `OPENSTORM_ROOT` if set, else the
/// nearest parent of the current directory that holds `Cargo.toml` and
/// `xtask/Cargo.toml`. The root is not compiled in, because a shared
/// `CARGO_TARGET_DIR` can run one worktree's binary from another worktree.
fn workspace_root() -> io::Result<PathBuf> {
    if let Some(root) = std::env::var_os(ROOT_ENV) {
        let root = PathBuf::from(root);
        if root.is_dir() {
            return Ok(root);
        }
        return Err(io::Error::other(format!(
            "{ROOT_ENV} is {}, which is not a directory",
            root.display()
        )));
    }
    let cwd = std::env::current_dir()?;
    for dir in cwd.ancestors() {
        if dir.join("Cargo.toml").is_file() && dir.join("xtask").join("Cargo.toml").is_file() {
            return Ok(dir.to_path_buf());
        }
    }
    Err(io::Error::other(format!(
        "cannot find the workspace root from {}; run inside the repo or set {ROOT_ENV}",
        cwd.display()
    )))
}
