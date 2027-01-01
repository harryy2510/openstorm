//! The languages this crate can parse and highlight.

use std::path::Path;

/// How a language writes a comment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentStyle {
    /// A token before the text of a line.
    Line(&'static str),
    /// A pair around the text of a line, for languages with no line comment.
    Block(&'static str, &'static str),
}

/// A language with a bundled grammar and highlight query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    TypeScript,
    Tsx,
    JavaScript,
    Json,
    Css,
    Html,
    Scss,
    Markdown,
}

impl Language {
    /// Every supported language.
    pub const ALL: [Language; 8] = [
        Language::TypeScript,
        Language::Tsx,
        Language::JavaScript,
        Language::Json,
        Language::Css,
        Language::Html,
        Language::Scss,
        Language::Markdown,
    ];

    /// A short lowercase name, stable enough for logs and settings.
    pub fn name(self) -> &'static str {
        match self {
            Language::TypeScript => "typescript",
            Language::Tsx => "tsx",
            Language::JavaScript => "javascript",
            Language::Json => "json",
            Language::Css => "css",
            Language::Html => "html",
            Language::Scss => "scss",
            Language::Markdown => "markdown",
        }
    }

    /// The language for a file extension without the dot, ignoring case.
    /// `.jsx` uses the JavaScript grammar, which includes JSX.
    pub fn from_extension(extension: &str) -> Option<Language> {
        match extension.to_ascii_lowercase().as_str() {
            "ts" | "mts" | "cts" => Some(Language::TypeScript),
            "tsx" => Some(Language::Tsx),
            "js" | "mjs" | "cjs" | "jsx" => Some(Language::JavaScript),
            "json" => Some(Language::Json),
            "css" => Some(Language::Css),
            "html" | "htm" => Some(Language::Html),
            "scss" => Some(Language::Scss),
            "md" | "markdown" => Some(Language::Markdown),
            _ => None,
        }
    }

    /// The language for a path, from its extension. Non-UTF-8 extensions have no language.
    pub fn from_path(path: &Path) -> Option<Language> {
        path.extension()
            .and_then(|extension| extension.to_str())
            .and_then(Language::from_extension)
    }

    /// The comment style of a language. JSON has no comments, so Cmd+/ does nothing there.
    pub fn comment_style(self) -> Option<CommentStyle> {
        match self {
            Self::TypeScript | Self::Tsx | Self::JavaScript | Self::Scss => {
                Some(CommentStyle::Line("//"))
            }
            Self::Css => Some(CommentStyle::Block("/*", "*/")),
            Self::Html | Self::Markdown => Some(CommentStyle::Block("<!--", "-->")),
            Self::Json => None,
        }
    }

    /// The tree-sitter grammar.
    pub(crate) fn grammar(self) -> tree_sitter::Language {
        match self {
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Language::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Language::Json => tree_sitter_json::LANGUAGE.into(),
            Language::Css => tree_sitter_css::LANGUAGE.into(),
            Language::Html => tree_sitter_html::LANGUAGE.into(),
            Language::Scss => tree_sitter_scss::language(),
            Language::Markdown => tree_sitter_md::LANGUAGE.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_map_to_languages_ignoring_case() {
        assert_eq!(Language::from_extension("ts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("TSX"), Some(Language::Tsx));
        assert_eq!(Language::from_extension("mjs"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("jsx"), Some(Language::JavaScript));
        assert_eq!(Language::from_extension("json"), Some(Language::Json));
        assert_eq!(Language::from_extension("css"), Some(Language::Css));
        assert_eq!(Language::from_extension("rs"), None);
        assert_eq!(Language::from_extension(""), None);
    }

    #[test]
    fn syntax_paths() {
        for path in ["README.MD", "guide.markdown", "notes.MarkDown"] {
            assert_eq!(
                Language::from_path(Path::new(path)),
                Some(Language::Markdown)
            );
        }
        let names = Language::ALL.map(Language::name);
        assert_eq!(
            names.join(" "),
            "typescript tsx javascript json css html scss markdown"
        );
        assert_eq!(
            Language::Markdown.comment_style(),
            Some(CommentStyle::Block("<!--", "-->"))
        );
        assert_eq!(Language::from_path(Path::new("source.mdx")), None);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;

            let path = Path::new(std::ffi::OsStr::from_bytes(b"file.md\xff"));
            assert_eq!(Language::from_path(path), None);
        }
    }

    #[test]
    fn paths_map_by_extension_only() {
        assert_eq!(
            Language::from_path(Path::new("/a/b/index.d.ts")),
            Some(Language::TypeScript)
        );
        assert_eq!(Language::from_path(Path::new("Makefile")), None);
        assert_eq!(Language::from_path(Path::new("dir.ts/readme")), None);
    }
}
