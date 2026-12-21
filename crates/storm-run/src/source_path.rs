use std::path::{Path, PathBuf};

use url::{ParseError, Url};

/// Resolve the original source on the Run worker, after frame syntax has been removed.
pub(crate) fn resolve(source: &str, frame: bool, cwd: &Path, project: &Path) -> Option<PathBuf> {
    let candidate = match Url::parse(source) {
        Err(ParseError::RelativeUrlWithoutBase) => cwd.join(source),
        Err(_) => return None,
        Ok(url) => match url.scheme() {
            "file" => local_file_path(&url)?,
            "node" | "data" | "blob" => return None,
            // Network schemes are hierarchical even when written without slashes.
            _ if !frame && url.cannot_be_a_base() => cwd.join(source),
            _ => return None,
        },
    };
    let path = candidate.canonicalize().ok()?;
    let root = project.canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn local_file_path(url: &Url) -> Option<PathBuf> {
    if !matches!(url.host_str(), None | Some("localhost")) || url.path().ends_with('/') {
        return None;
    }
    // Node requires complete escapes and forbids encoded separators in the pathname.
    for suffix in url.path().split('%').skip(1) {
        let pair = suffix.get(..2)?;
        if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        if matches!(pair, "2F" | "2f" | "5C" | "5c") {
            return None;
        }
    }
    // Unix file conversion decodes once but accepts arbitrary bytes.
    let path = url.to_file_path().ok()?;
    let decoded = path.to_str()?;
    // url 2.5.9 appends a slash even on Unix for drive-like suffixes such as "report:".
    // The pathname checks above rule out both literal and encoded trailing slashes.
    if cfg!(unix)
        && let Some(file) = decoded.strip_suffix('/')
    {
        return Some(PathBuf::from(file));
    }
    Some(path)
}

#[cfg(unix)]
mod tests {
    use std::{fs, os::unix::fs::symlink};

    use super::*;

    fn plant(cwd: &Path, source: &str) -> PathBuf {
        let path = cwd.join(source);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();
        path.canonicalize().unwrap()
    }

    fn reject(cwd: &Path, root: &Path, source: &str) {
        let decoy = plant(cwd, source);
        assert!(decoy.starts_with(root));
        for frame in [false, true] {
            assert_eq!(resolve(source, frame, cwd, root), None, "{source} {frame}");
        }
    }

    #[test]
    fn run_source_local() {
        let fixture = tempfile::tempdir().unwrap();
        let base = fixture.path().canonicalize().unwrap();
        let root = base.join("project");
        let cwd = root.join("src/nested");
        let name = "my λ#?%20.mjs";
        let target = plant(&cwd, name);
        plant(&cwd, "my λ#? .mjs");
        let numeric = plant(&cwd, "2026:/start.mjs");
        let encoded = format!("{}/my%20%CE%BB%23%3F%2520.mjs", cwd.display());
        let url = format!("file://{encoded}");
        plant(&cwd, &url);
        symlink(&target, cwd.join("link.mjs")).unwrap();

        plant(&cwd, "dir/main.mjs");
        plant(&cwd, r"dir\main.mjs");
        for escape in ["%2F", "%2f", "%5C", "%5c"] {
            let source = format!("file://{}/dir{escape}main.mjs", cwd.display());
            reject(&cwd, &root, &source);
        }
        let literal = plant(&cwd, "dir%2Fmain.mjs");
        let escaped = format!("file://{}/dir%252Fmain.mjs", cwd.display());
        plant(&cwd, &escaped);

        for (name, encoded) in [
            ("report:", "report%3A"),
            ("report|", "report%7C"),
            ("report%3A", "report%253A"),
            ("report%7C", "report%257C"),
        ] {
            let file = plant(&cwd, name);
            let source = format!("file://{}/{encoded}", cwd.display());
            plant(&cwd, &source);
            for frame in [false, true] {
                let lookup = |source: &str| resolve(source, frame, &cwd, &root);
                assert_eq!(lookup(&source).as_ref(), Some(&file));
                assert_eq!(lookup(&format!("{source}?q=/#/")).as_ref(), Some(&file));
                assert_eq!(lookup(&format!("{source}/")), None);
                assert_eq!(lookup(&format!("{source}/?q=1")), None);
            }
        }

        for bad in ["bad%ZZ.mjs", "bad%2Z.mjs", "bad%", "bad%2"] {
            let file = plant(&cwd, bad);
            reject(&cwd, &root, &format!("file://{}/{bad}", cwd.display()));
            let valid = format!("file://{}/{}", cwd.display(), bad.replace('%', "%25"));
            plant(&cwd, &valid);
            for frame in [false, true] {
                for source in [bad, file.to_str().unwrap(), &valid] {
                    assert_eq!(resolve(source, frame, &cwd, &root).as_ref(), Some(&file));
                }
            }
        }

        // APFS can refuse to create a non-UTF-8 filename.
        #[cfg(target_os = "linux")]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;

            fs::write(cwd.join(OsStr::from_bytes(b"bad\xff.mjs")), "").unwrap();
        }
        let invalid = format!("file://{}/bad%FF.mjs", cwd.display());
        assert_eq!(local_file_path(&Url::parse(&invalid).unwrap()), None);
        reject(&cwd, &root, &invalid);

        let outside = plant(&base, "project-other/outside.mjs");
        symlink(&outside, cwd.join("escape.mjs")).unwrap();
        fs::create_dir(cwd.join("directory")).unwrap();
        for frame in [false, true] {
            let lookup = |source: &str| resolve(source, frame, &cwd, &root);
            for source in [
                url.as_str(),
                &format!("{url}?q=%2F#%5C"),
                &format!("{url}?q=%ZZ%FF#%2"),
                &format!("{url}#%ZZ%FF%"),
                &format!("FiLe://LOCALHOST{encoded}"),
                &format!("file://{}/link.mjs", cwd.display()),
                target.to_str().unwrap(),
                name,
                "link.mjs",
            ] {
                assert_eq!(lookup(source).as_ref(), Some(&target), "{source}");
            }
            assert_eq!(lookup(&escaped).as_ref(), Some(&literal));
            assert_eq!(lookup("2026:/start.mjs").as_ref(), Some(&numeric));
            assert_eq!(lookup("../../../project-other/outside.mjs"), None);
            assert_eq!(lookup("escape.mjs"), None);
            assert_eq!(lookup("directory"), None);
            assert_eq!(lookup("missing.mjs"), None);
        }

        for source in [
            format!("file://remote{encoded}"),
            format!("file://{}", outside.display()),
            format!("file://{}/missing.mjs", cwd.display()),
            format!("file://{}/directory", cwd.display()),
            format!("file://{}/escape.mjs", cwd.display()),
            format!("file://{}/%2e%2e/project-other/outside.mjs", root.display()),
        ] {
            reject(&cwd, &root, &source);
        }
    }

    #[test]
    fn run_source_scheme() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let cwd = root.join("src/nested");
        plant(&cwd, "plain.mjs");
        for source in [
            "part:one%20.mjs",
            "about:blank",
            "mailto:user@example.org",
            "custom+test.v1:one%20.mjs",
        ] {
            let file = plant(&cwd, source);
            assert_eq!(resolve(source, false, &cwd, &root).as_ref(), Some(&file));
            assert_eq!(resolve(source, true, &cwd, &root), None, "{source}");
            let absolute = file.to_str().unwrap();
            assert_eq!(resolve(absolute, true, &cwd, &root).as_ref(), Some(&file));
        }

        for source in [
            "https:example.org/start.mjs",
            "HtTpS:example.org/start.mjs",
            "http:example.org/start.mjs",
            "Ws:example.org/start.mjs",
            "wss:example.org/start.mjs",
            "ftp:example.org/start.mjs",
            "https:[broken/start.mjs",
            "file://[broken/start.mjs",
            "webpack://[broken/start.mjs",
            "webpack://host/code.mjs",
            "custom:/start.mjs",
            "data:text/javascript,throw",
            "node:internal/modules",
            "blob:nodedata:d0360e2f-caee-469f-9a2f-87d5b0456f6f",
            "blob:https://example.org/d0360e2f-caee-469f-9a2f-87d5b0456f6f",
            "BlOb:nodedata:d0360e2f-caee-469f-9a2f-87d5b0456f6f",
            &format!("file://remote{}/plain.mjs", cwd.display()),
            &format!("https://localhost{}/plain.mjs", cwd.display()),
            &format!("file://{}/missing.mjs", cwd.display()),
        ] {
            reject(&cwd, &root, source);
        }
    }
}
