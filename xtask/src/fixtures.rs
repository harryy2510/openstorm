//! Fixture repos for analysis tests and the perf harness, pinned by commit.
//!
//! Each fixture is a shallow clone of one commit in `fixtures/<name>`.
//! A fixture already at its pinned commit is left alone, so the task is
//! idempotent and cheap to run on a warm CI cache.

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
    Fetched,
}

/// Brings every fixture in `dir` to its pinned commit.
pub fn sync_all(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    for fixture in FIXTURES {
        let outcome = sync(&dir.join(fixture.name), fixture.url, fixture.commit)?;
        let state = match outcome {
            Outcome::UpToDate => "up to date",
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
pub fn sync(dest: &Path, url: &str, commit: &str) -> io::Result<Outcome> {
    if head(dest).as_deref() == Some(commit) {
        return Ok(Outcome::UpToDate);
    }
    if !dest.join(".git").is_dir() {
        if dest.exists() {
            fs::remove_dir_all(dest)?;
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
    git(dest, ["clean", "--quiet", "-fdx"])?;
    match head(dest) {
        Some(head) if head == commit => Ok(Outcome::Fetched),
        head => Err(io::Error::other(format!(
            "{} is at {head:?} after checkout, expected {commit}",
            dest.display()
        ))),
    }
}

fn head(dest: &Path) -> Option<String> {
    if !dest.join(".git").is_dir() {
        return None;
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(dest)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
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
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(&args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .status()?;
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

    #[test]
    fn sync_is_idempotent_and_follows_the_pin() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-fixtures-{}", std::process::id())));
        let source = temp.0.join("source");
        let dest = temp.0.join("fixtures").join("app");
        fs::create_dir_all(&source).unwrap();
        git(&source, ["init", "--quiet"]).unwrap();
        git(&source, ["config", "uploadpack.allowAnySHA1InWant", "true"]).unwrap();
        let url = format!("file://{}", source.display());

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
    fn unknown_commit_fails() {
        let temp =
            TempDir(std::env::temp_dir().join(format!("xtask-missing-{}", std::process::id())));
        let source = temp.0.join("source");
        fs::create_dir_all(&source).unwrap();
        git(&source, ["init", "--quiet"]).unwrap();
        commit_file(&source, "x");
        let url = format!("file://{}", source.display());
        let missing = "0".repeat(40);
        assert!(sync(&temp.0.join("dest"), &url, &missing).is_err());
    }
}
