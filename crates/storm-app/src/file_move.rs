use std::{
    ffi::OsStr,
    path::{Component, Path, PathBuf},
};

use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, Dev, FileType, Mode, OFlags, RenameFlags, open, openat, renameat_with, statat},
    io::Errno,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct FileIdentity {
    device: Dev,
    inode: u64,
}

#[derive(Clone, Debug)]
pub(super) struct FileMove {
    root: PathBuf,
    pub(super) from: PathBuf,
    pub(super) to: PathBuf,
}

impl FileMove {
    pub(super) fn new(root: &Path, from: PathBuf, input: &str) -> Result<Self, String> {
        const INVALID_PATH: &str = "Enter a project-relative file path, such as src/new-name.ts.";
        if input.is_empty() || input.ends_with('/') {
            return Err(INVALID_PATH.into());
        }
        // History keys use raw path bytes, so match the spelling from the project tree.
        let mut to = root.to_path_buf();
        for component in Path::new(input).components() {
            let Component::Normal(part) = component else {
                return Err(INVALID_PATH.into());
            };
            to.push(part);
        }
        if !from.starts_with(root) || from == to || from.extension() != to.extension() {
            return Err("Choose a different project path with the same file extension.".into());
        }
        Ok(Self {
            root: root.to_path_buf(),
            from,
            to,
        })
    }

    pub(super) fn reversed(&self) -> Self {
        Self {
            root: self.root.clone(),
            from: self.to.clone(),
            to: self.from.clone(),
        }
    }

    /// Performs an atomic rename which never replaces an existing destination.
    pub(super) fn rename(&self, expected: Option<FileIdentity>) -> Result<FileIdentity, String> {
        self.rename_file(expected).map_err(|error| {
            format!(
                "Could not move {} to {}. {error}",
                self.from.display(),
                self.to.display(),
            )
        })
    }

    fn rename_file(&self, expected: Option<FileIdentity>) -> Result<FileIdentity, Errno> {
        let (source_dir, source) = self.parent(&self.from)?;
        let (destination_dir, destination) = self.parent(&self.to)?;
        let file = statat(&source_dir, source, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(file.st_mode) != FileType::RegularFile {
            return Err(Errno::INVAL);
        }
        let identity = FileIdentity {
            device: file.st_dev,
            inode: file.st_ino,
        };
        if expected.is_some_and(|expected| identity != expected) {
            return Err(Errno::STALE);
        }
        renameat_with(
            source_dir,
            source,
            destination_dir,
            destination,
            RenameFlags::NOREPLACE,
        )?;
        Ok(identity)
    }

    fn parent<'a>(&self, path: &'a Path) -> Result<(OwnedFd, &'a OsStr), Errno> {
        let path = path.strip_prefix(&self.root).map_err(|_| Errno::INVAL)?;
        let name = path.file_name().ok_or(Errno::INVAL)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut directory = open(&self.root, flags, Mode::empty())?;
        for component in path.parent().ok_or(Errno::INVAL)?.components() {
            let Component::Normal(part) = component else {
                return Err(Errno::INVAL);
            };
            directory = openat(directory, part, flags, Mode::empty())?;
        }
        Ok((directory, name))
    }
}
