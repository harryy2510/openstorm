use gpui_kit::{FontId, GlyphId, Hsla, ShapedGlyph, ShapedRun, TextRun, Window, font, px, size};

use super::{ColorCursor, EditorFont};

pub(super) type Blank = (FontId, GlyphId);

/// Resolve the bundled font's empty space once per font change. Custom fonts
/// can substitute a visible glyph when shaping even a nominally empty space.
pub(super) fn measure(window: &Window, settings: &EditorFont, id: FontId) -> Option<Blank> {
    if settings.family.as_ref() != super::FONT_FAMILY {
        return None;
    }
    let system = window.text_system();
    let font_size = px(settings.size);
    let bounds = system.typographic_bounds(id, font_size, ' ').ok()?;
    if bounds.size != size(px(0.), px(0.)) {
        return None;
    }
    let runs = [TextRun {
        len: 1,
        font: font(settings.family.clone()),
        ..Default::default()
    }];
    let layout = system.layout_line(" ", font_size, &runs, None);
    let [run] = layout.runs.as_slice() else {
        return None;
    };
    let [glyph] = &*run.glyphs else {
        return None;
    };
    let known = run.font_id == id && !glyph.is_emoji && glyph.id.0 != 0;
    known.then_some((id, glyph.id))
}

/// Keep the original positions and walk every color transition, even for
/// spaces. A combining mark can share a space's byte index but still has ink.
pub(super) fn painted<'a>(
    run: &'a ShapedRun,
    blank: Option<Blank>,
    colors: &'a mut ColorCursor<'_>,
) -> impl Iterator<Item = (&'a ShapedGlyph, Hsla)> {
    run.glyphs.iter().filter_map(move |glyph| {
        let color = colors.at(glyph.index);
        let draw = glyph.is_emoji || blank != Some((run.font_id, glyph.id));
        draw.then_some((glyph, color))
    })
}

#[cfg(test)]
mod tests {
    use gpui_kit::point;

    use super::*;

    #[test]
    fn blank_spaces_keep_positions_colors_and_fallback_ink() {
        let mut run = ShapedRun {
            font_id: FontId(1),
            glyphs: [(3, 0), (3, 1), (7, 1), (8, 2), (3, 3)]
                .into_iter()
                .map(|(id, index)| ShapedGlyph {
                    id: GlyphId(id),
                    position: point(px(index as f32 * 8.), px(0.)),
                    index,
                    is_emoji: index == 3,
                })
                .collect(),
        };
        let blank = Some((FontId(1), GlyphId(3)));
        let text = gpui_kit::black();
        let token = gpui_kit::red();
        let runs = [(2, text), (1, token)];
        let mut colors = ColorCursor::new(&runs, text);
        let output: Vec<_> = painted(&run, blank, &mut colors)
            .map(|(glyph, color)| (glyph.position.x, color))
            .collect();
        assert_eq!(output, [(px(8.), text), (px(16.), token), (px(24.), text)]);
        assert_eq!(painted(&run, None, &mut colors).count(), 5);
        run.font_id = FontId(2);
        assert_eq!(painted(&run, blank, &mut colors).count(), 5);
    }
}
