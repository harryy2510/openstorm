"""Offline T172 comparison of eight invocations bound by T171."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "editor-order"))
from prefix import ROLES, exact, rank, require

REVISIONS = {"A": "6c9cc4ce63eeecfa7acca12f9a9c52d454818b83",
             "B": "d30df9ee6eaac88d0af2aec463a47a90f170687e"}
ORDER = ("BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA")
ROUNDS = (1, 2, 3)
CLOCKS = ("wall", "ui", "process")
INTERVALS = {"deferred": ("dispatch", "return_to_paint"),
             "synchronous": ("start_to_paint", "paint_to_return")}
DATA = {"samples_us", "missed", "phases"}


def schedule():
    for invocation, pair in enumerate(ORDER, 1):
        for r in ROUNDS:
            for position in (1, 2):
                side = 2 - position if r == 2 else position - 1
                yield dict(invocation=invocation, mode="off" if invocation <= 4 else "on",
                           revision=REVISIONS[pair[side]], role=ROLES[side],
                           round=r, position=position)


def coordinate(slot):
    return slot["invocation"], slot["round"], slot["position"]


def unsigned(value):
    return type(value) is int and 0 <= value < 2**64


def check_data(slot):
    frames, missed, phases = (slot[key] for key in ("samples_us", "missed", "phases"))
    require(type(frames) is list and frames and unsigned(missed)
            and missed + len(frames) == 1000 and all(map(unsigned, frames)), "invalid samples")
    if slot["mode"] == "off":
        require(phases is None, "unexpected off trace")
        return
    require(type(phases) is list and len(phases) == 1000, "missing ordinals")
    observed = []
    for key in phases:
        if key is None:
            continue
        require(type(key) is dict and key.keys() == {"order", "first", "second", "d14_ns"}
                and key["order"] in INTERVALS and unsigned(key["d14_ns"]), "invalid key")
        for stamp in (key["first"], key["second"]):
            require(type(stamp) is list and len(stamp) == 3 and all(map(unsigned, stamp)),
                    "invalid interval")
        wall = key["first"][0] + (key["second"][0] if key["order"] == "deferred" else 0)
        require(key["d14_ns"] == wall, "wrong paint endpoint")
        observed.append(wall // 1000)
    require(observed == frames, "phase samples disagree")


def index(slots):
    expected = {coordinate(s): s for s in schedule()}
    require(len(slots) == len(expected), "expected 48 sessions")
    result = {}
    for slot in slots:
        at = coordinate(slot)
        require(at in expected and at not in result, "unexpected or repeated session")
        exact({k: v for k, v in slot.items() if k not in DATA}, expected[at], "wrong launch")
        check_data(slot)
        result[at] = slot
    return result


def stats(group):
    frames = [v for slot in group for v in slot["samples_us"]]
    return dict(p50_us=rank(frames, 50), p99_us=rank(frames, 99),
                misses=sum(s["missed"] for s in group), over_8ms=sum(v > 8000 for v in frames))


def slower(a, b):
    # Both D15 thresholds are strict. Work in integer sample units.
    return b - a > 500 and 20 * (b - a) > a


def invocation_summary(i, pair, slots, sessions):
    pooled, worst, best = {}, {}, {}
    for role, letter in zip(ROLES, pair):
        group = [s for s in slots.values() if s["invocation"] == i and s["role"] == role]
        p99s = [sessions[coordinate(s)]["p99_us"] for s in group]
        pooled[role] = dict(revision=REVISIONS[letter], **stats(group))
        worst[role], best[role] = max(p99s), min(p99s)
    row = dict(invocation=i, mode="off" if i <= 4 else "on", pair=pair, pooled=pooled)
    if pair in ("AB", "BA"):
        a, b = ROLES[pair.index("A")], ROLES[pair.index("B")]
        row.update(worst_a_us=worst[a], best_b_us=best[b],
                   pooled_gap_us=pooled[b]["p99_us"] - pooled[a]["p99_us"],
                   slowdown=slower(pooled[a]["p99_us"], pooled[b]["p99_us"])
                   and slower(worst[a], best[b]))
    return row


def paint(key, threshold, pooled):
    if key is None:
        return None
    ns = key["d14_ns"]
    return dict(d14_ns=ns, order=key["order"], over_8ms=ns > 8_000_000,
                session_tail=ns // 1000 >= threshold, pooled_tail=ns // 1000 >= pooled,
                **dict(zip(INTERVALS[key["order"]], (key["first"], key["second"]))))


def compare_key(ordinal, left, right):
    row = dict(ordinal=ordinal, left=left, right=right, phase_delta_ns=None,
               d14_delta_ns=None, on_time_match=False)
    if left is None or right is None:
        return dict(row, status="missing_paint")
    row["d14_delta_ns"] = right["d14_ns"] - left["d14_ns"]
    if left["order"] != right["order"]:
        return dict(row, status="different_order")
    row["on_time_match"] = left["over_8ms"] != right["over_8ms"]
    row["phase_delta_ns"] = {
        name: [b - a for a, b in zip(left[name], right[name])]
        for name in INTERVALS[left["order"]]
    }
    return dict(row, status="matched")


def report(slots):
    """Return JSON-ready comparisons. Each signed delta is right minus left."""
    slots = index(slots)
    sessions = {coordinate(s): dict(**s, **stats([slots[coordinate(s)]])) for s in schedule()}
    summaries = [invocation_summary(i, pair, slots, sessions)
                 for i, pair in enumerate(ORDER, 1)]
    paints = {}
    for at, session in sessions.items():
        phases = slots[at]["phases"]
        if phases is not None:
            pool = summaries[at[0] - 1]["pooled"][session["role"]]
            paints[at] = [paint(p, session["p99_us"], pool["p99_us"]) for p in phases]

    def contrast(kind, left, right):
        a, b = sessions[left], sessions[right]
        delta = {k: b[k] - a[k] for k in ("p50_us", "p99_us", "misses", "over_8ms")}
        keys = None
        if left in paints:
            keys = [compare_key(i, x, y) for i, (x, y) in
                    enumerate(zip(paints[left], paints[right]))]
        return dict(kind=kind, left=a, right=b, delta=delta, keys=keys)

    comparisons = []
    for offset in (0, 4):
        ids = {ORDER[i]: i + 1 for i in range(offset, offset + 4)}
        for r in ROUNDS:
            for pair in ("AA", "BB"):
                comparisons.append(contrast("second_minus_first", (ids[pair], r, 1),
                                            (ids[pair], r, 2)))
            for pair in ("AB", "BA"):
                i = ids[pair]
                a = 1 if slots[i, r, 1]["revision"] == REVISIONS["A"] else 2
                comparisons.append(contrast("within", (i, r, a), (i, r, 3 - a)))
            for pos in (1, 2):
                x, y = (ids["AB"], r, pos), (ids["BA"], r, pos)
                if slots[x]["revision"] == REVISIONS["B"]:
                    x, y = y, x
                comparisons.append(contrast("across", x, y))
    return dict(clocks_ns=CLOCKS, sessions=list(sessions.values()),
                invocations=summaries, comparisons=comparisons)
