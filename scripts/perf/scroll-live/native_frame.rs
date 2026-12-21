// App and controlled launches install this function on the observed thread.
pub fn native_phase(enter: bool, raster: bool) {
    phase(enter, if raster { Phase::Raster } else { Phase::Native });
}

type Mount = ([f32; 5], [usize; 2]);
thread_local! { static MOUNT: RefCell<Option<Mount>> = const { RefCell::new(None) }; }

pub fn geometry(canvas: [f32; 5], rows: Range<usize>) {
    with(|s| if s.moving && s.step <= 1000 {
        assert!(MOUNT.replace(Some((canvas, [rows.start, rows.end]))).is_none());
    });
}

pub fn take_geometry() -> Option<Mount> { MOUNT.take() }

thread_local! {
    static CONTROL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PREFLIGHT: bool = std::env::var_os("NATIVE_ROW_CONTROL").is_some();
}

pub fn start_control() -> bool { PREFLIGHT.with(|enabled| *enabled && !CONTROL.replace(true)) }
pub fn control_ready() -> bool { CONTROL.get() }
