"""Apply to T146 A in a disposable tree. Decode the separate stderr marker."""
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
SRC = Path("crates/storm-app/src")


def decode(raw: bytes):
    """T146 records() can consume the same bytes. It ignores this prefix."""
    lines = [line for line in raw.splitlines() if b"isolated_git_ready" in line]
    if len(lines) != 1 or len(lines[0]) > 1024:
        raise ValueError("missing, ambiguous or oversized readiness record")
    fields = lines[0].decode("ascii").split(" ")
    if len(fields) != 5 or fields[0] != "isolated_git_ready":
        raise ValueError("bad readiness record")
    result = {}
    for key, field in zip(("ready", "start", "end", "returned"), fields[1:]):
        if not re.fullmatch(key + r"=(?:[0-9]{1,20},){7}[0-9]{1,20}", field):
            raise ValueError("bad lifecycle field")
        row = tuple(map(int, field.split("=")[1].split(",")))
        generation, released, deliveries, completed, index, git, a, b = row
        if not (generation == released == completed and 0 < deliveries <= git <= generation
                and index > 0 and max(row) < 2**64 and a == b == 0):
            raise ValueError("incomplete Git or index work")
        result[key] = row
    if len(set(result.values())) != 1:
        raise ValueError("work changed after readiness")
    return result


def edit(text, old, new):
    if not old or text.count(old) != 1:
        raise ValueError(f"expected exactly one Git patch site: {old}")
    return text.replace(old, new)


def apply(root: Path):
    src = root / SRC
    if src.resolve().is_relative_to(HERE.parents[2]):
        raise ValueError("use a disposable copy outside the checkout")
    panel = src / "git_panel.rs"
    worker = src / "perf/search/worker.rs"
    search = src / "perf/search.rs"
    picker = src / "search_picker.rs"
    for path in (panel, worker, search, picker):
        if not path.resolve().is_relative_to(src.resolve()) or path.stat().st_nlink != 1:
            raise ValueError("linked Git patch target")
    p = edit(panel.read_text(), "struct ProjectGit {", """struct ProjectGit {
    pub(crate) observed_git: Option<(PathBuf, u64)>,""")
    p = edit(p, "self.git.scan.take();", """let lease = crate::perf::Observer::default().scheduled();
        self.git.observed_git = lease.as_ref().map(|l| (dir.clone(), l.generation));
        self.git.scan.take();""")
    p = edit(p, "let result = git_worker(&executor, Default::default(), move || {",
             """let queued = lease.clone();
            let result = git_worker(&executor, Default::default(), move || {
                let _queued = queued;""")
    p = edit(p, "this.git.scan = None;", """if let Some(l) = &lease {
                    l.delivered(&result);
                }
                this.git.scan = None;""")

    x = edit(picker.read_text(), "    pub(super) fn perf_search_inputs(", """
    pub(super) fn isolated_find_inputs(&self) -> Option<(PathBuf, Snapshot)> {
        if self.search.rebuild || !self.search.pending.is_empty() {
            return None;
        }
        self.perf_search_inputs()
    }

    pub(super) fn perf_search_inputs(""")

    w = edit(worker.read_text(), "#[derive(Default)]\npub(crate) struct Observer",
             "#[cfg_attr(not(test), derive(Default))]\npub(crate) struct Observer")
    w = edit(w, "struct Jobs {", "struct Jobs {\n    lifecycle: Lifecycle,")
    w = edit(w, "state.running[kind] += 1;", """state.running[kind] += 1;
    let n = &mut state.lifecycle.counts.started[kind];
    *n = n.checked_add(1).unwrap();""")
    w = edit(w, "let start = clock();", """state.lifecycle.start = Some(state.snapshot());
        let start = clock();""")
    w = edit(w, "let end = clock();", """let end = clock();
    state.lifecycle.end = Some(state.snapshot());""")
    w = edit(w, "struct Reading {", (HERE / "readiness.rs").read_text() + "\nstruct Reading {")
    w = edit(w, "#[cfg(test)]\nmod tests {", (HERE / "lease.rs").read_text() + """
#[cfg(test)]
mod tests {
""" + (HERE / "mounted.rs").read_text() + (HERE / "race.rs").read_text())

    s = edit(search.read_text(), "let inputs = loop {", """let inputs = if session == Session::FindInFiles {
            loop {
                match find_dispatch(&handle, cx, deadline, std::convert::identity) {
                    Ok(Some(inputs)) => break Ok(inputs),
                    Ok(None) => poll.timer(Duration::from_millis(10)).await,
                    Err(error) => break Err(error),
                }
            }
        } else { loop {""")
    s = edit(s, "};\n        let result = match inputs", "} };\n        let result = match inputs")
    s = edit(s, "measure(&poll, session, root, files, delay, log).await", """
                let samples = measure(&poll, session, root, files, delay, log).await;
                if session == Session::FindInFiles {
                    handle.update(cx, |view, _, _| {
                        find_returned(view)
                    }).unwrap_or_else(|_| Err(io::Error::other("lost Find window")))
                      .and(samples)
                } else {
                    samples
                }""")
    s += """
fn find_dispatch<C: gpui_kit::AppContext, T>(
    handle: &WindowHandle<MainWindow>,
    cx: &mut C,
    deadline: Instant,
    launch: impl FnOnce((PathBuf, Snapshot)) -> T,
) -> io::Result<Option<T>> {
    handle.update(cx, |view, _, _| {
        let inputs = view.isolated_find_inputs();
        let generation = project(view, &inputs);
        let ready = worker::ready(generation, Instant::now() >= deadline)?;
        Ok(inputs.filter(|_| ready).map(launch))
    }).map_err(|_| io::Error::other("lost Find window"))?
}

fn find_returned(view: &MainWindow) -> io::Result<()> {
    worker::returned(project(view, &view.isolated_find_inputs()))
}

fn project(view: &MainWindow, inputs: &Option<(PathBuf, Snapshot)>) -> Option<u64> {
    let (root, _) = inputs.as_ref()?;
    let (dir, generation) = view.git.observed_git.as_ref()?;
    (root == dir).then_some(*generation)
}
"""
    for path, text in ((panel, p), (worker, w), (search, s), (picker, x)):
        path.write_text(text)


if __name__ == "__main__":
    apply(Path(sys.argv[1]))
