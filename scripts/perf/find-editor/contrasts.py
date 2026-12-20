"""T168. Compare complete T167 projections at fixed search positions."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "find-isolation"))
from effects import COSTS, IDS, MODES, OPS, VISIT, require

ORDERS = ("ES", "EE", "SS", "SE")
PLAN = []
for block, step in ((1, 1), (2, -1)):
    for mode in MODES[::step]:
        for order in ORDERS[::step]:
            for member, condition in enumerate(order, 1):
                PLAN.append(dict(invocation=len(PLAN)+1, block=block, mode=mode,
                                 order=order, member=member, condition=condition))

ROLES = ("candidate", "baseline")
POSITIONS = [(r, p, role) for r in (1, 2, 3)
             for p, role in enumerate(ROLES[::-1] if r == 2 else ROLES, 1)]
OPEN = ("open_elapsed_ns", "open_user_ns", "open_system_ns")


def validate(slot, expected, seen):
    require(type(slot) is dict and slot.keys() == {*expected, "costs", "sidecar"}
            and all(type(slot[k]) is type(v) and slot[k] == v for k, v in expected.items()),
            "missing or switched search slot")
    costs, side = slot["costs"], slot["sidecar"]
    require(type(side) is dict and side.keys() == {"pid", "ids", "visits", "callback_return_ns"},
            "invalid worker fields")
    pid, ids, rows = side["pid"], side["ids"], side["visits"]
    require(type(pid) is int and 0 < pid < 2**32 and pid not in seen, "missing or reused worker")
    seen.add(pid)
    require(ids == IDS and all(type(n) is int for n in ids), "changed visit prefix")
    require(type(costs) is dict and costs.keys() == COSTS
            and all(type(n) is int and 0 <= n < 10**12 for n in costs.values()), "invalid costs")
    hit, elapsed, tail = costs["first_hit_us"], costs["elapsed_us"], side["callback_return_ns"]
    combined = costs["metadata_us"] + costs["open_read_us"]
    require(type(tail) is int and 0 <= tail < (elapsed-hit+1)*1000 and 0 < hit
            and combined <= hit and combined + costs["slice_match_us"] <= elapsed
            and 0 <= costs["open_read_us"] - sum(costs[op+"_total_us"] for op in OPS) <= 2,
            "inconsistent session clocks")
    session = dict(costs, callback_return_ns=tail, mixed_stream_us=0)
    if slot["mode"] == "off":
        require(rows == [], "unexpected visits off")
        return session, None, None
    require(type(rows) is list and len(rows) == len(IDS), "incomplete visits")
    totals = dict.fromkeys(VISIT, 0)
    for row in rows:
        require(type(row) is dict and row.keys() == totals.keys(), "wrong visit metrics")
        for key, n in row.items():
            require(type(n) is int and 0 <= n < 2**52, "invalid visit clock")
            require(key.endswith("_elapsed_ns") or n % 1000 == 0, "off CPU quantum")
            totals[key] += n
    for op in ("metadata", *OPS):
        cost = costs["metadata_us" if op == "metadata" else op+"_total_us"]
        require(totals[op+"_elapsed_ns"] < (cost+1)*1000, "inner time exceeds outer")
    cpu = sum(n for k, n in totals.items() if not k.endswith("_elapsed_ns"))
    require(cpu < costs["thread_cpu_us"]*1000 + 2999, "visit CPU exceeds worker")
    return session, {key: totals[key] for key in OPEN}, rows


def collect(slots):
    require(len(slots) == 6*len(PLAN), "incomplete editor schedule")
    sessions, sums, visits, seen = [], [], [], set()
    for plan in PLAN:
        for r, position, role in POSITIONS:
            expected = dict(invocation=plan["invocation"], mode=plan["mode"],
                            round=r, position=position, role=role)
            session, total, rows = validate(slots[len(sessions)], expected, seen)
            if plan["mode"] == "on":
                sums.append(total)
                visits.append(rows)
            sessions.append(session)
    return sessions, sums, visits


def compare(values, on_only=False):
    """Keep deltas in schedule order within each metric's strata."""
    metrics = {key: [] for key in values[0]}
    strata = []
    offset = 0
    for start in range(0, len(PLAN), 8):
        group = PLAN[start:start+8]
        if on_only and group[0]["mode"] == "off":
            continue
        for i, (r, position, role) in enumerate(POSITIONS):
            strata.append(dict(block=group[0]["block"], mode=group[0]["mode"],
                               round=r, position=position, role=role))
            for key, rows in metrics.items():
                deltas = {}
                for j in range(0, 8, 2):
                    order = group[j]["order"]
                    a = offset + 6*j + i
                    delta = values[a+6][key] - values[a][key]
                    deltas[order] = -delta if order == "ES" else delta
                spread = max(abs(deltas["EE"]), abs(deltas["SS"]))
                sign = (int(min(deltas["ES"], deltas["SE"]) > spread)
                        - int(max(deltas["ES"], deltas["SE"]) < -spread))
                rows.append(dict(deltas, spread=spread, sign=sign))
        offset += 48
    signs = {key: rows[0]["sign"] if all(row["sign"] == rows[0]["sign"] for row in rows)
             else 0 for key, rows in metrics.items()}
    return dict(strata=strata, metrics=metrics, signs=signs)


def role_gaps(sessions):
    gaps = {"E": [], "S": []}
    for plan in PLAN:
        for r in (1, 2, 3):
            start = (plan["invocation"]-1)*6 + (r-1)*2
            candidate, baseline = sessions[start:start+2][::-1 if r == 2 else 1]
            gaps[plan["condition"]].append(dict(
                plan, round=r, candidate_minus_baseline={k: v-baseline[k] for k, v in candidate.items()}))
    return gaps


def report(slots):
    """ES and SE are E minus S. EE and SS are second minus first."""
    sessions, sums, visits = collect(slots)
    comparison = compare(sessions)
    signs = comparison["signs"]
    joint = signs["first_hit_us"] if signs["open_total_us"] == signs["first_hit_us"] else 0
    result = dict(sessions=comparison, role_gaps=role_gaps(sessions), joint_sign=joint)
    if not joint:
        return result

    totals = compare(sums, on_only=True)
    matched = {key: [] for key in OPEN}
    details = []
    for i, file in enumerate(IDS):
        values = [{key: rows[i][key] for key in OPEN} for rows in visits]
        visit = compare(values, on_only=True)
        for key, sign in visit["signs"].items():
            if sign and sign == totals["signs"][key] and (key != "open_elapsed_ns" or sign == joint):
                matched[key].append(i+1)
        # All visits use the same strata as the sums.
        details.append(dict(ordinal=i+1, id=file, metrics=visit["metrics"], signs=visit["signs"]))
    return dict(result, on=dict(sums=totals, visits=details, matched_ordinals=matched))
