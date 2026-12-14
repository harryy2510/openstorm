use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{Binding, FileFacts, ImportedName, Name, ScopeId, project::ResolvedImport};

const MAX_HOPS: usize = 128;
const MAX_RESULTS: usize = 1000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SymbolLocation {
    pub path: PathBuf,
    pub name: Name,
}

/// A point-in-time view of project facts and resolved module specifiers.
#[derive(Clone, Default)]
pub struct NavigationSnapshot {
    pub(crate) files: Arc<BTreeMap<PathBuf, Arc<FileFacts>>>,
    pub(crate) outgoing: Arc<BTreeMap<PathBuf, Vec<ResolvedImport>>>,
    pub(crate) incoming: Arc<BTreeMap<PathBuf, BTreeSet<PathBuf>>>,
}

impl FileFacts {
    /// Oxc associates each reference with its binding, including shadowed names.
    fn binding_at(&self, byte: u32) -> Option<&Binding> {
        self.bindings
            .iter()
            .find(|binding| {
                binding.name.range.contains(&byte)
                    || binding
                        .references
                        .iter()
                        .any(|reference| reference.range.contains(&byte))
            })
            .or_else(|| {
                self.bindings.iter().find(|binding| {
                    binding.name.range.end == byte
                        || binding
                            .references
                            .iter()
                            .any(|reference| reference.range.end == byte)
                })
            })
    }
}

impl NavigationSnapshot {
    /// Prefer the live source's facts. No analyzer result is retained in the editor.
    pub fn definition(
        &self,
        path: &Path,
        live: &FileFacts,
        byte: u32,
        cancelled: &AtomicBool,
    ) -> Option<SymbolLocation> {
        let query = Query {
            graph: self,
            live_path: path,
            live,
            cancelled,
        };
        let binding = live.binding_at(byte)?;
        query.resolve_binding(path, live, binding, &mut BTreeSet::new())
    }

    pub fn usages(
        &self,
        path: &Path,
        live: &FileFacts,
        byte: u32,
        cancelled: &AtomicBool,
    ) -> Vec<SymbolLocation> {
        let query = Query {
            graph: self,
            live_path: path,
            live,
            cancelled,
        };
        let Some(binding) = live.binding_at(byte) else {
            return Vec::new();
        };
        let definition = query.resolve_binding(path, live, binding, &mut BTreeSet::new());
        let mut results = Vec::new();
        query.collect_references(path, binding, &mut results);
        let Some(definition) = definition else {
            return results;
        };
        let Some(declaration) = query.facts(&definition.path).and_then(|facts| {
            facts
                .bindings
                .iter()
                .find(|binding| binding.name == definition.name)
        }) else {
            return results;
        };
        if definition.path != path || declaration.name != binding.name {
            query.collect_references(&definition.path, declaration, &mut results);
        }
        if declaration.scope != ScopeId(0) {
            return results;
        }
        let mut pending = vec![definition.path.clone()];
        let mut seen = BTreeSet::new();
        while let Some(file) = pending.pop() {
            if cancelled.load(Ordering::Acquire) || results.len() == MAX_RESULTS {
                break;
            }
            if !seen.insert(file.clone()) {
                continue;
            }
            if let Some(dependents) = self.incoming.get(&file) {
                pending.extend(dependents.iter().cloned());
            }
            if let Some(facts) = query.facts(&file) {
                for alias in facts
                    .bindings
                    .iter()
                    .filter(|binding| binding.flags.is_import())
                {
                    if query
                        .resolve_binding(&file, facts, alias, &mut BTreeSet::new())
                        .as_ref()
                        == Some(&definition)
                    {
                        query.collect_references(&file, alias, &mut results);
                    }
                }
            }
        }
        results.sort_by(|left, right| {
            (&left.path, left.name.range.start).cmp(&(&right.path, right.name.range.start))
        });
        results.dedup();
        results
    }
}

struct Query<'a> {
    graph: &'a NavigationSnapshot,
    live_path: &'a Path,
    live: &'a FileFacts,
    cancelled: &'a AtomicBool,
}

impl Query<'_> {
    fn facts(&self, path: &Path) -> Option<&FileFacts> {
        if path == self.live_path {
            return Some(self.live);
        }
        self.graph.files.get(path).map(Arc::as_ref)
    }

    fn target(&self, path: &Path, specifier: &str) -> Option<&Path> {
        self.graph
            .outgoing
            .get(path)?
            .iter()
            .find(|request| request.specifier.text == specifier)
            .map(|request| request.target.as_path())
    }

    fn resolve_binding(
        &self,
        path: &Path,
        facts: &FileFacts,
        binding: &Binding,
        visited: &mut BTreeSet<(PathBuf, String)>,
    ) -> Option<SymbolLocation> {
        if !binding.flags.is_import() {
            return Some(SymbolLocation {
                path: path.to_path_buf(),
                name: binding.name.clone(),
            });
        }
        let import = facts
            .imports
            .iter()
            .find(|entry| entry.local == binding.name)?;
        let target = self.target(path, &import.source.text)?;
        self.resolve_export(target, imported_name(&import.imported)?, visited)
    }

    fn resolve_export(
        &self,
        path: &Path,
        requested: &str,
        visited: &mut BTreeSet<(PathBuf, String)>,
    ) -> Option<SymbolLocation> {
        if self.cancelled.load(Ordering::Acquire)
            || visited.len() == MAX_HOPS
            || !visited.insert((path.to_path_buf(), requested.to_owned()))
        {
            return None;
        }
        let facts = self.facts(path)?;
        if let Some(export) = facts.exports.iter().find(|entry| {
            entry
                .exported
                .as_ref()
                .is_some_and(|name| name.text == requested)
        }) {
            if let Some(source) = &export.source {
                let target = self.target(path, &source.text)?;
                let name = imported_name(export.imported.as_ref()?)?;
                return self.resolve_export(target, name, visited);
            }
            let local = export.local.as_ref()?;
            let binding = facts
                .bindings
                .iter()
                .find(|binding| binding.scope == ScopeId(0) && binding.name.text == local.text)?;
            return self.resolve_binding(path, facts, binding, visited);
        }
        if requested == "default" {
            return None;
        }
        let mut resolved = None;
        for export in &facts.exports {
            if export.imported != Some(ImportedName::AllExceptDefault) {
                continue;
            }
            let Some(target) = export
                .source
                .as_ref()
                .and_then(|source| self.target(path, &source.text))
            else {
                continue;
            };
            if let Some(definition) = self.resolve_export(target, requested, visited) {
                if resolved
                    .as_ref()
                    .is_some_and(|previous| previous != &definition)
                {
                    return None;
                }
                resolved = Some(definition);
            }
        }
        resolved
    }

    fn collect_references(
        &self,
        path: &Path,
        binding: &Binding,
        results: &mut Vec<SymbolLocation>,
    ) {
        for reference in binding
            .references
            .iter()
            .take(MAX_RESULTS.saturating_sub(results.len()))
        {
            results.push(SymbolLocation {
                path: path.to_path_buf(),
                name: Name {
                    text: binding.name.text.clone(),
                    range: reference.range.clone(),
                },
            });
        }
    }
}

fn imported_name(name: &ImportedName) -> Option<&str> {
    match name {
        ImportedName::Named(name) => Some(&name.text),
        ImportedName::Default(_) => Some("default"),
        _ => None,
    }
}
