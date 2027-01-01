"""Offline T143 report. Inputs are in launch order, with validated work fingerprints.

Each movement has a one-based ordinal, work by category and exclusive costs in
nanoseconds. A null cost marks a known miss. For unlocated misses supply only
the compact D14 samples_us stream instead of moves. Never zip it to ordinals.
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scroll-archive"))
from compare import ORDER, ROLES, rank

SCHEDULE = ORDER[:4] + ("DC", "CC", "DD", "CD")
FROZEN = {
    "146": (14, 68, 157, 337, 340, 344, 422, 434, 441, 461, 513, 517, 587, 615,
            627, 643, 851, 877, 941, 980),
    "154": (49, 100, 162, 174, 198, 214, 230, 245, 263, 269, 292, 293, 298, 299,
            330, 364, 386, 387, 394, 730, 784, 815, 816, 819, 840, 876, 887, 901,
            911, 914, 939, 942, 962, 964),
}
POSITIONS = range(1, 1001)
WORK = ("geometry", "rows", "highlight", "layout", "paint")
PHASES = ("sync", "preparation", "layout", "paint", "acceptance", "residual")
WALL = tuple(p + "_ns" for p in PHASES)
CPU = tuple(p + "_cpu_ns" for p in PHASES)
METRICS = ("elapsed_ns", "worker_overlap_ns") + WALL + CPU


def require(condition, message):
    if not condition:
        raise ValueError(message)


def counts(samples):
    painted = [us for us in samples if us is not None]
    misses = len(samples) - len(painted)
    late = sum(us * 120 > 1_000_000 for us in painted)
    return dict(moves=len(samples), painted=len(painted), misses=misses, late=late,
                drops=misses + late, p99_us=rank(painted, 99) if painted else None)


def summarize(session, frozen):
    require(session["clamp"] == [10000, 10001], "missing final unmoved clamp")
    result = {k: session[k] for k in ("pair", "round", "role", "position", "binary", "clamp")}
    if "samples_us" in session:
        samples = session["samples_us"]
        require("moves" not in session and 0 < len(samples) < 1000 and
                all(type(us) is int and us >= 0 for us in samples), "unknown miss stream")
        # Padding is for the total only. The samples have no positional information.
        return dict(result, full=counts(samples + [None] * (1000 - len(samples))),
                    halves=None, late_at=None, missed_at=None, recurrence=None)

    moves = session["moves"]
    require(len(moves) == 1000, "movement count")
    samples, late, misses = [], [], []
    for i, move in enumerate(moves, 1):
        require(type(move["ordinal"]) is int and move["ordinal"] == i, "movement order")
        cost = move["cost"]
        if cost is None:
            misses.append(i)
            samples.append(None)
            continue
        work = move["work"]
        require(set(work) == set(WORK) and all(type(v) is str and v for v in work.values()),
                "missing work identity")
        require(set(cost) == set(METRICS) and
                all(type(v) is int and 0 <= v < 2**64 for v in cost.values()), "invalid cost")
        elapsed = cost["elapsed_ns"]
        require(sum(cost[k] for k in WALL) == elapsed and cost["worker_overlap_ns"] <= elapsed,
                "exclusive wall accounting")
        us = elapsed // 1000
        samples.append(us)
        if us * 120 > 1_000_000:
            late.append(i)
    return dict(result, full=counts(samples), halves=[counts(samples[:500]), counts(samples[500:])],
                late_at=late, missed_at=misses, recurrence=sorted(set(late).intersection(frozen)))


def match(sessions, frozen):
    """Require the same work across the whole comparison, even between controls."""
    matches, excluded = [], {}
    for i in POSITIONS:
        if any("moves" not in s for s in sessions):
            reasons = ["unknown_miss_location"]
        else:
            rows = [s["moves"][i-1] for s in sessions]
            if any(row["cost"] is None for row in rows):
                reasons = ["miss"]
            else:
                reasons = [k for k in WORK if len({row["work"][k] for row in rows}) > 1]
        if not reasons:
            matches.append(i)
        for reason in reasons:
            excluded.setdefault(reason, []).append(i)
    return dict(matches=matches, frozen_matches=sorted(set(matches).intersection(frozen)),
                excluded=excluded, inconclusive=not matches)


def changes(terms, selection):
    """Signed paired means, plus individual changes at the preselected positions."""
    totals = dict.fromkeys(METRICS, 0)
    detail = {}
    for i in selection["matches"]:
        costs = [(sign, s["moves"][i-1]["cost"]) for sign, s in terms]
        delta = {k: sum(sign * c[k] for sign, c in costs) for k in METRICS}
        for k, value in delta.items():
            totals[k] += value
        if i in selection["frozen_matches"]:
            detail[str(i)] = delta
    n = len(selection["matches"])
    return dict(mean={k: v/n for k, v in totals.items()} if n else None,
                total=totals if n else None, frozen=detail)


def ordered(pair, rows):
    first, second = rows
    # C and D are one build. All four #154 pairs measure actual order only.
    if pair in ("AB", "BA") and first["binary"] == "B":
        return [(1, first), (-1, second)]
    return [(1, second), (-1, first)]


def compare_group(issue, runs, rounds):
    """One round or the change in its signed contrast since an earlier round."""
    frozen = FROZEN[issue]
    terms, comparisons = {}, {}
    for pair, sessions in runs.items():
        terms[pair], orders = [], []
        for index, r in enumerate(rounds):
            rows = sessions[2*r-2:2*r]
            orders.append("".join(s["binary"] for s in rows))
            for sign, s in ordered(pair, rows):
                terms[pair].append((sign if index == 0 else -sign, s))
        selected = match([s for _, s in terms[pair]], frozen)
        direction = "B minus A" if pair in ("BA", "AB") else "second minus first"
        comparisons[pair] = dict(orders=orders, direction=direction, **selected,
                                 **changes(terms[pair], selected))

    common = match([s for group in terms.values() for _, s in group], frozen)
    shared = {pair: changes(group, common) for pair, group in terms.items()}
    if len(rounds) == 2:
        # Keep each role fixed even when it switches launch position. The
        # control contrast above instead follows second minus first per round.
        for pair, sessions in runs.items():
            shared[pair]["within"] = {}
            for role in ROLES:
                by_round = {s["round"]: s for s in sessions if s["role"] == role}
                shift = [(1, by_round[3]), (-1, by_round[rounds[1]])]
                shared[pair]["within"][role] = changes(shift, common)
    verdicts = {}
    for metric in METRICS:
        status, drift = "inconclusive", None
        if not common["matches"]:
            reason = "empty intersection"
        else:
            values = {p: d["total"][metric] for p, d in shared.items()}
            drift = max(abs(v) for p, v in values.items() if p[0] == p[1])
            if issue == "154":
                reason = "same build, order only"
            elif values["BA"] * values["AB"] < 0:
                reason = "order reversal"
            elif min(abs(values["BA"]), abs(values["AB"])) <= drift:
                reason = "within control drift"
            else:
                status = "positive" if values["BA"] > 0 else "negative"
                reason = "both orders beyond control drift"
            drift /= len(common["matches"])
        verdicts[metric] = dict(status=status, reason=reason, drift=drift)
    return dict(rounds=rounds, comparisons=comparisons, common=common,
                common_changes=shared, verdicts=verdicts)


def report(sessions):
    require(len(sessions) == 48, "incomplete schedule")
    output = {}
    for issue, offset in (("146", 0), ("154", 4)):
        runs, summaries, within = {}, [], []
        frozen = FROZEN[issue]
        for j in range(offset, offset+4):
            pair = SCHEDULE[j]
            rows = sessions[6*j:6*j+6]
            runs[pair] = rows
            by_role = {}
            for index, s in enumerate(rows):
                r, pos = divmod(index, 2)
                side = pos ^ (r == 1)
                require(type(s["round"]) is int and type(s["position"]) is int and
                        (s["pair"], s["round"], s["position"], s["role"], s["binary"]) ==
                        (pair, r+1, pos+1, ROLES[side], pair[side]), "launch order")
                summaries.append(summarize(s, frozen))
                by_role[r+1, s["role"]] = s
            for role in ROLES:
                third = by_role[3, role]
                for r in (1, 2):
                    earlier = by_role[r, role]
                    selected = match([third, earlier], frozen)
                    within.append(dict(pair=pair, role=role, binary=third["binary"], rounds=[3, r],
                                       positions=[third["position"], earlier["position"]],
                                       switched=r == 2, **selected,
                                       **changes([(1, third), (-1, earlier)], selected)))
        groups = [compare_group(issue, runs, rounds)
                  for rounds in ([1], [2], [3], [3, 1], [3, 2])]
        output[issue] = dict(frozen=list(frozen), sessions=summaries, within=within, contrasts=groups)
    return output
