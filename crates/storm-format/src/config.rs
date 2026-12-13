//! Reads format options from `.oxfmtrc.json` and `.prettierrc` (JSON form), using Prettier's
//! option names. Comments and trailing commas are accepted. Keys this crate does not use
//! (`plugins`, `overrides`, `$schema`, ...) are ignored. A `.prettierrc` written as YAML is not
//! read and gives a syntax error.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::json::{self, Value};
use crate::options::{
    ArrowParens, EndOfLine, FormatOptions, IndentStyle, MAX_PRINT_WIDTH, MAX_TAB_WIDTH,
    MIN_PRINT_WIDTH, ObjectWrap, QuoteProps, QuoteStyle, TrailingComma,
};

/// Config file names, in the order they are looked for in one directory.
pub const CONFIG_NAMES: [&str; 4] = [
    ".oxfmtrc.json",
    ".oxfmtrc.jsonc",
    ".prettierrc",
    ".prettierrc.json",
];

/// A config file larger than this is refused.
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

#[derive(Debug)]
pub enum ConfigError {
    Io(io::Error),
    TooLarge(u64),
    Syntax(String),
    Invalid { key: String, message: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "cannot read the config: {error}"),
            Self::TooLarge(len) => write!(
                f,
                "the config is {len} bytes, over the {MAX_CONFIG_BYTES} byte limit"
            ),
            Self::Syntax(message) => write!(f, "the config is not valid JSON: {message}"),
            Self::Invalid { key, message } => write!(f, "option \"{key}\": {message}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The nearest config file in `dir` or a parent directory. Does a few `stat` calls per level, so
/// call it off the main thread.
pub fn find_config(dir: &Path) -> Option<PathBuf> {
    for ancestor in dir.ancestors() {
        for name in CONFIG_NAMES {
            let candidate = ancestor.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Reads one config file.
pub fn load_config(path: &Path) -> Result<FormatOptions, ConfigError> {
    let len = fs::metadata(path).map_err(ConfigError::Io)?.len();
    if len > MAX_CONFIG_BYTES {
        return Err(ConfigError::TooLarge(len));
    }
    let text = fs::read_to_string(path).map_err(ConfigError::Io)?;
    options_from_json(&text)
}

/// Options from the text of a config file. Options the file leaves out keep their defaults.
pub fn options_from_json(text: &str) -> Result<FormatOptions, ConfigError> {
    let document = json::parse_document(text).map_err(|error| {
        ConfigError::Syntax(format!("{} at byte {}", error.message, error.start))
    })?;
    let mut options = FormatOptions::default();
    let Some(root) = document.root else {
        return Ok(options);
    };
    let Value::Object(container) = &root.value else {
        return Err(ConfigError::Syntax("expected an object".to_string()));
    };
    for item in &container.items {
        let Some(raw_key) = &item.key else { continue };
        let key = unquote(raw_key).unwrap_or(raw_key.as_str());
        let raw = match &item.node.value {
            Value::Scalar(raw) => Some(raw.as_str()),
            _ => None,
        };
        match key {
            "printWidth" => {
                let width = number(key, raw, MIN_PRINT_WIDTH.into(), MAX_PRINT_WIDTH.into())?;
                options.print_width = u16::try_from(width).unwrap_or(options.print_width);
            }
            "tabWidth" => {
                let width = number(key, raw, 0, MAX_TAB_WIDTH.into())?;
                options.tab_width = u8::try_from(width).unwrap_or(options.tab_width);
            }
            "useTabs" => {
                options.indent_style = if boolean(key, raw)? {
                    IndentStyle::Tabs
                } else {
                    IndentStyle::Spaces
                };
            }
            "semi" => options.semicolons = boolean(key, raw)?,
            "singleQuote" => options.quote_style = quote(boolean(key, raw)?),
            "jsxSingleQuote" => options.jsx_quote_style = quote(boolean(key, raw)?),
            "quoteProps" => {
                options.quote_props = choice(
                    key,
                    raw,
                    &[
                        ("as-needed", QuoteProps::AsNeeded),
                        ("consistent", QuoteProps::Consistent),
                        ("preserve", QuoteProps::Preserve),
                    ],
                )?;
            }
            "trailingComma" => {
                options.trailing_comma = choice(
                    key,
                    raw,
                    &[
                        ("all", TrailingComma::All),
                        ("es5", TrailingComma::Es5),
                        ("none", TrailingComma::None),
                    ],
                )?;
            }
            "bracketSpacing" => options.bracket_spacing = boolean(key, raw)?,
            "bracketSameLine" => options.bracket_same_line = boolean(key, raw)?,
            "arrowParens" => {
                options.arrow_parens = choice(
                    key,
                    raw,
                    &[
                        ("always", ArrowParens::Always),
                        ("avoid", ArrowParens::AsNeeded),
                    ],
                )?;
            }
            "endOfLine" => {
                options.end_of_line = choice(
                    key,
                    raw,
                    &[
                        ("auto", EndOfLine::Auto),
                        ("lf", EndOfLine::Lf),
                        ("crlf", EndOfLine::Crlf),
                        ("cr", EndOfLine::Cr),
                    ],
                )?;
            }
            "objectWrap" => {
                options.object_wrap = choice(
                    key,
                    raw,
                    &[
                        ("preserve", ObjectWrap::Preserve),
                        ("collapse", ObjectWrap::Collapse),
                    ],
                )?;
            }
            _ => {}
        }
    }
    Ok(options)
}

fn quote(single: bool) -> QuoteStyle {
    if single {
        QuoteStyle::Single
    } else {
        QuoteStyle::Double
    }
}

fn invalid(key: &str, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        key: key.to_string(),
        message: message.into(),
    }
}

/// The text between matching quotes, when the string has no escapes.
fn unquote(raw: &str) -> Option<&str> {
    let quote = raw.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = raw.strip_prefix(quote)?.strip_suffix(quote)?;
    if inner.contains('\\') {
        return None;
    }
    Some(inner)
}

fn boolean(key: &str, raw: Option<&str>) -> Result<bool, ConfigError> {
    match raw {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        _ => Err(invalid(key, "expected true or false")),
    }
}

fn number(key: &str, raw: Option<&str>, min: u32, max: u32) -> Result<u32, ConfigError> {
    let value = raw
        .and_then(|text| text.parse::<u32>().ok())
        .ok_or_else(|| invalid(key, "expected a whole number"))?;
    if !(min..=max).contains(&value) {
        return Err(invalid(
            key,
            format!("expected {min} to {max}, got {value}"),
        ));
    }
    Ok(value)
}

fn choice<T: Copy>(key: &str, raw: Option<&str>, allowed: &[(&str, T)]) -> Result<T, ConfigError> {
    let text = raw
        .and_then(unquote)
        .ok_or_else(|| invalid(key, "expected a string"))?;
    allowed
        .iter()
        .find(|(name, _)| *name == text)
        .map(|&(_, value)| value)
        .ok_or_else(|| {
            let names: Vec<&str> = allowed.iter().map(|(name, _)| *name).collect();
            invalid(
                key,
                format!(
                    "unknown value \"{text}\", expected one of {}",
                    names.join(", ")
                ),
            )
        })
}
