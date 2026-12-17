"""Extend the earlier trace in CI only. No worker output or driver timer changes."""
from pathlib import Path

driver = Path("crates/storm-perf/tests/scroll_work.rs")
anchor = '("OPENSTORM_SCROLL_OUTPUT".into(), path.display().to_string()),'
prefix, marker, source = driver.read_text().partition("fn async_highlights_407()")
assert source.count(anchor) == 1
driver.write_text(prefix + marker + source.replace(anchor, anchor + '''
                ("T115_PROXY".into(), (if pair == 0 || pair == 3 { "1" } else { "0" }).into()),'''))

scripts = Path("scripts/async115")
with (scripts / "events.rs").open("a") as out:
    out.write(Path(".github/dispatch115/poll.rs").read_text())
with (scripts / "instrument.py").open("a") as out:
    out.write(r"""
# gpui-pre 0.3.16 app/context.rs:225-233, app.rs:2712-2721,
# executor.rs:378-384,484, platform_scheduler.rs:45-53,108-113.
# Same weak entity, AsyncApp, scheduler, session and schedule_local.
# Retain a weak scheduler in the closure just as PlatformScheduler does.
edit(e, '''self.highlight_task = Some(cx.spawn(async move |this, cx| {
            let output = work.await;''', '''let this = cx.weak_entity();
        let mut app = cx.to_async();
        let local = cx.foreground_executor().scheduler_executor();
        let scheduler = std::sync::Arc::downgrade(local.scheduler());
        let session = local.session_id();
        let dispatch_no = std::sync::atomic::AtomicUsize::new(0);
        let dispatch = move |runnable| {
            let n = dispatch_no.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let Some(scheduler) = scheduler.upgrade() {
                crate::events::mark("submit", id, [n, 0, 0, 0, 0, 0]);
                scheduler.schedule_local(session, runnable);
                crate::events::mark("submitted", id, [n, 0, 0, 0, 0, 0]);
            }
        };
        self.highlight_task = Some(local.spawn_with_dispatch(async move {
            let cx = &mut app;
            let output = crate::events::observe(id, work).await;''')
edit(e, '''crate::events::mark("returned", id, [0; 6]);
        }));''', '''crate::events::mark("returned", id, [0; 6]);
        }, dispatch));''')
""")
