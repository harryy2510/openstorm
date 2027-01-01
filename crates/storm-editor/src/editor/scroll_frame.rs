//! One immutable source per preparation. The sink sees only consumed frames.
//! Hash clipped inputs and glyph calls, never font handles, pointers or the rope.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::*;

pub(super) fn digest(value: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

pub(super) struct Observer {
    pub launched: usize,
    pub source: Option<(usize, Range<usize>)>,
    pub deliver: bool,
    serial: Cell<usize>,
    publish: Rc<dyn Fn(Sample)>,
}

impl Observer {
    pub fn new(publish: impl Fn(Sample) + 'static) -> Self {
        Self {
            launched: 0,
            source: None,
            deliver: false,
            serial: Cell::new(0),
            publish: Rc::new(publish),
        }
    }

    // The editor allows a single job in flight. A retained or stale completion
    // must not change the job supplying the current spans.
    pub fn accept(&mut self, windows: &[Range<usize>]) {
        let [window] = windows else {
            panic!("scroll evidence requires one contiguous window");
        };
        self.source = Some((self.launched, window.clone()));
    }

    pub fn prepare(&self, canvas: Bounds<Pixels>, layout: &Layout, window: &Window) -> Prepared {
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        let visible = layout.visible_lines();
        Prepared {
            publish: self.publish.clone(),
            deliver: self.deliver,
            sample: Sample {
                serial,
                source: self.source.clone(),
                host: window.bounds(),
                canvas,
                scale: window.scale_factor(),
                metrics: layout.metrics,
                borrowed: visible.len(),
                rows: Vec::with_capacity(visible.len()),
                visible,
            },
        }
    }
}

#[derive(Debug)]
pub(super) struct Sample {
    pub serial: usize,
    pub source: Option<(usize, Range<usize>)>,
    pub host: Bounds<Pixels>,
    pub canvas: Bounds<Pixels>,
    pub scale: f32,
    pub metrics: Metrics,
    pub visible: Range<usize>,
    pub borrowed: usize,
    pub rows: Vec<PaintedRow>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) struct PaintedRow {
    pub display: usize,
    pub source: usize,
    pub bytes: usize,
    pub text: u64,
    pub gutter: Option<usize>,
    pub colors: Vec<(usize, Hsla)>,
    pub glyphs: usize,
    pub output: u64,
}

pub(super) struct Prepared {
    publish: Rc<dyn Fn(Sample)>,
    pub deliver: bool,
    sample: Sample,
}

impl Prepared {
    // Count each fresh layout at its call site. GPUI cache hits are still
    // layouts. Only an editor-level bypass can leave a borrowed row.
    pub fn shape(&mut self, source: usize, text: &str) -> Trace {
        self.sample.borrowed -= 1;
        Trace {
            source,
            bytes: text.len(),
            text: digest(text),
            ink: RefCell::default(),
        }
    }

    pub fn row(&mut self, display: usize, line: &ColoredLine, gutter: Option<usize>) {
        let trace = line.trace.as_ref().unwrap();
        let (glyphs, ink) = trace.ink.take();
        self.sample.rows.push(PaintedRow {
            display,
            source: trace.source,
            bytes: trace.bytes,
            text: trace.text,
            gutter,
            colors: line.colors.clone(),
            glyphs,
            output: ink.finish(),
        });
    }

    pub fn finish(self, bounds: Bounds<Pixels>) {
        assert_eq!(self.sample.canvas, bounds);
        assert_eq!(self.sample.rows.len(), self.sample.visible.len());
        (self.publish)(self.sample);
    }
}

pub(super) struct Trace {
    source: usize,
    bytes: usize,
    text: u64,
    ink: RefCell<(usize, DefaultHasher)>,
}

impl Trace {
    pub fn glyph(&self, byte: usize, at: gpui_kit::Point<Pixels>, color: Hsla) {
        let mut ink = self.ink.borrow_mut();
        ink.0 += 1;
        let x = at.x.as_f32().to_bits();
        let y = at.y.as_f32().to_bits();
        (byte, x, y, color).hash(&mut ink.1);
    }
}
