//! Token kinds and the light and dark themes that color them.

/// What a highlighted span is, after the query's capture names are folded onto a fixed set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Keyword,
    String,
    StringSpecial,
    Escape,
    Number,
    Comment,
    Function,
    Type,
    TypeBuiltin,
    Variable,
    VariableBuiltin,
    Parameter,
    Property,
    Constant,
    ConstantBuiltin,
    Constructor,
    Operator,
    Punctuation,
    Bracket,
    PunctuationSpecial,
    Tag,
    Attribute,
}

impl TokenKind {
    /// Every kind, in declaration order.
    pub const ALL: [TokenKind; 22] = [
        TokenKind::Keyword,
        TokenKind::String,
        TokenKind::StringSpecial,
        TokenKind::Escape,
        TokenKind::Number,
        TokenKind::Comment,
        TokenKind::Function,
        TokenKind::Type,
        TokenKind::TypeBuiltin,
        TokenKind::Variable,
        TokenKind::VariableBuiltin,
        TokenKind::Parameter,
        TokenKind::Property,
        TokenKind::Constant,
        TokenKind::ConstantBuiltin,
        TokenKind::Constructor,
        TokenKind::Operator,
        TokenKind::Punctuation,
        TokenKind::Bracket,
        TokenKind::PunctuationSpecial,
        TokenKind::Tag,
        TokenKind::Attribute,
    ];

    /// The dotted name used in snapshots and logs.
    pub fn name(self) -> &'static str {
        match self {
            TokenKind::Keyword => "keyword",
            TokenKind::String => "string",
            TokenKind::StringSpecial => "string.special",
            TokenKind::Escape => "escape",
            TokenKind::Number => "number",
            TokenKind::Comment => "comment",
            TokenKind::Function => "function",
            TokenKind::Type => "type",
            TokenKind::TypeBuiltin => "type.builtin",
            TokenKind::Variable => "variable",
            TokenKind::VariableBuiltin => "variable.builtin",
            TokenKind::Parameter => "variable.parameter",
            TokenKind::Property => "property",
            TokenKind::Constant => "constant",
            TokenKind::ConstantBuiltin => "constant.builtin",
            TokenKind::Constructor => "constructor",
            TokenKind::Operator => "operator",
            TokenKind::Punctuation => "punctuation",
            TokenKind::Bracket => "punctuation.bracket",
            TokenKind::PunctuationSpecial => "punctuation.special",
            TokenKind::Tag => "tag",
            TokenKind::Attribute => "attribute",
        }
    }

    /// Folds a query capture name onto a kind. A name with no exact entry falls back to its
    /// parent (`function.method` to `function`). Names with no kind at all, such as `embedded`,
    /// give `None` and are not highlighted.
    pub fn from_capture(name: &str) -> Option<TokenKind> {
        let mut name = name;
        loop {
            let kind = match name {
                "keyword" => Some(TokenKind::Keyword),
                "string" => Some(TokenKind::String),
                "string.special" => Some(TokenKind::StringSpecial),
                // JSON object keys.
                "string.special.key" => Some(TokenKind::Property),
                "escape" | "string.escape" => Some(TokenKind::Escape),
                "number" => Some(TokenKind::Number),
                "comment" => Some(TokenKind::Comment),
                "function" => Some(TokenKind::Function),
                "type" => Some(TokenKind::Type),
                "type.builtin" => Some(TokenKind::TypeBuiltin),
                "variable" => Some(TokenKind::Variable),
                "variable.builtin" => Some(TokenKind::VariableBuiltin),
                "variable.parameter" => Some(TokenKind::Parameter),
                "property" => Some(TokenKind::Property),
                "constant" => Some(TokenKind::Constant),
                "constant.builtin" => Some(TokenKind::ConstantBuiltin),
                "constructor" => Some(TokenKind::Constructor),
                "operator" => Some(TokenKind::Operator),
                "punctuation" => Some(TokenKind::Punctuation),
                "punctuation.bracket" => Some(TokenKind::Bracket),
                "punctuation.special" => Some(TokenKind::PunctuationSpecial),
                "tag" => Some(TokenKind::Tag),
                "attribute" => Some(TokenKind::Attribute),
                _ => None,
            };
            if kind.is_some() {
                return kind;
            }
            name = name.rsplit_once('.')?.0;
        }
    }
}

/// An sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Rgb {
        Rgb { r, g, b }
    }

    /// A color from `0xRRGGBB`.
    pub const fn hex(value: u32) -> Rgb {
        Rgb {
            r: (value >> 16) as u8,
            g: (value >> 8) as u8,
            b: value as u8,
        }
    }

    /// WCAG relative luminance.
    pub fn luminance(self) -> f64 {
        fn linear(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }

    /// WCAG contrast ratio between two colors, from 1 to 21.
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        let (light, dark) = if a >= b { (a, b) } else { (b, a) };
        (light + 0.05) / (dark + 0.05)
    }
}

/// Light or dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Appearance {
    Light,
    Dark,
}

/// Colors for the editor background, plain text and every token kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    appearance: Appearance,
    pub background: Rgb,
    pub foreground: Rgb,
}

impl Theme {
    pub const fn light() -> Theme {
        Theme {
            appearance: Appearance::Light,
            background: Rgb::hex(0xffffff),
            foreground: Rgb::hex(0x24292f),
        }
    }

    pub const fn dark() -> Theme {
        Theme {
            appearance: Appearance::Dark,
            background: Rgb::hex(0x1e1f24),
            foreground: Rgb::hex(0xd4d7de),
        }
    }

    pub const fn for_appearance(appearance: Appearance) -> Theme {
        match appearance {
            Appearance::Light => Theme::light(),
            Appearance::Dark => Theme::dark(),
        }
    }

    pub fn appearance(&self) -> Appearance {
        self.appearance
    }

    /// The color for a token kind.
    pub fn color(&self, kind: TokenKind) -> Rgb {
        match self.appearance {
            Appearance::Light => light_color(kind),
            Appearance::Dark => dark_color(kind),
        }
    }
}

fn light_color(kind: TokenKind) -> Rgb {
    Rgb::hex(match kind {
        TokenKind::Keyword => 0x8250df,
        TokenKind::String => 0x1a7f37,
        TokenKind::StringSpecial => 0x0b7285,
        TokenKind::Escape => 0x9a3412,
        TokenKind::Number => 0x0b60c5,
        TokenKind::Comment => 0x6a737d,
        TokenKind::Function => 0x6f42c1,
        TokenKind::Type => 0x9a5b00,
        TokenKind::TypeBuiltin => 0x1b7c83,
        TokenKind::Variable => 0x24292f,
        TokenKind::VariableBuiltin => 0xc2255c,
        TokenKind::Parameter => 0x953800,
        TokenKind::Property => 0x0550ae,
        TokenKind::Constant => 0xa0410d,
        TokenKind::ConstantBuiltin => 0xcf222e,
        TokenKind::Constructor => 0x953800,
        TokenKind::Operator => 0x57606a,
        TokenKind::Punctuation => 0x57606a,
        TokenKind::Bracket => 0x4a525c,
        TokenKind::PunctuationSpecial => 0x0b7285,
        TokenKind::Tag => 0x116329,
        TokenKind::Attribute => 0x8a5a00,
    })
}

fn dark_color(kind: TokenKind) -> Rgb {
    Rgb::hex(match kind {
        TokenKind::Keyword => 0xc678dd,
        TokenKind::String => 0x98c379,
        TokenKind::StringSpecial => 0x4ec9b0,
        TokenKind::Escape => 0x56b6c2,
        TokenKind::Number => 0xd19a66,
        TokenKind::Comment => 0x8b93a1,
        TokenKind::Function => 0x61afef,
        TokenKind::Type => 0xe5c07b,
        TokenKind::TypeBuiltin => 0x56b6c2,
        TokenKind::Variable => 0xe0e3ea,
        TokenKind::VariableBuiltin => 0xe06c75,
        TokenKind::Parameter => 0xe6b99f,
        TokenKind::Property => 0x82aaff,
        TokenKind::Constant => 0xd19a66,
        TokenKind::ConstantBuiltin => 0xf78c6c,
        TokenKind::Constructor => 0xe5c07b,
        TokenKind::Operator => 0x89ddff,
        TokenKind::Punctuation => 0x9aa3b2,
        TokenKind::Bracket => 0xb0b8c6,
        TokenKind::PunctuationSpecial => 0x56b6c2,
        TokenKind::Tag => 0xe06c75,
        TokenKind::Attribute => 0xd19a66,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_names_fold_onto_kinds_with_parent_fallback() {
        assert_eq!(TokenKind::from_capture("keyword"), Some(TokenKind::Keyword));
        assert_eq!(
            TokenKind::from_capture("function.method"),
            Some(TokenKind::Function)
        );
        assert_eq!(
            TokenKind::from_capture("punctuation.delimiter"),
            Some(TokenKind::Punctuation)
        );
        assert_eq!(
            TokenKind::from_capture("string.special.key"),
            Some(TokenKind::Property)
        );
        assert_eq!(
            TokenKind::from_capture("string.special.regex"),
            Some(TokenKind::StringSpecial)
        );
        assert_eq!(TokenKind::from_capture("embedded"), None);
        assert_eq!(TokenKind::from_capture("local.scope"), None);
    }

    #[test]
    fn kind_names_are_unique_and_round_trip_through_capture_names() {
        let mut names: Vec<&str> = TokenKind::ALL.iter().map(|kind| kind.name()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), TokenKind::ALL.len());
        for kind in TokenKind::ALL {
            if kind != TokenKind::Punctuation {
                assert_eq!(TokenKind::from_capture(kind.name()), Some(kind));
            }
        }
        assert_eq!(
            TokenKind::from_capture(TokenKind::Punctuation.name()),
            Some(TokenKind::Punctuation)
        );
    }

    #[test]
    fn every_token_is_readable_on_the_background_in_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            for kind in TokenKind::ALL {
                let ratio = theme.color(kind).contrast(theme.background);
                assert!(
                    ratio >= 4.5,
                    "{:?} {} has contrast {ratio:.2}",
                    theme.appearance(),
                    kind.name()
                );
            }
            assert!(theme.foreground.contrast(theme.background) >= 7.0);
        }
    }

    #[test]
    fn light_and_dark_themes_color_tokens_differently() {
        let (light, dark) = (Theme::light(), Theme::dark());
        assert_ne!(light.background, dark.background);
        for kind in TokenKind::ALL {
            assert_ne!(light.color(kind), dark.color(kind), "{}", kind.name());
        }
        assert_eq!(
            Theme::for_appearance(Appearance::Dark).appearance(),
            Appearance::Dark
        );
    }

    #[test]
    fn contrast_of_black_on_white_is_21() {
        let ratio = Rgb::new(0, 0, 0).contrast(Rgb::new(255, 255, 255));
        assert!((ratio - 21.0).abs() < 1e-9);
    }
}
