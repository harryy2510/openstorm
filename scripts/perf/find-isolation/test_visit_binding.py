"""Synthetic #166 sidecars. No observer, scheduler, fixture or app required."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import visit_binding as v
from sources import Invalid

TOTAL = 2501 * 3001


def logs(cpu=31000, metadata=TOTAL, match=18):
    return (f"find_worker elapsed_us=40005 thread_cpu_us={cpu} process_cpu_us=35500 "
            "index_jobs=0 index_overlap_us=0 git_jobs=0 git_overlap_us=0\n"
            "find_stages first_hit_us=40000 visited=2501 searched=2501 skipped=0 bytes_read=114494 "
            f"metadata_us={metadata//1000} open_read_us={3*TOTAL//1000} slice_match_us={match} "
            "streams=0 mixed_stream_us=0\nfind_io first_hit_us=40000" + "".join(
            f" {op}_count=2501 {op}_total_us={TOTAL//1000} {op}_max_us=3 {op}_first_max_visit=1"
            for op in ("open", "initial_read", "eof_check")) + "\n").encode()


def parsed(log):
    result = {}
    v.records(log, result)
    return result


def operations():
    rows = []
    for i, file in enumerate(v.IDS, 1):
        name = "NeedleToken" if file % 500 == 250 else "value"
        n = len(f"export const {name} = () => 'Component {file}';\n")
        for op, request, result in ((3, 0, n), (0, 0, 0), (1, n+1, n), (2, 1, 0)):
            cpu = 100_000_000 + len(rows) * 1000
            rows.append([i, file, op, request, result, 0, op, cpu, 2*cpu, 0,
                         cpu+1000, 2*cpu+2000, 0, 3001, 3500 if rows else 0])
    return rows


def encode(value):
    return json.dumps(value).encode() + b"\n"


class Binding(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name).resolve() / "sidecar"

    def prepare(self, mode):
        self.mode = mode
        on = int(mode == "on")
        self.header = [7, on, 101, 42*on, 1, 1000, 0, 10250, 1, 1, 0, 1,
                       40000, 42, TOTAL, TOTAL, TOTAL, TOTAL, 3*TOTAL]
        self.rows = operations() if on else []
        self.line = encode(self.rows)

    def data(self, header=None, ids=v.IDS, rows=None, log=None):
        return (encode(self.header if header is None else header) + encode(ids)
                + (self.line if rows is None else encode(rows)) + (logs() if log is None else log))

    def bind(self, raw, ticket=7, mode=None, expected=None):
        self.path.write_bytes(raw)
        return v.bind(self.path, ticket, self.mode if mode is None else mode,
                      parsed(logs()) if expected is None else expected)

    def reject(self, raw, **args):
        with self.assertRaises(Invalid):
            self.bind(raw, **args)

    def test_isolated_visit_binding(self):
        for mode in ("on", "off"):
            self.prepare(mode)
            raw = self.data()
            result = self.bind(raw)
            self.assertEqual(result, dict(pid=101, tid=self.header[3], resolution_ns=1,
                             quantum_ns=1000, ids=v.IDS, rows=self.rows,
                             callback_return_ns=42, deadline_ns=40_000_999))
            self.reject(raw, ticket=8)
            self.reject(raw, ticket=7.0)
            self.reject(raw, mode="off" if mode == "on" else "on")
            self.reject(raw, mode="unrecognized")
            self.reject(raw, expected=parsed(logs(cpu=31001)))
            for col, value in [(0, 0), (1, 2), (2, 0), (2, 2**32), (3, int(mode == "off")),
                               (3, 2**64), (4, 0), (5, 1), (6, 1), (7, 0), (8, 2), (9, 0),
                               (10, 1), (11, 0), (12, 39999), (13, 6000), (14, TOTAL+1000),
                               (18, 1)]:
                with self.subTest(mode=mode, header=col):
                    h = self.header.copy()
                    h[col] = value
                    self.reject(self.data(header=h))
            self.reject(self.data(ids=[v.IDS[1], v.IDS[0], *v.IDS[2:]]))
            self.reject(self.data(ids=[False, *v.IDS[1:]]))
            self.reject(self.data(ids=v.IDS[:-1]))
            self.reject(self.data(header=self.header[:-1]))
            self.reject(raw[:-1])
            self.reject(raw+raw)
            self.reject(raw.replace(b"[7,", b"[7,,"))
            self.reject(raw.replace(b"[7,", b"\xff[7,"))
            limit = 4 * 1024 * 1024
            self.reject(b"0"*limit + b"\n")
            # Only whitespace inside the header array changes at the file size limit.
            padded = raw[:1] + b" " * (limit - len(raw)) + raw[1:]
            self.assertEqual(len(padded), limit)
            self.assertEqual(self.bind(padded), result)
            self.reject(padded[:1] + b" " + padded[1:])
            self.reject(raw.replace(b"\n", b"\r\n", 1))
            lines = logs().splitlines(keepends=True)
            for line in lines:
                for bad in (b"private/path\r"+line, line[:-1]+b"\r\n",
                            line[:-1]+b" private/path\n", line[:-1]+b" extra=1\n",
                            line.replace(b"=", b"=+", 1), line[:-1]+b"\n\n"):
                    self.reject(raw.replace(line, bad))
            self.reject(self.data(log=b"".join(reversed(lines))))
            self.reject(self.data(log=lines[0]+lines[0]+lines[2]))
            for old, new in [(b"git_jobs=0", b"git_jobs=1"), (b"searched=2501", b"searched=2500"),
                             (b"open_read_us=22516", b"open_read_us=22515"),
                             (b"open_total_us=7505", b"open_total_us=7504"),
                             (b"open_max_us=3", b"open_max_us=2")]:
                changed = logs().replace(old, new)
                self.reject(self.data(log=changed), expected=parsed(changed))
            h = self.header.copy()
            h[15] += 1000
            h[16] -= 1000
            self.reject(self.data(header=h))
            if mode == "off":
                self.reject(self.data(rows=[[1]*15]))
                # All opens cost 2,999 ns. No earlier visit can be smaller.
                h = self.header.copy()
                h[15] = 2999 * 2501
                h[18] = h[15] + 2*TOTAL
                full = (logs().replace(b"open_max_us=3", b"open_max_us=2")
                        .replace(b"open_total_us=7505", f"open_total_us={h[15]//1000}".encode())
                        .replace(b"open_read_us=22516", f"open_read_us={h[18]//1000}".encode()))
                self.assertEqual(self.bind(self.data(header=h, log=full), expected=parsed(full))["rows"], [])
                late = full.replace(b"open_first_max_visit=1", b"open_first_max_visit=2")
                self.reject(self.data(header=h, log=late), expected=parsed(late))

        self.prepare("on")
        rows = self.rows
        for bad in (rows[:-1], [rows[1], rows[0], *rows[2:]], [*rows[:4], *rows[:-4]]):
            self.reject(self.data(rows=bad))
        for i, col, value in [
            (0, 0, 2), (0, 1, v.IDS[1]), (0, 4, 0), (1, 2, 1), (2, 3, 1), (2, 4, 1),
            (3, 4, 1), (0, 5, 1), (1, 6, 3002), (0, 7, 1001), (1, 8, 1),
            (0, 9, 1), (0, 10, 2**64), (0, 11, -1), (2, 12, 1), (0, 13, 3000),
            (1, 13, 3000), (2, 14, -1), (3, 14, 50000000), (1, 10, 3999),
            (0, 6, True), (0, 6, 1.0), (0, 14, 1), (1, 7, rows[0][7]),
            (1, 8, rows[0][8]), (1, 10, rows[0][7]), (1, 11, rows[0][8]),
            (0, 10, rows[0][10]-1), (0, 11, rows[0][11]-1)
        ]:
            with self.subTest(row=i, column=col, value=value):
                changed = rows.copy()
                changed[i] = rows[i].copy()
                changed[i][col] = value
                self.reject(self.data(rows=changed))

        # Change only a raw maximum, then its first ordinal, then its rounded value.
        for j, op in enumerate(("open", "initial_read", "eof_check"), 1):
            changed = [r.copy() for r in rows]
            changed[j][13] -= 1
            changed[j+4][13] += 1
            self.reject(self.data(rows=changed))
            moved = logs().replace(f"{op}_first_max_visit=1".encode(), f"{op}_first_max_visit=2".encode())
            self.assertEqual(self.bind(self.data(rows=changed, log=moved),
                                       expected=parsed(moved))["rows"][j+4][13], 3002)
            changed[j][13] -= 1000
            changed[j+4][13] += 1000
            self.reject(self.data(rows=changed, log=moved), expected=parsed(moved))

        for col in (10, 11):
            for stop in (10**12, rows[-1][col]+991_000, rows[-1][col]+3000):
                last = rows[-1].copy()
                last[col] = stop
                self.reject(self.data(rows=[*rows[:-1], last]))
            # Move the whole final call to inflate only the worker span.
            last = rows[-1].copy()
            last[col-3] += 991_000
            last[col] += 991_000
            last[14] += 991_000
            self.reject(self.data(rows=[*rows[:-1], last]))

        rows[1][14] = 0
        self.assertEqual(sum(rows[-1][k+3] - rows[0][k] for k in (7, 8)), 30_012_000)
        fit, short = logs(cpu=30010), logs(cpu=30009)
        self.assertEqual(self.bind(self.data(rows=rows, log=fit), expected=parsed(fit))["rows"], rows)
        self.reject(self.data(rows=rows, log=short), expected=parsed(short))

    def test_isolated_visit_deadline(self):
        for mode in ("on", "off"):
            self.prepare(mode)
            h = self.header
            for tail, deadline in ((4999, 40_000_999), (5000, 40_000_999),
                                   (5001, 40_000_998), (5999, 40_000_000)):
                h[13] = tail
                self.assertEqual(self.bind(self.data())["deadline_ns"], deadline)
            h[13] = 6000
            self.reject(self.data())

            # Keep all reported costs consistent while changing raw work by one ns.
            # Put the extra metadata time before the first inner start.
            for previous, row in zip(self.rows, self.rows[1:]):
                row[14] = 3001 - previous[6]
            for tail, deadline in ((4999, 40_000_999), (5001, 40_000_998)):
                for extra in (0, 1):
                    h[13] = tail
                    h[14] = deadline + extra - h[18]
                    log = logs(metadata=h[14], match=0)
                    if self.rows:
                        self.rows[0][13] = 3001 + h[14] - TOTAL
                    raw = self.data(rows=self.rows, log=log)
                    if extra:
                        self.reject(raw, expected=parsed(log))
                    else:
                        self.assertEqual(self.bind(raw, expected=parsed(log))["deadline_ns"], deadline)


if __name__ == "__main__":
    unittest.main()
