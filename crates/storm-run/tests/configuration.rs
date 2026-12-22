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

#[cfg(unix)]
mod tools {
    use std::{
        env,
        os::unix::ffi::OsStrExt,
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    use storm_run::{Invocation, RunTools};

    use super::*;

    const WRAPPER: &str = "session/npm.sh";
    const PRODUCTION: &str = "configuration/production.sh";
    const RECORDER: &str = "configuration/record.sh";

    fn tool(dir: &Path, name: &str, script: &str) -> PathBuf {
        // A parallel fork can inherit a generated executable's writer and cause ETXTBSY.
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        if path.is_symlink() {
            fs::remove_file(&path).unwrap();
        }
        let scripts = Path::new("tests").canonicalize().unwrap();
        symlink(scripts.join(script), &path).unwrap();
        path
    }

    #[test]
    fn run_tools_use_checked_in_executables() {
        let project = project();
        let bin = project.path().join("manager prefix");
        let scripts = Path::new("tests").canonicalize().unwrap();
        let npm = bin.join("npm");
        let launcher = tool(&bin, "npm-cli.js", WRAPPER);
        symlink(&launcher, &npm).unwrap();
        let node = tool(&bin, "node", RECORDER);
        assert_eq!(node.canonicalize().unwrap(), scripts.join(RECORDER));
        for script in [WRAPPER, PRODUCTION, WRAPPER] {
            tool(&bin, "npm-cli.js", script);
            assert_eq!(fs::read_link(&npm).unwrap(), launcher);
            assert_eq!(npm.canonicalize().unwrap(), scripts.join(script));
            assert_ne!(fs::metadata(&npm).unwrap().permissions().mode() & 0o111, 0);
        }
    }

    fn config(target: Target) -> Configuration {
        Configuration {
            name: "test".into(),
            cwd: "web".into(),
            target,
            arguments: vec!["two words".into(), "$literal".into(), "".into()],
        }
    }

    fn node() -> Configuration {
        config(Target::Node {
            file: "web/file.js".into(),
        })
    }

    fn script(manager: PackageManager) -> Configuration {
        config(Target::PackageScript {
            manager,
            script: "dev".into(),
        })
    }

    fn project() -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        write(project.path(), "web/file.js", "");
        write(
            project.path(),
            "web/package.json",
            r#"{"scripts":{"dev":"vite"}}"#,
        );
        project
    }

    fn search(dirs: &[&Path]) -> RunTools {
        RunTools {
            path: Some(env::join_paths(dirs).unwrap()),
            node: None,
            fallback: vec![],
        }
    }

    #[test]
    fn run_tool_order() {
        let defaults = RunTools::new(None, None);
        if cfg!(target_os = "macos") {
            assert_eq!(
                defaults.fallback,
                ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from)
            );
        } else {
            assert!(defaults.fallback.is_empty());
        }
        let project = project();
        let root = project.path();
        let first = root.join("first prefix");
        let second = root.join("second");
        let terminal = root.join("terminal");
        let minimal = root.join("system");
        let bytes = root.join(OsStr::from_bytes(b"bin\xff"));
        let target = tool(&second, "node", RECORDER);
        write(&first, "node", "");
        let mut tools = search(&[&minimal, &bytes]);
        tools.fallback = vec![first.clone(), second.clone()];
        let (run, path) = node().resolve(root, &tools).unwrap();
        assert_eq!(run.executable, target);
        assert_eq!(
            path,
            env::join_paths([&minimal, &bytes, &first, &second]).unwrap()
        );
        fs::remove_file(first.join("node")).unwrap();
        symlink(&target, first.join("node")).unwrap();
        tools.path = None;
        assert_eq!(
            node().resolve(root, &tools).unwrap().0.executable,
            first.join("node")
        );
        let preferred = tool(&terminal, "node", RECORDER);
        tools.path = Some(env::join_paths([&terminal, &second]).unwrap());
        assert_eq!(
            node().resolve(root, &tools).unwrap().0.executable,
            preferred
        );
        #[cfg(target_os = "linux")]
        {
            let raw = tool(&bytes, "node", RECORDER);
            tools.path = Some(bytes.into_os_string());
            assert_eq!(node().resolve(root, &tools).unwrap().0.executable, raw);
        }
        tools.fallback.clear();
        tools.path = None;
        assert!(node().resolve(root, &tools).is_err());
    }

    fn launch(config: &Configuration, root: &Path, tools: &RunTools) -> String {
        let (run, path) = config.resolve(root, tools).unwrap();
        launch_resolved(&run, &path)
    }

    fn launch_resolved(run: &Invocation, path: &OsStr) -> String {
        let output = Command::new(&run.executable)
            .current_dir(&run.cwd)
            .args(&run.arguments)
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn run_interpreter() {
        let project = project();
        let root = project.path();
        let managers = root.join("manager prefix");
        let runtime = root.join("node prefix");
        let mut tools = search(&[&managers]);
        tools.fallback.push(runtime.clone());
        let launcher = tool(&managers, "npm-cli.js", WRAPPER);
        let npm = managers.join("npm");
        symlink(launcher, &npm).unwrap();
        let pnpm = tool(&managers, "pnpm", WRAPPER);
        let default = tool(&runtime, "node", RECORDER);
        let custom = tool(&root.join("custom"), "node", RECORDER);
        for expected in [default, custom.clone()] {
            for (manager, path, separator) in [
                (PackageManager::Npm, &npm, "--\n"),
                (PackageManager::Pnpm, &pnpm, ""),
            ] {
                let (run, child_path) = script(manager).resolve(root, &tools).unwrap();
                let output = launch_resolved(&run, &child_path);
                assert_eq!(
                    output,
                    format!(
                        "{}\n{}\nrun\ndev\n{separator}two words\n$literal\n\n",
                        expected.display(),
                        path.display()
                    )
                );

                // The pinned wrapper bypasses the PATH search used by descendants.
                let child = Command::new("/usr/bin/env")
                    .arg("node")
                    .current_dir(&run.cwd)
                    .env("PATH", &child_path)
                    .output()
                    .unwrap();
                assert!(child.status.success(), "{child:?}");
                assert_eq!(child.stdout, format!("{}\n", expected.display()).as_bytes());
            }
            tools.node = Some(custom.clone());
        }
        tool(&managers, "npm-cli.js", PRODUCTION);
        let selected = tool(&root.join("selected"), "node", "configuration/env.sh");
        tools.node = Some(selected.clone());
        let output = launch(&script(PackageManager::Npm), root, &tools);
        assert_eq!(
            output,
            format!("{}\nproduction\n{}\n", selected.display(), npm.display())
        );

        tools.fallback.clear();
        tools.node = Some(root.join("missing"));
        // The native shell opens its first argument in the configured working directory.
        tool(&root.join("web"), "run", RECORDER);
        for (manager, name) in [(PackageManager::Bun, "bun"), (PackageManager::Pnpm, "pnpm")] {
            let path = managers.join(name);
            if path.exists() {
                fs::remove_file(&path).unwrap();
            }
            symlink("/bin/sh", path).unwrap();
            let output = launch(&script(manager), root, &tools);
            assert_eq!(output, "run\ndev\ntwo words\n$literal\n\n");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn broken_node_override_never_falls_back() {
        let project = project();
        let root = project.path();
        let bin = root.join("bin");
        let mut tools = search(&[&bin]);
        tool(&bin, "node", "configuration/competing.sh");
        let stale = root.join("stale");
        let shim = tool(&stale, "node", "configuration/stale.sh");
        tools.node = Some(shim.clone());
        for launcher in [WRAPPER, PRODUCTION] {
            tool(&bin, "npm", launcher);
            let (run, path) = script(PackageManager::Npm).resolve(root, &tools).unwrap();
            let output = Command::new(run.executable)
                .current_dir(run.cwd)
                .args(run.arguments)
                .env("PATH", path)
                .output()
                .unwrap();
            assert!(!root.join("web/competing-node").exists());
            assert!(!output.status.success(), "{output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(shim.to_str().unwrap()), "{stderr}");
        }
    }

    #[test]
    fn pinned_node_flags() {
        let project = project();
        let root = project.path();
        let bin = root.join("bin");
        let mut tools = search(&[&bin]);
        let npm = tool(&bin, "npm", "configuration/flags.sh");
        let selected = tool(&root.join("node prefix"), "node", RECORDER);
        tools.node = Some(selected.clone());
        let config = script(PackageManager::Npm);
        let output = launch(&config, root, &tools);
        assert_eq!(
            output,
            format!(
                "{}\n--stack-size=512\n--trace-warnings\n{}\nrun\ndev\n--\ntwo words\n$literal\n\n",
                selected.display(),
                npm.display()
            )
        );
        tools.node = Some(tool(&root.join("a=b"), "node", RECORDER));
        error(&config, root, &tools, &["OPENSTORM_NODE", "="]);
    }

    fn error(config: &Configuration, root: &Path, tools: &RunTools, words: &[&str]) {
        let message = config.resolve(root, tools).unwrap_err().to_string();
        for word in words {
            assert!(message.contains(word), "{message:?} lacks {word:?}");
        }
    }

    #[test]
    fn run_tool_errors() {
        let project = project();
        let root = project.path();
        let bin = root.join("bin");
        let mut tools = search(&[&bin]);
        let npm = script(PackageManager::Npm);
        error(&npm, root, &tools, &["npm", "PATH"]);
        tool(&bin, "npm", WRAPPER);
        error(&npm, root, &tools, &["node", "PATH"]);
        error(&node(), root, &tools, &["node", "PATH"]);
        let vitest = config(Target::Vitest {
            file: "web/file.js".into(),
            line: 42,
        });
        error(&vitest, root, &tools, &["Install Vitest"]);
        let package = root.join("node_modules/vitest");
        write(&package, "vitest.mjs", "");
        write(&package, "package.json", r#"{"version":"2.0.0"}"#);
        error(&vitest, root, &tools, &["Vitest 3"]);
        write(&package, "package.json", r#"{"version":"3.1.0"}"#);
        tool(&bin, "node", RECORDER);
        write(root, "blocked", "");
        for bad in [
            PathBuf::new(),
            "bin/node".into(),
            root.join("missing"),
            root.join("blocked"),
            bin.clone(),
        ] {
            tools.node = Some(bad);
            for target in [&npm, &vitest, &node()] {
                error(target, root, &tools, &["OPENSTORM_NODE", "absolute"]);
            }
        }
        tool(&bin, "npm", PRODUCTION);
        tools.node = Some(root.join("missing"));
        error(&npm, root, &tools, &["OPENSTORM_NODE", "absolute"]);
        tools.node = Some(tool(root, "node", RECORDER));
        for invalid in [
            "configuration/path.sh",
            "configuration/quoted-path.sh",
            "configuration/ignore.sh",
            "configuration/quoted-node.sh",
        ] {
            tool(&bin, "npm", invalid);
            error(&npm, root, &tools, &["OPENSTORM_NODE", "PATH", "Use"]);
        }
        tool(&bin, "npm", WRAPPER);
        let renamed = tool(root, "node22", RECORDER);
        tools.node = Some(renamed.clone());
        error(&npm, root, &tools, &["OPENSTORM_NODE", "named node"]);
        let (run, _) = vitest.resolve(root, &tools).unwrap();
        assert_eq!(run.executable, renamed);
        assert_eq!(node().resolve(root, &tools).unwrap().0.executable, renamed);
        assert_eq!(
            run.arguments[0],
            package.join("vitest.mjs").canonicalize().unwrap()
        );
        let file = root.join("web/file.js").canonicalize().unwrap();
        let mut selection = file.into_os_string();
        selection.push(":42");
        assert_eq!(run.arguments[2], selection);
    }

    #[test]
    fn run_decoys() {
        let project = project();
        let root = project.path();
        let bins = ["node_modules/.bin", "web/node_modules/.bin"];
        for dir in ["", "web", "web/bin"].into_iter().chain(bins) {
            for name in ["node", "npm"] {
                tool(&root.join(dir), name, "configuration/decoy.sh");
            }
        }
        let npm = script(PackageManager::Npm);
        let mut tools = search(&[]);
        for path in ["", "::", ".:bin:node_modules/.bin:..:"] {
            tools.path = Some(path.into());
            error(&node(), root, &tools, &["node", "PATH"]);
            error(&npm, root, &tools, &["npm", "PATH"]);
        }
        tools.node = Some(tool(root, "custom-node", RECORDER));
        let (_, path) = node().resolve(root, &tools).unwrap();
        assert!(!path.is_empty());
        assert!(env::split_paths(&path).all(|entry| entry.is_absolute()));
        let status = Command::new("/usr/bin/env")
            .arg("node")
            .current_dir(root.join("web"))
            .env("PATH", path)
            .status()
            .unwrap();
        assert!(!status.success());
        assert_ne!(status.code(), Some(99));

        let safe = root.join("safe");
        tool(&safe, "npm", WRAPPER);
        tools = search(&[Path::new(""), Path::new("."), Path::new("bin"), &safe]);
        error(&npm, root, &tools, &["node", "PATH"]);
        let expected = tool(&safe, "node", RECORDER);
        let (_, path) = npm.resolve(root, &tools).unwrap();
        assert_eq!(path, safe.as_os_str());
        let output = launch(&npm, root, &tools);
        assert_eq!(output.lines().next(), expected.to_str());
    }

    fn assert_direct(root: &Path, tools: &RunTools, executable: &Path, path: &OsStr) {
        let (direct, direct_path) = tools.direct_node().unwrap();
        assert_eq!(direct.as_os_str(), executable.as_os_str());
        assert_eq!(direct_path, path);
        let (run, run_path) = node().resolve(root, tools).unwrap();
        assert_eq!(run.executable.as_os_str(), executable.as_os_str());
        assert_eq!(run_path, path);
    }

    #[test]
    fn direct_node_order() {
        let project = project();
        let root = project.path();
        let blocked = root.join("blocked");
        let first = root.join("first");
        let second = root.join("second");
        let apple = root.join("apple");
        let intel = root.join("intel");
        write(&blocked, "node", "");
        let preferred = tool(&first, "node", RECORDER);
        tool(&second, "node", RECORDER);
        let fallback = tool(&apple, "node", RECORDER);
        let alternate = tool(&intel, "node", RECORDER);
        let mut tools = search(&[
            Path::new(""),
            &blocked,
            Path::new("bin"),
            &first,
            Path::new("."),
            &second,
        ]);
        tools.fallback = vec![apple.clone(), intel.clone()];
        let path = env::join_paths([&blocked, &first, &second, &apple, &intel]).unwrap();
        assert_direct(root, &tools, &preferred, &path);

        tools.path = Some(blocked.clone().into_os_string());
        let path = env::join_paths([&blocked, &apple, &intel]).unwrap();
        assert_direct(root, &tools, &fallback, &path);

        tools.path = None;
        let path = env::join_paths([&apple, &intel]).unwrap();
        assert_direct(root, &tools, &fallback, &path);
        fs::remove_file(&fallback).unwrap();
        assert_direct(root, &tools, &alternate, &path);

        // Pin a renamed executable on Linux, where /usr/bin/node may exist.
        let finder = "/usr/bin:/bin:/usr/sbin:/sbin";
        tools.path = Some(finder.into());
        let mut expected = OsString::from(finder);
        expected.push(":");
        expected.push(&path);
        if cfg!(target_os = "macos") {
            assert_direct(root, &tools, &alternate, &expected);
        } else {
            let renamed = tool(root, "node22", RECORDER);
            tools.node = Some(renamed.clone());
            assert_direct(root, &tools, &renamed, &expected);
        }

        let renamed = tool(root, "runtime", RECORDER);
        let defaults = RunTools::new(Some(finder.into()), Some(renamed.clone().into_os_string()));
        let path = if cfg!(target_os = "macos") {
            "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin"
        } else {
            finder
        };
        assert_direct(root, &defaults, &renamed, OsStr::new(path));
    }

    #[test]
    fn direct_node_override() {
        let project = project();
        let root = project.path();
        let prefix = root.join("node shims");
        let competitor = root.join("competitor");
        let target = tool(root, "real-node", RECORDER);
        let other = tool(&competitor, "node", RECORDER);
        fs::create_dir(&prefix).unwrap();
        let shim = prefix.join("node");
        symlink(&target, &shim).unwrap();
        let mut tools = search(&[&competitor]);
        tools.node = Some(shim.clone());
        let path = env::join_paths([&prefix, &competitor]).unwrap();
        assert_direct(root, &tools, &shim, &path);

        let bytes = root.join(OsStr::from_bytes(b"bin\xff"));
        tools.path = Some(bytes.clone().into_os_string());
        let path = env::join_paths([&prefix, &bytes]).unwrap();
        assert_direct(root, &tools, &shim, &path);
        #[cfg(target_os = "linux")]
        {
            let raw = tool(&bytes, "node", RECORDER);
            tools.node = Some(raw.clone());
            tools.path = None;
            assert_direct(root, &tools, &raw, bytes.as_os_str());
        }

        tools.path = None;
        tools.node = Some(target.clone());
        assert_direct(root, &tools, &target, OsStr::new("/dev/null"));

        tools.fallback.push(competitor.clone());
        tools.node = None;
        assert_direct(root, &tools, &other, competitor.as_os_str());
        write(root, "blocked", "");
        let dangling = root.join("dangling");
        symlink(root.join("absent"), &dangling).unwrap();
        for bad in [
            PathBuf::new(),
            "competitor/node".into(),
            root.join("missing"),
            dangling,
            competitor,
            root.join("blocked"),
        ] {
            tools.node = Some(bad);
            let message = tools.direct_node().unwrap_err().to_string();
            assert!(message.contains("OPENSTORM_NODE"), "{message}");
            assert!(message.contains("absolute"), "{message}");
            error(&node(), root, &tools, &["OPENSTORM_NODE", "absolute"]);
        }
    }

    #[test]
    fn run_manifest_bom() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let bin = root.join("tools");
        let npm = tool(&bin, "npm", WRAPPER);
        let node = tool(&bin, "node", RECORDER);
        let tools = search(&[&bin]);
        write(&root, "pnpm-lock.yaml", "");
        let rows = |prefix: &str| {
            for (file, json) in [
                (
                    "package.json",
                    r#"{"packageManager":"npm@11","scripts":{"build:λ":"x"}}"#,
                ),
                ("web/package.json", r#"{"scripts":{"試験 🐈":"x"}}"#),
                (
                    "web/lib/package.json",
                    r#"{"packageManager":"bun@1","scripts":{"lint":"x"}}"#,
                ),
            ] {
                write(&root, file, &format!("{prefix}{json}"));
            }
            let found = discover(&root, &AtomicBool::new(false)).unwrap();
            assert!(!found.truncated);
            found.configurations
        };
        let plain = rows("");
        let marked = rows("\u{feff}");
        assert_eq!(marked, plain);
        assert_eq!(marked.len(), 3);
        for (row, (name, cwd, manager, script)) in marked.iter().zip([
            ("build:λ", "", PackageManager::Npm, "build:λ"),
            ("web · 試験 🐈", "web", PackageManager::Npm, "試験 🐈"),
            ("web/lib · lint", "web/lib", PackageManager::Bun, "lint"),
        ]) {
            assert_eq!(row.name, name);
            assert_eq!(row.cwd, Path::new(cwd));
            assert_eq!(
                row.target,
                Target::PackageScript {
                    manager,
                    script: script.into(),
                }
            );
        }

        let mut saved = marked[1].clone();
        saved.arguments = vec!["two words".into(), "$literal".into(), "".into()];
        save(&root, std::slice::from_ref(&saved)).unwrap();
        let loaded = load(&root).unwrap();
        assert_eq!(loaded, [saved]);
        let extra = "--\ntwo words\n$literal\n\n";
        for (row, suffix) in [(&marked[1], ""), (&loaded[0], extra)] {
            let (run, path) = row.resolve(&root, &tools).unwrap();
            assert_eq!(run.executable, npm);
            assert_eq!(run.cwd, root.join("web"));
            let wrapper = format!("{}\n{}", node.display(), npm.display());
            let expected = format!("{wrapper}\nrun\n試験 🐈\n{suffix}");
            assert_eq!(launch_resolved(&run, &path), expected);
        }
        write(&root, "web/package.json", "\u{feff}{}");
        for row in [&marked[1], &loaded[0]] {
            let error = row.resolve(&root, &tools).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound);
            assert_eq!(error.to_string(), "Package script no longer exists");
        }
    }

    #[test]
    fn run_manifest_bom_bounds() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let bin = root.join("tools");
        tool(&bin, "npm", WRAPPER);
        tool(&bin, "node", "configuration/competing.sh");
        let tools = search(&[&bin]);
        write(root, "ok/package.json", r#"{"scripts":{"dev":"x"}}"#);
        write(root, ".openstorm/run.json", "\u{feff}[]");
        assert!(load(root).is_err());

        let json = "\u{feff}{\"scripts\":{\"a\u{feff}b\":\"x\"}}";
        let mut bytes = json.as_bytes().to_vec();
        bytes.resize(1024 * 1024, b' ');
        let manifest = root.join("web/package.json");
        fs::create_dir(root.join("web")).unwrap();
        fs::write(&manifest, &bytes).unwrap();
        let rows = || {
            let found = discover(root, &AtomicBool::new(false)).unwrap();
            assert!(!found.truncated);
            found.configurations
        };
        let [sibling, marked]: [Configuration; 2] = rows().try_into().unwrap();
        assert_eq!(sibling.name, "ok · dev");
        assert_eq!(marked.name, "web · a\u{feff}b");
        let (run, path) = marked.resolve(root, &tools).unwrap();
        assert_eq!(run.arguments, ["run", "a\u{feff}b"].map(OsString::from));
        let marker = root.join("web/competing-node");
        launch_resolved(&run, &path);
        fs::remove_file(&marker).unwrap();

        bytes.push(b' ');
        for invalid in [
            bytes,
            format!("\u{feff}{json}").into_bytes(),
            format!(" {json}").into_bytes(),
            vec![0xef, 0xbb],
            b"\xef\xbb\xbf{".to_vec(),
        ] {
            fs::write(&manifest, invalid).unwrap();
            assert_eq!(rows(), std::slice::from_ref(&sibling));
            let result = marked
                .resolve(root, &tools)
                .map(|(run, path)| launch_resolved(&run, &path));
            assert!(!marker.exists());
            assert!(result.is_err());
        }

        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "package.json", json);
        fs::remove_file(&manifest).unwrap();
        symlink(outside.path().join("package.json"), &manifest).unwrap();
        let error = marked.resolve(root, &tools).unwrap_err();
        assert_eq!(error.to_string(), "Run path is outside the project");
    }
}
