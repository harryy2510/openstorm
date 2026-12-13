use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn xtask(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command.arg("fixtures").env("OPENSTORM_ROOT", root);
    command
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

#[test]
fn fixtures_path_that_is_a_file_fails_naming_it() {
    let root = temp("root");
    let fixtures = root.join("fixtures");
    fs::write(&fixtures, "not a directory").unwrap();

    let output = xtask(&root).output().unwrap();
    let stderr = stderr(&output);
    let _ = fs::remove_dir_all(&root);

    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains(&fixtures.display().to_string()), "{stderr}");
}

#[cfg(unix)]
#[test]
fn dangling_symlink_at_fixtures_fails_naming_it() {
    let root = temp("dangling");
    let fixtures = root.join("fixtures");
    std::os::unix::fs::symlink(root.join("missing-target"), &fixtures).unwrap();

    let output = xtask(&root).output().unwrap();
    let stderr = stderr(&output);
    let _ = fs::remove_dir_all(&root);

    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains(&fixtures.display().to_string()), "{stderr}");
}

#[test]
fn no_root_found_fails_clearly() {
    let cwd = temp("noroot");

    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("fixtures")
        .current_dir(&cwd)
        .env_remove("OPENSTORM_ROOT")
        .output()
        .unwrap();
    let stderr = stderr(&output);
    let _ = fs::remove_dir_all(&cwd);

    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("cannot find the workspace root"),
        "{stderr}"
    );
}

#[test]
fn root_env_naming_a_missing_directory_fails_clearly() {
    let base = temp("missingroot");
    let missing = base.join("does-not-exist");

    let output = xtask(&missing).output().unwrap();
    let stderr = stderr(&output);
    let _ = fs::remove_dir_all(&base);

    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("OPENSTORM_ROOT"), "{stderr}");
    assert!(stderr.contains(&missing.display().to_string()), "{stderr}");
}

#[test]
fn missing_git_binary_fails_and_keeps_the_fixture() {
    let root = temp("nogit");
    let empty_path = temp("nogit-path");
    let fixture = root.join("fixtures").join("vite-react-app");
    fs::create_dir_all(fixture.join(".git")).unwrap();
    let marker = fixture.join("keep.txt");
    fs::write(&marker, "keep").unwrap();

    let output = xtask(&root).env("PATH", &empty_path).output().unwrap();
    let stderr = stderr(&output);
    let kept = marker.exists();
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&empty_path);

    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("cannot run git"), "{stderr}");
    assert!(kept, "the fixture was deleted");
}
