use std::path::Path;

use storm_analysis::{FileFacts, ImportedName, analyze};

fn facts(path: &str, text: &str) -> FileFacts {
    analyze(Path::new(path), text).unwrap()
}

#[test]
fn shadowed_references_point_to_their_own_binding_and_scope() {
    let source = "let café = 0; function f() { let café = 1; café++; } café;";
    let output = facts("a.ts", source);
    assert!(
        output.syntax_errors.is_empty(),
        "{:?}",
        output.syntax_errors
    );
    let bindings: Vec<_> = output
        .bindings
        .iter()
        .filter(|binding| binding.name.text == "café")
        .collect();
    let [outer, inner] = bindings.as_slice() else {
        panic!("expected both café declarations");
    };
    assert_eq!(output.scopes[inner.scope.0].parent, Some(outer.scope));
    let last = source.rfind("café").unwrap() as u32;
    assert_eq!(outer.references.len(), 1);
    assert_eq!(outer.references[0].range, last..last + 5);
    assert_eq!(inner.references.len(), 1);
    assert!(inner.references[0].read && inner.references[0].write);
    assert_eq!(inner.references[0].scope, inner.scope);
    for declaration in [outer, inner] {
        let span = &declaration.name.range;
        assert_eq!(&source[span.start as usize..span.end as usize], "café");
        assert!(declaration.declaration.start <= span.start);
        assert!(declaration.declaration.end >= span.end);
    }
}

#[test]
fn jsx_uses_the_local_component_in_tsx_and_javascript() {
    let source = "const Widget = () => null; const view = <Widget />;";
    for path in ["a.tsx", "a.jsx"] {
        let output = facts(path, source);
        assert!(
            output.syntax_errors.is_empty(),
            "{:?}",
            output.syntax_errors
        );
        let widget = output
            .bindings
            .iter()
            .find(|binding| binding.name.text == "Widget")
            .unwrap();
        let start = source.rfind("Widget").unwrap() as u32;
        assert_eq!(widget.references[0].range, start..start + 6);
    }
    assert!(
        facts("a.js", "export const x = 1;")
            .syntax_errors
            .is_empty()
    );
}

#[test]
fn esm_distinguishes_aliases_type_only_and_side_effect_requests() {
    let output = facts(
        "a.ts",
        "import './setup'; import type {Model as Local} from './types'; export { type Local as Public }; export * from './extra';",
    );
    assert!(
        output.syntax_errors.is_empty(),
        "{:?}",
        output.syntax_errors
    );
    assert_eq!(
        output
            .requests
            .iter()
            .map(|request| request.specifier.text.as_str())
            .collect::<Vec<_>>(),
        ["./setup", "./types", "./extra"]
    );
    let [import] = output.imports.as_slice() else {
        panic!("expected only one import with a binding");
    };
    assert_eq!(import.local.text, "Local");
    assert!(matches!(&import.imported, ImportedName::Named(name) if name.text == "Model"));
    assert!(import.type_only);
    assert_eq!(output.exports[0].exported.as_ref().unwrap().text, "Public");
    assert!(output.exports[0].type_only);
    assert_eq!(
        output.exports[1].imported,
        Some(ImportedName::AllExceptDefault)
    );
}

#[test]
fn invalid_source_preserves_diagnostics_and_never_uses_an_unsupported_parser() {
    let recoverable = facts("a.ts", "const a = 1; let a = 2;");
    assert!(!recoverable.fatal_syntax_error);
    assert!(!recoverable.syntax_errors.is_empty());
    assert!(
        recoverable
            .bindings
            .iter()
            .any(|binding| binding.name.text == "a")
    );

    let fatal = facts("a.ts", "const a = \"");
    assert!(fatal.fatal_syntax_error);
    assert!(fatal.bindings.is_empty());
    assert!(!fatal.syntax_errors.is_empty());
    assert!(analyze(Path::new("index.html"), "").is_none());
}
