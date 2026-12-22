use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use storm_analysis::{IndexError, ProjectIndex, analyze};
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
fn move_preview_updates_aliases_reexports_and_relative_imports() {
    let fixture = Fixture::new("move-imports");
    fixture.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@/*":["./src/*"]}}}"#,
    );
    fixture.write("src/value.ts", "export const value = 42;");
    let moved = fixture.write(
        "src/old/answer.model.ts",
        "import { value } from '../value.js'; export const answer = value;",
    );
    let importer = fixture.write(
        "src/main.ts",
        "import { answer } from '@/old/answer.model'; export const app = answer;",
    );
    let reexporter = fixture.write(
        "src/reexport.ts",
        "export { answer } from './old/answer.model.js';",
    );
    let deep = fixture.write("src/new/nested/keep.ts", "");
    let destination = deep.with_file_name("answer.model.ts");
    let cancel = AtomicBool::new(false);
    let index = ProjectIndex::build(&fixture.0, &cancel).unwrap();
    let edits = index
        .move_imports(&moved, &destination, &Default::default(), &cancel)
        .unwrap();
    assert_eq!(edits[&moved][0].0.text, "'../value.js'");
    assert_eq!(edits[&moved][0].1, "'../../value.js'");
    assert_eq!(edits[&importer][0].1, "'./new/nested/answer.model'");
    assert_eq!(edits[&reexporter][0].1, "'./new/nested/answer.model.js'");
    assert!(!destination.exists());
    fs::write(&destination, "existing file").unwrap();
    assert!(
        index
            .move_imports(&moved, &destination, &Default::default(), &cancel)
            .unwrap_err()
            .contains("already exists")
    );
    assert_eq!(fs::read_to_string(destination).unwrap(), "existing file");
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

#[test]
fn resolves_aliased_reexports_and_ignores_shadowing() {
    let fixture = Fixture::new("aliased-reexports");
    let definition = "const title = '🚀'; export const answer = 42;";
    let source = "import {value as local} from '@app/public';\n\
                  const icon = '🚀'; console.log(local);\n\
                  function show(local: string) { return local; }";
    let provider = fixture.write("provider.ts", definition);
    let consumer = fixture.write("consumer.ts", source);
    fixture.write("public.ts", "export {answer as value} from './provider';");
    fixture.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@app/*":["./*"]}}}"#,
    );
    let cancel = AtomicBool::default();
    let index = ProjectIndex::build(&fixture.0, &cancel)
        .unwrap()
        .navigation();
    let live = analyze(&consumer, source).unwrap();
    let reference = source.find("log(local").unwrap() + "log(".len();
    let result = index
        .definition(&consumer, &live, reference as u32, &cancel)
        .unwrap();
    assert_eq!(result.path, provider);
    assert_eq!(
        &definition[result.name.range.start as usize..result.name.range.end as usize],
        "answer"
    );
    let inner_ref = source.rfind("local").unwrap();
    let inner = index
        .definition(&consumer, &live, inner_ref as u32, &cancel)
        .unwrap();
    assert_eq!(inner.path, consumer);
    assert_eq!(
        inner.name.range.start as usize,
        source.find("local: string").unwrap()
    );
    let usages = index.usages(
        &provider,
        &analyze(&provider, definition).unwrap(),
        result.name.range.start,
        &cancel,
    );
    assert_eq!(
        usages
            .iter()
            .filter(|usage| usage.path == consumer)
            .map(|usage| usage.name.range.start as usize)
            .collect::<Vec<_>>(),
        [reference]
    );
}

#[test]
fn cold_imports_preserve_each_request_and_snapshots_survive_retargeting() {
    let fixture = Fixture::new("cold-edges");
    let source = "import { x } from './z'; import './z.js'; export const y = x;";
    let app = fixture.write("app.ts", source);
    let old = fixture.write("z.ts", "export const x = 1;");
    let new = fixture.write("other.ts", "export const x = 2;");
    let cancel = AtomicBool::default();
    let mut index = ProjectIndex::build(&fixture.0, &cancel).unwrap();
    let before = index.navigation();
    let facts = index.facts(&app).unwrap();
    assert_eq!(
        index
            .imports(&app)
            .iter()
            .map(|edge| (edge.specifier.text.as_str(), &edge.target))
            .collect::<Vec<_>>(),
        [("./z", &old), ("./z.js", &old)]
    );
    assert_eq!(index.dependents(&old).collect::<Vec<_>>(), [&app]);

    fixture.write("app.ts", "import './other';");
    let change = FileChange {
        path: app.clone(),
        kind: ChangeKind::Modified,
    };
    index.apply_changes(&[change], &cancel).unwrap();
    assert_eq!(index.imports(&app).len(), 1);
    assert_eq!(index.imports(&app)[0].target, new);
    assert_eq!(index.dependents(&old).count(), 0);
    assert_eq!(index.dependents(&new).collect::<Vec<_>>(), [&app]);
    let reference = source.rfind('x').unwrap() as u32;
    let definition = before.definition(&app, &facts, reference, &cancel).unwrap();
    assert_eq!(definition.path, old);
}

#[test]
fn analysis_unknown_modified() {
    let fixture = Fixture::new("unknown-modified");
    let app = fixture.write("main.ts", "import './src/new.js';");
    fixture.write("src/.gitignore", "private/\n!private/open.ts\nnew.ts\n");
    fixture.write("src/.ignore", "local.ts\n");
    let cancel = AtomicBool::default();
    let mut index = ProjectIndex::build(&fixture.0, &cancel).unwrap();
    let before = index.snapshot();
    assert!(index.imports(&app).is_empty());

    let modified = |path: &Path| FileChange {
        path: path.to_owned(),
        kind: ChangeKind::Modified,
    };
    let replaced = |path: &Path| {
        storm_workspace::coalesce(vec![
            FileChange {
                path: path.to_owned(),
                kind: ChangeKind::Removed,
            },
            FileChange {
                path: path.to_owned(),
                kind: ChangeKind::Created,
            },
        ])
    };
    for name in [
        "src/private/open.ts",
        "src/local.ts",
        "src/new.ts",
        "src/node_modules/dependency.ts",
        "dist/bundle.js",
    ] {
        let path = fixture.write(name, "export const hidden = 1;");
        for batch in [vec![modified(&path)], replaced(&path)] {
            assert_eq!(batch, [modified(&path)]);
            assert_eq!(index.apply_changes(&batch, &cancel).unwrap(), 0);
            assert!(Arc::ptr_eq(&before, &index.snapshot()));
            assert!(index.facts(&path).is_none());
        }
    }

    // Only the source event arrives after the rule change.
    fixture.write("src/.gitignore", "private/\n");
    let added = fixture.write("src/new.ts", "export const current = 1;");
    let batch = replaced(&added);
    assert!(matches!(
        index.apply_changes(&batch, &AtomicBool::new(true)),
        Err(IndexError::Cancelled)
    ));
    assert!(Arc::ptr_eq(&before, &index.snapshot()));
    assert_eq!(index.revision(), 0);
    assert!(index.imports(&app).is_empty());
    assert_eq!(index.apply_changes(&batch, &cancel).unwrap(), 1);
    assert_eq!(index.imports(&app)[0].target, added);
    assert_eq!(index.symbols("current")[0].0, added);
    assert!(index.symbols("hidden").is_empty());

    // A rescan would also pick up the unrelated, unannounced file.
    let other = fixture.write("other.ts", "export const other = 1;");
    fs::write(&added, "export const saved = 2;").unwrap();
    let save = [modified(&added)];
    assert_eq!(index.apply_changes(&save, &cancel).unwrap(), 2);
    assert_eq!(index.symbols("saved")[0].0, added);
    assert_eq!(index.file_revision(&app), Some(2));
    assert!(index.facts(&other).is_none());
}
