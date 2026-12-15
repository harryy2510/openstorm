//! Explicit Git operations. Git itself owns the index lock, hook execution and
//! checks that protect local changes during a branch switch.

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
};

use crate::{Error, Result, diff::check_path, open_for_reading};

const MAX_OUTPUT: usize = 32 * 1024;

#[derive(Debug)]
pub enum WorktreeAction {
    Stage(Vec<PathBuf>),
    Unstage(Vec<PathBuf>),
    Commit(String),
    CreateBranch(String),
    SwitchBranch(String),
}

#[derive(Debug)]
pub struct ActionOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl ActionOutput {
    pub fn detail(&self) -> String {
        match (self.stdout.trim(), self.stderr.trim()) {
            ("", "") => self.status.to_string(),
            ("", stderr) => stderr.into(),
            (stdout, "") => stdout.into(),
            (stdout, stderr) => format!("{stdout}\n{stderr}"),
        }
    }
}

/// Run an action at the root returned by the last worktree status scan.
/// The caller runs this off the UI thread after the user requests it.
pub fn act(directory: &Path, action: WorktreeAction) -> Result<ActionOutput> {
    let repo = open_for_reading(directory)?;
    let root = repo.workdir().ok_or(Error::BareRepository)?;
    // If a nested repository disappeared, discovery could now find its parent.
    // Never redirect a pending write to that other repository.
    if root.canonicalize()? != directory.canonicalize()? {
        return Err(Error::NotRepository);
    }
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .arg("--git-dir")
        .arg(repo.git_dir())
        .arg("--work-tree")
        .arg(root)
        .arg("--literal-pathspecs")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    match action {
        WorktreeAction::Stage(paths) => {
            check_files(root, &paths)?;
            command.args(["add", "--all", "--"]).args(paths);
        }
        WorktreeAction::Unstage(paths) => {
            check_files(root, &paths)?;
            if repo.head()?.is_unborn() {
                command.args(["rm", "--cached", "--force", "--ignore-unmatch", "--"]);
            } else {
                command.args(["restore", "--staged", "--"]);
            }
            command.args(paths);
        }
        WorktreeAction::Commit(message) => {
            require_text(&message, "Enter a commit message")?;
            command.args(["commit", "-m"]).arg(message);
        }
        WorktreeAction::CreateBranch(name) => {
            require_text(&name, "Enter a branch name")?;
            command.args(["branch", "--"]).arg(name);
        }
        WorktreeAction::SwitchBranch(name) => {
            require_text(&name, "Enter a branch name")?;
            command.args(["switch", "--no-guess", "--"]).arg(name);
        }
    }

    let mut child = command.spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let output = std::thread::scope(|scope| {
        let captured = scope.spawn(|| drain(stdout));
        let stderr = drain(stderr);
        let status = child.wait();
        let stdout = captured.join().expect("output reader does not panic")?;
        Ok::<_, io::Error>(ActionOutput {
            status: status?,
            stdout,
            stderr: stderr?,
        })
    })?;
    Ok(output)
}

fn check_files(root: &Path, paths: &[PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Select a file first",
        ));
    }
    for path in paths {
        check_path(path)?;
        match root.join(path).symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Select individual files",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn require_text(value: &str, message: &'static str) -> io::Result<()> {
    if value.trim().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, message));
    }
    Ok(())
}

fn drain(mut pipe: impl Read) -> io::Result<String> {
    let mut result = Vec::new();
    let mut chunk = [0; 4096];
    let mut truncated = false;
    loop {
        let count = match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let copied = count.min(MAX_OUTPUT - result.len());
        result.extend_from_slice(&chunk[..copied]);
        truncated |= copied < count;
    }
    let mut output = String::from_utf8_lossy(&result).into_owned();
    if truncated {
        output.push_str("\n… Git output truncated");
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_hook_output_is_drained_but_only_a_bounded_prefix_is_retained() {
        let input = vec![b'x'; MAX_OUTPUT + 16 * 1024];
        let output = drain(input.as_slice()).unwrap();
        assert_eq!(
            output.bytes().take_while(|byte| *byte == b'x').count(),
            MAX_OUTPUT
        );
        assert!(output.ends_with("Git output truncated"));
    }
}
