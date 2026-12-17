"""Patch only disposable source A and two checksum-pinned registry copies."""
import hashlib
import os
from pathlib import Path
import shutil
import sys
import tarfile

root = Path(sys.argv[1])
temp = Path(os.environ["RUNNER_TEMP"])
cache = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"


def edit(file, old, new):
    data = file.read_text()
    if data.count(old) != 1:
        raise ValueError(f"source changed: {file.name}")
    file.write_text(data.replace(old, new))


def unpack(name, digest):
    folder = temp / (name + "-0.3.16")
    archive, = cache.glob(f"*/{folder.name}.crate")
    if folder.exists() or hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise ValueError("GPUI archive mismatch")
    with tarfile.open(archive) as source:
        source.extractall(temp, **({"filter": "data"} if hasattr(tarfile, "data_filter") else {}))
    pin = f'name = "{name}"\nversion = "0.3.16"\n'
    edit(root / "Cargo.lock", pin + 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
         + f'checksum = "{digest}"\n', pin)
    return folder


apple = unpack("gpui-pre-apple", "6e1d3d68f8d9ce1558d054012c8585c586a210e27d8b2049fccdcc821cf9db5a")
mac = unpack("gpui-pre-macos", "c4dc5323d8d8a3285a457b6122c035341df2130a720f91dfaa808f94777eee78")
shutil.copyfile("scripts/native.rs", apple / "src/native.rs")
edit(apple / "src/gpui_apple.rs", "mod dispatcher;", "pub mod native;\nmod dispatcher;")
edit(apple / "src/dispatcher.rs", "    runnable.run();", """
    let id = if location.file().ends_with("storm-app/src/perf/idle.rs") && location.line() == 197 {
        9
    } else { 8 };
    let span = crate::native::span(id);
    runnable.run();
    drop(span);""")

window = mac / "src/window.rs"
for site, name in enumerate(("display_layer", "step", "display_link_frame", "draw_after_input",
                             "handle_view_event", "display_link_output_callback"), 1):
    path = window if site != 6 else mac / "src/display_link.rs"
    data = path.read_text()
    start = data.index("fn " + name + "(")
    signature = data[start:data.index("{", start) + 1]
    edit(path, signature, signature + f"\n    let _native_span = gpui_apple::native::span({site});")
anchor = "        if lock.activated_least_once {\n            if let Some(mut callback) = lock.request_frame_callback.take() {"
edit(window, anchor, anchor + "\n                let _native_span = gpui_apple::native::span(7);")

app = root / "crates/storm-app"
with (root / "Cargo.toml").open("a") as f:
    print(f'\n[patch.crates-io]\ngpui-pre-apple = {{ path = "{apple}" }}\ngpui-pre-macos = {{ path = "{mac}" }}', file=f)
edit(app / "Cargo.toml", "[dependencies]", '[dependencies]\nage_apple = { package = "gpui-pre-apple", version = "=0.3.16" }')
edit(root / "Cargo.lock", ' "gpui-kit",\n "rustix",\n "serde_json",\n "storm-analysis",',
     ' "gpui-kit",\n "gpui-pre-apple",\n "rustix",\n "serde_json",\n "storm-analysis",')
edit(app / "src/main.rs", "fn main() {", "fn main() {\n    age_apple::native::init();")
idle = app / "src/perf/idle.rs"
for anchor, probe in [('write(&begin)?;', 'mark(10)'), ('let (active, line) = cx.update(|cx| {', 'dump()')]:
    edit(idle, '        ' + anchor, '        age_apple::native::' + probe + ';\n        ' + anchor)

# Distinguish application event dispatch from window delivery and update passes.
# No event properties, objects or addresses are retained.
platform = mac / "src/platform.rs"
anchor = '            decl.add_ivar::<*mut c_void>(MAC_PLATFORM_IVAR);\n            decl.register()'
edit(platform, anchor, """
            // SAFETY: GPUIApplication directly subclasses NSApplication. The IMPs
            // match the inherited void selectors, with one NSEvent for sendEvent:.
            decl.add_method(sel!(sendEvent:), app_event as extern "C-unwind" fn(_, Sel, *mut AnyObject));
            decl.add_method(sel!(updateWindows), app_update as extern "C-unwind" fn(_, Sel));
""" + anchor)
with platform.open("a") as out:
    out.write("""
extern "C-unwind" fn app_event(this: &AnyObject, _: Sel, event: *mut AnyObject) {
    let _event = gpui_apple::native::span(13);
    // SAFETY: forward the same receiver and NSEvent to the immediate superclass.
    unsafe { let _: () = msg_send![super(this, class!(NSApplication)), sendEvent: event]; }
}

extern "C-unwind" fn app_update(this: &AnyObject, _: Sel) {
    let _update = gpui_apple::native::span(14);
    // SAFETY: forward the unmodified zero-argument method to NSApplication.
    unsafe { let _: () = msg_send![super(this, class!(NSApplication)), updateWindows]; }
}
""")
anchor = 'extern "C" fn send_event(this: &AnyObject, _: Sel, event: *mut AnyObject) {'
edit(mac / "src/window/native_views.rs", anchor, anchor + "\n    let _window = gpui_apple::native::span(15);")
