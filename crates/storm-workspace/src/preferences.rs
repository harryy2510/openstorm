//! User-wide editor preferences with bounded reads and atomic saves.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

/// A missing setting inherits the bundled editor default. Shortcut overrides
/// are keyed by action identifier and validated against the app's keymap.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorPreferences {
    pub theme: ThemePreference,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u16>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub shortcuts: BTreeMap<String, String>,
}

impl EditorPreferences {
    pub fn path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let directory = if cfg!(target_os = "macos") {
            home?.join("Library/Application Support/OpenStorm")
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| home.map(|path| path.join(".config")))?
                .join("openstorm")
        };
        Some(directory.join("preferences.toml"))
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(error),
        };
        let mut source = String::new();
        file.take(MAX_FILE_BYTES + 1).read_to_string(&mut source)?;
        if source.len() as u64 > MAX_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "preferences file is too large",
            ));
        }
        toml::from_str(&source).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let source = toml::to_string_pretty(self).map_err(io::Error::other)?;
        Self::write(path, &source, false)
    }

    /// Installs the settings template once, even if two windows open it together.
    pub fn create_if_missing(path: &Path, template: &str) -> io::Result<()> {
        if path.try_exists()? {
            return Ok(());
        }
        Self::write(path, template, true)
    }

    fn write(path: &Path, source: &str, create: bool) -> io::Result<()> {
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if source.len() as u64 > MAX_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "preferences file would be too large",
            ));
        }
        fs::create_dir_all(parent)?;
        let mut pending = tempfile::NamedTempFile::new_in(parent)?;
        pending.write_all(source.as_bytes())?;
        pending.as_file().sync_all()?;
        if create {
            match pending.persist_noclobber(path) {
                Ok(_) => (),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
        } else {
            pending.persist(path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_reloads_preferences_and_leaves_valid_defaults_for_absent_fields() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("openstorm/preferences.toml");
        assert_eq!(
            EditorPreferences::load(&path).unwrap(),
            EditorPreferences::default()
        );

        let mut preferences = EditorPreferences {
            theme: ThemePreference::Dark,
            font_family: Some("Iosevka".into()),
            font_size: Some(16),
            shortcuts: [("openstorm::FindInFiles".into(), "ctrl-f".into())].into(),
        };
        preferences.save(&path).unwrap();
        assert_eq!(EditorPreferences::load(&path).unwrap(), preferences);

        preferences
            .shortcuts
            .insert("large".into(), "x".repeat(MAX_FILE_BYTES as usize));
        assert!(preferences.save(&path).is_err());
        assert_eq!(
            EditorPreferences::load(&path).unwrap().theme,
            ThemePreference::Dark
        );

        fs::write(&path, "theme = \"light\"\n").unwrap();
        assert_eq!(
            EditorPreferences::load(&path).unwrap(),
            EditorPreferences {
                theme: ThemePreference::Light,
                ..EditorPreferences::default()
            }
        );
    }
}
