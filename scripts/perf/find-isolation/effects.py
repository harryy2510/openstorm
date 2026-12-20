"""T149. Analyze complete, validated slots. No capture or probe subtraction."""
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "find-paths"))
from measure import PLAN as ARCHIVED, OPS, contrasts, require
from pairs import IDS

LABELS = str.maketrans("AB", "CD")
AXES = ("D-C", "Y-X", "2-1")
MODES = ("off", "on")
PLAN = [dict(p, mode=mode, app=p["app"].translate(LABELS), apps=p["apps"].translate(LABELS))
        for block, modes in ((1, MODES), (2, MODES[::-1]))
        for mode in modes for p in ARCHIVED if p["block"] == block]
COSTS = {"first_hit_us", "metadata_us", "open_read_us", "slice_match_us",
         "elapsed_us", "thread_cpu_us", "process_cpu_us", *(op+"_total_us" for op in OPS)}
OPERATIONS = ("metadata", *OPS)
VISIT = tuple(f"{op}_{clock}_ns" for op in OPERATIONS for clock in ("elapsed", "user", "system"))


def compare(rows, identical):
    # Each mode in isolation has exactly the archived schedule. Only rename
    # cell and contrast labels, preserving the original signed calculations.
    result = contrasts(rows)
    for metric in result.values():
        metric["signs"] = {k.translate(LABELS): v for k, v in metric["signs"].items()}
        if identical:
            # Show observed deltas, but never identify a build effect.
            metric["signs"]["D-C"] = 0
        for block in metric["blocks"]:
            for name in ("means", "controls"):
                block[name] = {k.translate(LABELS): v for k, v in block[name].items()}
            block["deltas"] = {
                axis.translate(LABELS): {k.translate(LABELS): v for k, v in strata.items()}
                for axis, strata in block["deltas"].items()
            }
    return result


def group(slots):
    require(len(slots) == len(PLAN) == 64, "incomplete isolation schedule")
    sessions = {mode: [] for mode in MODES}
    visits, seen = [], set()
    for i, (p, slot) in enumerate(zip(PLAN, slots)):
        require(type(slot["index"]) is int and slot["index"] == i and all(
            type(slot[k]) is type(v) and slot[k] == v for k, v in p.items()), "wrong isolation slot")
        costs, sidecar = slot["costs"], slot["sidecar"]
        pid, rows = sidecar["pid"], sidecar["visits"]
        require(type(pid) is int and pid > 0 and pid not in seen, "missing or reused worker")
        seen.add(pid)
        require(sidecar["ids"] == IDS and all(type(n) is int for n in sidecar["ids"]),
                "wrong visit prefix")
        require(costs.keys() == COSTS, "missing session costs")
        session = dict(costs, callback_return_ns=sidecar["callback_return_ns"], mixed_stream_us=0)
        require(all(type(v) is int and 0 <= v < 2**52 for v in session.values())
                and session["callback_return_ns"] < (costs["elapsed_us"]+1)*1000, "invalid session")
        sessions[p["mode"]].append(session)
        if p["mode"] == "off":
            require(rows == [], "unexpected visits off")
            continue
        require(len(rows) == len(IDS), "incomplete visits")
        totals = dict.fromkeys(VISIT, 0)
        for row in rows:
            require(row.keys() == totals.keys(), "wrong visit metrics")
            for key, value in row.items():
                require(type(value) is int and value >= 0, "invalid visit clock")
                totals[key] += value
        # Keep two-launch sums exactly representable in T146's half-unit means.
        require(max(totals.values()) < 2**52, "visit sums too large")
        session.update(totals)
        visits.append(rows)
    return sessions, visits


def repeated(metrics):
    """Require a joint effect, with each metric clearing its own spread."""
    signs = [metrics[key]["signs"] for key in ("first_hit_us", "open_total_us")]
    return {axis: signs[0][axis] for axis in AXES
            if signs[0][axis] and signs[0][axis] == signs[1][axis]}


def interpret(sessions, visits):
    off, on = (repeated(sessions[mode]) for mode in MODES)
    result = dict(outcome="inconclusive", off=off, on=on)
    if len(off) != 1 or off != on:
        return dict(result, reason="need one repeated first-hit and open effect in both modes")
    axis, direction = next(iter(off.items()))
    # Keep CPU signs independent. Wall excess need not imply CPU excess.
    supported = {}
    for op in OPERATIONS:
        key = op+"_elapsed_ns"
        if sessions["on"][key]["signs"][axis] != direction:
            continue
        matches = [v["ordinal"] for v in visits if v["metrics"][key]["signs"][axis] == direction]
        if matches:
            supported[op] = matches
    if not supported:
        return dict(result, reason="no matching operation sum and visit wall effect")
    return dict(result, outcome="repeated excess", factor=axis, sign=direction,
                matched_ordinals=supported)


def report(slots, hashes):
    """Slots in launch order carry index, PLAN fields, T146 costs and T148
    decoded sidecar. The caller verifies launch evidence and zero mixed streams
    before supplying these projections. Hashes are the checked C and D SHA-256s.
    """
    require(all(re.fullmatch("[0-9a-f]{64}", hashes[key]) for key in "CD"), "invalid build hashes")
    identical = hashes["C"] == hashes["D"]
    sessions, rows = group(slots)
    sessions = {mode: compare(values, identical) for mode, values in sessions.items()}
    visits = [dict(ordinal=i+1, id=file, metrics=compare([r[i] for r in rows], identical))
              for i, file in enumerate(IDS)]
    return dict(same_build=identical, sessions=sessions, on_visits=visits,
                assessment=interpret(sessions, visits))
