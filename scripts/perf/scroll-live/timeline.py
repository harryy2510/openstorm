"""Offline journal for one launch. Times are ns from one process-wide Instant.

Rows are [sequence, checked elapsed, checked delta from previous event, step,
stage before event, kind, thread CPU, payload]. Reserve sequence at observation,
never reconstruct it by sorting. Stamp the boundary independently at the hook.
Step zero precedes movement. Step 1001 is the separate clamp.
"""
from collections import Counter
from dataclasses import dataclass
from hashlib import sha256
import json
from math import isfinite
import re


def need(ok):
    if not ok:
        raise ValueError("inconsistent live scroll evidence")


def unsigned(*values):
    need(all(type(v) is int and 0 <= v < 2**64 for v in values))


def digest(value):
    return sha256(json.dumps(value, separators=(",", ":"), allow_nan=False).encode()).hexdigest()


@dataclass(frozen=True)
class Binding:
    launch: str
    source: str
    side: str
    mode: str
    binary: str
    fixture: str
    size: int
    canvas: tuple

    def check(self):
        unsigned(self.size)
        need(0 < self.size <= 8 << 20 and re.fullmatch(r"[a-zA-Z0-9_-]{1,128}", self.launch))
        need(self.side in ("P", "M", "U", "R") and self.mode in ("on", "off"))
        for value, n in ((self.source, 40), (self.binary, 64), (self.fixture, 64)):
            need(len(value) == n and re.fullmatch("[0-9a-f]+", value))
        need(len(self.canvas) == 5 and self.canvas[2:4] == (800, 550) and self.canvas[4] > 0)
        need(all(type(x) in (float, int) and isfinite(x) for x in self.canvas))


def intervals(pieces, jobs, end):
    """Foreground pieces are disjoint. Worker overlap is a second view of wall."""
    work = []
    for job in jobs:
        if "start" not in job:
            continue
        start = job["start"]
        stop = job.get("finish", end)
        need(start <= stop and (not work or work[-1][1] <= start))
        work.append((start, stop))
    frames = {}
    cursor = 0
    outside = sum(b-a for a, b in work)
    for index, phase, lo, hi, cpu in pieces:
        covered = 0
        while cursor < len(work):
            a, b = work[cursor]
            if a >= hi:
                break
            covered += max(0, min(b, hi) - max(a, lo))
            if b > hi:
                break
            cursor += 1
        outside -= covered
        costs = frames.setdefault(index, Counter())
        costs["wall_" + phase] += hi-lo
        costs["cpu_" + phase] += cpu
        costs["overlap_" + phase] += covered
        costs["worker_overlap"] += covered
    need(outside >= 0)
    return frames, outside


PARENT = {"sync": ("residual",), "preparation": ("residual",),
          "native": ("preparation",), "raster": ("paint",)}


def timeline(binding, rows, *, count, lost, samples_us, missed, replay=None):
    """Return a replayable foreground projection plus separate timing evidence.

    Pass the live result as replay for each fresh playback. The launch in
    binding always identifies the original tape. The driver checks actual
    slot/PID separately. Worker events are forbidden during playback.
    """
    binding.check()
    enabled = binding.mode == "on"
    unsigned(count, lost, missed)
    need(not lost and count == len(rows) <= 500_000 and len(samples_us) + missed == 1000)
    unsigned(*samples_us)
    step, stage, now, main_cpu, main_wall = 0, "initial", 0, 0, 0
    current = closing = accepted = prepared = None
    completion = []
    ordinary = []
    jobs, pieces, phases, frames, projection = [], [], [], [], []
    tape_steps = [[] for _ in range(1002)]
    runs = revision = 0
    d14 = None
    for i, (seq, t, dt, at, before, kind, cpu, args) in enumerate(rows):
        unsigned(seq, t, dt, at)
        need(seq == i and t == now + dt and (at, before) == (step, stage))
        now = t
        need(stage != "end" and type(args) is list and len(args) <= 6)
        worker = kind in ("start", "finish")
        if enabled:
            unsigned(cpu)
        else:
            # Preparation boundaries order the frame even without phase probes.
            need(cpu is None)
            if kind in ("enter", "leave"):
                need(args == ["preparation"])
        if worker:
            need(replay is None)
        else:
            if enabled:
                need(cpu >= main_cpu)
                if d14 is not None:
                    phase = phases[-1] if phases else "residual"
                    pieces.append((step, phase, main_wall, now, cpu-main_cpu))
                main_cpu, main_wall = cpu, now
            # Keep the order of ordinary sync and frame construction, including
            # ties. Native and raster subcalls carry costs only and may vary
            # with reuse. No stamp or worker event belongs to the replay tape.
            if kind not in ("enter", "leave") or args in (["sync"], ["preparation"]):
                projection.append([step, stage, kind, args])
                tape_steps[step].append([stage, kind, args])
            if closing:
                need(kind == completion.pop(0))
                if kind in ("enter", "leave"):
                    need(args == ["sync"])
            elif current and "receipt" in current:
                need(kind == "decision")

        if kind in ("start", "finish", "receive", "cancel", "decision"):
            need(current and args and args[0] == current["id"])
            unsigned(args[0])
            job = current
            if kind == "start":
                need(len(args) == 1 and "start" not in job)
                job.update(start=t, queue=t-job["dispatch"], cpu_origin=cpu)
            elif kind == "finish":
                _, result = args
                need("start" in job and "finish" not in job)
                need(result == "ok" or (result == "stopped" and "cancel" in job))
                job.update(finish=t, execution=t-job["start"], result=result)
                if enabled:
                    need(cpu >= job["cpu_origin"])
                    job["worker_cpu"] = cpu-job["cpu_origin"]
            elif kind == "cancel":
                # Edit, reset and drop all require mutable editor access.
                if phases:
                    raise ValueError(f"foreground cancellation during {phases[-1]}")
                need(len(args) == 1 and "cancel" not in job)
                job["cancel"] = t
            elif kind == "receive":
                # finish_highlight needs its own foreground entity update.
                if phases:
                    raise ValueError(f"foreground receipt during {phases[-1]}")
                _, rev, result, spans = args
                unsigned(rev)
                need(rev == job["revision"] and (replay is not None or job.get("result") == result))
                need((result == "ok" and type(spans) is list) or
                     (result == "stopped" and "cancel" in job and spans is None))
                runs += len(spans or [])
                need(runs <= 1_000_000)
                cursor, end = job["window"]
                for a, b, k in spans or []:
                    unsigned(a, b, k)
                    need(cursor <= a < b <= end and k < 22)
                    cursor = b
                job.update(receipt=t, result=result, spans=spans, boundary=(step, stage), sequence=i)
                if replay is None:
                    job["receipt_delay"] = t-job["finish"]
                phases.append("acceptance")
            else:
                _, version, outcome, follow = args
                unsigned(version)
                need("receipt" in job and version >= revision and type(follow) is bool)
                revision = version
                need(("cancel" in job) == (version != job["revision"]))
                expected = ("cancelled" if job["result"] == "stopped" else
                            "stale" if job["revision"] != version else "accepted")
                need(outcome == expected)
                if outcome == "accepted":
                    if job["id"] == 1:
                        need(job["spans"])
                    accepted = job
                job.update(outcome=outcome, follow=follow, acceptance=t-job["receipt"])
                closing, current = job, None
                need(phases.pop() == "acceptance")
                # finish_highlight always syncs before invalidation. Only a
                # traced D14 interval has timing boundaries around that call.
                completion = ["request"] if follow else []
                if enabled and d14 is not None:
                    completion = ["enter", *completion, "leave"]
                completion.append("invalidate")
        elif kind == "request":
            jid, rev, a, b, parent = args
            unsigned(*args)
            need(current is None and jid == len(jobs)+1 <= 2004 and rev >= revision)
            need(a < b <= binding.size and b-a <= 262144)
            if closing:
                need(parent == closing["id"] and rev == revision)
                closing.update(child=jid)
            else:
                need(parent == 0 and stage in ("initial", "prepaint"))
                if d14 is not None:
                    # An ordinary request precedes row construction in both modes.
                    need(phases == ["sync"] if enabled else ordinary == ["preparation"])
            if not jobs:
                need((step, a, rev) == (0, 0, 0))
            revision = rev
            current = dict(id=jid, revision=rev, window=[a, b], parent=parent,
                           dispatch=t, requested=(step, stage))
            jobs.append(current)
        elif kind == "invalidate":
            unsigned(*args)
            need(closing and args == [closing["id"], int(closing["outcome"] == "accepted")])
            closing["invalidation"] = args[1]
            closing = None
        elif kind in ("enter", "leave"):
            phase, = args
            need(d14 is not None and phase in PARENT)
            if kind == "enter":
                if not closing:
                    need((phases[-1] if phases else "residual") in PARENT[phase])
                    need(stage == ("paint" if phase == "raster" else "prepaint"))
                    if phase in ("sync", "preparation"):
                        need(ordinary and ordinary.pop(0) == phase)
                    if phase == "preparation":
                        # The rows keep their colors even if another job is
                        # accepted between frame construction and paint.
                        prepared = accepted
                phases.append(phase)
            else:
                need(phases and phases.pop() == phase)
        elif kind == "dispatch":
            need(not args and stage == "gap" and step < 1001)
            prepared = None
            step += 1
            stage = "dispatch"
            if step <= 1000:
                d14 = t
        elif kind == "prepaint":
            need(not args and stage == "dispatch")
            # A miss may abandon this sequence. Completion sync belongs to
            # finish_highlight and never advances the canvas prepaint.
            ordinary = []
            if d14 is not None:
                ordinary = ["sync", "preparation"] if enabled else ["preparation"]
            stage = "prepaint"
        elif kind == "paint":
            need(not args and stage == "prepaint" and not phases and not ordinary)
            phases.append("paint")
            stage = "paint"
        elif kind == "miss":
            need(not args and d14 is not None and stage in ("dispatch", "prepaint") and not phases)
            frames.append(None)
            d14, stage = None, "gap"
        elif kind in ("initial", "painted"):
            jid, a, b, palette, borrowed, output = args
            unsigned(*args)
            # Only the initial and separate clamp paints are outside D14.
            source = prepared if d14 is not None else accepted
            if not source or [jid, a, b] != [source["id"], *source["window"]]:
                raise ValueError("paint coverage differs from frame source")
            need(palette and output and borrowed <= 36 and (not borrowed or binding.side == "R"))
            if kind == "initial":
                need(stage == "initial" and accepted["id"] == 1)
            else:
                need(stage == "paint" and phases == ["paint"])
                phases.clear()
                if d14 is not None:
                    frames.append(t-d14)
                    d14 = None
            stage = "gap"
        elif kind == "clamp":
            unsigned(*args)
            need(step == 1001 and stage == "gap" and args == [current["id"] if current else 0])
            stage = "end"
        else:
            need(False)

    need(stage == "end" and len(frames) == 1000)
    need([v//1000 for v in frames if v is not None] == samples_us and frames.count(None) == missed)
    tape = digest([vars(binding), projection])
    if replay is not None:
        need(replay["tape"] == tape and replay["binding"] == binding)
    costs, outside = intervals([p for p in pieces if frames[p[0]-1] is not None], jobs, now)
    # Work in the gap after a paint belongs to the following step for matching.
    identities = []
    for k in range(1, 1001):
        gap = [e for e in tape_steps[k-1] if e[0] == "gap"]
        active = [e for e in tape_steps[k] if e[0] != "gap"]
        # Borrowing is deliberately varied in UR. The full tape still binds it.
        active = [[stage, name, args[:4]+args[5:] if name == "painted" else args]
                  for stage, name, args in active]
        identities.append(digest([gap, active]))
    return dict(binding=binding, playback=replay is not None, tape=tape, projection=projection, jobs=jobs, pending=current,
                frames=frames, missed=missed, costs=costs, outside=outside if enabled else None,
                identities=identities)
