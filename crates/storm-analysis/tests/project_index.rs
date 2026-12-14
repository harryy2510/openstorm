use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use storm_analysis::{IndexError, ProjectIndex};
use storm_workspace::{ChangeKind, FileChange, FileWatcher};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "openstorm-project-index-{}-{name}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn react_tsconfig_aliases_and_incremental_watch_updates() {
    use std::{sync::mpsc, time::Duration};

    let fixture = Fixture::new("react");
    fixture.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
    );
    let widget = fixture.write(
        "src/widget.tsx",
        "export function Widget() { return <div/>; }",
    );
    let app = fixture.write(
        "src/app.tsx",
        "import { Widget } from '@/widget'; export const App = () => <Widget/>;",
    );
    let other = fixture.write("src/other.ts", "export const other = 1;");
    let page = fixture.write("src/page.ts", "export { App } from './app';");
    fixture.write(".gitignore", "excluded/\n");
    fixture.write("excluded/no.ts", "export const excluded = 1;");
    let cancel = AtomicBool::new(false);
    let mut index = ProjectIndex::build(&fixture.0, &cancel).unwrap();
    assert_eq!(index.imports(&app)[0].target, widget);
    assert_eq!(index.dependents(&widget).collect::<Vec<_>>(), [&app]);
    assert_eq!(index.symbols("Widget").len(), 2);
    assert!(index.symbols("excluded").is_empty());
    let stale_widget = index.facts(&widget).unwrap();
    let other_facts = index.facts(&other).unwrap();

    let (sender, receiver) = mpsc::channel();
    let mut watcher = FileWatcher::new(move |changes| {
        let _ = sender.send(changes);
    })
    .unwrap();
    watcher.watch(&fixture.0, true).unwrap();
    fs::write(&widget, "export function Renamed() { return <div/>; }").unwrap();
    while index.revision() == 0 {
        let changes = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        index.apply_changes(&changes, &cancel).unwrap();
    }
    assert_eq!(index.symbols("Renamed")[0].0, widget);
    assert!(!Arc::ptr_eq(&stale_widget, &index.facts(&widget).unwrap()));
    assert!(Arc::ptr_eq(&other_facts, &index.facts(&other).unwrap()));
    assert_eq!(index.dependents(&widget).collect::<Vec<_>>(), [&app]);
    assert_eq!(index.file_revision(&widget), Some(1));
    assert_eq!(index.file_revision(&app), Some(1));
    assert_eq!(index.file_revision(&page), Some(1));
    assert_eq!(index.file_revision(&other), Some(0));
}

#[test]
#[cfg(unix)]
fn pnpm_symlinks_resolve_only_imported_package_declarations() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("pnpm");
    fixture.write("pnpm-workspace.yaml", "packages:\n  - packages/*\n");
    let package = "node_modules/.pnpm/ui@1.0.0/node_modules/ui";
    fixture.write(
        &format!("{package}/package.json"),
        r#"{
        "name":"ui","exports":{".":{"types":"./index.d.ts","default":"./index.js"}}
    }"#,
    );
    fixture.write(&format!("{package}/index.js"), "export const Box = 1;");
    let declaration = fixture.write(
        &format!("{package}/index.d.ts"),
        "export declare const Box: number;",
    );
    fixture.write(
        &format!("{package}/other.d.ts"),
        "export declare const NeverImported: number;",
    );
    fs::create_dir_all(fixture.0.join("packages/app/node_modules")).unwrap();
    symlink(
        fixture.0.join(package),
        fixture.0.join("packages/app/node_modules/ui"),
    )
    .unwrap();
    let app = fixture.write(
        "packages/app/main.ts",
        "import { Box } from 'ui'; export const Widget = Box;",
    );
    let index = ProjectIndex::build(&fixture.0, &AtomicBool::new(false)).unwrap();
    assert_eq!(index.imports(&app)[0].target, declaration);
    assert!(index.symbols("NeverImported").is_empty());
    assert_eq!(index.dependents(&declaration).collect::<Vec<_>>(), [&app]);
}

#[test]
fn cancelled_batch_keeps_the_current_revision_and_directory_renames_refresh_edges() {
    let fixture = Fixture::new("rename");
    let app = fixture.write(
        "src/main.ts",
        "import { x } from './old/lib.js'; export const y = x;",
    );
    let previous = fixture.write("src/old/lib.ts", "export const x = 1;");
    let cancel = AtomicBool::new(false);
    let mut index = ProjectIndex::build(&fixture.0, &cancel).unwrap();
    assert_eq!(index.imports(&app)[0].target, previous);

    let old = fixture.0.join("src/old");
    let new = fixture.0.join("src/new");
    fs::rename(&old, &new).unwrap();
    let changes = [
        FileChange {
            path: old,
            kind: ChangeKind::Removed,
        },
        FileChange {
            path: new.clone(),
            kind: ChangeKind::Created,
        },
    ];
    assert!(matches!(
        index.apply_changes(&changes, &AtomicBool::new(true)),
        Err(IndexError::Cancelled)
    ));
    assert_eq!(index.revision(), 0);
    assert_eq!(index.imports(&app)[0].target, previous);
    assert_eq!(index.apply_changes(&changes, &cancel).unwrap(), 1);
    assert!(index.imports(&app).is_empty());
    assert_eq!(
        index
            .symbols("x")
            .iter()
            .map(|(path, _)| path.as_path())
            .collect::<Vec<_>>(),
        [&app as &Path, &new.join("lib.ts")]
    );
}
