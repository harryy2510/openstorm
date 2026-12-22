//! TS, TSX, JS and JSX through Oxc's formatter, in process.

pub(crate) mod selection;

use oxc_allocator::Allocator;
use oxc_formatter::{
    ArrowParentheses, BracketSameLine, BracketSpacing, Expand, FormatReturn, JsFormatOptions,
    QuoteProperties, QuoteStyle as JsQuoteStyle, Semicolons, Source, SourceType, TrailingCommas,
};
use oxc_formatter_core::{
    IndentStyle as JsIndentStyle, IndentWidth, LineEnding as JsLineEnding, LineWidth,
};

use crate::options::{
    ArrowParens, EndOfLine, IndentStyle, ObjectWrap, QuoteProps, QuoteStyle, TrailingComma,
};
use crate::{FormatError, FormatOptions, Language};

/// Formats `text` and returns the whole new text. `eol` is the resolved line ending (never
/// `Auto`). Any parse error is an error: Oxc formats only valid code.
pub(crate) fn format(
    text: &str,
    language: Language,
    options: &FormatOptions,
    eol: EndOfLine,
) -> Result<String, FormatError> {
    let allocator = Allocator::default();
    let source = Source::from_str(text, source_type(language), &allocator);
    let FormatReturn { result, .. } = oxc_formatter::format(source, js_options(options, eol));
    let formatted = result.map_err(|diagnostic| {
        let (start, end) = diagnostic
            .labels
            .first()
            .map(|label| {
                let start = label.offset() as usize;
                (start, start + label.len() as usize)
            })
            .unwrap_or((0, 0));
        FormatError::Syntax {
            message: diagnostic.message.to_string(),
            start: start.min(text.len()),
            end: end.min(text.len()),
        }
    })?;
    let printed = formatted
        .print()
        .map_err(|error| FormatError::Internal(format!("{error:?}")))?;
    Ok(printed.into_code())
}

fn source_type(language: Language) -> SourceType {
    match language {
        Language::TypeScript => SourceType::ts(),
        Language::Tsx => SourceType::tsx(),
        Language::JavaScript => SourceType::unambiguous(),
        Language::Jsx => SourceType::unambiguous().with_jsx(true),
        // The JSON path never reaches Oxc.
        Language::Json => SourceType::unambiguous(),
    }
}

fn js_options(options: &FormatOptions, eol: EndOfLine) -> JsFormatOptions {
    // The ranges were checked by `FormatOptions::validate`, so the defaults never apply.
    let line_width = LineWidth::try_from(options.print_width).unwrap_or_default();
    let indent_width = IndentWidth::try_from(options.tab_width).unwrap_or_default();
    JsFormatOptions {
        indent_style: match options.indent_style {
            IndentStyle::Spaces => JsIndentStyle::Space,
            IndentStyle::Tabs => JsIndentStyle::Tab,
        },
        indent_width,
        line_ending: match eol {
            EndOfLine::Crlf => JsLineEnding::Crlf,
            EndOfLine::Cr => JsLineEnding::Cr,
            EndOfLine::Auto | EndOfLine::Lf => JsLineEnding::Lf,
        },
        line_width,
        quote_style: quote_style(options.quote_style),
        jsx_quote_style: quote_style(options.jsx_quote_style),
        quote_properties: match options.quote_props {
            QuoteProps::AsNeeded => QuoteProperties::AsNeeded,
            QuoteProps::Consistent => QuoteProperties::Consistent,
            QuoteProps::Preserve => QuoteProperties::Preserve,
        },
        trailing_commas: match options.trailing_comma {
            TrailingComma::All => TrailingCommas::All,
            TrailingComma::Es5 => TrailingCommas::Es5,
            TrailingComma::None => TrailingCommas::None,
        },
        semicolons: if options.semicolons {
            Semicolons::Always
        } else {
            Semicolons::AsNeeded
        },
        arrow_parentheses: match options.arrow_parens {
            ArrowParens::Always => ArrowParentheses::Always,
            ArrowParens::AsNeeded => ArrowParentheses::AsNeeded,
        },
        bracket_spacing: BracketSpacing::from(options.bracket_spacing),
        bracket_same_line: BracketSameLine::from(options.bracket_same_line),
        expand: match options.object_wrap {
            ObjectWrap::Preserve => Expand::Auto,
            ObjectWrap::Collapse => Expand::Never,
        },
        ..JsFormatOptions::default()
    }
}

fn quote_style(style: QuoteStyle) -> JsQuoteStyle {
    match style {
        QuoteStyle::Double => JsQuoteStyle::Double,
        QuoteStyle::Single => JsQuoteStyle::Single,
    }
}
