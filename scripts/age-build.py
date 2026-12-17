"""Apply identical diagnostic probes to clean A and B on Actions."""
import hashlib
import os
from pathlib import Path
import shutil
import sys
import tarfile

root = Path(sys.argv[1])
apple = Path(os.environ["RUNNER_TEMP"]) / "gpui-pre-apple-0.3.16"
digest = "6e1d3d68f8d9ce1558d054012c8585c586a210e27d8b2049fccdcc821cf9db5a"


def edit(file, old, new):
    data = file.read_text()
    if data.count(old) != 1:
        raise ValueError(f"source changed: {file} {old}")
    file.write_text(data.replace(old, new))


if not apple.exists():
    cache = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
    archive, = cache.glob(f"*/{apple.name}.crate")
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise ValueError("GPUI Apple archive mismatch")
    with tarfile.open(archive) as source:
        source.extractall(apple.parent, **({"filter": "data"} if hasattr(tarfile, "data_filter") else {}))
    shutil.copyfile("scripts/age.rs", apple / "src/age.rs")
    edit(apple / "src/gpui_apple.rs", "mod dispatcher;", "pub mod age;\nmod dispatcher;")
    edit(apple / "src/dispatcher.rs", "    runnable.run();",
         "    let t = crate::age::begin();\n    runnable.run();\n    crate::age::done(location, t);")
    for name in ("gpui_apple.rs", "dispatcher.rs", "age.rs"):
        shutil.copyfile(apple / "src" / name, Path(os.environ["RUNNER_TEMP"]) / "evidence" / name)

app = root / "crates/storm-app"
with (root / "Cargo.toml").open("a") as f:
    print(f'\n[patch.crates-io]\ngpui-pre-apple = {{ path = "{apple}" }}', file=f)
edit(app / "Cargo.toml", "[dependencies]", '[dependencies]\nage_apple = { package = "gpui-pre-apple", version = "=0.3.16" }')
pin = 'name = "gpui-pre-apple"\nversion = "0.3.16"\n'
edit(root / "Cargo.lock", pin + 'source = "registry+https://github.com/rust-lang/crates.io-index"\n'
     + f'checksum = "{digest}"\n', pin)
edit(root / "Cargo.lock", ' "gpui-kit",\n "rustix",\n "serde_json",\n "storm-analysis",',
     ' "gpui-kit",\n "gpui-pre-apple",\n "rustix",\n "serde_json",\n "storm-analysis",')
edit(app / "src/main.rs", "fn main() {", "fn main() {\n    age_apple::age::init();")
idle = app / "src/perf/idle.rs"
for anchor, probe in [('self.announce(emit, || {', 'boundary("first_frame")'),
                      ('write(&begin)?;', 'boundary("begin")'),
                      ('let (active, line) = cx.update(|cx| {', 'dump()')]:
    edit(idle, '        ' + anchor, '        age_apple::age::' + probe + ';\n        ' + anchor)
