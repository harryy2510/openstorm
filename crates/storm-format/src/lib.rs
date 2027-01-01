//! Format TS, TSX, JS, JSX and JSON in process, and hand the editor a short list of edits
//! instead of a whole new text, so the caret and the undo history survive outside the lines
//! that changed.
//!
//! JS and TS go through Oxc's formatter, which prints like Prettier. JSON has its own small
//! printer (`json.rs`) because Oxc's formatter covers JS only. Both run on the calling thread
//! with no async: call `format` from the background executor. Text over `MAX_FORMAT_BYTES` is
//! refused, so one huge file cannot hold a worker for seconds.

mod config;
mod edits;
mod js;
mod json;
mod language;
mod options;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

pub use config::{
    CONFIG_NAMES, ConfigError, MAX_CONFIG_BYTES, find_config, load_config, options_from_json,
};
pub use edits::{Edit, apply_edits, minimal_edits};
pub use js::selection::format_selection;
pub use language::Language;
pub use options::{
    ArrowParens, EndOfLine, FormatOptions, IndentStyle, MAX_PRINT_WIDTH, MAX_TAB_WIDTH,
    MIN_PRINT_WIDTH, ObjectWrap, QuoteProps, QuoteStyle, TrailingComma,
};

/// Text longer than this is not formatted.
pub const MAX_FORMAT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// The text does not parse. Offsets are bytes into the text given. No edits are made.
    Syntax {
        message: String,
        start: usize,
        end: usize,
    },
    TooLarge {
        len: usize,
        max: usize,
    },
    /// The cancel flag was set before the work finished.
    Cancelled,
    InvalidOptions(String),
    /// The printer failed on a document it built itself.
    Internal(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { message, .. } => write!(f, "syntax error: {message}"),
            Self::TooLarge { len, max } => {
                write!(f, "the file is {len} bytes, over the {max} byte limit")
            }
            Self::Cancelled => f.write_str("formatting was cancelled"),
            Self::InvalidOptions(message) => write!(f, "invalid format options: {message}"),
            Self::Internal(message) => write!(f, "formatter failure: {message}"),
        }
    }
}

impl std::error::Error for FormatError {}

fn check_cancel(cancel: &AtomicBool) -> Result<(), FormatError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FormatError::Cancelled)
    } else {
        Ok(())
    }
}

/// The formatted text. Set `cancel` from another thread to stop between the stages. The Oxc
/// printer itself cannot be interrupted, so a run that already started its print finishes.
pub fn format_to_string(
    text: &str,
    language: Language,
    options: &FormatOptions,
    cancel: &AtomicBool,
) -> Result<String, FormatError> {
    check_cancel(cancel)?;
    if text.len() > MAX_FORMAT_BYTES {
        return Err(FormatError::TooLarge {
            len: text.len(),
            max: MAX_FORMAT_BYTES,
        });
    }
    options.validate()?;
    let eol = options.end_of_line.resolve(text);
    let formatted = match language {
        Language::Json => {
            json::format(text, options, eol).map_err(|error| FormatError::Syntax {
                message: error.message,
                start: error.start.min(text.len()),
                end: error.end.min(text.len()),
            })?
        }
        _ => js::format(text, language, options, eol)?,
    };
    check_cancel(cancel)?;
    Ok(formatted)
}

/// The edits that turn `text` into its formatted form. Empty when it is already formatted.
/// On a syntax error the result is the error and nothing else, so the caller changes no text.
pub fn format(
    text: &str,
    language: Language,
    options: &FormatOptions,
    cancel: &AtomicBool,
) -> Result<Vec<Edit>, FormatError> {
    let formatted = format_to_string(text, language, options, cancel)?;
    check_cancel(cancel)?;
    Ok(minimal_edits(text, &formatted))
}
