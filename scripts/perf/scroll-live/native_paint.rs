// Actions patches these T126 sites with the same sprites() used on window.rs.
#[derive(Clone, Copy)]
struct Point<T> { x: T, y: T }
#[derive(Clone, Copy)]
struct Size<T> { width: T, height: T }
#[derive(Clone, Copy)]
struct Bounds<T> { origin: Point<T>, size: Size<T> }
#[derive(Clone, Copy)]
struct ScaledPixels(f32);
#[derive(Clone, Copy)]
struct Mask { bounds: Bounds<ScaledPixels> }
struct Glyph(u16);
struct Params {
    glyph_id: Glyph, font_size: u8, is_emoji: bool, subpixel_rendering: bool,
    subpixel_variant: u8, dilation: u8, scale_factor: f32,
}
#[derive(Clone, Copy)]
struct MonochromeSprite { bounds: Bounds<ScaledPixels>, content_mask: Mask, color: [u32; 4] }
type SubpixelSprite = MonochromeSprite;
#[derive(Clone, Copy)]
struct PolychromeSprite { bounds: Bounds<ScaledPixels>, content_mask: Mask, opacity: f32 }
struct Scene(bool);
struct Frame { scene: Scene }
struct Window { next_frame: Frame }
impl Scene {
    fn try_insert_primitive(&self, _: ()) -> bool { self.0 }
}
impl From<MonochromeSprite> for () { fn from(_: MonochromeSprite) {} }
impl From<PolychromeSprite> for () { fn from(_: PolychromeSprite) {} }

impl Window {
    fn paint(&self, i: usize, change: &str) {
        let params = Params {
            glyph_id: Glyph(if change == "glyph" && i == 0 { 8 } else { 7 }),
            font_size: 14, is_emoji: i == 2, subpixel_rendering: i == 1,
            subpixel_variant: 0, dilation: 1, scale_factor: 2.,
        };
        let origin = Point { x: i + usize::from(change == "origin" && i == 0), y: 1 };
        let rect = |x| Bounds {
            origin: Point { x: ScaledPixels(x), y: ScaledPixels(1.) },
            size: Size { width: ScaledPixels(10.), height: ScaledPixels(12.) },
        };
        let bounds = rect(if change == "bounds" && i == 0 { 2. } else { 1. });
        let content_mask = Mask { bounds: rect(if change == "mask" && i == 0 { 1. } else { 0. }) };
        let miss = i == if change == "miss" { 2 } else { 0 };
        if params.is_emoji {
            crate::native::count(23 + usize::from(params.is_emoji), 1);
            if miss { let _raster = crate::native::start(6); tick(20); }
            let opacity = if change == "emoji" { 0.5 } else { 1. };
            let kept = self.next_frame.scene.try_insert_primitive(PolychromeSprite {
                bounds, content_mask, opacity,
            }.into()); crate::native::count(if kept { 26 } else { 27 }, 1);
        } else {
            crate::native::count(23 + usize::from(params.is_emoji), 1);
            if miss { let _raster = crate::native::start(6); tick(20); }
            let mut color = [0, 0, 0, 1f32.to_bits()];
            if change == "mono" && i == 0 { color[0] = 0.5f32.to_bits(); }
            if change == "subpixel" && i == 1 { color[3] = 0.5f32.to_bits(); }
            if params.subpixel_rendering {
                let kept = self.next_frame.scene.try_insert_primitive(SubpixelSprite {
                    bounds, content_mask, color,
                }.into()); crate::native::count(if kept { 26 } else { 27 }, 1);
            } else {
                let kept = self.next_frame.scene.try_insert_primitive(MonochromeSprite {
                    bounds, content_mask, color,
                }.into()); crate::native::count(if kept { 26 } else { 27 }, 1);
            }
        }
    }
}
