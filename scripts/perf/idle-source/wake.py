"""Private export adapter and scheduler joins. All timestamps are ns.

Apple XNU bsd/sys/kdebug.h, osfmk/kern/sched_prim.c:933,3000,3146,3793,
kern_types.h:88-89, thread.c:1149,1587 and timer_call.c:1014-1043.
bsd/dev/arm/systemcalls.c:548-552 and bsd/kern/syscalls.master (write=4).
No inference from sample stacks, run-loop activity or wake frequency.
"""
from collections import Counter, namedtuple
import re
import xml.etree.ElementTree as ET

Event = namedtuple("Event", "ns pid tid code a b c")
SWITCH, HANDOFF, READY, BLOCK = 0x01400000, 0x01400008, 0x01400018, 0x0140003C
NEW, EXIT, LOSS, RETRO = 0x07000004, 0x0700000C, 0x07020008, 0x07020014
WRITE, TIMER = 0x040C0010, 0x01090008
SECOND = 10**9


class Unsupported(Exception):
    """Only fixed reason strings may leave the temporary directory."""


def need(ok, reason):
    if not ok:
        raise Unsupported(reason)


def number(s):
    return int(s, 16 if s.startswith("0x") else 10)


def columns(schema):
    # Discover an actual raw-event table by column semantics. No particular
    # table name, Xcode version or availability on hosted Macs is assumed.
    result = {}
    for i, col in enumerate(schema.findall("col")):
        name = re.sub("[-_ ]", "", col.findtext("mnemonic", "").lower())
        kind = col.findtext("engineering-type")
        if kind == "sample-time":
            name = "ns"
        elif kind == "thread":
            name = "thread"
        elif name == "kdebugid":
            name = "debugid"
        if name in {"ns", "thread", "debugid", "arg1", "arg2", "arg3"}:
            need(name not in result, "ambiguous columns")
            result[name] = i
    need(len(result) == 6, "no complete raw event columns")
    return result


def events(path):
    # Values can be interned by xctrace. Never consume a formatted label.
    refs = {}
    fields = None

    def scalar(el):
        if "ref" in el.attrib:
            return refs[el.tag, el.get("ref")]
        if el.tag == "thread":
            value = (scalar(el.find("process")), scalar(el.find("tid")))
        elif el.tag == "process":
            value = scalar(el.find("pid"))
        else:
            value = number(el.text)
        if "id" in el.attrib:
            key = el.tag, el.get("id")
            need(key not in refs and len(refs) < 3_000_000, "ambiguous or excessive XML IDs")
            refs[key] = value
        return value

    for _, el in ET.iterparse(path):
        if el.tag == "schema":
            need(fields is None, "multiple event tables")
            fields = columns(el)
        if el.tag == "row":
            need(fields is not None, "missing event schema")
            values = {k: scalar(el[i]) for k, i in fields.items()}
            yield Event(values["ns"], *values["thread"], values["debugid"],
                        values["arg1"], values["arg2"], values["arg3"])
            el.clear()


def offset(anchors, marks):
    need(len(anchors) == len(marks) == 2, "missing clock anchors")
    lo, hi = [], []
    for (fd, start, end), event in zip(anchors, marks):
        need(event.a == fd and 0 <= end - start <= 1_000_000, "uncertain clock anchor")
        lo.append(start - event.ns)
        hi.append(end - event.ns)
    need(marks[0].ns < marks[1].ns and max(lo) <= min(hi), "clock drift")
    return (max(lo) + min(hi)) // 2, min(hi) - max(lo)


def join(stream, target, observer, anchors, coverage):
    """Require a single live identity across the observation.

    A blocked switch-out needs one matching make-runnable before switch-in.
    A preemption continues the current episode. Never price runnable latency
    as execution. Keep unclassified intervals rather than guessing a sender.
    """
    pid, tid = target
    marks, rows, calls, linked = [], [], {}, set()
    identities, ended = {}, set()
    last = -1
    live = running = blocked = waiting = False
    source = ("unknown", None, None, None)
    ready = start = None
    birth = death = None
    for e in stream:
        need(e.ns >= last and e.code not in (LOSS, RETRO), "lost or reordered events")
        last = e.ns
        who = e.pid, e.tid
        # A source may predate recording. Once observed, its PID must
        # stay fixed and exit is terminal, even between two callouts.
        need(e.tid not in ended and identities.setdefault(e.tid, e.pid) == e.pid,
             "reused thread ID")
        if e.tid == tid:
            need(who == target, "reused target identity")
            # Check before applying this row. The outgoing thread emits
            # the switch, and only subsequent rows can use the incoming
            # thread. Neither NEW nor READY puts a reader on CPU.
            need(running, "off-CPU reader executing")
        if e.code == WRITE + 1 and who == observer and e.a in (193, 194):
            marks.append(e)
        if e.code == NEW:
            need(e.a not in ended and e.a not in identities, "reused thread ID")
            identities[e.a] = e.b
        if e.code == EXIT:
            need(e.a not in ended and ((identities.get(e.a), e.a), TIMER) not in calls
                 and ((identities.get(e.a), e.a), WRITE) not in calls, "reused thread ID")
            ended.add(e.a)
        if e.code == NEW and e.a == tid:
            need(birth is None and e.b == pid, "reused thread ID")
            birth = e.ns
            live = True
        if e.code == EXIT and e.a == tid:
            need(live and not running and ready is None, "invalid target lifetime")
            death = e.ns
            live = False
        if e.code & ~3 in (WRITE, TIMER):
            key = who, e.code & ~3
            if e.code & 3 == 1:
                need(key not in calls, "ambiguous initiating event")
                calls[key] = e
            elif e.code & 3 == 2:
                opened = calls.pop(key, None)
                if opened in linked:
                    # XNU timer_call.c:1014-1043 emits the same call,
                    # function and first parameter on both edges.
                    need(e.ns > opened.ns and (key[1] != TIMER or
                         (e.a, e.b, e.c) == (opened.a, opened.b, opened.c)),
                         "mismatched initiating event")
                    linked.remove(opened)
        if (e.code == READY and e.a == tid) or (e.code in (SWITCH, HANDOFF) and e.b == tid):
            need(live, "invalid target lifetime")
        if not live:
            continue
        if e.code == BLOCK and who == target:
            need(running and not blocked, "ambiguous block")
            blocked = True
        if e.code == READY and e.a == tid:
            # Startup can make a new thread runnable. Preemption leaves
            # it runnable, so a later wake needs a recorded block.
            need(not running and ready is None and (start is None or waiting), "ambiguous wake")
            ready = e.ns
            timer = calls.get((who, TIMER))
            write = calls.get((who, WRITE))
            source = ("unknown", None, None, None)
            need(not (timer and write), "ambiguous initiating event")
            if waiting and timer and timer.a and e.c == 1:
                source = ("timeout", who, timer.ns, timer.a)
                linked.add(timer)
            elif waiting and write and not timer and e.c == 0:
                source = ("write", who, write.ns, write.a)
                linked.add(write)
        if e.code in (SWITCH, HANDOFF):
            if who == target and e.b == tid:
                # MACH_SCHED can resume self without thread_dispatch.
                need(e.code == SWITCH and not blocked, "ambiguous self switch")
                continue
            if who == target:
                need(e.ns > start, "unpaired switch out")
                rows.append((start, e.ns, ready, source))
                need(len(rows) <= 100_000, "excessive target events")
                waiting, blocked, running, ready = blocked, False, False, None
            if e.b == tid:
                need(not running and (not waiting or ready is not None), "missing runnable edge")
                need(ready is None or ready < e.ns, "ambiguous dispatch")
                start, running, waiting = e.ns, True, False
    need(not linked, "unclosed initiating event")
    delta, error = offset(anchors, marks)
    need(rows and not live and not running and anchors[0][2] <= coverage[0] <
         coverage[1] <= anchors[1][1], "incomplete lifetime or coverage")
    need(birth + delta + error <= coverage[0] and coverage[1] <= death + delta - error,
         "coverage outside target lifetime")
    return [(a + delta, b + delta, None if r is None else r + delta,
             (kind, who, None if t is None else t + delta, arg))
            for a, b, r, (kind, who, t, arg) in rows], error


def prove(rows, control):
    # Match the independent write to its actual destination, not a nearby
    # timer on another thread or a second call by the same sender.
    for kind, lower, upper, sender, fd in control:
        hits = [(a, b) for a, b, r, (k, who, t, arg) in rows
                if k == kind and r is not None and lower <= t <= r < a <= upper
                and (sender is None or (sender == who and fd == arg))]
        need(len(hits) == 1, "control source or target mismatch")


def summarize(rows, lo, hi, error):
    counts, ns = Counter(), Counter()
    for a, b, ready, (kind, _, _, _) in rows:
        # A writer context alone can be interrupted. Only the controlled
        # pipe has an independently identified source and destination.
        if kind == "write":
            kind = "unknown"
        if ready is not None and lo <= ready < hi:
            counts[kind] += 1
        length = min(b, hi) - max(a, lo)
        if length > 0:
            label = kind
            if a - error < lo or b + error > hi:
                label = "boundary"
            ns[label] += length
    return dict(wakes=counts, running_ns=ns, total_ns=sum(ns.values()))
