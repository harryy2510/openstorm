"""Mount T248 on a disposable copy of either #292 app, before building it."""
from hashlib import sha1
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "find-isolation"))
from git_ready import edit

SRC = Path("crates/storm-app/src")
PINS = {
    "perf.rs": "a0e2ca06318510634f602fdad836978814b4d024",
    "perf/idle.rs": "aabcc6a74a40a5f555a9cb9765b3ec44cce3c5f3",
}

ORIGINAL = '''    let first = startup.clone();
    window.on_next_frame(move |window, _| {
        emit(r#"{"event":"phase","phase":"frame1"}"#);
        window.on_next_frame(move |window, cx| first.first_frame(window, cx));
    });'''

OBSERVED = '''    let first = startup.clone();
    let mut observation = callback::Probe::register(&startup);
    window.on_next_frame(move |window, _| {
        if let Some(probe) = &mut observation {
            probe.first();
        }
        let line = r#"{"event":"phase","phase":"frame1"}"#;
        if let Some(probe) = &mut observation {
            probe.frame(line);
            probe.nested();
        } else {
            emit(line);
        }
        window.on_next_frame(move |window, cx| {
            if let Some(mut probe) = observation {
                probe.second();
                first.announce(|json| probe.announce(json), || unreachable!());
                probe.finish(cx);
            } else {
                first.first_frame(window, cx);
            }
        });
    });'''


def mount(root):
    root = Path(root).resolve()
    src = root / SRC
    if root.is_relative_to(HERE.parents[2]) or src.resolve() != src:
        raise ValueError("use a disposable checkout")
    for name, pin in PINS.items():
        path = src / name
        if path.resolve() != path or not path.is_file() or path.stat().st_nlink != 1:
            raise ValueError("missing or linked app source")
        data = path.read_bytes()
        if sha1(f"blob {len(data)}\0".encode() + data).hexdigest() != pin:
            raise ValueError("changed startup mount site")

    perf = edit((src / "perf.rs").read_text(), ORIGINAL, OBSERVED)
    idle = edit((src / "perf/idle.rs").read_text(), "    fn announce(&self, write:",
                "    pub(super) fn announce(&self, write:")
    # Swap the destination under test, keeping both original output operations.
    perf = edit(perf, "    let mut out = std::io::stdout().lock();", """
    #[cfg(not(test))]
    let mut out = std::io::stdout().lock();
    #[cfg(test)]
    let mut out: Box<dyn std::io::Write> = if callback::mounted::active() {
        Box::new(callback::mounted::Output)
    } else {
        Box::new(std::io::stdout().lock())
    };""")
    perf = edit(perf, "    let startup = Startup::new(Session::from_env(), || {", """
    let session = Session::from_env();
    #[cfg(test)]
    let session = callback::mounted::session().unwrap_or(session);
    let startup = Startup::new(session, || {
        #[cfg(test)]
        if callback::mounted::active() {
            return callback::mounted::idle();
        }""")
    module = ("mod callback {\n" + (HERE / "callback_clock.rs").read_text()
              + (HERE / "callback.rs").read_text()
              + "\n#[cfg(test)] pub(super) mod mounted {\n"
              + (HERE / "callback_tests.rs").read_text() + "\n}\n}\n")
    perf = edit(perf, "mod idle;", "mod idle;\n" + module)
    (src / "perf.rs").write_text(perf)
    (src / "perf/idle.rs").write_text(idle)


if __name__ == "__main__":
    mount(sys.argv[1])
