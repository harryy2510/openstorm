"""Single pass. Never publish contrasts for a partial or unbound run."""
import json
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import effects
import git_ready
import measure as m
import visits
from archives import OUT, decode, digest, failure, read, require, save
from sources import Invalid

FILES = {"log": ("pr/find-in-files-0.log", 65536), "report": ("report.json", 1 << 20),
         "sidecar": ("visits.txt", 4 << 20)}


def command(root, i, p):
    work = root/f"slot-{i}"
    return [str(root/"driver"), "run", "--app", str(root/m.PATHS[p["location"]]),
            "--search-only", "--runs", "1", "--search-cache", str(root/"cache"),
            "--work", str(work), "--out", str(work/"report.json")]


def observed(root, i, args):
    p = effects.PLAN[i]
    path = m.PATHS[p["paths"][p["position"]-1]]
    work = f"slot-{i}"
    expected = ["driver", "run", "--app", path, "--search-only", "--runs", "1",
                "--search-cache", "cache", "--work", work, "--out", work+"/report.json"]
    require(args == [str(root/a) if n in (0, 3, 8, 10, 12) else a for n, a in enumerate(expected)],
            "wrong observed launch")
    return expected


def retain(work, out, slot):
    # A failed driver may still leave useful numeric records. Never copy
    # arbitrary process output, paths, report metadata or exception text.
    for key, (name, limit) in FILES.items():
        path = work/name
        if not path.exists():
            continue
        raw = read(path, limit)
        slot["hashes"][key] = digest(raw)
        if key == "log":
            m.records(raw, slot["logs"])
        if key == "sidecar":
            lines = raw.split(b"\n")
            if (len(lines) == 7 and not lines[-1]
                    and all(re.fullmatch(rb"[-0-9, \[\]]+", line) for line in lines[:3])
                    and all(len(line) < 2048 and re.fullmatch(
                        kind.encode()+rb"( [a-z_]+=[0-9]{1,12})+", line)
                        for kind, line in zip(m.LOGS, lines[3:6]))):
                (out/name).write_bytes(raw)
        if key == "report":
            slot["samples"] = m.samples(raw)


def launch(root, i, ticket, hashes, fixture, run, seen, pids):
    p = effects.PLAN[i]
    work = root/f"slot-{i}"
    out = OUT/work.name
    out.mkdir()
    slot = dict(p, index=i, ticket=ticket, hashes={}, logs={})
    try:
        work.mkdir()
        (work/"tmp").mkdir()
        app = root/m.PATHS[p["location"]]
        app.parent.mkdir(parents=True, exist_ok=True)
        app.unlink(missing_ok=True)
        shutil.copyfile(root/p["app"], app)
        app.chmod(0o500)
        argv = command(root, i, p)
        observed(root, i, argv)
        slot["before"] = m.binaries(root, app, hashes, p["app"])
        slot["fixture"] = m.snapshot(root/"cache")
        require(slot["fixture"] == fixture, "snapshot drift before launch")
        env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(work), TMPDIR=str(work/"tmp"),
                   ISOLATED_TICKET=str(ticket), ISOLATED_MODE=p["mode"], ISOLATED_SIDECAR=str(work/"visits.txt"))
        save(out/"started.json", slot)
        try:
            process = run(argv, cwd=work, env=env, timeout=180, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL)
            slot["exit"] = process.returncode
            slot["argv"] = observed(root, i, process.args)
        finally:
            try:
                try:
                    slot["after"] = m.binaries(root, app, hashes, p["app"])
                finally:
                    slot["after_fixture"] = m.snapshot(root/"cache")
                    require(slot["after_fixture"] == fixture, "snapshot drift after launch")
            finally:
                retain(work, out, slot)
        # Preserve T146's exact overlap even if readiness also failed and
        # the driver could not finish its report.
        if slot["logs"]:
            hit = slot["logs"]["find_stages"]["first_hit_us"]
            m.costs({m.HIT: [hit/1000]}, slot["logs"])
        require(slot["exit"] == 0 and slot["hashes"].keys() == FILES.keys(), "incomplete driver evidence")
        require(not seen.intersection(slot["hashes"].values()), "reused launch evidence")
        seen.update(slot["hashes"].values())
        slot["costs"] = m.costs(slot["samples"], slot["logs"])
        slot["ready"] = git_ready.decode(read(work/FILES["log"][0], 65536))
        path = (out/"visits.txt").resolve()
        require(digest(read(path, 4 << 20)) == slot["hashes"]["sidecar"], "lost sidecar")
        sidecar = visits.decode(path, ticket, p["mode"], slot["logs"])
        slot["pid"] = sidecar["pid"]
        require(slot["pid"] not in pids, "reused worker")
        pids.add(slot["pid"])
        return dict(slot, sidecar=sidecar)
    finally:
        save(out/"journal.json", slot)


def reconcile(root, slots, hashes, fixture, tickets):
    require(len(slots) == len(tickets) == len(set(tickets)) == 64, "incomplete or repeated schedule")
    for i, (row, p) in enumerate(zip(slots, effects.PLAN)):
        work = root/f"slot-{i}"
        out = OUT/work.name
        expected = dict(app=hashes[p["app"]], driver=hashes["driver"])
        require(row["index"] == i and row["ticket"] == tickets[i] and row["exit"] == 0
                and row["before"] == row["after"] == expected
                and row["fixture"] == row["after_fixture"] == fixture
                and row["argv"] == observed(root, i, command(root, i, p))
                and row["costs"] == m.costs(row["samples"], row["logs"]), "changed launch")
        started = dict(p, index=i, ticket=tickets[i], hashes={}, logs={}, before=expected, fixture=fixture)
        require(decode(read((out/"started.json").resolve())) == started, "changed launch order")
        journal = {k: v for k, v in row.items() if k != "sidecar"}
        require(decode(read((out/"journal.json").resolve())) == json.loads(json.dumps(journal)),
                "changed journal")
        for key, (name, limit) in FILES.items():
            raw = read(work/name, limit)
            require(digest(raw) == row["hashes"][key], "changed evidence")
            if key == "sidecar":
                require(raw == read((out/name).resolve(), limit), "changed sidecar copy")


def handoff(report):
    result = report["assessment"].copy()
    if "factor" in result:
        result["evidence"] = {
            op: [dict(ordinal=i, id=report["on_visits"][i-1]["id"], signs={
                clock: report["on_visits"][i-1]["metrics"][op+"_"+clock+"_ns"]["signs"][result["factor"]]
                for clock in ("elapsed", "user", "system")}) for i in ordinals]
            for op, ordinals in result["matched_ordinals"].items()}
        result["next"] = "Inspect matched signed deltas and control spreads in contrasts.json by ordinal."
    result["limits"] = ("New builds and readiness cannot attribute archived timings, establish scheduling "
                        "or I/O cause or clear #159. Require a mechanism, a failing regression test, a fresh "
                        "ordinary gate and exact-head reviews.")
    return result


def collect(root, run=subprocess.run):
    hashes = decode(read((OUT/"sources.json").resolve()))["hashes"]
    fixture = decode(read((OUT/"fixture.json").resolve()))
    slots, tickets, seen, pids = [], [], set(), set()
    for i in range(len(effects.PLAN)):
        try:
            ticket = secrets.randbelow(2**64-1)+1
            require(ticket not in tickets, "repeated ticket")
            tickets.append(ticket)
            slots.append(launch(root, i, ticket, hashes, fixture, run, seen, pids))
        except Exception as error:
            reason = str(error) if isinstance(error, Invalid) else type(error).__name__
            save(OUT/"failure.json", dict(index=i, reason=reason, outcome="inconclusive"))
            raise SystemExit(f"slot-{i} stopped: {reason}") from None
    reconcile(root, slots, hashes, fixture, tickets)
    report = effects.report(slots, hashes)
    data = json.dumps(report, separators=(",", ":"), allow_nan=False).encode()
    require(len(data) <= 128 << 20, "oversize comparison")
    (OUT/"contrasts.json").write_bytes(data)
    save(OUT/"dm.json", handoff(report))


if __name__ == "__main__":
    try:
        collect(Path(sys.argv[1]).resolve())
    except Exception as error:
        failure("comparison", error)
