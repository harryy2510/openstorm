//! A deterministic 50,000-file TypeScript project for both M1 search sessions.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub(crate) const FILES: usize = 50_000;

pub(crate) fn prepare(parent: &Path) -> io::Result<PathBuf> {
    let root = parent.join("search-fixture-v1");
    let ready = parent.join("search-fixture-v1.ready");
    if ready.is_file() && root.join(relative_path(FILES - 1)).is_file() {
        return Ok(root);
    }
    let _ = fs::remove_file(&ready);
    for directory in 0..1000 {
        let parent = root.join(relative_path(directory));
        fs::create_dir_all(parent.parent().expect("fixture file has a parent"))?;
        for file in (directory..FILES).step_by(1000) {
            let path = root.join(relative_path(file));
            // File content search must cross non-matching files before the first hit.
            let identifier = if file % 500 == 250 {
                "NeedleToken"
            } else {
                "value"
            };
            let body = format!("export const {identifier} = () => 'Component {file}';\n");
            fs::write(path, body)?;
        }
    }
    fs::write(ready, FILES.to_string())?;
    Ok(root)
}

fn relative_path(file: usize) -> PathBuf {
    format!(
        "packages/pkg{}/src/feature{}/Component{file}.tsx",
        file % 40,
        file % 250
    )
    .into()
}
