use std::fs;
use std::process::Command;

#[test]
fn fixtures_path_that_is_a_file_fails_naming_it() {
    let root = std::env::temp_dir().join(format!("xtask-root-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let fixtures = root.join("fixtures");
    fs::write(&fixtures, "not a directory").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("fixtures")
        .env("OPENSTORM_ROOT", &root)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let _ = fs::remove_dir_all(&root);

    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains(&fixtures.display().to_string()), "{stderr}");
}
