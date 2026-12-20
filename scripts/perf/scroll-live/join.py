"""Feed ordered live and playback journals to the offline scroll comparison."""
from contrasts import report, schedule
from timeline import need, timeline


def joined_slots(recordings):
    """Check playback against the scheduled live launch and the tape actually loaded.

    Each recording supplies (observed key, pid, binding, loaded tape digest or
    None, journal arguments). Keep only report fields between launches.
    """
    live = {}
    for expected, (key, pid, binding, loaded, journal) in zip(schedule(), recordings, strict=True):
        need(key == expected)
        launch = key[:-1]
        if key[-1] == "live":
            need(loaded is None)
            replay = None
        else:
            replay = live[launch]
            need(loaded == replay["tape"])
        slot = timeline(binding, replay=replay, **journal)
        if replay is None:
            live[launch] = dict(binding=binding, tape=slot["tape"])
        # Clamp has its own paint and pending job, outside the 1,000 movements.
        projection = slot.pop("projection")
        slot["clamp"] = dict(painted=next(args for step, _, kind, args in projection
                                          if step == 1001 and kind == "painted"),
                             pending=projection[-1][-1][0])
        del slot["jobs"], slot["pending"]
        yield key, pid, slot


def joined_report(recordings, bindings):
    clamps = {}

    def slots():
        for key, pid, slot in joined_slots(recordings):
            clamps[slot["binding"].launch + "-" + key[-1]] = slot["clamp"]
            yield key, pid, slot

    result = report(slots(), bindings)
    for name, clamp in clamps.items():
        result["sessions"][name]["clamp"] = clamp
    return result
