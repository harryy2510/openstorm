"""Feed ordered live and playback journals to the offline scroll comparison."""
from contrasts import report, schedule
from timeline import need, timeline


def job_costs(slot):
    """Keep measured intervals only. A job pending at clamp may lack its end stamps."""
    jobs = slot["jobs"]
    costs = {"requests": len(jobs), "outside_ns": slot["outside"],
             "overlap_ns": sum(frame["worker_overlap"] for frame in slot["costs"].values())}
    # Outside and overlap partition observed worker wall time through clamp.
    # Execution and CPU totals below cover finished jobs only.
    for field in ("queue", "execution", "receipt_delay", "acceptance", "worker_cpu"):
        samples = [job[field] for job in jobs if field in job]
        costs[field] = dict(count=len(samples), total_ns=sum(samples) if samples else None)
    return costs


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
        if replay is None and binding.mode == "on":
            slot["job_costs"] = job_costs(slot)
        del slot["jobs"], slot["pending"]
        yield key, pid, slot


def joined_report(recordings, bindings):
    details = {}

    def slots():
        for key, pid, slot in joined_slots(recordings):
            name = slot["binding"].launch + "-" + key[-1]
            details[name] = {"clamp": slot["clamp"]}
            if "job_costs" in slot:
                details[name]["job_costs"] = slot["job_costs"]
            yield key, pid, slot

    result = report(slots(), bindings)
    for name, fields in details.items():
        result["sessions"][name].update(fields)
    return result
