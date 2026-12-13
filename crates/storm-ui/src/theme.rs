use gpui_kit::{Hsla, WindowAppearance, rgb};

/// Light or dark, following the OS appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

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
