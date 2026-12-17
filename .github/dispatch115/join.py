"""Bounds only. A posted runnable may start before schedule_local returns."""
from collections import defaultdict
from pathlib import Path
import json
import sys

out = Path("evidence")


def classify(events, frames, proxy, cut):
    def records(kind):
        return sorted((e for e in events if e[0] == kind), key=lambda e: e[4][0])

    def one(kind):
        rows = records(kind)
        assert len(rows) <= 1
        return rows[0][2] if rows else None

    done, end = one("completed"), one("deliver")
    result = dict(id=events[0][1], censored=one("returned") is None,
                  accepted=bool(records("accept") and records("accept")[0][4][0]),
                  delivered=end, completed=done)
    polls = records("poll")
    for n, p in enumerate(polls):
        assert p[4][:2] == [n, int(proxy)]
    if done is None:
        assert end is None
        return result
    limit = cut if end is None else end
    assert done <= limit
    result.update(observed_lag=limit-done, gap_steps=sum(done <= a and b <= limit for a, b, _ in frames))
    if end is None:
        return result
    assert polls and one("ready") is not None
    assert len(records("pending")) + 1 == len(polls)
    assert done <= one("ready") <= end and polls[-1][2] <= one("ready")
    result["polls"] = len(polls)
    result["wake_times"] = [row[2] for row in records("wake")]
    if not proxy:
        assert not result["wake_times"]
    submit = records("submit")
    posted = {row[4][0]: row[2] for row in records("submitted")}
    assert len(submit) == len(polls)
    for n, (s, p) in enumerate(zip(submit, polls)):
        assert s[4][0] == n and s[2] <= p[2]
        if n in posted:
            assert s[2] <= posted[n]
    # Intersect the wait before the ready poll with the observed completion gap.
    n = len(polls)-1
    poll = polls[n][2]
    start = max(done, submit[n][2])
    stop = max(done, posted.get(n, poll))
    result.update(route="ready_first" if not n else "repoll",
                  before_first_poll=max(0, polls[0][2]-done),
                  before_final_submit=start-done,
                  queue_lower=max(0, poll-stop), queue_upper=max(0, poll-start),
                  during_or_after_poll=end-max(done, poll), submit_return_missing=n not in posted)
    queued = [(a, b, cpu) for a, b, cpu in frames if stop <= a and b <= poll]
    result.update(queued_steps=len(queued), queued_late=sum(b-a > 8333333 for a, b, _ in queued),
                  queued_frame_cpu=sum(row[2] for row in queued))
    return result


def test():
    def event(kind, t, n=0):
        return [kind, 1, t, 0, [n, 1]]
    rows = [event("submit", 1), event("submitted", 2), event("completed", 5)]
    assert classify(rows, [], True, 9)["observed_lag"] == 4
    terminal = [event("ready", 13), event("deliver", 14), event("returned", 15)]
    first = classify(rows+[event("poll", 12)]+terminal, [(6, 9, 2)], True, 16)
    assert first["queue_lower"] == first["queue_upper"] == 7 and first["queued_steps"] == 1
    retry = rows + [event("poll", 3), event("pending", 4), event("wake", 6),
                    event("submit", 7, 1), event("submitted", 10, 1), event("poll", 9, 1)]
    again = classify(retry+terminal, [], True, 16)
    assert again["queue_lower"] == 0 and again["queue_upper"] == 2 and again["route"] == "repoll"


if sys.argv[1:] == ["--test"]:
    test()
    sys.exit()

sessions = {}
for i, sides in enumerate(["AB", "AA", "BB", "BA"]):
    for j, side in enumerate(sides):
        tag = f"{i}-{j}-{side}"
        raw = json.loads((out / f"{tag}.json").read_text())
        rows = raw["edges"]
        assert rows[-1][0] == "cut"
        bounds = [x for x in rows if x[0] in ("dispatch", "moved", "painted", "missed")]
        assert len(bounds) == 3002 and not bounds[-1][4][0]
        frames = []
        for k, step in enumerate(raw["steps"]):
            a, moved, b = bounds[3*k:3*k+3]
            assert a[0] == "dispatch" and moved[0] == "moved" and moved[4][0]
            if b[0] == "painted":
                assert b[2]-a[2] == step["elapsed_ns"] and b[3] >= a[3]
                frames.append((a[2], b[2], b[3]-a[3]))
            else:
                assert b[0] == "missed" and step["elapsed_ns"] is None
        by_job = defaultdict(list)
        for event in rows:
            if event[1]:
                by_job[event[1]].append(event)
        proxy = i in (0, 3)
        jobs = [classify(group, frames, proxy, rows[-1][2]) for group in by_job.values()]
        assert jobs and any(j["accepted"] for j in jobs)
        sessions[tag] = dict(proxy=proxy, painted=len(frames), late=sum(b-a > 8333333 for a,b,_ in frames),
                             jobs=jobs)
(out / "dispatch.json").write_text(json.dumps(sessions, indent=2))
