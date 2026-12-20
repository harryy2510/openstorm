"""Offline #175 comparison of already joined forward scroll sessions.

Use T143 moves with three additional work fingerprints on each paint. Bind
launch to the one-based scroll child ordinal across all nine invocations.
T162 owns journal authentication and the join to the editor index.
"""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scroll-rounds"))
import rounds

SCHEDULE = ("MP", "SS", "PS", "MM", "SM", "PP", "MS", "SP", "PM")
SOURCES = {
    "S": "9a677bcc42524629decdba2f120d3dcaee4edf3a",
    "P": "2a0ae4b7617dc139213a9c9489082fbba7d54fe4",
    "M": "378ff4dee4f37ad6e23fee0212da9b89efff8176",
}
DETAIL = {1: (317, 318, 565), 2: (8, 9, 10), 3: ()}
IDENTITY = ("delivery", "preparation_source", "palette")


def summarize(session, launch, pair, r, pos):
    side = (pos - 1) ^ (r == 2)
    binary = pair[side]
    rounds.require(all(type(session.get(k)) is int for k in ("launch", "round", "position"))
                   and (session["launch"], session.get("pair"), session["round"],
                        session["position"], session.get("role"), session.get("binary"),
                        session.get("revision")) ==
                   (launch, pair, r, pos, rounds.ROLES[side], binary, SOURCES[binary]),
                   "wrong scroll launch")
    summary = rounds.summarize(session, DETAIL[r])
    detail = {}
    for move in session.get("moves", ()):
        if move["cost"] is not None:
            for key in IDENTITY:
                rounds.require(type(move.get(key)) is str and move[key], f"missing {key}")
        if move["ordinal"] in DETAIL[r]:
            detail[str(move["ordinal"])] = move
    return dict(summary, launch=launch, revision=SOURCES[binary],
                detail=detail if "moves" in session else None)


def select(sessions, frozen):
    common = rounds.match(sessions, frozen)
    matches = []
    for i in common["matches"]:
        differences = [k for k in IDENTITY if len({s["moves"][i-1][k] for s in sessions}) > 1]
        if not differences:
            matches.append(i)
        for key in differences:
            common["excluded"].setdefault(key, []).append(i)
    return dict(common, matches=matches, frozen_matches=sorted(set(frozen).intersection(matches)),
                inconclusive=not matches)


def verdict(a, b, controls, n):
    if not n:
        return dict(status="inconclusive", reason="empty intersection", drift=None)
    drift = max(map(abs, controls))
    status = "inconclusive"
    if a * b < 0:
        reason = "order reversal"
    elif min(abs(a), abs(b)) <= drift:
        reason = "within control drift"
    else:
        status = "positive" if a > 0 else "negative"
        reason = "both orders beyond control drift"
    return dict(status=status, reason=reason, drift=drift / n)


def contrast(runs, pair, r):
    left, right = pair
    pairs = (pair, pair[::-1], left * 2, right * 2)
    rows = {p: runs[p][2*r-2:2*r] for p in pairs}
    common = select([s for group in rows.values() for s in group], DETAIL[r])
    changes = {}
    for p, (first, second) in rows.items():
        control = p[0] == p[1]
        terms = [(1, second), (-1, first)]
        if not control and first["binary"] == left:
            terms = [(1, first), (-1, second)]
        changes[p] = dict(order=first["binary"] + second["binary"],
                          launches=[first["launch"], second["launch"]],
                          direction="second minus first" if control else f"{left} minus {right}",
                          **rounds.changes(terms, common))
    verdicts = {}
    for metric in rounds.METRICS:
        a, b, c, d = [(changes[p]["total"] or {}).get(metric) for p in pairs]
        verdicts[metric] = verdict(a, b, (c, d), len(common["matches"]))
    return dict(round=r, common=common, changes=changes, verdicts=verdicts)


def report(sessions):
    rounds.require(len(sessions) == 54, "incomplete schedule")
    summaries, runs = [], {}
    for index, pair in enumerate(SCHEDULE):
        runs[pair] = sessions[index*6:index*6+6]
        for offset, session in enumerate(runs[pair]):
            r, pos = divmod(offset, 2)
            summaries.append(summarize(session, index*6+offset+1, pair, r+1, pos+1))
    return dict(sessions=summaries, contrasts={
        p: [contrast(runs, p, r) for r in (1, 2, 3)] for p in ("MP", "PS", "MS")
    })
