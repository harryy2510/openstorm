"""Extend a T184 mount once, before the T139 preflights. No capture."""
import difflib
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import mount
import hooks
from build import NATIVE, edit, git


def bridge(path):
    if "fn begin_live(" in path.read_text():
        raise ValueError("native bridge already installed")
    edit(path, "pub struct Span(usize, Instant, u64);",
         (HERE / "native_bridge.rs").read_text() + "\npub struct Span(usize, Instant, u64);")
    edit(path, "Some(Span(kind, Wall::now(), CPU.get().unwrap()()))",
         "boundary(kind, true); Some(Span(kind, Wall::now(), CPU.get().unwrap()()))")
    site = "assert_eq!(TOP.replace(PARENT[self.0]), Some(self.0));"
    edit(path, site, site + "\n        boundary(self.0, false);")


def sprites(path):
    # GPUI 0.3.16 window.rs:5639-5679,5731-5760. No local font or atlas IDs.
    text = path.read_text()
    for site, extra, count in [
        ("crate::native::count(23 + usize::from(params.is_emoji), 1);", """
        if crate::native::active() {
            crate::native::submission((params.glyph_id.0, params.font_size, params.is_emoji,
                params.subpixel_rendering, params.subpixel_variant, params.dilation,
                params.scale_factor.to_bits(), origin.x, origin.y));
        }""", 2),
        ("let _raster = crate::native::start(6);", ' crate::native::submission("miss");', 2),
    ]:
        if text.count(site) != count:
            raise ValueError("unexpected GPUI paint sites")
        text = text.replace(site, site + extra)
    # Bind the Copy sprite once so the identity sees the exact submitted
    # color (including element opacity) or the emoji's opacity.
    insert = "self.next_frame.scene.try_insert_primitive("
    count = "crate::native::count(if kept { 26 } else { 27 }, 1);"
    end = ".into()); " + count
    if text.count(count) != 3:
        raise ValueError("unexpected GPUI insertion count")
    for kind in ("Monochrome", "Subpixel", "Polychrome"):
        start = "let kept = " + insert + kind + "Sprite {"
        if text.count(start) != 1:
            raise ValueError("unexpected GPUI sprite site")
        before, body = text.split(start)
        fields, after = body.split(end, 1)
        appearance = "sprite.opacity.to_bits()" if kind == "Polychrome" else "sprite.color"
        text = (before + "let sprite = " + kind + "Sprite {" + fields + "; let kept = "
                + insert + "sprite.into()); " + count + """
            if crate::native::active() {
                let bits = |b: crate::Bounds<crate::ScaledPixels>| [
                    b.origin.x.0.to_bits(), b.origin.y.0.to_bits(),
                    b.size.width.0.to_bits(), b.size.height.0.to_bits()];
                crate::native::submission((kept, bits(sprite.bounds),
                    bits(sprite.content_mask.bounds), """ + appearance + """));
            }""" + after)
    path.write_text(text)


def editor_hooks(live, frame):
    with live.open("a") as out:
        print((HERE / "native_frame.rs").read_text(), file=out)
    edit(frame, "if let Some(source) = sample.source {", """if let Some(source) = sample.source {
        let b = sample.canvas;
        live::geometry([b.origin.x.as_f32(), b.origin.y.as_f32(), b.size.width.as_f32(),
            b.size.height.as_f32(), sample.scale], sample.visible.clone());""")


def app_hooks(app):
    edit(app, "gpui_kit::native::begin(cpu);",
         "gpui_kit::native::begin_live(cpu, storm_editor::live::native_phase);")
    edit(app, "if self.enabled { gpui_kit::native::finish(); }",
         "if self.enabled { gpui_kit::native::finish_live(); }")
    edit(app, "native: gpui_kit::native::Counts,", """native: gpui_kit::native::Counts,
    details: gpui_kit::native::Details,
    submissions: [u64; 2],
    geometry: Option<([f32; 5], [usize; 2])>,""")
    edit(app, "let (cpu, native) = if self.enabled {", "let (cpu, (native, details, submissions)) = if self.enabled {")
    edit(app, "gpui_kit::native::finish())", "gpui_kit::native::finish_live())")
    edit(app, "let index = self.records.len();", r'''let index = self.records.len();
        if storm_editor::live::control_ready() {
            assert!(elapsed.is_some() && index == 0);
            let (_, visible) = storm_editor::live::take_geometry().unwrap();
            assert_eq!(visible, [10, 46]);
            for (lane, digest) in native.iter().zip(submissions) {
                assert_eq!(lane[0] + work.reused as u64, 36);
                assert_eq!(lane[0], lane[3]+lane[21]+lane[22]);
                assert_eq!(lane[15], 36);
                assert_ne!(digest, 0);
            }
            assert!(native[1][3] > 0 && details[1][12] != 0);
            println!("openstorm-perf {{\"event\":\"native_row_costs\"}}");
            std::process::exit(0);
        }''')
    edit(app, "work, cpu, native,", """work, cpu, native, details, submissions,
            geometry: storm_editor::live::take_geometry(),""")
    edit(app, '"native": self.native,', '''"native": self.native, "details": self.details,
            "submissions": self.submissions, "geometry": self.geometry,''')


def extend(root, side):
    if git("-C", str(root), "rev-parse", "HEAD").strip() != mount.PINS[side]:
        raise ValueError("wrong pinned tree")
    src = root / "crates/storm-editor/src"
    editor_hooks(src / "live.rs", src / "editor/scroll_frame.rs")
    # T126 expects argv and an evidence directory in the reviewed checkout.
    saved = sys.argv
    try:
        sys.argv = [str(NATIVE / "patch.py"), str(root), side]
        ctx = runpy.run_path(sys.argv[0])
    finally:
        sys.argv = saved
    edit(ctx["editor"], "self.scroll_control = false;", "self.scroll_control = true;")
    control = r'''if std::env::var_os("NATIVE_ROW_CONTROL").is_some() {
            gpui_kit::native::control(window, cx, bounds.origin);
            println!("openstorm-perf {{\"event\":\"native_row_costs\"}}");
            std::process::exit(0);
        }'''
    edit(ctx["editor"], control, """if live::start_control() {
            gpui_kit::native::control(window, cx, bounds.origin);
        }""")
    hooks.instrument(ctx)
    gpui, _, window, _, _ = ctx["files"]
    bridge(gpui)
    sprites(window)
    app_hooks(ctx["app"])
    # The real backend must exercise both cache lanes, in addition to T126's
    # clipping, blank, other-window, tab and atlas assertions.
    edit(gpui, "let [body, gutter] = finish();\n    assert_eq!(body, warm);", """{
        let mut number = runs[0].clone();
        number.len = 2;
        let shape_number = || {
            let _scope = row(true, 1, 0);
            drop(system.layout_line("42", size, &[number.clone()], None));
        };
        shape_number();
        shape_number();
        system.finish_frame();
        shape_number();
    }
    let [body, gutter] = finish();
    assert_eq!(gutter[0], 3);
    assert_eq!((gutter[3], gutter[21], gutter[22]), (1, 1, 1));
    assert_eq!(body, warm);
    assert_ne!(PAINT.take()[1], 0);""")
    with (Path("evidence") / f"{side}-gpui.patch").open("w") as out:
        for path, old in ctx["original"].items():
            rel = str(path.relative_to(ctx["dest"]))
            out.writelines(difflib.unified_diff(old.splitlines(True), path.read_text().splitlines(True),
                                               "a/" + rel, "b/" + rel))


def require_pass(log):
    if len(re.findall(r"^test live_native_delivery \.\.\. ok$", log, re.M)) != 1:
        raise ValueError("missing native delivery pass")


def preflight(root, binary, mode, temp):
    """Call on P, M, B/R and B/U after T184. Give each a fresh private temp."""
    side = "B" if mode in ("R", "U") else mode
    if git("-C", str(root), "rev-parse", "HEAD").strip() != mount.PINS[side]:
        raise ValueError("wrong source")
    # Reuse the T126 child and require its post-assertion event on the Mac.
    test = root / "crates/storm-perf/tests/live_native.rs"
    test.parent.mkdir(exist_ok=True)
    source = (NATIVE / "sessions.rs").read_text().split("#[test]\nfn native_scroll_pairs()")[0]
    source = mount.once(source, 'dir.join("A")', 'PathBuf::from(env::var_os("LIVE_APP").unwrap())')
    source = mount.once(source, 'run.expect_event("native_row_costs",', '''run.expect_event("first_highlight", Duration::from_secs(60)).unwrap();
    run.expect_event("native_row_costs",''')
    source = mount.once(source, "fn native_row_costs()", "fn live_native_delivery()")
    if not test.exists():
        with test.open("x") as out:
            out.write(source)
    if test.read_text() != source:
        raise ValueError("native preflight drift")
    log = subprocess.check_output(
        ["cargo", "test", "--locked", "-p", "storm-perf", "--test", "live_native",
         "live_native_delivery", "--", "--exact", "--color", "never"], cwd=root, text=True,
        env=dict(os.environ, REUSE_PATH=mode, RUNNER_TEMP=str(temp), LIVE_APP=str(binary),
                 IDENTITY=str(temp / "identity")))
    print(mode, log, flush=True)
    require_pass(log)
