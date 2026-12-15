//! Owned, file-local facts for the OpenStorm project index.

use std::{ops::Range, path::Path};

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_semantic::{SemanticBuilder, SymbolFlags};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::module_record::{
    ExportExportName, ExportImportName, ExportLocalName, ImportImportName, NameSpan,
};

mod extract;
mod move_imports;
mod navigation;
mod optimize_imports;
mod project;
mod rename;
mod vitest;

pub use extract::{ExtractKind, extract_expression};
pub use move_imports::ImportMoveEdits;
pub use navigation::{NavigationSnapshot, SymbolLocation};
pub use optimize_imports::optimize_imports;
pub use project::{IndexError, ProjectIndex, ResolvedImport};
pub use rename::{rename_binding, valid_rename_name};
pub use vitest::TestDeclaration;
pub mod lint;

pub fn is_supported(path: &Path) -> bool {
    SourceType::from_path(path).is_ok()
}

/// UTF-8 byte offsets into the analyzed source.
pub type ByteRange = Range<u32>;

/// A file-local index into [`FileFacts::scopes`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScopeId(pub usize);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    pub parent: Option<ScopeId>,
    pub range: ByteRange,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Name {
    pub text: String,
    pub range: ByteRange,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reference {
    pub range: ByteRange,
    pub scope: ScopeId,
    pub read: bool,
    pub write: bool,
    pub type_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    pub name: Name,
    pub scope: ScopeId,
    /// Full declaration span, suitable for file structure. The name span is the jump target.
    pub declaration: ByteRange,
    pub flags: SymbolFlags,
    pub references: Vec<Reference>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ModuleRequest {
    pub specifier: Name,
    pub statement: ByteRange,
    pub is_import: bool,
    pub type_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportedName {
    Named(Name),
    Default(ByteRange),
    Namespace,
    AllExceptDefault,
    Source(ByteRange),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Import {
    pub source: Name,
    pub local: Name,
    pub imported: ImportedName,
    pub statement: ByteRange,
    pub type_only: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Export {
    pub source: Option<Name>,
    pub local: Option<Name>,
    pub imported: Option<ImportedName>,
    pub exported: Option<Name>,
    pub statement: ByteRange,
    pub type_only: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FileFacts {
    pub scopes: Vec<Scope>,
    pub bindings: Vec<Binding>,
    pub requests: Vec<ModuleRequest>,
    pub imports: Vec<Import>,
    pub exports: Vec<Export>,
    pub tests: Vec<TestDeclaration>,
    /// Fatal syntax errors leave the fact lists empty. Recoverable errors can retain facts.
    pub fatal_syntax_error: bool,
    /// Parse and semantic syntax diagnostic messages.
    pub syntax_errors: Vec<String>,
    outline: Vec<usize>,
}

impl FileFacts {
    /// The top-level declaration enclosing a byte in the source.
    pub fn enclosing_declaration(&self, byte: u32) -> Option<&Binding> {
        let candidate = self
            .outline
            .partition_point(|index| self.bindings[*index].declaration.start <= byte)
            .checked_sub(1)?;
        let binding = &self.bindings[self.outline[candidate]];
        binding.declaration.contains(&byte).then_some(binding)
    }
}

/// Analyze a supported file off the UI thread. The facts retain no source or arena references.
/// An unsupported extension returns `None`.
pub fn analyze(path: &Path, text: &str) -> Option<FileFacts> {
    let source_type = SourceType::from_path(path).ok()?;
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, text, source_type).parse();
    let mut facts = FileFacts {
        fatal_syntax_error: parsed.fatal_error,
        syntax_errors: parsed.diagnostics.iter().map(ToString::to_string).collect(),
        ..FileFacts::default()
    };
    if parsed.fatal_error {
        return Some(facts);
    }

    let built = SemanticBuilder::new()
        .with_build_nodes(true)
        .with_check_syntax_error(true)
        .build(&parsed.program);
    facts
        .syntax_errors
        .extend(built.diagnostics.iter().map(ToString::to_string));
    let semantic = built.semantic;
    let scoping = semantic.scoping();
    facts.scopes = scoping
        .scope_descendants_from_root()
        .map(|id| Scope {
            parent: scoping.scope_parent_id(id).map(|id| ScopeId(id.index())),
            range: byte_range(semantic.nodes().get_node(scoping.get_node_id(id)).span()),
        })
        .collect();
    facts.bindings = scoping
        .symbol_ids()
        .map(|id| Binding {
            name: Name {
                text: scoping.symbol_name(id).to_owned(),
                range: byte_range(scoping.symbol_span(id)),
            },
            scope: ScopeId(semantic.symbol_scope(id).index()),
            declaration: byte_range(semantic.symbol_declaration(id).span()),
            flags: scoping.symbol_flags(id),
            references: semantic
                .symbol_references(id)
                .map(|reference| Reference {
                    range: byte_range(semantic.reference_span(reference)),
                    scope: ScopeId(reference.scope_id().index()),
                    read: reference.is_read(),
                    write: reference.is_write(),
                    type_only: reference.is_type(),
                })
                .collect(),
        })
        .collect();

    facts.outline = facts
        .bindings
        .iter()
        .enumerate()
        .filter(|(_, binding)| binding.scope == ScopeId(0) && !binding.flags.is_import())
        .map(|(index, _)| index)
        .collect();
    facts.outline.sort_by_key(|index| {
        let span = &facts.bindings[*index].declaration;
        (span.start, span.end)
    });

    let module = &parsed.module_record;
    for (specifier, requests) in &module.requested_modules {
        facts
            .requests
            .extend(requests.iter().map(|request| ModuleRequest {
                specifier: Name {
                    text: specifier.to_string(),
                    range: byte_range(request.span),
                },
                statement: byte_range(request.statement_span),
                is_import: request.is_import,
                type_only: request.is_type,
            }));
    }
    facts
        .requests
        .sort_by_key(|request| request.statement.start);
    facts.imports = module
        .import_entries
        .iter()
        .map(|entry| Import {
            source: name(&entry.module_request),
            local: name(&entry.local_name),
            imported: match &entry.import_name {
                ImportImportName::Name(value) => ImportedName::Named(name(value)),
                ImportImportName::Default(span) => ImportedName::Default(byte_range(*span)),
                ImportImportName::NamespaceObject => ImportedName::Namespace,
                ImportImportName::Source(span) => ImportedName::Source(byte_range(*span)),
            },
            statement: byte_range(entry.statement_span),
            type_only: entry.is_type,
        })
        .collect();
    facts.exports = module
        .local_export_entries
        .iter()
        .chain(&module.indirect_export_entries)
        .chain(&module.star_export_entries)
        .map(|entry| Export {
            source: entry.module_request.as_ref().map(name),
            local: match &entry.local_name {
                ExportLocalName::Name(value) | ExportLocalName::Default(value) => Some(name(value)),
                ExportLocalName::Null => None,
            },
            imported: match &entry.import_name {
                ExportImportName::Name(value) => Some(ImportedName::Named(name(value))),
                ExportImportName::All => Some(ImportedName::Namespace),
                ExportImportName::AllButDefault => Some(ImportedName::AllExceptDefault),
                ExportImportName::Source(span) => Some(ImportedName::Source(byte_range(*span))),
                ExportImportName::Null => None,
            },
            exported: match &entry.export_name {
                ExportExportName::Name(value) => Some(name(value)),
                ExportExportName::Default(span) => Some(Name {
                    text: "default".to_owned(),
                    range: byte_range(*span),
                }),
                ExportExportName::Null => None,
            },
            statement: byte_range(entry.statement_span),
            type_only: entry.is_type,
        })
        .collect();
    facts.exports.sort_by_key(|export| export.statement.start);
    facts.tests = vitest::declarations(path, text, &semantic, &facts.imports);
    Some(facts)
}

fn name(value: &NameSpan<'_>) -> Name {
    Name {
        text: value.name.to_string(),
        range: byte_range(value.span),
    }
}

fn byte_range(span: Span) -> ByteRange {
    span.start..span.end
}
