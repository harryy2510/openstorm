//! Project run discovery and configuration. Discovering or preparing a run never starts a process.

use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

mod discovery;
#[cfg(test)]
mod discovery_cancel;
#[cfg(test)]
mod frame_fields;
#[cfg(test)]
mod name_groups;
mod session;
#[cfg(test)]
mod source_path;
pub use discovery::RunTools;
pub use session::{RunOutput, RunSession, RunStatus, SourceLocation};

const MAX_JSON_BYTES: usize = 1024 * 1024;
const MAX_CANDIDATES: usize = 50_000;
const CONFIG_PATH: &str = ".openstorm/run.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManager {
    #[default]
    Npm,
    Pnpm,
    Bun,
    Yarn,
}

impl PackageManager {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "npm" => Self::Npm,
            "pnpm" => Self::Pnpm,
            "bun" => Self::Bun,
            "yarn" => Self::Yarn,
            _ => return None,
        })
    }

    fn executable(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Bun => "bun",
            Self::Yarn => "yarn",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    PackageScript {
        manager: PackageManager,
        script: String,
    },
    Node {
        file: PathBuf,
    },
    Vitest {
        file: PathBuf,
        line: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Configuration {
    pub name: String,
    /// Project-relative process directory. Use an empty path for the project root.
    pub cwd: PathBuf,
    pub target: Target,
    /// Literal arguments, each in its own entry.
    #[serde(default)]
    pub arguments: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub configurations: Vec<Configuration>,
    pub truncated: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub executable: PathBuf,
    pub cwd: PathBuf,
    pub arguments: Vec<OsString>,
}

#[derive(Default, Deserialize)]
struct Manifest {
    #[serde(rename = "packageManager")]
    manager: Option<String>,
    #[serde(default)]
    scripts: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct VitestManifest {
    version: String,
}

fn read_json_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_JSON_BYTES {
        return Err(invalid(
            "JSON file exceeds the run configuration size limit",
        ));
    }
    Ok(bytes)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_slice(&read_json_bytes(path)?).map_err(io::Error::other)
}

fn read_manifest(path: &Path) -> io::Result<Manifest> {
    let bytes = read_json_bytes(path)?;
    // npm accepts one leading UTF-8 BOM. It still counts toward the raw size limit.
    let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    serde_json::from_slice(json).map_err(io::Error::other)
}

fn checked_relative(path: &Path) -> io::Result<()> {
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(invalid("Run paths must be relative to the project"));
    }
    Ok(())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn within(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    checked_relative(relative)?;
    let path = root.join(relative).canonicalize()?;
    if !path.starts_with(root) {
        return Err(invalid("Run path is outside the project"));
    }
    Ok(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Walked,
    Ancestor,
    Probe,
    Script,
    Candidate,
    Sort,
    Comparison,
    Publish,
}

fn check_cancel(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Run discovery cancelled",
        ));
    }
    Ok(())
}

fn manager_for(
    root: &Path,
    directory: &Path,
    manifests: &BTreeMap<PathBuf, Manifest>,
    cancel: &AtomicBool,
    observe: &mut impl FnMut(Step),
) -> io::Result<PackageManager> {
    let ancestors = directory.ancestors();
    for path in ancestors.take_while(|path| path.starts_with(root)) {
        check_cancel(cancel)?;
        let declared = manifests
            .get(path)
            .and_then(|manifest| manifest.manager.as_deref())
            .and_then(|value| PackageManager::named(value.split('@').next().unwrap_or(value)));
        observe(Step::Ancestor);
        if let Some(manager) = declared {
            return Ok(manager);
        }
        for (name, manager) in [
            ("pnpm-workspace.yaml", PackageManager::Pnpm),
            ("pnpm-lock.yaml", PackageManager::Pnpm),
            ("bun.lock", PackageManager::Bun),
            ("bun.lockb", PackageManager::Bun),
            ("package-lock.json", PackageManager::Npm),
            ("npm-shrinkwrap.json", PackageManager::Npm),
            ("yarn.lock", PackageManager::Yarn),
        ] {
            check_cancel(cancel)?;
            let found = path.join(name).is_file();
            observe(Step::Probe);
            if found {
                return Ok(manager);
            }
        }
    }
    Ok(PackageManager::default())
}

fn is_node_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(OsStr::to_str),
        Some("js" | "cjs" | "mjs" | "ts" | "cts" | "mts")
    ) && !path
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| {
            [".d.ts", ".d.cts", ".d.mts"]
                .iter()
                .any(|ext| name.ends_with(ext))
        })
}

pub fn discover(root: &Path, cancel: &AtomicBool) -> io::Result<Discovery> {
    scan(root, cancel, MAX_CANDIDATES, &mut |_| {})
}

fn scan(
    root: &Path,
    cancel: &AtomicBool,
    limit: usize,
    observe: &mut impl FnMut(Step),
) -> io::Result<Discovery> {
    let root = root.canonicalize()?;
    if !root.is_dir() {
        return Err(invalid("The run project must be a directory"));
    }
    let mut manifests = BTreeMap::new();
    let mut configurations = Vec::new();
    let mut truncated = false;
    let walker = ignore::WalkBuilder::new(&root)
        .require_git(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|kind| kind.is_dir())
                || !storm_workspace::is_excluded_dir(entry.file_name())
        })
        .build();
    for (visited, entry) in walker.enumerate() {
        check_cancel(cancel)?;
        if visited == limit {
            truncated = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if path.file_name() == Some(OsStr::new("package.json")) {
            if let Some(directory) = path.parent()
                && let Ok(manifest) = read_manifest(path)
            {
                manifests.insert(directory.to_path_buf(), manifest);
            }
        } else if is_node_file(path) {
            let file = path.strip_prefix(&root).expect("walked project descendant");
            configurations.push(Configuration {
                name: file.to_string_lossy().into_owned(),
                cwd: PathBuf::new(),
                target: Target::Node { file: file.into() },
                arguments: Vec::new(),
            });
        }
    }
    observe(Step::Walked);
    for (directory, manifest) in &manifests {
        let manager = manager_for(&root, directory, &manifests, cancel, observe)?;
        let cwd = directory
            .strip_prefix(&root)
            .expect("walked project descendant");
        for script in manifest.scripts.keys() {
            check_cancel(cancel)?;
            let valid = valid_script(script);
            observe(Step::Script);
            check_cancel(cancel)?;
            if !valid {
                continue;
            }
            let name = if cwd.as_os_str().is_empty() {
                script.clone()
            } else {
                format!("{} · {script}", cwd.display())
            };
            configurations.push(Configuration {
                name,
                cwd: cwd.into(),
                target: Target::PackageScript {
                    manager,
                    script: script.clone(),
                },
                arguments: Vec::new(),
            });
            observe(Step::Candidate);
        }
    }
    drop(manifests);
    finish(configurations, truncated, cancel, observe)
}

fn finish(
    mut configurations: Vec<Configuration>,
    truncated: bool,
    cancel: &AtomicBool,
    observe: &mut impl FnMut(Step),
) -> io::Result<Discovery> {
    check_cancel(cancel)?;
    observe(Step::Sort);
    order(&mut configurations, cancel, observe)?;
    observe(Step::Publish);
    check_cancel(cancel)?;
    Ok(Discovery {
        configurations,
        truncated,
    })
}

// Merge indices so cancellation can return normally without cloning any strings.
// Check before every output index, including tails. At most one comparison can
// be in flight when the picker closes, regardless of the number of candidates.
fn order(
    items: &mut [Configuration],
    cancel: &AtomicBool,
    observe: &mut impl FnMut(Step),
) -> io::Result<()> {
    let mut indices = Vec::with_capacity(items.len());
    for i in 0..items.len() {
        check_cancel(cancel)?;
        indices.push(i);
    }
    let mut merged = Vec::with_capacity(items.len());
    let mut width = 1;
    while width < items.len() {
        merged.clear();
        for pair in indices.chunks(2 * width) {
            let (mut left, mut right) = pair.split_at(width.min(pair.len()));
            while !left.is_empty() || !right.is_empty() {
                check_cancel(cancel)?;
                let take_left = match (left.first(), right.first()) {
                    (Some(&a), Some(&b)) => {
                        let a = &items[a];
                        let b = &items[b];
                        let first = (&a.name, &a.cwd) <= (&b.name, &b.cwd);
                        observe(Step::Comparison);
                        first
                    }
                    _ => right.is_empty(),
                };
                let run = if take_left { &mut left } else { &mut right };
                merged.push(run[0]);
                *run = &run[1..];
            }
        }
        std::mem::swap(&mut indices, &mut merged);
        width *= 2;
    }

    // indices[destination] names the source. Follow each cycle, marking each
    // slot fixed as we move its source into place.
    for start in 0..indices.len() {
        check_cancel(cancel)?;
        let mut slot = start;
        while indices[slot] != start {
            check_cancel(cancel)?;
            let source = indices[slot];
            items.swap(slot, source);
            indices[slot] = slot;
            slot = source;
        }
        indices[slot] = slot;
    }
    Ok(())
}

fn valid_script(script: &str) -> bool {
    !script.is_empty() && !script.starts_with('-') && !script.contains('\0')
}

impl Configuration {
    fn validate(&self) -> io::Result<()> {
        checked_relative(&self.cwd)?;
        if self.name.trim().is_empty() || self.arguments.iter().any(|arg| arg.contains('\0')) {
            return Err(invalid("A run needs a name and valid arguments"));
        }
        match &self.target {
            Target::Node { file } if is_node_file(file) => checked_relative(file),
            Target::Vitest { file, line } if *line > 0 => checked_relative(file),
            Target::PackageScript { script, .. } if valid_script(script) => Ok(()),
            _ => Err(invalid("Invalid run target")),
        }
    }

    pub fn invocation(&self, root: &Path, search_path: &OsStr) -> io::Result<Invocation> {
        self.prepare(root, |program| {
            path_executable(program, search_path).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("{program} was not found on PATH"),
                )
            })
        })
    }

    fn prepare(
        &self,
        root: &Path,
        resolve: impl FnOnce(&str) -> io::Result<PathBuf>,
    ) -> io::Result<Invocation> {
        self.validate()?;
        let root = root.canonicalize()?;
        let mut cwd = within(&root, &self.cwd)?;
        if !cwd.is_dir() {
            return Err(invalid("The run working directory must be a directory"));
        }
        let (program, mut arguments) = match &self.target {
            Target::PackageScript { manager, script } => {
                let manifest_path = self.cwd.join("package.json");
                let manifest = read_manifest(&within(&root, &manifest_path)?)?;
                if !manifest.scripts.contains_key(script) {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "Package script no longer exists",
                    ));
                }
                let mut arguments = vec![OsString::from("run"), OsString::from(script)];
                if *manager == PackageManager::Npm && !self.arguments.is_empty() {
                    arguments.push(OsString::from("--"));
                }
                (manager.executable(), arguments)
            }
            Target::Node { file } => {
                let file = within(&root, file)?;
                if !file.is_file() {
                    return Err(invalid("The Node target must be a file"));
                }
                ("node", vec![file.into_os_string()])
            }
            Target::Vitest { file, line } => {
                let file = within(&root, file)?;
                if !file.is_file() || !file.starts_with(&cwd) {
                    return Err(invalid("The Vitest file must be inside the run directory"));
                }
                let package = file
                    .ancestors()
                    .skip(1)
                    .take_while(|path| path.starts_with(&cwd))
                    .find(|path| path.join("package.json").is_file());
                if let Some(package) = package {
                    cwd = package.to_path_buf();
                }
                let runner = vitest_runner(&root, &cwd)?;
                let mut selection = file.into_os_string();
                selection.push(format!(":{line}"));
                (
                    "node",
                    vec![runner.into_os_string(), OsString::from("run"), selection],
                )
            }
        };
        arguments.extend(self.arguments.iter().map(OsString::from));
        let executable = resolve(program)?;
        Ok(Invocation {
            executable,
            cwd,
            arguments,
        })
    }
}

fn vitest_runner(root: &Path, cwd: &Path) -> io::Result<PathBuf> {
    let runner = cwd
        .ancestors()
        .take_while(|path| path.starts_with(root))
        .map(|path| path.join("node_modules/vitest/vitest.mjs"))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Install Vitest in this project to run its tests",
            )
        })?;
    let runner = within(root, runner.strip_prefix(root).map_err(io::Error::other)?)?;
    let package = runner
        .parent()
        .ok_or_else(|| invalid("Missing Vitest package"))?;
    let manifest: VitestManifest = read_json(&package.join("package.json"))?;
    if !manifest
        .version
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major >= 3)
    {
        return Err(invalid("Running a test by line requires Vitest 3 or later"));
    }
    Ok(runner)
}

pub fn path_executable(program: &str, search_path: &OsStr) -> Option<PathBuf> {
    env::split_paths(search_path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(program))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

pub fn load(root: &Path) -> io::Result<Vec<Configuration>> {
    let root = root.canonicalize()?;
    let path = match within(&root, Path::new(CONFIG_PATH)) {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let configurations: Vec<Configuration> = read_json(&path)?;
    for configuration in &configurations {
        configuration.validate()?;
    }
    Ok(configurations)
}

pub fn save(root: &Path, configurations: &[Configuration]) -> io::Result<()> {
    for configuration in configurations {
        configuration.validate()?;
    }
    let mut bytes = serde_json::to_vec_pretty(configurations)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_JSON_BYTES {
        return Err(invalid("Run configurations exceed the size limit"));
    }
    let root = root.canonicalize()?;
    let relative = Path::new(CONFIG_PATH);
    let parent = relative.parent().expect("settings path has a parent");
    match fs::create_dir(root.join(parent)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let directory = within(&root, parent)?;
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist(directory.join(relative.file_name().expect("settings file name")))?;
    Ok(())
}
