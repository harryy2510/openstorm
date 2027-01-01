"""Offline startup comparisons. No launches, timing correction or gate decision."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "editor-order"))
import prefix
from prefix import ROLES, decode, exact, number, rank, read, require

REVISIONS = {"A": "db9208c743ace8aa0934b6758891cd3ed6618c69",
             "B": "a4af5080e94ca1d7b558d0acdaffcca15a0da31a"}
ORDER = ("BA", "AA", "BB", "AB", "AB", "BB", "AA", "BA")
IDENTITY = ("invocation", "sequence", "role", "executable", "pid", "round", "position")
PHASES = ("main", "platform", "run", "init", "window", "render1", "paint1", "frame1")
PROBE = {"app", "reader_ns", "receipt_ns", "phases_ns"}
COLD = "cold_start_ms"


def unsigned(value):
    return type(value) is int and 0 <= value < 2**64


def signed(value):
    require(-(2**63) <= value < 2**63, "signed ns overflow")
    return value


def ordered(values, count):
    require(type(values) is list and len(values) == count and all(map(unsigned, values))
            and values == sorted(values), "invalid or reversed clock")


def delivery(app, reader, receipt):
    """Use registration-relative app offsets and spawn-relative harness offsets."""
    ordered(app, 8)
    ordered(reader, 2)
    ordered(receipt, 2)
    zero, entry, before, after, nested, next_entry, next_before, next_after = app
    require(zero == 0, "missing registration origin")
    # Registration follows spawn. Each pre-write interval must fit inside the
    # corresponding spawn-to-read interval. A read can precede flush return.
    for elapsed, seen, received in zip((before, next_before), reader, receipt):
        require(elapsed <= seen <= received, "impossible channel order")
    app_gap = next_before - before
    read_gap = reader[1] - reader[0]
    received_gap = receipt[1] - receipt[0]
    queues = [end - start for start, end in zip(reader, receipt)]
    # The first change includes unresolved pipe and scheduling costs. Neither
    # individual pre-write-to-read delay is known. Writes can overlap delivery.
    change = signed(read_gap - app_gap)
    queue_change = signed(queues[1] - queues[0])
    require(app_gap + change + queue_change == received_gap, "unbalanced intervals")
    return dict(pre_write=app_gap, reader=read_gap, receipt=received_gap,
                pre_write_to_reader_change=change, queue_change=queue_change,
                frame1_queue=queues[0], first_frame_queue=queues[1],
                frame1_write=after - before, first_frame_write=next_after - next_before,
                registration_to_entry=entry, entry_spacing=next_entry - entry,
                nested_to_entry=next_entry - nested, spawn_to_frame1=receipt[0])


def milliseconds(ns):
    # Match storm-perf's Duration::as_secs_f64() * 1000.0.
    seconds, nanos = divmod(ns, 1_000_000_000)
    return (seconds + nanos / 1_000_000_000) * 1000


def nanos(ms):
    # Recover the integer duration off as well. Reject ambiguous rounded values.
    require(number(ms) and ms < 2**44, "invalid report time")
    ns = round(ms * 1_000_000)
    require(unsigned(ns) and milliseconds(ns) == ms
            and milliseconds(ns + 1) != ms and (not ns or milliseconds(ns - 1) != ms),
            "inexact report time")
    return ns


def samples(report, target, role):
    idle = report["idle"]
    require(report["paired_launches"] is True and idle["role"] == role
            and idle["revision"] == target["revision"]
            and unsigned(idle["run_id"]) and idle["run_id"] == target["run_id"] > 0,
            "wrong report identity")
    raw = report["samples"]
    require({k for k in raw if k.startswith("startup_")} ==
            {f"startup_{key}_ms" for key in PHASES}, "startup phase set")
    columns = {key: raw[f"startup_{key}_ms"] for key in PHASES}
    require(all(type(v) is list and len(v) == 15 for v in columns.values()), "phase count")
    result = []
    for i, ms in enumerate(raw[COLD]):
        cold = nanos(ms)
        phases = {name: nanos(values[i]) for name, values in columns.items()}
        # Frame callbacks need not coincide with a draw.
        ordered([phases[k] for k in PHASES[:-1]] + [cold], 8)
        ordered([phases["window"], phases["frame1"], cold], 3)
        result.append((cold, phases))
    return result


def records(path, count):
    data = read(path)
    require(data.count(b"\n") == count and (data.endswith(b"\n") if count else not data),
            "journal length")
    return [decode(line) for line in data.split(b"\n")[:-1]]


def probe(row, path, identity, cold, phases):
    ticket = identity["invocation"] * 100 + identity["sequence"]
    exact({k: v for k, v in row.items() if k not in PROBE},
          dict(identity, version=1, ticket=ticket), "wrong startup launch")
    exact(row["phases_ns"], phases, "wrong phase receipt")
    raw = read(path, 256)
    require(raw.isascii() and raw.endswith(b"\n") and raw.count(b"\n") == 1, "invalid record")
    app = row["app"]
    private = decode(raw.decode("ascii"))
    for record in (app, private):
        require(type(record) is list and len(record) == 11 and all(map(unsigned, record))
                and record[:3] == [1, ticket, identity["pid"]], "invalid callback identity")
    require(app == private, "switched callback record")
    receipt = row["receipt_ns"]
    require(receipt == [phases["frame1"], cold], "wrong receipt")
    return delivery(app[3:], row["reader_ns"], receipt)


def bind(work, targets, prepared, reports):
    """Pass independent T165 targets and preparation, and both parsed reports.

    The caller owns binary hashes and project checks. Bind all editor evidence
    before using any startup row, including when both roles share an executable.
    """
    events = records(work / "events.jsonl", 150)
    prefix.reconcile(work, targets, prepared, events, reports)
    i = prepared["invocation"]
    enabled = i > 4
    require(i <= 8 and prepared["mode"] == ("on" if enabled else "off"), "wrong mode")
    series = {}
    for role, name in zip(ROLES, ORDER[i - 1]):
        target = targets[role]
        require(target["revision"] == REVISIONS[name] and unsigned(target["run_id"]),
                "wrong scheduled target")
        series[role] = samples(reports[role], target, role)
    launches = [e for e in events[1::2] if e["session"] == "startup"]
    rows = records(work / "startup.jsonl", 30 if enabled else 0)
    directory = work / "traces"
    paths = [directory / f'{e["sequence"]}.json' for e in launches]
    require(directory.resolve() == directory and
            set(directory.iterdir()) == (set(paths) if enabled else set()), "unexpected traces")
    slots = []
    for index, event in enumerate(launches):
        pair = index // 2 + 1
        role = event["role"]
        cold, phases = series[role][pair - 1]
        identity = dict(pair=pair, **{k: event[k] for k in IDENTITY})
        timing = probe(rows[index], paths[index], identity, cold, phases) if enabled else None
        slots.append(dict(**identity, mode=prepared["mode"], revision=targets[role]["revision"],
                          run_id=targets[role]["run_id"], cold_ns=cold, phases_ns=phases,
                          ticket=i * 100 + event["sequence"] if enabled else None,
                          delivery_ns=timing))
    return slots


def crosses(a, b):
    return b - a > 15_000_000 and 20 * (b - a) > a


def difference(left, right):
    def changes(key):
        return {k: signed(right[key][k] - v) for k, v in left[key].items()}

    a, b = left["cold_ns"], right["cold_ns"]
    return dict(pair=left["pair"], left=[left["invocation"], left["sequence"]],
                right=[right["invocation"], right["sequence"]], cold_ns=signed(b - a),
                crosses=crosses(a, b), phases_ns=changes("phases_ns"),
                delivery_ns=changes("delivery_ns") if left["delivery_ns"] else None)


def summary(i, slots):
    order = ORDER[i - 1]
    # For AA and BB compare actual second minus first. For both cross orders
    # use B minus A even when B is the baseline.
    control = order[0] == order[1]
    pairs = []
    for first, second in zip(slots[::2], slots[1::2]):
        if not control and first["revision"] == REVISIONS["B"]:
            first, second = second, first
        pairs.append((first, second))
    a, b = [rank([pair[k]["cold_ns"] for pair in pairs], 50) for k in (0, 1)]
    differences = [difference(*pair) for pair in pairs]
    count = sum(d["crosses"] for d in differences)
    medians = {role: rank([s["cold_ns"] for s in slots if s["role"] == role], 50)
               for role in ROLES}
    return dict(invocation=i, order=order, mode=slots[0]["mode"], pairs=differences,
                role_medians_ns=medians,
                candidate_minus_baseline_ns=signed(medians[ROLES[0]] - medians[ROLES[1]]),
                direction="second_minus_first" if control else "B_minus_A",
                left_median_ns=a, right_median_ns=b, median_gap_ns=signed(b - a),
                median_crosses=crosses(a, b), paired_crossings=count,
                sign_test_12_of_15=count >= 12)


def report(invocations):
    """Eight ordered argument tuples for bind. No historical or causal inference."""
    require(len(invocations) == 8, "expected eight invocations")
    groups, seen, binaries = [], set(), {}
    for i, args in enumerate(invocations, 1):
        slots = bind(*args)
        require(slots[0]["invocation"] == i and args[0] not in seen, "wrong invocation")
        seen.add(args[0])
        for slot in slots:
            exe, revision = slot["executable"], slot["revision"]
            require(binaries.setdefault(revision, exe) == exe
                    and slot["run_id"] == invocations[0][1][ROLES[0]]["run_id"],
                    "changed executable or run")
        groups.append(slots)
    require(len(set(binaries.values())) == 2, "shared executable across revisions")
    across = []
    for ab, ba in ((4, 1), (5, 8)):
        for left, right in zip(groups[ab - 1], groups[ba - 1]):
            if left["revision"] == REVISIONS["B"]:
                left, right = right, left
            across.append(dict(mode=left["mode"], position=left["position"],
                               **difference(left, right)))
    return dict(launches=[s for group in groups for s in group],
                invocations=[summary(i, group) for i, group in enumerate(groups, 1)],
                same_position_b_minus_a=across)
