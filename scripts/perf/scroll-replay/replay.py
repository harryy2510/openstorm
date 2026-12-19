"""One P capture, then one immutable input for every diagnostic launch."""
from hashlib import sha256
import json
from math import ceil
import os
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / d) for d in ("scroll-syntax", "scroll-reuse")]
import report as syntax
import isolate as reuse
from pairs import need, reconcile

OUT = Path("evidence")
TMP = Path(os.environ["RUNNER_TEMP"])
FIXTURE = TMP / "10000.ts"
TAPE = OUT / "tape.json"
SOURCES = {k: syntax.SOURCE[k] for k in "PM"} | {"B": reuse.sources["B"]}
PAIRS = "PM MP PP MM UR RU UU RR".split()
GUARD = syntax.GUARD[:-2] + ["agent/T134-scroll-replay", "1"]


def guard(actual):
    need(actual == GUARD)


def opening():
    env = os.environ
    event = json.loads(Path(env["GITHUB_EVENT_PATH"]).read_text())
    pr = event["pull_request"]
    guard([env["GITHUB_REPOSITORY"], pr["head"]["repo"]["full_name"], env["GITHUB_EVENT_NAME"],
          event["action"], pr["base"]["ref"], pr["head"]["ref"], env["GITHUB_RUN_ATTEMPT"]])
    need(pr["head"]["sha"] == env["REVIEWED"] == syntax.git("rev-parse", "HEAD").strip())
    need({k: env[k] for k in SOURCES} == SOURCES and env["HOOK"] == syntax.HOOK)
    keys = "GITHUB_RUN_ID GITHUB_RUN_ATTEMPT RUNNER_NAME RUNNER_ARCH RUNNER_OS ImageVersion REVIEWED"
    (OUT / "context.json").write_text(json.dumps(dict(sources=SOURCES, hook=syntax.HOOK,
        **{k: env[k] for k in keys.split()})))


def plan():
    for block in (0, 1):
        for mode in syntax.MODES[block]:
            for pair in PAIRS[::1 if not block else -1]:
                for position, side in enumerate(pair):
                    yield f"{block}-{mode}-{pair}-{position}", side


def journal(order, hashes):
    need(len(order) == 65 and len({r["pid"] for r in order}) == 65)
    for i, row in enumerate(order):
        if not i:
            tag, side, mode = "capture", "P", "on"
            pins = {k: v for k, v in hashes.items() if k != "tape"}
        else:
            block, offset = divmod(i-1, 32)
            mode = ("on", "off")[block ^ (offset // 16)]
            pair = ("PM", "MP", "PP", "MM", "UR", "RU", "UU", "RR")[(offset % 16)//2 if not block else 7-(offset % 16)//2]
            side, tag = pair[offset % 2], f"{block}-{mode}-{pair}-{offset % 2}"
            pins = hashes
        need(row == dict(tag=tag, side=side, mode=mode, hashes=pins, pid=row["pid"]))
        need(type(row["pid"]) is int and row["pid"] > 0)


def record_scroll_delivery(rows, size):
    need(1 <= len(rows) <= 1002)
    last = -1
    count = 0
    for i, (request, gap, spans) in enumerate(rows):
        need(all(type(v) is int for v in [*request, gap]))
        job, at, source, rev, start, end = request
        need(job == i+1 and rev == 0 and 0 <= start < end <= size and end-start <= 262144)
        need(source in (0, 1) and gap <= 1001)
        if i:
            need(at > 0 and last <= at < gap and (source == 0 or at == last))
        else:
            need((at, source, start, gap) == (0, 0, 0, 0))
        last = gap
        count += len(spans)
        need(spans and count <= 1_000_000)
        for a, b, k in spans:
            need(all(type(v) is int for v in (a, b, k)))
            need(start <= a < b <= end and 0 <= k < 22)
            start = b
    need(rows[-1][0][-1] == size)


def replay_scroll_delivery(rows, paints, expected, reference, misses):
    need(rows == expected)
    # Both traces have independently reconciled movement gaps. The initial
    # paint and clamp are mandatory even when an adjacent movement missed.
    need({p[0] for p in paints} == set(range(1002)) - misses)
    by_step = {p[0]: p for p in reference}
    need(paints and paints[0][0] == 0 and paints[-1][0] == 1001)
    previous = -1
    cursor = 0
    for step, job, start, end, palette in paints:
        need(type(step) is int and previous < step <= 1001 and type(palette) is int and palette > 0)
        if step in by_step:
            need(by_step[step] == [step, job, start, end, palette])
        while cursor + 1 < len(rows) and rows[cursor+1][1] <= step:
            cursor += 1
        need([job, start, end] == [cursor+1, *rows[cursor][0][-2:]])
        previous = step


def events_by_step(rows):
    expected = [[[], []] for _ in range(1001)]
    for (_, at, source, _, _, _), gap, _ in rows[1:]:
        expected[at-1][1-source].append(False)
        expected[gap-1][0].append(True)
    return expected


def inspect(data, steps, side, bounds, enabled, rows):
    need(data["terminal"][0] == bounds and data["terminal"][1])
    need(steps[0]["mounts"] and steps[0]["mounts"][0] == [bounds, [0, 36]])
    for seen, visible in data["terminal"][1]:
        need(seen == bounds and visible == data["clamp"])
    u, r = data["selection"]
    need(min(u, r) >= 0 and [u > 0, r > 0] == [side == "U", side == "R"])
    need(data["borrowed"] == r)
    if enabled and side == "R":
        need(any(s["reused"] for s in steps))
    expected = events_by_step(rows)
    result = []
    for i, s in enumerate(steps):
        syntax.canvas(s, bounds)
        if enabled:
            need(s["events"] == expected[i])
        else:
            need(s["details"] == [[0]*17]*2)
        need(side == "R" or not s["reused"])
        if enabled and s["state"] != "miss":
            reuse.traced_rows(s)
        work, metrics, state = syntax.enrich(s, enabled)
        if enabled:
            metrics["cpu"] = s["cpu"]
        if side in "RU" and enabled:
            # T131 intentionally varies row requests and cache hits.
            work.pop("rows")
            for lane, v in zip(("body", "gutter"), s["native"]):
                work[lane + "_work"] = [v[3], v[9], v[18], *v[23:]]
        result.append((work, metrics, state))
    return result


def launch(tag, side, mode, hashes, seen, capture=None):
    key = "B" if side in "RU" else side
    exe = TMP / key
    path = TMP / (tag + ".json")
    need(not path.exists() and reuse.digest(exe) == hashes[key] and reuse.digest(FIXTURE) == hashes["fixture"])
    env = dict(os.environ, OPENSTORM_PERF="scroll", REUSE_PATH=side, SYNTAX_SLOT=tag,
               OPENSTORM_SCROLL_WORK=mode, OPENSTORM_SCROLL_OUTPUT=str(path),
               FIXTURE_BYTES=str(FIXTURE.stat().st_size))
    env.pop("REPLAY_FILE", None)
    if capture is not None:
        need(reuse.digest(TAPE) == hashes["tape"])
        env["REPLAY_FILE"] = str(TAPE.resolve())
    proc = subprocess.Popen([exe, FIXTURE], env=env, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    data = None
    events = []
    meta = dict(tag=tag, side=side, mode=mode, pid=proc.pid, hashes=hashes)
    with (OUT / "order.jsonl").open("a") as out:
        print(json.dumps(meta), file=out)
    try:
        reuse.read_frames(proc, events)
    finally:
        proc.kill()
        proc.wait()
        proc.stdout.close()
        (OUT / (tag + ".frames")).write_text(json.dumps([reuse.safe_event(e) for e in events[:4]]))
        if path.exists() and path.stat().st_size <= 36_000_000:
            data = json.loads(path.read_bytes(), object_pairs_hook=reuse.unique)
            rows = data.pop("accepted")
            raw = json.dumps(rows, separators=(",", ":")).encode()
            data["delivery_sha256"] = sha256(raw).hexdigest()
            (OUT / path.name).write_text(json.dumps(data, separators=(",", ":")))
            if capture is None or rows != capture[0]:
                (TAPE if capture is None else OUT / (tag + ".drift")).write_bytes(raw)
            path.unlink()
    reuse.validate_frames(events)
    need(data is not None)
    need(proc.pid > 0 and proc.pid not in seen and data["pid"] == proc.pid and data["slot"] == tag)
    seen.add(proc.pid)
    need(data["head"] == os.environ["REVIEWED"] and data["run"] == os.environ["GITHUB_RUN_ID"])
    need(data["revision"] == SOURCES[key] and data["enabled"] is (mode == "on"))
    need(reuse.digest(exe) == hashes[key] and reuse.digest(FIXTURE) == hashes["fixture"])
    if capture is None:
        need(len(raw) <= 32_000_000)
        record_scroll_delivery(rows, FIXTURE.stat().st_size)
        capture = rows, data["paints"], data["steps"][0]["bounds"]
        TAPE.chmod(0o444)
        hashes["tape"] = reuse.digest(TAPE)
        (OUT / "binding.json").write_text(json.dumps(dict(hashes=hashes, sources=SOURCES,
            canvas=capture[2], paints=capture[1], pid=proc.pid)))
    return capture, data, events[1], rows


def validate_slot(tag, side, enabled, capture, data, frames, rows, hashes, stats):
    steps = reconcile(data, [[x/1000 for x in frames["samples_us"]], frames["missed"]], enabled)
    # Save the complete timing population before checking replay equivalence.
    stats[tag] = slot_stats([(None, {"elapsed": s["elapsed_ns"]}, s["state"]) for s in steps])
    (OUT / (tag + ".timing")).write_text(json.dumps(stats[tag]))
    need(hashes["tape"] == data["delivery_sha256"] == reuse.digest(TAPE))
    misses = {s["index"] + 1 for s in steps if s["state"] == "miss"}
    replay_scroll_delivery(rows, data["paints"], *capture[:2], misses)
    return inspect(data, steps, side, capture[2], enabled, rows)


def classify(rows):
    if None in rows:
        return "inconclusive: invalid replay"
    if not rows or any(None in row for row in rows):
        return "inconclusive: empty intersection"
    signs = {v > 0 for row in rows for v in row[:2]}
    if len(signs) != 1:
        return "inconclusive: reversal"
    if any(min(abs(a), abs(b)) <= max(abs(c), abs(d)) for a, b, c, d in rows):
        return "inconclusive: control variation"
    return "positive" if signs.pop() else "negative"


WINDOWS = (("first", 0, 500), ("second", 500, 1000), ("all", 0, 1000))


def slot_stats(slot):
    # reconcile keeps the terminal clamp outside the 1,000 movements.
    need(len(slot) == 1000)
    result = {}
    for name, lo, hi in WINDOWS:
        frames = slot[lo:hi]
        times = sorted(m["elapsed"] for _, m, state in frames if state != "miss")
        result[name] = dict(painted=len(times), missed=len(frames)-len(times),
                            late=sum(state == "late" for _, _, state in frames),
                            p99_ns=times[ceil(.99*len(times))-1] if times else None)
    return result


def replay_scroll_pairs(slots, contrast, capture_misses=()):
    def matched(sides):
        result = syntax.eligible(sides)
        if capture_misses:
            ids = [i for i in result["ordinals"] if i not in capture_misses]
            result["excluded"]["capture_miss"] = sorted(capture_misses)
            result.update(ordinals=ids, inconclusive=not ids)
        return result

    a, b = contrast
    pairs = [a+b, b+a, a+a, b+b]
    common = matched([side for pair in pairs for side in slots[pair]])
    # Keep raw launch positions even when matched deltas reverse the order.
    result = {"common": common, "pairs": {},
              "slots": {pair: [slot_stats(s) for s in slots[pair]] for pair in pairs}}
    for pair in pairs:
        sides = slots[pair][::-1] if pair == b+a else slots[pair]
        eligible = matched(sides)
        result["pairs"][pair] = dict(eligible, paired=syntax.summarize(*sides, eligible["ordinals"]))
    effects = []
    for name, lo, hi in WINDOWS:
        ids = [i for i in common["ordinals"] if lo <= i < hi]
        group = {}
        for pair in pairs:
            sides = slots[pair][::-1] if pair == b+a else slots[pair]
            group[pair] = syntax.summarize(*sides, ids)
        result[name] = group
        effects.append([group[p].get("delta_ns", {}).get("elapsed") for p in pairs])
    result["verdict"] = classify(effects)
    return result, effects


def run():
    hashes = {k: h for h, k in map(str.split, (OUT / "builds.txt").read_text().splitlines())}
    need(set(hashes) == set(SOURCES) and len(set(hashes.values())) == 3)
    hashes["fixture"] = reuse.digest(FIXTURE)
    need(hashes["fixture"] == (OUT / "fixture.sha256").read_text().split()[0])
    seen = set()
    stats = {}
    capture, data, frames, rows = launch("capture", "P", "on", hashes, seen)
    first = validate_slot("capture", "P", True, capture, data, frames, rows, hashes, stats)
    capture_misses = {i for i, (_, _, state) in enumerate(first) if state == "miss"}
    failures = []
    slots = {}
    summaries = {c: {"on": [], "off": []} for c in ("PM", "UR")}
    for tag, side in plan():
        block, mode, pair, pos = tag.split("-")
        try:
            _, data, frames, rows = launch(tag, side, mode, hashes, seen, capture)
            sample = validate_slot(tag, side, mode == "on", capture, data, frames, rows, hashes, stats)
            slots.setdefault(pair, []).append(sample)
        except Exception as error:
            failures.append(tag)
            print(tag, type(error).__name__, flush=True)
            (OUT / "failures.json").write_text(json.dumps(failures))
        if pair == ("RR" if block == "0" else "PM") and pos == "1":
            for contrast in summaries:
                pairs = [p for p in PAIRS if p[0] in contrast]
                if all(len(slots.get(p, [])) == 2 for p in pairs):
                    result, effects = replay_scroll_pairs(slots, contrast, capture_misses)
                else:
                    prefix = f"{block}-{mode}-"
                    timings = {p: [stats.get(prefix + p + "-" + i) for i in "01"] for p in pairs}
                    result = dict(slots=timings, verdict="inconclusive: invalid replay")
                    effects = [None]
                (OUT / f"{block}-{mode}-{contrast}.comparison").write_text(json.dumps(result))
                summaries[contrast][mode].extend(effects)
            slots = {}
    order = [json.loads(row) for row in (OUT / "order.jsonl").read_text().splitlines()]
    try:
        journal(order, hashes)
        need(len(seen) == 65)
    except ValueError:
        (OUT / "summary.json").write_text(json.dumps({"verdict": "inconclusive: invalid journal"}))
        raise
    verdicts = {c: dict(on=classify(v["on"]), off=classify(v["off"]),
                        both=classify(v["on"] + v["off"])) for c, v in summaries.items()}
    (OUT / "summary.json").write_text(json.dumps(verdicts, indent=2))
    need(not failures)


if __name__ == "__main__":
    if sys.argv[1:] == ["guard"]:
        opening()
    else:
        run()
