use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use super::{Configuration, Invocation, invalid, is_executable};

/// A snapshot for one launch. Tests can substitute isolated platform directories.
#[derive(Clone, Debug)]
pub struct RunTools {
    pub path: Option<OsString>,
    pub node: Option<PathBuf>,
    pub fallback: Vec<PathBuf>,
}

impl RunTools {
    pub fn new(path: Option<OsString>, node: Option<OsString>) -> Self {
        let fallback = if cfg!(target_os = "macos") {
            vec!["/opt/homebrew/bin".into(), "/usr/local/bin".into()]
        } else {
            Vec::new()
        };
        Self {
            path,
            node: node.map(PathBuf::from),
            fallback,
        }
    }

    fn directories(&self) -> Vec<PathBuf> {
        self.path
            .iter()
            .flat_map(env::split_paths)
            .chain(self.fallback.iter().cloned())
            .filter(|dir| dir.is_absolute())
            .collect()
    }
}

impl Configuration {
    /// Resolve on a worker. Pass both values to the child without changing the parent PATH.
    pub fn resolve(&self, root: &Path, tools: &RunTools) -> io::Result<(Invocation, OsString)> {
        let mut dirs = tools.directories();
        let invocation = self.prepare(root, |program| {
            if program == "node" {
                return node(&mut dirs, tools.node.as_deref(), false);
            }
            let manager = find(&dirs, program)?;
            if needs_node(&manager)? {
                node(&mut dirs, tools.node.as_deref(), true)?;
            }
            Ok(manager)
        })?;
        // An empty Unix PATH can search cwd. A renamed, absolute Node override
        // can launch directly even when there are no search directories.
        if dirs.is_empty() {
            dirs.push("/dev/null".into());
        }
        let path = env::join_paths(dirs)
            .map_err(|_| invalid("Use directories without PATH separators for Run tools"))?;
        Ok((invocation, path))
    }
}

fn executable(path: &Path) -> bool {
    is_executable(path) && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

fn find(dirs: &[PathBuf], program: &str) -> io::Result<PathBuf> {
    dirs.iter()
        .map(|dir| dir.join(program))
        .find(|path| executable(path))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Missing {program}. Install {program} or add its directory to PATH"),
            )
        })
}

fn node(dirs: &mut Vec<PathBuf>, explicit: Option<&Path>, by_name: bool) -> io::Result<PathBuf> {
    let Some(path) = explicit else {
        return find(dirs, "node");
    };
    if !path.is_absolute() || !executable(path) {
        return Err(invalid(
            "Set OPENSTORM_NODE to an absolute executable node file or unset it",
        ));
    }
    if path.file_name() == Some(OsStr::new("node")) {
        let parent = path.parent().expect("absolute path with file name");
        if env::join_paths([parent]).is_ok() {
            dirs.insert(0, parent.to_path_buf());
            return Ok(path.to_path_buf());
        }
    }
    if by_name {
        return Err(invalid(
            "For /usr/bin/env node, set OPENSTORM_NODE to a file named node in a PATH directory",
        ));
    }
    Ok(path.to_path_buf())
}

// Inspect only the launcher's first line. Native managers do not require Node.
fn needs_node(manager: &Path) -> io::Result<bool> {
    let mut prefix = Vec::new();
    File::open(manager)
        .and_then(|file| file.take(512).read_to_end(&mut prefix))
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Check read permissions for {}: {error}", manager.display()),
            )
        })?;
    let Some(script) = prefix.strip_prefix(b"#!") else {
        return Ok(false);
    };
    let line = script.split(|byte| *byte == b'\n').next().unwrap();
    let mut words = line
        .split(u8::is_ascii_whitespace)
        .filter(|s| !s.is_empty());
    let Some(interpreter) = words.next() else {
        return Ok(false);
    };
    if Path::new(OsStr::from_bytes(interpreter)).file_name() != Some(OsStr::new("env")) {
        return Ok(false);
    }
    const UNSUPPORTED: &str =
        "Unsupported launcher for OPENSTORM_NODE. Use #!/usr/bin/env node without changing PATH";
    // Only accept literal assignments before node. Quoting, escapes and
    // expansion can change word boundaries or hide a PATH assignment.
    match words.next() {
        Some(b"node") => return Ok(true),
        Some(b"sh" | b"bash" | b"zsh") => return Ok(false),
        Some(b"-S") => {}
        _ => return Err(invalid(UNSUPPORTED)),
    }
    for word in words {
        if word == b"node" {
            return Ok(true);
        }
        let Some(eq) = word.iter().position(|&byte| byte == b'=') else {
            return Err(invalid(UNSUPPORTED));
        };
        let name = &word[..eq];
        let value = &word[eq + 1..];
        let literal = |b: &u8| b.is_ascii_alphanumeric() || b"._/-".contains(b);
        if name.is_empty()
            || name == b"PATH"
            || !name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
            || !value.iter().all(literal)
        {
            return Err(invalid(UNSUPPORTED));
        }
    }
    Err(invalid(UNSUPPORTED))
}
