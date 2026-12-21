"""Offline #234 comparison over validated T143 movement records in launch order."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scroll-rounds"))
import rounds

PAIRS = rounds.SCHEDULE[:4]
WATCH = (9, 10, 11, 16)


def side(summary, common):
    """Count unmatched late paints once, independent of how many reasons apply."""
    late = summary["late_at"]
    matched = set(late).intersection(common) if late is not None else set()
    unmatched = sorted(set(late) - common) if late is not None else None
    full = summary["full"]
    return dict(position=summary["position"], full=full, matched_late=len(matched),
                unmatched_late=len(unmatched) if unmatched is not None else full["late"],
                unmatched_at=unmatched), matched


def transitions(positive, negative, common):
    plus, new = side(positive, common)
    minus, old = side(negative, common)
    newly_late = sorted(new - old)
    recovered = sorted(old - new)
    matched = len(newly_late) - len(recovered)
    unmatched = plus["unmatched_late"] - minus["unmatched_late"]
    misses = plus["full"]["misses"] - minus["full"]["misses"]
    drops = plus["full"]["drops"] - minus["full"]["drops"]
    rounds.require(drops == matched + unmatched + misses, "unreconciled drops")
    return dict(positive=plus, negative=minus, both_on_time=sorted(common - new - old),
                both_late=sorted(new & old), newly_late=newly_late, recovered=recovered,
                matched_late_delta=matched, unmatched_late_delta=unmatched,
                miss_delta=misses, drop_delta=drops)


def compare(number, runs, summaries):
    selection = rounds.match([s for rows in runs.values() for s in rows], WATCH)
    common = set(selection["matches"])
    excluded = {}
    for reason, positions in selection["excluded"].items():
        for i in positions:
            excluded.setdefault(i, []).append(reason)

    terms, comparisons = {}, {}
    detail = set(WATCH)
    for pair, rows in runs.items():
        terms[pair] = rounds.ordered(pair, rows)
        positive, negative = [summaries[pair, s["position"]] for _, s in terms[pair]]
        result = transitions(positive, negative, common)
        result["order"] = "".join(s["binary"] for s in rows)
        result["direction"] = "B minus A" if pair[0] != pair[1] else "second minus first"
        comparisons[pair] = result
        detail.update(result["newly_late"])
        detail.update(result["recovered"])

    # Use one union so a crossing in any control also selects both revision pairs.
    selection["frozen_matches"] = detail & common
    costs = {pair: rounds.changes(group, selection)["frozen"] for pair, group in terms.items()}
    details = {}
    for i in sorted(detail):
        if i in excluded:
            details[str(i)] = dict(excluded=excluded[i])
            continue
        row = {}
        for pair, group in terms.items():
            plus, minus = [s["moves"][i-1]["cost"]["elapsed_ns"] for _, s in group]
            row[pair] = dict(positive_us=plus // 1000, negative_us=minus // 1000,
                             delta=costs[pair][str(i)])
        details[str(i)] = row
    return dict(round=number, matches=selection["matches"], inconclusive=not common,
                excluded={str(i): excluded[i] for i in sorted(excluded)},
                comparisons=comparisons, details=details)


def report(sessions):
    rounds.require(len(sessions) == 24, "incomplete schedule")
    summaries = []
    by_round = {r: {} for r in (1, 2, 3)}
    for index, session in enumerate(sessions):
        invocation, offset = divmod(index, 6)
        pair = PAIRS[invocation]
        r, pos = divmod(offset, 2)
        side_index = 1 - pos if r == 1 else pos
        rounds.require(type(session["round"]) is int and type(session["position"]) is int and
                       (session["pair"], session["round"], session["position"],
                        session["role"], session["binary"]) ==
                       (pair, r+1, pos+1, rounds.ROLES[side_index], pair[side_index]),
                       "launch order")
        summary = rounds.summarize(session, WATCH)
        summaries.append(summary)
        by_round[r+1][pair, pos+1] = summary

    results = []
    for r, group in by_round.items():
        start = 2 * (r - 1)
        runs = {pair: sessions[j+start:j+start+2] for j, pair in zip(range(0, 24, 6), PAIRS)}
        results.append(compare(r, runs, group))
    # github.com/harryy2510/openstorm/pull/234#issuecomment-7922335028
    return dict(archive_234_late=dict(B=[12, 7, 2], A=[0, 0, 5]),
                sessions=summaries, rounds=results)
