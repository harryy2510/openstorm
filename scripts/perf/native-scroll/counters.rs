// Included in disposable gpui-pre. Every clocked span has a fixed parent.
// Per lane, 7 triples of count, elapsed ns, thread CPU ns, then event counts.
use std::cell::{Cell, RefCell};
use std::time::Instant;
#[cfg(not(test))]
use std::time::Instant as Wall;
#[cfg(test)]
use controls::Wall;

pub type Counts = [[u64; 32]; 2];
type Clock = fn() -> u64;
thread_local! {
    static CPU: Cell<Option<Clock>> = const { Cell::new(None) };
    static LANE: Cell<Option<usize>> = const { Cell::new(None) };
    static TOP: Cell<Option<usize>> = const { Cell::new(None) };
    static DATA: RefCell<Counts> = const { RefCell::new([[0; 32]; 2]) };
}

pub fn begin(clock: Clock) {
    assert!(CPU.replace(Some(clock)).is_none());
}

pub fn finish() -> Counts {
    assert!(LANE.get().is_none() && TOP.get().is_none());
    CPU.take().unwrap();
    DATA.take()
}

pub fn count(event: usize, n: u64) {
    if let Some(i) = LANE.get() {
        DATA.with_borrow_mut(|d| d[i][event] += n);
    }
}

pub struct Span(usize, Instant, u64);
const PARENT: [Option<usize>; 7] = [None, Some(0), Some(1), Some(2), Some(2), None, Some(5)];

pub fn start(kind: usize) -> Option<Span> {
    LANE.get()?;
    assert_eq!(TOP.replace(Some(kind)), PARENT[kind]);
    count(kind * 3, 1);
    Some(Span(kind, Wall::now(), CPU.get().unwrap()()))
}

impl Drop for Span {
    fn drop(&mut self) {
        let cpu = CPU.get().unwrap()().checked_sub(self.2).expect("CPU reversed");
        let elapsed = Wall::now().checked_duration_since(self.1).expect("wall reversed");
        count(self.0 * 3 + 1, elapsed.as_nanos().try_into().unwrap());
        count(self.0 * 3 + 2, cpu);
        assert_eq!(TOP.replace(PARENT[self.0]), Some(self.0));
    }
}

pub struct Row(Option<Span>);
pub fn row(active: bool, lane: usize, kind: usize) -> Option<Row> {
    if !active { return None; }
    assert!(CPU.get().is_some() && LANE.replace(Some(lane)).is_none());
    Some(Row(start(kind)))
}

impl Drop for Row {
    fn drop(&mut self) {
        drop(self.0.take());
        LANE.take().unwrap();
    }
}

// Exercise the native paths on a live Mac paint in a dedicated control process.
// Use a private cache for forced frame rollover and a real second window for isolation.
#[cfg(not(test))]
pub fn control(window: &mut crate::Window, cx: &crate::App, origin: crate::Point<crate::Pixels>) {
    use crate::{WindowTextSystem, TextRun, font, point, px, rgb};
    let system = WindowTextSystem::new(cx.text_system().clone());
    let other = OTHER.with(|o| o.get().unwrap().clone());
    assert!(!std::rc::Rc::ptr_eq(&other, window.text_system()));
    let size = px(23.125);
    let text = "Q \tQ";
    let runs = [TextRun {
        len: text.len(), font: font(".AppleSystemUIFont"), color: rgb(0).into(),
        background_color: None, underline: None, strikethrough: None,
    }];
    let shape = || {
        let _scope = row(true, 0, 0);
        system.layout_line(text, size, &runs, None)
    };
    begin(|| 0);
    drop(shape());
    let cold = DATA.with_borrow(|d| d[0]);
    assert_eq!((cold[3], cold[6], cold[9], cold[12]), (1, 1, 1, 1));
    drop(shape());
    system.finish_frame();
    let line = shape();
    drop(other.layout_line(text, size, &runs, None));
    let warm = DATA.with_borrow(|d| d[0]);
    assert_eq!((warm[21], warm[22]), (1, 1));
    assert_eq!(cold[3..21], warm[3..21]);
    let run = &line.runs[0];
    let at = point((origin.x + px(48.)).round(), (origin.y + px(48.)).round());
    {
        let _scope = row(true, 1, 5);
        for pos in [at, at, at - point(px(4096.), px(4096.))] {
            window.paint_glyph(pos, run.font_id, run.glyphs[0].id, size, runs[0].color).unwrap();
        }
        let painted = DATA.with_borrow(|d| d[1]);
        assert_eq!(painted[18], 1);
        assert_eq!(painted[23..29], [3, 0, 0, 2, 1, 0]);
        let blank = line.runs.iter().find_map(|r| r.glyphs.iter()
            .find(|g| g.index == 1).map(|g| (r.font_id, g.id))).unwrap();
        window.paint_glyph(at, blank.0, blank.1, size, runs[0].color).unwrap();
    }
    let [body, gutter] = finish();
    assert_eq!(body, warm);
    // Apple dilates bounds even on some blank glyphs. Do not equate whitespace and zero bounds.
    assert_eq!(gutter[23], 4);
    assert_eq!(gutter[25] + gutter[26], 3);
    assert_eq!(gutter[28], 0);
}

pub fn cpu() -> u64 { CPU.get().map_or(0, |f| f()) }

#[cfg(not(test))]
thread_local! {
    static OTHER: std::cell::OnceCell<std::rc::Rc<crate::WindowTextSystem>> = const { std::cell::OnceCell::new() };
}

#[cfg(not(test))]
pub fn open_control_window(cx: &mut crate::App) {
    use crate::AppContext as _;
    let options = crate::WindowOptions { show: false, focus: false, ..Default::default() };
    cx.open_window_sync(options, |window, cx| {
        OTHER.with(|o| assert!(o.set(window.text_system().clone()).is_ok()));
        cx.new(|_| crate::Empty)
    }).unwrap();
}

#[cfg(test)]
mod controls {
    use super::{Cell, Instant, begin, count, finish, row, start};
    thread_local! {
        static ORIGIN: Instant = Instant::now();
        static TICKS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    }

    pub(super) struct Wall;
    impl Wall {
        pub(super) fn now() -> Instant {
            ORIGIN.with(|base| *base + std::time::Duration::from_micros(TICKS.get().0))
        }
    }
    fn tick(wall: u64, cpu: u64) { TICKS.set((wall, cpu)); }
    fn setup() {
        tick(0, 0);
        begin(|| TICKS.get().1);
    }

    #[test]
    fn native_row_costs() {
        setup();
        let layout = row(true, 0, 0);
        tick(5, 5);
        let platform = start(1);
        tick(10, 10);
        let inner = start(2);
        tick(15, 12);
        let tab = start(3);
        tick(20, 16);
        drop(tab);
        tick(25, 18);
        let line = start(4);
        tick(65, 48);
        drop(line);
        tick(70, 50);
        drop(inner);
        tick(75, 55);
        drop(platform);
        tick(80, 60);
        drop(layout);
        tick(90, 70);
        let paint = row(true, 0, 5);
        count(23, 1);
        tick(95, 75);
        let raster = start(6);
        tick(105, 80);
        drop(raster);
        count(26, 1);
        tick(110, 85);
        drop(paint);
        let [body, gutter] = finish();
        assert_eq!(gutter, [0; 32]);
        assert_eq!(body[..21], [1, 80000, 60, 1, 70000, 50, 1, 60000, 40, 1, 5000, 4,
                                1, 40000, 30, 1, 20000, 15, 1, 10000, 5]);
        std::fs::write(std::env::var_os("NESTED_SAMPLE").unwrap(), format!("{body:?}")).unwrap();
    }

    #[test]
    #[should_panic(expected = "wall reversed")]
    fn reversed_wall() {
        setup();
        tick(2, 1);
        let span = row(true, 0, 0);
        tick(1, 2);
        drop(span);
    }

    #[test]
    #[should_panic(expected = "CPU reversed")]
    fn reversed_cpu() {
        setup();
        tick(1, 2);
        let span = row(true, 0, 0);
        tick(2, 1);
        drop(span);
    }

    #[test]
    #[should_panic]
    fn escaped_child() {
        setup();
        let layout = row(true, 0, 0);
        std::mem::forget(start(1));
        drop(layout);
    }
}
