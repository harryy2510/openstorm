"""One diagnostic only. Keep the T123/D14 stream unmodified, including misses."""
from collections import Counter
import json
from pathlib import Path
import sys


def delta(a, b):
    elapsed = [v - u for u, v in zip(a, b, strict=True)]
    assert len(elapsed) == 3 and min(elapsed) >= 0
    return elapsed


def analyze(keys, events):
    groups = [[] for _ in keys]
    for index, event in enumerate(events):
        i, kind, stamp, version, caret, flag = event
        assert 0 <= i < len(keys) and (not index or events[index-1][0] <= i)
        assert kind in ("send", "result", "text", "enter", "edit", "view")
        groups[i].append(index)
    rows = []
    previous = [0, 0, 0]
    for i, key in enumerate(keys):
        start, ret, paint = key["start"], key["returned"], key["paint"]
        delta(previous, start)
        ids = groups[i]
        by = lambda kind: [j for j in ids if events[j][1] == kind]
        send, = by("send")
        result, = by("result")
        assert send == ids[0] and send < result
        previous = start
        for j in ids:
            delta(previous, events[j][2])
            previous = events[j][2]
            if j == result:
                delta(previous, ret)
                previous = ret
        views = by("view")
        first = views[0] if views else None
        assert (first is None) == (paint is None)
        if first is not None:
            assert (first < result) == key["paint_before_return"]
            delta(events[first-1][2], paint)
            delta(paint, events[first][2])
        row = dict(ordinal=i, d14_view=first, d14_ns=key["d14_ns"],
                   observed_view=None, observation_ns=None, state="unknown",
                   d14_relation="missing" if first is None else "unknown")
        rows.append(row)
        handlers = by("text") + by("enter")
        edits = by("edit")
        if len(handlers) != 1 or not send < handlers[0] < result:
            continue
        handler = handlers[0]
        if not all(events[j][5] for j in (send, handler, result)):
            continue
        before = events[send][3:5]
        after = events[result][3:5]
        if events[handler][3:5] != before:
            continue
        if not edits and before[0] == after[0]:
            row["state"] = "caret_only" if before != after else "unchanged"
            continue
        if len(edits) != 1 or not handler < edits[0] < result:
            continue
        edit = edits[0]
        if after[0] != before[0] + 1 or events[edit][3] != after[0]:
            continue
        row.update(edit=edit, handler=handler, revision=after[0],
                   send_to_handler_ns=delta(events[send][2], events[handler][2]),
                   handler_to_edit_ns=delta(events[handler][2], events[edit][2]))
        if first is not None:
            if first < edit and events[first][3] == before[0]:
                row["d14_relation"] = "before_handler" if first < handler else "before_edit"
            elif first > edit and events[first][3] == after[0]:
                row["d14_relation"] = "edited_revision"
        # Include a later key's synchronous redraw before that key changes the document.
        # Never charge a superseding generation or extrapolate past shutdown.
        row["state"] = "right_censored"
        for j in range(edit+1, len(events)):
            _, kind, stamp, version, caret, visible = events[j]
            if kind == "edit":
                row["state"] = "superseded"
                break
            if kind == "view" and version == after[0]:
                row.update(state="observed", observed_view=j, observation_ns=delta(start, stamp),
                           edit_to_view_ns=delta(events[edit][2], stamp),
                           caret_match=caret == after[1], caret_visible=visible)
                break
    return rows


def self_test():
    def event(i, kind, t, rev):
        return [i, kind, [t]*3, rev, rev, True]
    def key(start, paint, ret):
        return dict(start=[start]*3, returned=[ret]*3, paint=[paint]*3 if paint else None,
                    d14_ns=paint-start if paint else None, paint_before_return=bool(paint and paint<ret))
    keys = [key(0, 2, 7), key(8, 10, 15), key(16, None, 21)]
    events = [event(0,"send",1,0), event(0,"view",3,0), event(0,"text",4,0),
              event(0,"edit",5,1), event(0,"result",6,1), event(1,"send",9,1),
              event(1,"view",11,1), event(1,"enter",12,1), event(1,"edit",13,2),
              event(1,"result",14,2), event(2,"send",17,2), event(2,"text",18,2),
              event(2,"edit",19,3), event(2,"result",20,3)]
    a, b, c = analyze(keys, events)
    assert a["d14_relation"] == "before_handler" and a["observation_ns"] == [11]*3
    assert b["state"] == "superseded" and c["state"] == "right_censored"
    events.append(event(2,"view",23,3))
    keys[2] = key(16,22,21)
    assert analyze(keys, events)[2]["d14_relation"] == "edited_revision"
    events[2][-1] = False
    assert analyze(keys, events)[0]["state"] == "unknown"


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        root = Path("evidence")
        trace = json.loads((root / "trace.json").read_text())
        assert len(trace["keys"]) == 1000 and trace["lost"] == 0
        rows = analyze(trace["keys"], trace["events"])
        report = dict(keys=rows, states=Counter(r["state"] for r in rows),
                      d14=Counter(r["d14_relation"] for r in rows),
                      units="ns triples in wall, UI CPU, process CPU order. Indices refer to trace.events")
        (root / "revisions.json").write_text(json.dumps(report))
        assert report["states"]["observed"] > 0
