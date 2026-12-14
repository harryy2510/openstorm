use gpui_kit::{App, Global, Hsla, WindowAppearance, rgb};

/// Light or dark, following the OS appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

/// A user-selected theme shared by all windows. None follows the platform.
pub struct ThemeOverride(pub Option<Theme>);

impl Global for ThemeOverride {}

/// Every color the shared components use. Views take colors from here and
/// never write a color value of their own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub background: Hsla,
    pub foreground: Hsla,
    /// Text that matters less, such as a placeholder.
    pub muted: Hsla,
    /// Popups and tool windows.
    pub surface: Hsla,
    pub border: Hsla,
    /// The selected row of a list.
    pub selection: Hsla,
    /// The matched letters of a picker row.
    pub match_highlight: Hsla,
    /// The grip between a tool window and the editor.
    pub divider: Hsla,
}

impl Theme {
    pub fn effective(appearance: WindowAppearance, cx: &App) -> Self {
        cx.try_global::<ThemeOverride>()
            .and_then(|theme| theme.0)
            .unwrap_or_else(|| Self::from_appearance(appearance))
    }

    pub fn appearance(self) -> WindowAppearance {
        match self {
            Self::Light => WindowAppearance::Light,
            Self::Dark => WindowAppearance::Dark,
        }
    }

    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Theme::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Theme::Dark,
        }
    }

    pub fn colors(self) -> Colors {
        match self {
            Theme::Light => Colors {
                background: rgb(0xffffff).into(),
                foreground: rgb(0x080808).into(),
                muted: rgb(0x6c707e).into(),
                surface: rgb(0xf7f8fa).into(),
                border: rgb(0xebecf0).into(),
                selection: rgb(0xdfe1e5).into(),
                match_highlight: rgb(0x2e6bd6).into(),
                divider: rgb(0xc9ccd6).into(),
            },
            Theme::Dark => Colors {
                background: rgb(0x1e1f22).into(),
                foreground: rgb(0xbcbec4).into(),
                muted: rgb(0x868a91).into(),
                surface: rgb(0x2b2d30).into(),
                border: rgb(0x393b40).into(),
                selection: rgb(0x393b40).into(),
                match_highlight: rgb(0x6fa3ff).into(),
                divider: rgb(0x43454a).into(),
            },
        }
    }
}

impl Theme {
    /// Terminal base and bright colors adjusted for the theme's tool surface.
    pub fn terminal_ansi(self) -> [Hsla; 16] {
        let palette = match self {
            Self::Light => [
                0x202124, 0xb01e2e, 0x227238, 0x825c00, 0x2457b2, 0x8540a0, 0x096c77, 0x656972,
                0x535863, 0xc92236, 0x258141, 0x8c6604, 0x2d66c4, 0x933eb0, 0x067787, 0x282b30,
            ],
            Self::Dark => [
                0x242529, 0xe26b76, 0x77b07d, 0xd8b36c, 0x79a9ec, 0xbf8bd8, 0x72bcc6, 0xc3c6ce,
                0x73767f, 0xff8a94, 0x94ce99, 0xf3cb84, 0x9ac4ff, 0xd6a8ed, 0x8fdee7, 0xf1f2f5,
            ],
        };
        palette.map(|color| rgb(color).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_maps_to_theme() {
        assert_eq!(
            Theme::from_appearance(WindowAppearance::VibrantLight),
            Theme::Light
        );
        assert_eq!(
            Theme::from_appearance(WindowAppearance::VibrantDark),
            Theme::Dark
        );
    }

    #[test]
    fn light_and_dark_differ_in_every_token() {
        let (light, dark) = (Theme::Light.colors(), Theme::Dark.colors());
        assert_ne!(light.background, dark.background);
        assert_ne!(light.foreground, dark.foreground);
        assert_ne!(light.muted, dark.muted);
        assert_ne!(light.surface, dark.surface);
        assert_ne!(light.border, dark.border);
        assert_ne!(light.selection, dark.selection);
        assert_ne!(light.match_highlight, dark.match_highlight);
        assert_ne!(light.divider, dark.divider);
    }
}
