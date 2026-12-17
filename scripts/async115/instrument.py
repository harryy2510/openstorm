"""Instrument only disposable Mac source trees. Require unique anchors in both."""
from pathlib import Path
import sys

root = Path(sys.argv[1])
editor = root / "crates/storm-editor"
app = root / "crates/storm-app/src"
h = editor / "src/highlight.rs"
e = editor / "src/editor.rs"
w = editor / "src/scroll_work.rs"
p = app / "perf.rs"
trace = app / "perf/scroll_work.rs"


def edit(file, old, new):
    text = file.read_text()
    if text.count(old) != 1:
        raise ValueError((file.name, old))
    file.write_text(text.replace(old, new))


# Use the app's existing locked CPU clock for the same thread throughout each
# synchronous Job::run. Each GPUI foreground event uses the UI thread clock.
edit(editor / "Cargo.toml", '[dependencies]', '[dependencies]\nrustix = { version = "1.1.6", features = ["time"] }')
edit(root / "Cargo.lock", ' "regex",\n "storm-buffer",\n "storm-format",',
     ' "regex",\n "rustix",\n "storm-buffer",\n "storm-format",')
edit(editor / "src/lib.rs", 'pub mod highlight;', 'pub mod highlight;\npub mod events;')
(editor / "src/events.rs").write_bytes(Path("scripts/async115/events.rs").read_bytes())

edit(h, 'impl Job {', '''impl Job {
    pub(crate) fn interval(&self) -> [usize; 6] {
        let [q] = self.window.ranges() else { panic!("expected plain viewport") };
        [q.start, q.end, self.edits.len(), self.full as usize, self.version as usize,
         self.tree.as_ref().is_some_and(|tree| tree.has_tree()) as usize]
    }
''')
edit(h, 'impl Highlighter {', '''impl Highlighter {
    pub(crate) fn sample_coverage(&self, visible: &Range<usize>) {
        let [q] = self.covered.ranges() else { panic!("expected plain viewport") };
        crate::events::mark("request", 0, [visible.start, visible.end, q.start, q.end,
                                          self.running as usize, self.disabled as usize]);
    }
''')
edit(e, 'let job = if let Some(regions) = regions {',
     '''highlighter.sample_coverage(&visible);
        let job = if let Some(regions) = regions {''')
edit(e, 'let work = cx.background_executor().spawn(async move { job.run() });',
     '''let id = crate::events::id();
        crate::events::mark("enqueue", id, job.interval());
        let work = cx.background_executor().spawn(async move {
            crate::events::mark("worker", id, [0; 6]);
            let result = job.run();
            crate::events::mark("completed", id, [0; 6]);
            result
        });''')
edit(e, '''let output = work.await;
            this.update(cx, |editor, cx| editor.finish_highlight(output, cx))
                .ok();''', '''let output = work.await;
            crate::events::mark("deliver", id, [0; 6]);
            this.update(cx, |editor, cx| {
                let accepted = editor.highlighter.as_ref().is_some_and(|h| h.accepts(&output));
                crate::events::mark("accept", id, [accepted as usize, 0, 0, 0, 0, 0]);
                editor.finish_highlight(output, cx)
            }).ok();
            crate::events::mark("returned", id, [0; 6]);''')

edit(w, 'pub durations: [Duration; 3],', 'pub durations: [Duration; 3],\n    pub cpu_ns: [u64; 3],')
edit(w, 'Some(Timer(probe.clone(), phase, (state.clock)()))',
     'Some(Timer(probe.clone(), phase, (state.clock)(), crate::events::cpu()))')
edit(w, 'pub struct Timer(Probe, Phase, Instant);', 'pub struct Timer(Probe, Phase, Instant, u64);')
edit(w, 'let Self(probe, phase, start) = self;', 'let Self(probe, phase, start, cpu) = self;')
edit(w, 'state.work.durations[*phase as usize] += elapsed;',
     '''state.work.durations[*phase as usize] += elapsed;
        state.work.cpu_ns[*phase as usize] += crate::events::cpu() - *cpu;''')
edit(trace, '"phases_ns": phases,', '"phase_cpu_ns": w.cpu_ns, "phases_ns": phases,')
edit(trace, 'cx.background_executor()','''let edges = storm_editor::events::close();
        cx.background_executor()''')
edit(trace, '"enabled": enabled,', '"edges": edges, "enabled": enabled,')

# Preserve Driver's actual Instant and elapsed. CPU reads follow the sampled
# boundaries by probe overhead. The 1001st dispatch is the unmoved clamp.
edit(p, '''Step::Scroll => {
            let start = Instant::now();''', '''Step::Scroll => {
            let start = Instant::now();
            storm_editor::events::at("dispatch", 0, start, [0; 6]);''')
edit(p, '''let mut driver = driver.borrow_mut();
            if moved {''', '''storm_editor::events::mark("moved", 0, [moved as usize, 0, 0, 0, 0, 0]);
            let mut driver = driver.borrow_mut();
            if moved {''')
edit(p, 'trace.finish(Some(elapsed));', '''storm_editor::events::at("painted", 0, start + elapsed, [0; 6]);
                trace.finish(Some(elapsed));''')
edit(p, 'trace.finish(None);', '''storm_editor::events::mark("missed", 0, [0; 6]);
                trace.finish(None);''')
