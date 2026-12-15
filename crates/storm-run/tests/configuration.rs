use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use storm_run::{Configuration, PackageManager, Target, discover, load, save};

fn write(root: &Path, relative: &str, body: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

#[test]
fn nested_packages_inherit_the_closest_manager_and_skip_dependencies() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(root, "package-lock.json", "{}");
    write(
        root,
        "package.json",
        r#"{"workspaces":["apps/*"],"scripts":{"test":"test"}}"#,
    );
    write(
        root,
        "apps/web/package.json",
        r#"{"scripts":{"dev":"vite"}}"#,
    );
    write(
        root,
        "apps/other/pnpm-workspace.yaml",
        "packages: ['packages/*']",
    );
    write(
        root,
        "apps/other/packages/site/package.json",
        r#"{"scripts":{"check":"tsc"}}"#,
    );
    write(root, "apps/other/packages/site/src/main.ts", "export {};");
    write(
        root,
        "apps/other/packages/site/src/types.d.ts",
        "export {};",
    );
    write(root, "services/api/bun.lock", "");
    write(
        root,
        "services/api/package.json",
        r#"{"scripts":{"serve":"bun server.ts"}}"#,
    );
    write(
        root,
        "services/api/node_modules/lib/package.json",
        r#"{"scripts":{"build":"build"}}"#,
    );
    write(root, ".gitignore", "excluded/\n");
    write(
        root,
        "excluded/package.json",
        r#"{"scripts":{"hidden":"false"}}"#,
    );

    let found = discover(root, &AtomicBool::new(false)).unwrap();
    let scripts: Vec<_> = found
        .configurations
        .iter()
        .filter_map(|config| match &config.target {
            Target::PackageScript { manager, script } => Some((*manager, script.as_str())),
            Target::Node { .. } | Target::Vitest { .. } => None,
        })
        .collect();
    assert_eq!(
        scripts,
        [
            (PackageManager::Pnpm, "check"),
            (PackageManager::Npm, "dev"),
            (PackageManager::Bun, "serve"),
            (PackageManager::Npm, "test"),
        ]
    );
    assert_eq!(
        found
            .configurations
            .iter()
            .filter(|config| matches!(config.target, Target::Node { .. }))
            .count(),
        1
    );
    assert!(!found.truncated);
    assert_eq!(
        discover(root, &AtomicBool::new(true)).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
}

#[cfg(unix)]
#[test]
fn vitest_selects_the_exact_workspace_file_and_line() {
    use std::os::unix::fs::PermissionsExt as _;

    let project = tempfile::tempdir().unwrap();
    let root = project.path().canonicalize().unwrap();
    for package in ["web", "api"] {
        write(&root, &format!("{package}/package.json"), "{}");
        write(
            &root,
            &format!("{package}/same name.test.ts"),
            "test('same', () => {});",
        );
    }
    write(&root, "tools/node", "");
    let tools = root.join("tools");
    fs::set_permissions(tools.join("node"), fs::Permissions::from_mode(0o700)).unwrap();
    let select = |package: &str, line| Configuration {
        name: "same".into(),
        cwd: PathBuf::new(),
        target: Target::Vitest {
            file: format!("{package}/same name.test.ts").into(),
            line,
        },
        arguments: vec![],
    };
    let error = select("web", 2)
        .invocation(&root, tools.as_os_str())
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(error.to_string().contains("Install Vitest"));
    write(
        &root,
        "node_modules/vitest/package.json",
        r#"{"version":"4.2.0"}"#,
    );
    write(&root, "node_modules/vitest/vitest.mjs", "");
    for (package, line) in [("web", 2), ("api", 9)] {
        let run = select(package, line)
            .invocation(&root, tools.as_os_str())
            .unwrap();
        assert_eq!(run.cwd, root.join(package));
        assert_eq!(
            run.arguments,
            [
                root.join("node_modules/vitest/vitest.mjs").into_os_string(),
                "run".into(),
                format!(
                    "{}:{line}",
                    root.join(package).join("same name.test.ts").display()
                )
                .into(),
            ]
        );
    }
}

#[cfg(unix)]
#[test]
fn literal_arguments_and_working_directory_round_trip() {
    use std::os::unix::fs::PermissionsExt as _;

    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        root,
        "apps/web/package.json",
        r#"{"packageManager":"npm@12","scripts":{"dev":"vite"}}"#,
    );
    let path = root.join("tools");
    write(root, "tools/npm", "");
    fs::set_permissions(path.join("npm"), fs::Permissions::from_mode(0o700)).unwrap();
    let config = Configuration {
        name: "Web".into(),
        cwd: "apps/web".into(),
        target: Target::PackageScript {
            manager: PackageManager::Npm,
            script: "dev".into(),
        },
        arguments: vec![
            "--label=two words".into(),
            "It’s \"quoted\"".into(),
            "".into(),
        ],
    };
    assert!(load(root).unwrap().is_empty());
    save(root, std::slice::from_ref(&config)).unwrap();
    let data = fs::read(root.join(".openstorm/run.json")).unwrap();
    assert_eq!(load(root).unwrap(), std::slice::from_ref(&config));
    save(root, &load(root).unwrap()).unwrap();
    assert_eq!(fs::read(root.join(".openstorm/run.json")).unwrap(), data);
    let invocation = config.invocation(root, path.as_os_str()).unwrap();
    assert_eq!(invocation.executable, path.join("npm"));
    assert_eq!(
        invocation.cwd,
        root.canonicalize().unwrap().join("apps/web")
    );
    assert_eq!(
        invocation.arguments,
        [
            "run",
            "dev",
            "--",
            "--label=two words",
            "It’s \"quoted\"",
            ""
        ]
        .map(OsString::from)
    );
    assert_eq!(
        config
            .invocation(root, OsStr::new("tools"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        Configuration {
            cwd: PathBuf::from("../other"),
            ..config
        }
        .invocation(root, path.as_os_str())
        .unwrap_err()
        .kind(),
        io::ErrorKind::InvalidInput
    );
}
