//! The options a format run reads. Names follow Prettier's, which `.prettierrc` and
//! `.oxfmtrc.json` also use.

use crate::FormatError;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IndentStyle {
    #[default]
    Spaces,
    Tabs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuoteStyle {
    #[default]
    Double,
    Single,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuoteProps {
    #[default]
    AsNeeded,
    Consistent,
    Preserve,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrailingComma {
    #[default]
    All,
    Es5,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArrowParens {
    #[default]
    Always,
    AsNeeded,
}

/// `Auto` keeps the first line ending found in the text, and uses `\n` for text with none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EndOfLine {
    #[default]
    Auto,
    Lf,
    Crlf,
    Cr,
}

impl EndOfLine {
    /// The line ending `text` uses. Never `Auto`.
    pub(crate) fn resolve(self, text: &str) -> Self {
        if self != Self::Auto {
            return self;
        }
        let bytes = text.as_bytes();
        match bytes.iter().position(|&b| b == b'\n' || b == b'\r') {
            Some(at) if bytes[at] == b'\r' => {
                if bytes.get(at + 1) == Some(&b'\n') {
                    Self::Crlf
                } else {
                    Self::Cr
                }
            }
            _ => Self::Lf,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Crlf => "\r\n",
            Self::Cr => "\r",
            Self::Auto | Self::Lf => "\n",
        }
    }
}

/// `preserve` keeps an object multi-line when the source has a newline after its `{`.
/// `collapse` joins every object that fits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ObjectWrap {
    #[default]
    Preserve,
    Collapse,
}

pub const MIN_PRINT_WIDTH: u16 = 1;
pub const MAX_PRINT_WIDTH: u16 = 320;
pub const MAX_TAB_WIDTH: u8 = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    pub print_width: u16,
    pub tab_width: u8,
    pub indent_style: IndentStyle,
    pub semicolons: bool,
    pub quote_style: QuoteStyle,
    pub jsx_quote_style: QuoteStyle,
    pub quote_props: QuoteProps,
    pub trailing_comma: TrailingComma,
    pub bracket_spacing: bool,
    pub bracket_same_line: bool,
    pub arrow_parens: ArrowParens,
    pub end_of_line: EndOfLine,
    pub object_wrap: ObjectWrap,
}

impl Default for FormatOptions {
    /// Prettier's defaults (width 80), not Oxfmt's 100.
    fn default() -> Self {
        Self {
            print_width: 80,
            tab_width: 2,
            indent_style: IndentStyle::Spaces,
            semicolons: true,
            quote_style: QuoteStyle::Double,
            jsx_quote_style: QuoteStyle::Double,
            quote_props: QuoteProps::AsNeeded,
            trailing_comma: TrailingComma::All,
            bracket_spacing: true,
            bracket_same_line: false,
            arrow_parens: ArrowParens::Always,
            end_of_line: EndOfLine::Auto,
            object_wrap: ObjectWrap::Preserve,
        }
    }
}

impl FormatOptions {
    /// Checks the ranges the formatter accepts: width 1 to 320, tab width 0 to 24.
    pub fn validate(&self) -> Result<(), FormatError> {
        if !(MIN_PRINT_WIDTH..=MAX_PRINT_WIDTH).contains(&self.print_width) {
            return Err(FormatError::InvalidOptions(format!(
                "print width must be {MIN_PRINT_WIDTH} to {MAX_PRINT_WIDTH}, got {}",
                self.print_width
            )));
        }
        if self.tab_width > MAX_TAB_WIDTH {
            return Err(FormatError::InvalidOptions(format!(
                "tab width must be 0 to {MAX_TAB_WIDTH}, got {}",
                self.tab_width
            )));
        }
        Ok(())
    }
}
