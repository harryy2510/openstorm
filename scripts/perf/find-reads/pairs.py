"""One predeclared schedule. Keep the two P/P controls in separate contrasts."""
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import secrets
import signal
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "scroll-syntax"))
from build import SOURCE, git
import importlib.util
spec = importlib.util.spec_from_file_location("opens", HERE.parent / "find-opens/pairs.py")
opens = importlib.util.module_from_spec(spec)
spec.loader.exec_module(opens)
IDS, digest = opens.IDS, opens.digest
ROLE = dict(H="historic-A", M="historic-B", P="matched-A")
REPO = "harryy2510/openstorm"
GUARD = [REPO, REPO, "pull_request", "opened", "main", "agent/T137-find-reads", "1",
         "macOS", "ARM64"]
OPS = ("open", "initial_read", "eof_check")
ORDERS = [(group, order) for group, orders in
          (("PM", "PM MP PP MM"), ("HP", "HP PH HH PP")) for order in orders.split()]
PLAN = [(block, mode, group, pair, pos, side)
        for block, step in enumerate((1, -1)) for mode in ("on", "off")[::step]
        for group, pair in ORDERS[::step] for pos, side in enumerate(pair)]
COLUMNS = ("visit id op requested returned errno elapsed_ns u0 s0 error0 u1 s1 error1 "
           "split_outer_ns aggregate_outer_ns").split()
OUT = Path("evidence")


def save(name, value):
    data = json.dumps(value, separators=(",", ":"), allow_nan=False)
    assert len(data) < 8_000_000
    (OUT / name).write_text(data)


def guard(event, sha, reviewed, checkout, description):
    assert event == GUARD and re.fullmatch("[0-9a-f]{40}", sha)
    assert sha == reviewed == checkout
    approvals = [line for line in description.splitlines() if line.startswith("Independent GO ")]
    assert approvals == ["Independent GO " + sha]


def opening():
    env = os.environ
    event = json.loads(Path(env["GITHUB_EVENT_PATH"]).read_text())
    pr = event["pull_request"]
    keys = "GITHUB_RUN_ID GITHUB_RUN_ATTEMPT ImageOS ImageVersion RUNNER_OS RUNNER_ARCH REVIEWED"
    save("schedule.json", dict(sources=SOURCE, plan=PLAN, columns=COLUMNS, operations=OPS,
                               **{k: env[k] for k in keys.split()}))
    guard([env["GITHUB_REPOSITORY"], pr["head"]["repo"]["full_name"], env["GITHUB_EVENT_NAME"],
           event["action"], pr["base"]["ref"], pr["head"]["ref"], env["GITHUB_RUN_ATTEMPT"],
           env["RUNNER_OS"], env["RUNNER_ARCH"]], pr["head"]["sha"], env["REVIEWED"],
          git("rev-parse", "HEAD").strip(), pr["body"])
    assert pr["base"]["repo"]["full_name"] == REPO
    locks = {k: lock for k, _, lock in (line.split() for line in
             (HERE.parent / "find-opens/pins.txt").read_text().splitlines())}
    with (OUT / "pins.txt").open("x") as f:
        for side in "HPM":
            print(side, SOURCE[side], locks["historic-B" if side == "M" else "historic-A"], file=f)


def body(i):
    identifier = "NeedleToken" if i % 500 == 250 else "value"
    return f"export const {identifier} = () => 'Component {i}';\n".encode()


def snapshot(cache):
    root = cache / "search-fixture-v1"
    h = sha256()
    assert sum(1 for p in root.rglob("*") if p.is_file()) == 50_000
    for i in range(50_000):
        rel = f"packages/pkg{i%40}/src/feature{i%250}/Component{i}.tsx"
        path = root / rel
        assert path.stat().st_size == len(body(i)) and not path.is_symlink()
        data = path.read_bytes()
        assert data == body(i)
        h.update(rel.encode() + b"\0" + data)
    return h.hexdigest()


def stamp(cache):
    h = sha256()
    for path in (cache / "search-fixture-v1", cache / "search-fixture-v1.ready",
                 cache / "search-fixture-v1/packages/pkg39/src/feature249/Component49999.tsx"):
        s = path.stat()
        h.update(str((s.st_dev, s.st_ino, s.st_mtime_ns, s.st_size)).encode())
    return h.hexdigest()


def metrics(slot):
    rows = slot["paired_rows"]
    legacy = slot["side"] == "H"
    on = slot["mode"] == "on"
    assert len(rows) == (7503 if on else 0)
    # Reuse T128's first-hit, worker, cancellation, stage and open checks.
    projected = [[r[0], r[1], r[5], *r[6:14]] for r in rows[::3]]
    opens.records(dict(slot, paired_rows=projected, role=ROLE[slot["side"]]))
    session = dict(slot["find_worker"], first_hit_us=slot["find_stages"]["first_hit_us"],
                   callback_return_ns=slot["paired_return"]["callback_ns"],
                   open_read_ns=slot["paired_summary"]["open_read_ns"])
    assert all(type(v) is int and v >= 0 for v in session.values())
    assert session["callback_return_ns"] < (session["elapsed_us"] + 1) * 1000
    values = {"session": session}
    if not on:
        return values
    u = s = 0
    aggregate = []
    for op, name in enumerate(OPS):
        batch = rows[op::3]
        if not legacy:
            outer = [r[13] for r in batch]
            assert sum(outer) == slot["paired_totals"][name + "_ns"]
            assert max(outer) // 1000 == slot["find_io"][name + "_max_us"]
            assert outer.index(max(outer)) + 1 == slot["find_io"][name + "_first_max_visit"]
    totals = {}
    for i, file in enumerate(IDS):
        n = len(body(file))
        visit = {}
        batch = rows[3*i:3*i+3]
        for op, r in enumerate(batch):
            assert len(r) == len(COLUMNS) and all(type(v) is int for v in r)
            assert r[:6] == [i+1, file, op, (0, n+1, 1)[op], (0, n, 0)[op], 0]
            assert r[6] >= 0 and r[9] == r[12] == 0
            assert u <= r[7] <= r[10] and s <= r[8] <= r[11]
            u, s = r[10:12]
            assert r[13] == -1 if legacy else r[13] >= r[6]
            if not legacy or op != 2:
                assert r[14] == -1
            for key, v in zip(("elapsed", "user", "system"), (r[6], u-r[7], s-r[8])):
                metric = OPS[op] + "_" + key + "_ns"
                visit[metric] = v
                totals[metric] = totals.get(metric, 0) + v
        if legacy:
            assert batch[2][14] >= sum(r[6] for r in batch)
            aggregate.append(batch[2][14])
        values[i+1] = visit
    if legacy:
        assert sum(aggregate) == session["open_read_ns"]
    session.update(totals)
    return values


def contrast(deltas):
    # Both pair orders are normalized to M-P or P-H. Same-build signs stay raw.
    blocks = []
    signs = []
    for forward, reverse, aa, bb in deltas:
        spread = max(abs(aa), abs(bb))
        blocks.append([forward, -reverse, aa, bb, spread])
        signs.append(1 if min(forward, -reverse) > spread else
                     -1 if max(forward, -reverse) < -spread else 0)
    return [*blocks, signs[0] if signs[0] == signs[1] else 0]


def report(slots, builds, fixture, tickets, write=save):
    assert len(slots) == len(tickets) == len(set(tickets)) == len(PLAN) == 64
    assert set(builds) == set(SOURCE) and len(set(builds.values())) == 3
    seen, pairs = set(), {}
    for i, (slot, (block, mode, group, order, pos, side)) in enumerate(zip(slots, PLAN)):
        assert slot["index"] == i and slot["exit"] == 0
        assert (slot["block"], slot["mode"], slot["group"], slot["order"],
                slot["position"], slot["side"]) == PLAN[i]
        assert slot["paired_launch"] == dict(ticket=tickets[i], side=ord(side))
        assert slot["binary"] == builds[side] and slot["revision"] == SOURCE[side]
        assert slot["snapshot"] == fixture
        pid = slot["paired_clock"]["pid"]
        assert pid not in seen
        seen.add(pid)
        pairs.setdefault((group, mode, block, order), []).append(metrics(slot))
    for group in ("PM", "HP"):
        for mode in ("on", "off"):
            rows = {}
            a, b = group
            for index, point in pairs[group, mode, 0, group][0].items():
                row = {}
                for metric in point:
                    def diff(block, order):
                        first, second = pairs[group, mode, block, order]
                        return second[index][metric] - first[index][metric]
                    row[metric] = contrast([[diff(block, order) for order in
                                             (group, group[::-1], a+a, b+b)] for block in (0, 1)])
                rows[index] = row
            write(f"{group}-{mode}.json", rows)


FIELDS = {
    "paired_launch": "ticket side", "paired_return": "callback_ns",
    "paired_summary": "cancelled truncated results open_read_ns",
    "paired_totals": "open_ns initial_read_ns eof_check_ns",
    "paired_clock": "pid tid resolution_ns cpu_quantum_ns first hits overflow",
    "find_stages": ("first_hit_us visited searched skipped bytes_read metadata_us open_read_us "
                    "slice_match_us streams mixed_stream_us"),
    "find_io": "first_hit_us " + " ".join(op+"_"+k for op in OPS for k in
                                          ("count", "total_us", "max_us", "first_max_visit")),
    "find_worker": ("elapsed_us thread_cpu_us process_cpu_us index_jobs index_overlap_us "
                    "git_jobs git_overlap_us"),
}


def read_log(path, slot):
    if not path.exists():
        return
    assert path.stat().st_size < 3_000_000
    for line in path.read_bytes().splitlines():
        key, _, raw = line.partition(b" ")
        key = key.decode("ascii", "ignore")
        if key in ("paired_rows", "paired_ids"):
            assert key not in slot and re.fullmatch(rb"[0-9 ,\[\]-]+", raw)
            data = json.loads(raw)
            assert type(data) is list and len(data) <= 7503
            slot[key] = data
        elif key in FIELDS:
            assert key not in slot and len(raw) < 2048
            fields = {}
            for entry in raw.decode("ascii").split():
                name, value = entry.split("=")
                assert name not in fields and re.fullmatch("-?[0-9]{1,20}", value)
                fields[name] = int(value)
            assert set(fields) == set(FIELDS[key].split())
            slot[key] = fields


def launch(args):
    with subprocess.Popen(args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                          start_new_session=True) as proc:
        try:
            return proc.wait(timeout=180)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=10)
            raise


def collect():
    root = Path(os.environ["PRIVATE"])
    cache = root / "cache"
    harness = root / "storm-perf"
    hashes = {k: (OUT / (k+".sha256")).read_text().split()[0] for k in (*SOURCE, "storm-perf")}
    fixture = snapshot(cache)
    fingerprint = stamp(cache)
    tickets = [secrets.randbits(63) for _ in PLAN]
    save("bindings.json", dict(builds=hashes, fixture=fixture, stamp=fingerprint, tickets=tickets))
    slots = []
    for i, (block, mode, group, order, pos, side) in enumerate(PLAN):
        work = root / f"slot-{i}"
        app = root / side
        output = work / "report.json"
        slot = dict(index=i, block=block, mode=mode, group=group, order=order, position=pos,
                    side=side, revision=SOURCE[side], binary=digest(app), snapshot=stamp(cache))
        try:
            assert not work.exists() and slot["snapshot"] == fingerprint
            assert digest(harness) == hashes["storm-perf"] and slot["binary"] == hashes[side]
            slot["exit"] = launch([harness, "run", "--app", app, "--app-env",
                                   f"PAIRED_OPENS={mode}:{tickets[i]}", "--search-only", "--runs", "1",
                                   "--search-cache", cache, "--work", work, "--out", output])
            assert slot["exit"] == 0 and output.stat().st_size <= 1_000_000
            value, = json.loads(output.read_text())["samples"]["find_in_files_first_ms"]
            assert type(value) in (float, int) and 0 < value < 180_000
            slot["hit_ms"] = value
            assert digest(app) == hashes[side] and digest(harness) == hashes["storm-perf"]
            assert stamp(cache) == fingerprint
        finally:
            try:
                read_log(work / "pr/find-in-files-0.log", slot)
            finally:
                save(f"slot-{i}.json", slot)
        slots.append(slot)
    assert snapshot(cache) == fixture
    report(slots, {k: hashes[k] for k in SOURCE}, fingerprint, tickets)


if __name__ == "__main__":
    try:
        {"opening": opening, "collect": collect}[sys.argv[1]]()
    except Exception:
        raise SystemExit("Find evidence incomplete. Inspect sanitized slots and provenance.") from None
