"""T139 slot order, own-tape checks and signed comparisons. No capture."""
from statistics import median
from math import isfinite
import re

PAIRS = "PM MP PP MM UR RU UU RR".split()
PINS = dict(P="ba6a1ebdb4ee1a5004bdf2d34a7d1157adb37705",
            M="34f33c3cb494039d8cb5540dfd20314e9075aac1",
            B="294326bbce595180d01e0ad97c4cfcf3101b7e6d")
WINDOWS = dict(all=range(1000), first=range(500), second=range(500, 1000))


def need(ok):
    if not ok:
        raise ValueError("inconsistent scroll comparison")


def unsigned(*values):
    need(all(type(v) is int and 0 <= v < 2**64 for v in values))


def check_binding(b):
    # Check the report inputs directly, including synthetic slots without a journal.
    unsigned(b.size)
    need(0 < b.size <= 8 << 20)
    for value in (b.fixture, b.binary):
        need(re.fullmatch("[0-9a-f]{64}", value))
    need(len(b.canvas) == 5 and b.canvas[2:4] == (800, 550) and b.canvas[4] > 0)
    need(all(type(v) in (float, int) and isfinite(v) for v in b.canvas))


def schedule():
    for block, direction in enumerate((1, -1)):
        for mode in ("on", "off")[::direction]:
            for pair in PAIRS[::direction]:
                for run in ("live", "first", "second"):
                    for i in ((0, 1) if run == "live" else (0, 1)[::direction]):
                        yield block, mode, pair, i, run


def population(times, missed):
    unsigned(missed)
    values = sorted(t for t in times if t is not None)
    unsigned(*values)
    need(len(values)+missed == 1000 and len(times) in (1000, len(values)))
    located = len(times) == 1000
    result = {}
    for key, ids in WINDOWS.items():
        if not located and key != "all":
            result[key] = None
            continue
        v = sorted(times[i] for i in ids if times[i] is not None) if located else values
        result[key] = dict(p99_ns=v[-1-len(v)//100] if v else None,
                           late=sum((x//1000)*120 > 1_000_000 for x in v),
                           painted=len(v), missed=len(ids)-len(v))
    return result


def compare(left, right, ids):
    if not ids:
        return None
    a, b = left["frames"], right["frames"]
    result = dict(elapsed=median(b[i]-a[i] for i in ids))
    if left["binding"].mode == "on":
        for unit in ("wall", "cpu", "overlap"):
            for phase in ("sync", "preparation", "native", "paint", "raster", "acceptance", "residual"):
                key = unit + "_" + phase
                result[key] = median(right["costs"][i+1][key]-left["costs"][i+1][key]
                                     for i in ids)
    return result


def verdict(groups):
    signs = set()
    for effects, controls in groups:
        if not effects or not controls or None in effects + controls:
            return "inconclusive: empty"
        if min(map(abs, effects)) <= max(map(abs, controls)):
            return "inconclusive: drift"
        signs.update(v > 0 for v in effects)
    if len(signs) != 1:
        return "inconclusive: reversal"
    return "positive" if signs.pop() else "negative"


def matches(slots):
    if any(len(s["frames"]) != 1000 for s in slots):
        return dict(ordinals=[], excluded={"unknown_location": list(WINDOWS["all"])})
    excluded = {"miss": [], "work": []}
    keep = []
    for i in WINDOWS["all"]:
        if any(s["frames"][i] is None for s in slots):
            excluded["miss"].append(i)
        elif any(s["identities"][i] != slots[0]["identities"][i] for s in slots[1:]):
            excluded["work"].append(i)
        else:
            keep.append(i)
    return dict(ordinals=keep, excluded=excluded)


def report(observed, bindings):
    """Supply independently pinned capture bindings and timeline results in launch order."""
    need(len(bindings) == 64)
    results, seen, binaries, slots, effects = {}, set(), {}, {}, {}
    geometry = None
    captures = set()
    for key, (actual, pid, slot) in zip(schedule(), observed, strict=True):
        block, mode, pair, i, run = key
        unsigned(pid, actual[0], actual[3])
        need(key == actual and pid > 0 and pid not in seen)
        seen.add(pid)
        tag = f"{block}-{mode}-{pair}-{i}"
        b = slot["binding"]
        check_binding(b)
        need(b == bindings.get(tag) and (b.launch, b.mode, b.side) == (tag, mode, pair[i]))
        binary = "B" if b.side in "UR" else b.side
        need(b.source == PINS[binary] and binaries.setdefault(binary, b.binary) == b.binary)
        if geometry is None:
            geometry = b.canvas, b.fixture, b.size
        need(geometry == (b.canvas, b.fixture, b.size))
        need(slot["playback"] is (run != "live"))
        if run == "live":
            need(slot["tape"] and slot["tape"] not in captures)
            captures.add(slot["tape"])
        else:
            need(slot["tape"] == slots[block, mode, pair, i, "live"]["tape"])
        need(len(slot["identities"]) == 1000)
        times = slot["frames"]
        stats = population(times, slot["missed"])
        if mode == "off":
            need(not slot["costs"])
        elif len(times) == 1000:
            need(set(slot["costs"]) == {i+1 for i, t in enumerate(times) if t is not None})
        results[tag+"-"+run] = stats
        # A compact sample stream with unlocated misses has no usable ordinals.
        slots[key] = slot
    need(len(set(binaries.values())) == 3)
    comparisons = {}
    for block in (0, 1):
        for mode in ("on", "off"):
            for a, b in ("PM", "UR"):
                pairs = [a+b, b+a, a+a, b+b]
                for run in ("live", "first", "second"):
                    group = {p: [slots[block, mode, p, j, run] for j in (0, 1)] for p in pairs}
                    common = matches(sum(group.values(), []))
                    # Same-build controls always use actual second minus first.
                    for p in pairs:
                        if p == b+a or (p in pairs[2:] and block == 1 and run != "live"):
                            group[p].reverse()
                    name = f"{block}-{mode}-{a+b}-{run}"
                    comparisons[name] = common
                    for window, span in WINDOWS.items():
                        ids = [i for i in common["ordinals"] if i in span]
                        deltas = {p: compare(*group[p], ids) for p in pairs}
                        common[window] = deltas
                        values = [d and d["elapsed"] for d in deltas.values()]
                        effects.setdefault(f"{mode}-{a+b}-{run}", []).append((values[:2], values[2:]))
                for p in pairs:
                    for j in (0, 1):
                        own = [slots[block, mode, p, j, k] for k in ("live", "first", "second")]
                        common = matches(own)
                        comparisons[f"{block}-{mode}-{p}-{j}-own"] = common
                        for window, span in WINDOWS.items():
                            ids = [i for i in common["ordinals"] if i in span]
                            deltas = [compare(own[x], own[y], ids) for x, y in ((1, 0), (1, 2))]
                            common[window] = dict(live_minus_first=deltas[0], second_minus_first=deltas[1])
                            values = [d and d["elapsed"] for d in deltas]
                            effects.setdefault(f"{mode}-{p[j]}-own", []).append((values[:1], values[1:]))
    return dict(sessions=results, comparisons=comparisons,
                verdicts={k: verdict(v) for k, v in effects.items()},
                limit="Live always precedes replay. Overlap and differences cannot establish cause.")
