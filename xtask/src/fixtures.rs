//! Fixture repos for analysis tests and the perf harness, pinned by commit.
//!
//! Each fixture is a shallow clone of one commit in `fixtures/<name>`.
//! A fixture already at its pinned commit and clean is left alone, so the
//! task is idempotent and cheap to run on a warm CI cache.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

pub struct Fixture {
    pub name: &'static str,
    pub url: &'static str,
    pub commit: &'static str,
    pub about: &'static str,
}

pub const FIXTURES: &[Fixture] = &[
    Fixture {
        name: "vite-react-app",
        url: "https://github.com/alan2207/bulletproof-react",
        commit: "9506629ed003a561c6627735480cce4994244bb4",
        about: "Vite React app in apps/react-vite, about 500 files",
    },
    Fixture {
        name: "pnpm-monorepo",
        url: "https://github.com/vitejs/vite",
        commit: "b021d811b97b565993924d8711a1162926ad4d52",
        about: "Vite's pnpm workspace, about 3,000 files",
    },
    Fixture {
        name: "node-api",
        url: "https://github.com/gothinkster/node-express-realworld-example-app",
        commit: "30b68e1e881462b2f4164ea09ab4c4f5699c7b0b",
        about: "Express and Prisma API in TypeScript",
    },
    Fixture {
        name: "stress",
        url: "https://github.com/DefinitelyTyped/DefinitelyTyped",
        commit: "65bb40622fd79b7b21fc2eae56d1d431ba109e14",
        about: "DefinitelyTyped, about 62,000 files",
    },
];

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    UpToDate,
    /// At the pin, but edits or extra files were found and removed.
    Repaired,
    Fetched,
}

/// Brings every fixture in `dir` to its pinned commit.
pub fn sync_all(dir: &Path) -> io::Result<()> {
    // `symlink_metadata` does not follow links, so a dangling symlink counts.
    if dir.symlink_metadata().is_ok() && !dir.is_dir() {
        return Err(io::Error::other(format!(
            "{} exists but is not a directory",
            dir.display()
        )));
    }
    fs::create_dir_all(dir)?;
    for fixture in FIXTURES {
        let outcome = sync(&dir.join(fixture.name), fixture.url, fixture.commit)?;
        let state = match outcome {
            Outcome::UpToDate => "up to date",
            Outcome::Repaired => "repaired",
            Outcome::Fetched => "fetched",
        };
        println!(
            "{} ({}): {state} at {}",
            fixture.name,
            fixture.about,
            &fixture.commit[..12]
        );
    }
    Ok(())
}

/// Checks out `commit` of `url` in `dest`, fetching only that commit.
///
/// Every git call names `--git-dir` and `--work-tree`, so a broken
/// `dest/.git` can never make git walk up to an enclosing repo.
pub fn sync(dest: &Path, url: &str, commit: &str) -> io::Result<Outcome> {
    ensure_git_runs()?;
    if head(dest).as_deref() == Some(commit) {
        if is_clean(dest) {
            return Ok(Outcome::UpToDate);
        }
        git(dest, ["reset", "--quiet", "--hard"])?;
        git(dest, ["clean", "--quiet", "-ffdx"])?;
        return Ok(Outcome::Repaired);
    }
    if !is_valid_repo(dest) {
        if dest.symlink_metadata().is_ok() {
            if dest.is_dir() {
                fs::remove_dir_all(dest)?;
            } else {
                fs::remove_file(dest)?;
            }
        }
        fs::create_dir_all(dest)?;
        git(dest, ["init", "--quiet"])?;
    }
    git(dest, ["fetch", "--quiet", "--depth", "1", url, commit])?;
    git(
        dest,
        [
            "-c",
            "advice.detachedHead=false",
            "checkout",
            "--quiet",
            "--force",
            "--detach",
            commit,
        ],
    )?;
    git(dest, ["clean", "--quiet", "-ffdx"])?;
    match head(dest) {
        Some(head) if head == commit => Ok(Outcome::Fetched),
        head => Err(io::Error::other(format!(
            "{} is at {head:?} after checkout, expected {commit}",
            dest.display()
        ))),
    }
}

/// Git variables that point git at a repo other than `dest`. A git hook sets
/// some of them, and `GIT_INDEX_FILE` would still apply with `--git-dir`.
const REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_PREFIX",
];

/// Fails with a clear error when the `git` binary cannot be started, so a
/// missing git is never mistaken for a rejected `.git` and a good fixture is
/// never deleted because of it.
fn ensure_git_runs() -> io::Result<()> {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|_| ())
        .map_err(|error| io::Error::new(error.kind(), format!("cannot run git: {error}")))
}

/// A git command for `dest` with the repo and work tree named explicitly.
fn command(dest: &Path) -> Command {
    let mut git_dir = std::ffi::OsString::from("--git-dir=");
    git_dir.push(dest.join(".git"));
    let mut work_tree = std::ffi::OsString::from("--work-tree=");
    work_tree.push(dest);
    let mut command = Command::new("git");
    command
        .arg(git_dir)
        .arg(work_tree)
        .env("GIT_TERMINAL_PROMPT", "0");
    for name in REPO_ENV {
        command.env_remove(name);
    }
    command
}

/// True when `dest/.git` exists and git accepts it as a repository.
fn is_valid_repo(dest: &Path) -> bool {
    dest.join(".git").symlink_metadata().is_ok()
        && command(dest)
            .args(["rev-parse", "--git-dir"])
            .output()
            .is_ok_and(|output| output.status.success())
}

/// True when git reports no changes, untracked files or ignored files.
fn is_clean(dest: &Path) -> bool {
    command(dest)
        .args(["status", "--porcelain", "--ignored"])
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.is_empty())
}

fn head(dest: &Path) -> Option<String> {
    if !is_valid_repo(dest) {
        return None;
    }
    let output = command(dest).args(["rev-parse", "HEAD"]).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git<I, S>(dir: &Path, args: I) -> io::Result<()>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let args: Vec<_> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_owned())
        .collect();
    let status = command(dir).args(&args).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "git {} failed in {}: {status}",
            args.join(OsStr::new(" ")).to_string_lossy(),
            dir.display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    #[test]
    fn manifest_pins_full_commits() {
        let mut names = HashSet::new();
        for fixture in FIXTURES {
            assert!(names.insert(fixture.name), "duplicate {}", fixture.name);
            assert!(fixture.url.starts_with("https://github.com/"));
            assert_eq!(fixture.commit.len(), 40, "{}", fixture.name);
            assert!(
                fixture
                    .commit
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "{}",
                fixture.name
            );
        }
        assert_eq!(FIXTURES.len(), 4);
    }

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn commit_file(repo: &Path, content: &str) -> String {
        fs::write(repo.join("index.ts"), content).unwrap();
        git(repo, ["add", "index.ts"]).unwrap();
        git(
            repo,
            [
                "-c",
                "user.name=OpenStorm",
                "-c",
                "user.email=openstorm@localhost",
                "commit",
                "--quiet",
                "-m",
                content,
            ],
        )
        .unwrap();
        head(repo).unwrap()
    }

    fn source_repo(source: &Path) -> String {
        fs::create_dir_all(source).unwrap();
        git(source, ["init", "--quiet"]).unwrap();
        git(source, ["config", "uploadpack.allowAnySHA1InWant", "true"]).unwrap();
        format!("file://{}", source.display())
    }

    #[test]
    fn sync_is_idempotent_and_follows_the_pin() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-fixtures-{}", std::process::id())));
        let source = temp.0.join("source");
        let dest = temp.0.join("fixtures").join("app");
        let url = source_repo(&source);

        let first = commit_file(&source, "export const a = 1;\n");
        let second = commit_file(&source, "export const a = 2;\n");

        assert_eq!(sync(&dest, &url, &first).unwrap(), Outcome::Fetched);
        assert_eq!(
            fs::read_to_string(dest.join("index.ts")).unwrap(),
            "export const a = 1;\n"
        );
        assert_eq!(sync(&dest, &url, &first).unwrap(), Outcome::UpToDate);

        fs::write(dest.join("stray.ts"), "").unwrap();
        assert_eq!(sync(&dest, &url, &second).unwrap(), Outcome::Fetched);
        assert_eq!(
            fs::read_to_string(dest.join("index.ts")).unwrap(),
            "export const a = 2;\n"
        );
        assert!(!dest.join("stray.ts").exists());

        fs::remove_dir_all(dest.join(".git")).unwrap();
        assert_eq!(sync(&dest, &url, &second).unwrap(), Outcome::Fetched);
        assert_eq!(head(&dest).as_deref(), Some(second.as_str()));
    }

    #[test]
    fn broken_git_dir_does_not_touch_the_parent_repo() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-broken-{}", std::process::id())));
        let source = temp.0.join("source");
        let parent = temp.0.join("parent");
        let dest = parent.join("fixtures").join("app");
        let url = source_repo(&source);
        let pin = commit_file(&source, "export const a = 1;\n");

        fs::create_dir_all(&parent).unwrap();
        git(&parent, ["init", "--quiet"]).unwrap();
        let parent_head = commit_file(&parent, "export const p = 1;\n");
        fs::write(parent.join("index.ts"), "export const p = 2; // edit\n").unwrap();
        fs::create_dir_all(dest.join(".git")).unwrap();

        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::Fetched);
        assert_eq!(head(&dest).as_deref(), Some(pin.as_str()));
        assert_eq!(head(&parent).as_deref(), Some(parent_head.as_str()));
        assert_eq!(
            fs::read_to_string(parent.join("index.ts")).unwrap(),
            "export const p = 2; // edit\n"
        );
        assert!(!parent.join(".git").join("shallow").exists());
    }

    #[test]
    fn dirty_fixture_at_the_pin_is_repaired() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-dirty-{}", std::process::id())));
        let source = temp.0.join("source");
        let dest = temp.0.join("fixtures").join("app");
        let url = source_repo(&source);
        let pin = commit_file(&source, "export const a = 1;\n");

        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::Fetched);
        let info = dest.join(".git").join("info");
        fs::create_dir_all(&info).unwrap();
        fs::write(info.join("exclude"), "ignored.log\n").unwrap();
        fs::write(dest.join("index.ts"), "edited\n").unwrap();
        fs::write(dest.join("untracked.ts"), "").unwrap();
        fs::write(dest.join("ignored.log"), "").unwrap();

        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::Repaired);
        assert_eq!(
            fs::read_to_string(dest.join("index.ts")).unwrap(),
            "export const a = 1;\n"
        );
        assert!(!dest.join("untracked.ts").exists());
        assert!(!dest.join("ignored.log").exists());
        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::UpToDate);
    }

    #[test]
    fn nested_repo_in_a_fixture_is_removed_and_the_next_run_is_up_to_date() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-nested-{}", std::process::id())));
        let source = temp.0.join("source");
        let dest = temp.0.join("fixtures").join("app");
        let url = source_repo(&source);
        let pin = commit_file(&source, "export const a = 1;\n");

        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::Fetched);
        let nested = dest.join("node_modules").join("pkg");
        fs::create_dir_all(&nested).unwrap();
        git(&nested, ["init", "--quiet"]).unwrap();
        fs::write(nested.join("index.js"), "").unwrap();

        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::Repaired);
        assert!(!dest.join("node_modules").exists());
        assert_eq!(sync(&dest, &url, &pin).unwrap(), Outcome::UpToDate);
    }

    #[test]
    fn git_commands_clear_the_repo_locating_variables() {
        let command = command(Path::new("/nonexistent"));
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            assert!(
                command
                    .get_envs()
                    .any(|(key, value)| key == OsStr::new(name) && value.is_none()),
                "{name} is not cleared"
            );
        }
    }

    #[test]
    fn unknown_commit_fails() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-missing-{}", std::process::id())));
        let source = temp.0.join("source");
        let url = source_repo(&source);
        commit_file(&source, "x");
        let missing = "0".repeat(40);
        assert!(sync(&temp.0.join("dest"), &url, &missing).is_err());
    }
}
