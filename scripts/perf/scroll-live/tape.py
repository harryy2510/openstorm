"""Freeze one T140 live result for both of its playbacks, outside measurement."""
from dataclasses import dataclass
import json
from struct import pack

from timeline import need, timeline

STAGES = ("initial", "gap", "dispatch", "prepaint", "paint")
KINDS = ("request", "cancel", "receive", "decision", "invalidate", "initial",
         "dispatch", "prepaint", "enter", "leave", "paint", "painted", "miss", "clamp")


@dataclass(frozen=True)
class Tape:
    identity: bytes
    wire: bytes


def prepare(expected, origin, rows, *, count, lost, samples_us, missed):
    """Use the driver's slot Binding and the original live result, never playback rows."""
    need(origin["playback"] is False and origin["binding"] == expected)
    live = timeline(expected, rows, count=count, lost=lost, samples_us=samples_us, missed=missed)
    need(origin["tape"] == live["tape"] and origin["projection"] == live["projection"])
    identity = json.dumps([vars(expected), live["tape"]], separators=(",", ":"),
                          allow_nan=False).encode("ascii")
    need(len(identity) <= 2048)
    projection = live["projection"]
    buf = bytearray(b"OST1" + pack("<H", len(identity)) + identity)
    buf.extend(pack("<II", expected.size, len(projection)))
    for step, stage, kind, args in projection:
        buf.extend(pack("<HBB", step, STAGES.index(stage), KINDS.index(kind)))
        if kind == "receive":
            job, rev, status, spans = args
            buf.extend(pack("<QQBI", job, rev, status == "ok", len(spans or ())))
            for a, b, token in spans or ():
                buf.extend(pack("<IIB", a, b, token))
        elif kind == "decision":
            job, rev, outcome, child = args
            buf.extend(pack("<QQBB", job, rev,
                            ("accepted", "stale", "cancelled").index(outcome), child))
        elif kind in ("enter", "leave"):
            buf.append(("sync", "preparation").index(args[0]))
        else:
            buf.extend(pack("<" + "Q" * len(args), *args))
    return Tape(identity, bytes(buf))
