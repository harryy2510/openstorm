"""Offline T139 launch adapter. The caller supplies reviewed build evidence and a tape encoder."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import secrets
import selectors
import signal
import stat
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent / "scroll-syntax"), str(HERE.parent / "scroll-archive")]
import contrasts
import mount
import report as syntax
sys.path.insert(0, str(HERE.parent / "editor-order"))
from prefix import exact
from sources import decode, digest, require
from timeline import Binding

BRANCH = "agent/T139-scroll-live"
GUARD = syntax.GUARD[:-2] + [BRANCH, "1"]
PARENTS = {
    "P": ["16af30a1c43bb585da02272a6d96552880df92de"],
    "B": ["0955c401ab4ff67cc9bfe87458005a4f03621763", "1f3c3a30454a85fc4578566dbc47c8fe388ae87e"],
    "HOOK": ["6f11767e5c67b56ec0aeb317e3a3f5090e4ef89a"],
}
# Same 0.3.16 archives as native-scroll/patch.py.
DEPENDENCIES = {
    "gpui-pre": "1187be100b89c72fde97a3cff45523ea097e8bce74e798d9395f96fdda0ff01c",
    "gpui-pre-apple": "6e1d3d68f8d9ce1558d054012c8585c586a210e27d8b2049fccdcc821cf9db5a",
}
PATCHES = {side + suffix for side in "PMB" for suffix in (".patch", "-gpui.patch")}
JOURNAL = 128 << 20
TAPE = 64 << 20


def file_id(path, opened=None):
    info = path.lstat()
    if opened is not None:
        require(os.path.samestat(opened, info) and opened.st_size == info.st_size,
                "replaced or resized output")
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and path.resolve() == path,
            "linked or non-regular input")
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


def fingerprint(path, limit):
    identity = file_id(path)
    size = identity[2]
    require(0 < size <= limit, "file size")
    h = sha256()
    with path.open("rb") as stream:
        left = size
        while left:
            data = stream.read(min(left, 1 << 20))
            require(data, "short input")
            h.update(data)
            left -= len(data)
        require(not stream.read(1) and file_id(path) == identity, "input changed")
    return identity, h.hexdigest()


def opening(env, event, reviewed, checkout, sources, parents, dependencies, patches, patch_dir):
    """Use independently reviewed head and patch pins. T139 obtains checkout and build facts."""
    pr = event["pull_request"]
    head, base = pr["head"], pr["base"]
    require([env["GITHUB_REPOSITORY"], head["repo"]["full_name"], env["GITHUB_EVENT_NAME"],
             event["action"], base["ref"], head["ref"], env["GITHUB_RUN_ATTEMPT"]] == GUARD
            and base["repo"]["full_name"] == syntax.REPO == event["repository"]["full_name"]
            and env["GITHUB_HEAD_REF"] == BRANCH and env["GITHUB_BASE_REF"] == "main"
            and pr["draft"] is False and pr["author_association"] == "OWNER"
            and env["RUNNER_ENVIRONMENT"] == "github-hosted" and env["RUNNER_OS"] == "macOS"
            and env["RUNNER_ARCH"] == "ARM64", "wrong opening")
    merge = env["GITHUB_SHA"]
    require(re.fullmatch("[0-9a-f]{40}", reviewed) and re.fullmatch("[0-9a-f]{40}", merge)
            and merge != reviewed == head["sha"] == checkout == env["REVIEWED"]
            and re.fullmatch("[1-9][0-9]*", env["GITHUB_RUN_ID"]), "unreviewed checkout")
    require(sources == dict(contrasts.PINS, HOOK=syntax.HOOK)
            and mount.PINS == contrasts.PINS and set(parents) == set(sources)
            and all(parents[k] == v for k, v in PARENTS.items()), "source history")
    syntax.parents(parents["M"])
    require(dependencies == DEPENDENCIES and set(patches) == PATCHES, "build inputs")
    for name in PATCHES:
        require(fingerprint(patch_dir / name, 32 << 20)[1] == patches[name], "patch drift")
    return reviewed, merge, env["GITHUB_RUN_ID"]


def plan():
    rows = list(contrasts.schedule())
    require(len(rows) == 192, "missing slots")
    for n, key in enumerate(rows):
        block, offset = divmod(n, 96)
        mode = ("on", "off")[block ^ (offset // 48)]
        pair = "PM MP PP MM UR RU UU RR".split()[::1-2*block][offset % 48 // 6]
        run = ("live", "first", "second")[n % 6 // 2]
        position = n % 2 if run == "live" else n % 2 ^ block
        require(key == (block, mode, pair, position, run), "duplicate or reordered slot")
    return rows


def receive(argv, settings, timeout):
    """The child emits one small identity record and creates its own private journal."""
    deadline = time.monotonic() + timeout
    proc = subprocess.Popen(argv, env=settings, start_new_session=True,
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        raw = bytearray()
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while True:
                left = deadline - time.monotonic()
                if left <= 0 or not selector.select(left):
                    raise TimeoutError
                chunk = os.read(proc.stdout.fileno(), 65537-len(raw))
                if not chunk:
                    break
                raw.extend(chunk)
                require(len(raw) <= 65536, "oversize observation")
        require(proc.wait(timeout=max(0, deadline - time.monotonic())) == 0
                and raw.endswith(b"\n") and raw.count(b"\n") == 1, "failed or incomplete child")
        return proc.pid, decode(raw)
    finally:
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)
        proc.stdout.close()


def settings_for(key, binding, ticket, path, tape, head, run_id):
    values = dict(OPENSTORM_PERF="scroll", OPENSTORM_SCROLL_WORK=binding.mode,
                  OPENSTORM_SCROLL_OUTPUT=str(path), OPENSTORM_SCROLL_TICKET=ticket,
                  SYNTAX_SLOT=binding.launch, REUSE_PATH=binding.side,
                  FIXTURE_BYTES=str(binding.size), REVIEWED=head, GITHUB_RUN_ID=run_id,
                  LIVE_RUN=key[-1])
    if key[-1] != "live":
        values["REPLAY_FILE"] = str(tape)
    return values


def observe(row, pid, binding, key, argv, settings, replay_hash, journal_hash):
    actual = tuple(row["key"])
    require(type(actual[0]) is int and type(actual[3]) is int and actual == key
            and type(row["pid"]) is int and pid == row["pid"] > 0, "switched child")
    b = Binding(**dict(row["binding"], canvas=tuple(row["binding"]["canvas"])))
    b.check()
    require(b == binding and row["argv"] == argv and row["settings"] == settings
            and row["tape"] == replay_hash and row["journal"] == journal_hash
            and row["selected"] == b.side, "launch drift")
    return actual


def bind_journal(path, ticket, pid, tag, run):
    identity = file_id(path)
    size = identity[2]
    require(0 < size <= JOURNAL, "journal size")
    with path.open("rb") as stream:
        data = stream.read(size + 1)
        require(len(data) == size and file_id(path, os.fstat(stream.fileno())) == identity,
                "changed journal")
    envelope = decode(data)
    require(type(envelope) is dict and envelope.get("journal"), "empty journal")
    exact(envelope, dict(ticket=ticket, pid=pid, tag=tag, run=run, journal=envelope["journal"]),
          "switched journal")
    return identity, digest(data)


def save_log(log, record):
    require(os.fstat(log.fileno()).st_size == 0, "unexpected log bytes")
    data = (json.dumps(record) + "\n").encode()
    log.write(data)
    log.flush()
    log.seek(0)
    require(log.read(len(data) + 1) == data, "wrong log bytes")
    info = os.fstat(log.fileno())
    require(info.st_size == len(data), "wrong log size")
    return file_id(Path(log.name), info)


def drive(work, inputs, binaries, fixture, canvas, encode, *, timeout=120):
    """inputs supplies opening() arguments. Return complete observed slots and independent bindings."""
    work.mkdir(mode=0o700)
    require(work.resolve() == work, "linked workspace")
    observed, bindings, tapes, files, seen = [], {}, {}, {}, set()
    journals = set()
    n = 0
    try:
        head, merge, run_id = opening(**inputs)
        for env in (os.environ, inputs["env"]):
            require(not any(k.startswith(("OPENSTORM_", "ISOLATED_", "REPLAY_", "REUSE_", "LIVE_"))
                            or k.endswith("_DELAY_US") or k in ("SYNTAX_SLOT", "FIXTURE_BYTES", "NATIVE_ROW_CONTROL")
                            for k in env), "inherited launch setting")
        order = plan()
        require(set(binaries) == set(contrasts.PINS) and len(set(binaries.values())) == 3,
                "three distinct targets required")
        root = inputs["patch_dir"].parent
        source_files = {root / k: v for k, v in binaries.items()}
        source_files[root / "10000.ts"] = fixture
        for path, pin in source_files.items():
            identity, value = fingerprint(path, 8 << 20 if path.name == "10000.ts" else 512 << 20)
            require(value == pin, "unbound build")
            files[path] = identity
        fixture_path = root / "10000.ts"
        size = files[fixture_path][2]
        namespace = secrets.token_hex(16)
        for n, key in enumerate(order):
            block, mode, pair, pos, run = key
            tag = f"{block}-{mode}-{pair}-{pos}"
            side = pair[pos]
            target = "B" if side in "RU" else side
            binding = Binding(tag, contrasts.PINS[target], side, mode, binaries[target],
                              fixture, size, tuple(canvas))
            binding.check()
            tape = work / (tag + ".tape")
            replay_hash = None
            if run != "live":
                replay_hash = tapes[tag]
                require(bindings[tag] == binding and fingerprint(tape, TAPE) == (files[tape], replay_hash),
                        "changed capture")
            ticket = f"{namespace}-{n}"
            path = work / f"{n}.journal"
            require(not os.path.lexists(path), "occupied output")
            argv = [str(root / target), str(fixture_path)]
            settings = settings_for(key, binding, ticket, path, tape, head, run_id)
            log_path = work / f"{n}.log"
            with log_path.open("x+b") as log:
                for p in (root / target, fixture_path):
                    require(file_id(p) == files[p], "changed input")
                pid, row = receive(argv, settings, timeout)
                require(pid not in seen, "reused PID")
                seen.add(pid)
                for p in (root / target, fixture_path):
                    require(file_id(p) == files[p], "changed input")
                files[path], journal_hash = bind_journal(path, ticket, pid, tag, run)
                require(journal_hash not in journals, "reused journal envelope")
                journals.add(journal_hash)
                actual = observe(row, pid, binding, key, argv, settings, replay_hash, journal_hash)
                if run == "live":
                    data = encode(path, binding)
                    require(type(data) is bytes and 0 < len(data) <= TAPE, "bad tape")
                    value = digest(data)
                    require(value not in tapes.values(), "reused capture")
                    with tape.open("xb") as out:
                        out.write(data)
                    tape.chmod(0o400)
                    files[tape], saved = fingerprint(tape, TAPE)
                    require(saved == value, "wrong capture bytes")
                    bindings[tag], tapes[tag] = binding, value
                else:
                    require(fingerprint(tape, TAPE) == (files[tape], replay_hash), "replay modified tape")
                files[log_path] = save_log(log, dict(key=actual, pid=pid, ticket=ticket, tag=tag,
                                                     head=head, merge=merge, run=run_id,
                                                     tape=tapes[tag], journal=journal_hash))
                observed.append((actual, pid, path))
        require(set(work.iterdir()) == set(files) - set(source_files)
                and all(file_id(p) == identity for p, identity in files.items()), "evidence drift")
        return observed, bindings
    except Exception as error:
        with (work / "failure.json").open("x") as out:
            print(json.dumps(dict(index=n, complete=len(observed), error=type(error).__name__[:64])), file=out)
        raise
