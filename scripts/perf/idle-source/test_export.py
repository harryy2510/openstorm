"""Actions-only regression tests for the one-shot private export."""
from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

import measure
import probe
import selection
import transport
from test_wake import ANCHORS, TARGET, TRACE, WRITER, event
from wake import BLOCK, EXIT, HANDOFF, LOSS, NEW, READY, RETRO, SWITCH, TIMER, WRITE, Unsupported

OTHER = 2, 21
ROWS = sorted(TRACE + [
    event(4, NEW, 21, 2), event(5, SWITCH, 0, 21), event(6, BLOCK, who=OTHER),
    event(7, SWITCH, 0, 10, who=OTHER), event(8, WRITE + 1, 25), event(9, READY, 21),
    event(10, WRITE + 2), event(11, SWITCH, 0, 21), event(17, SWITCH, 0, 10, who=OTHER),
    event(19, EXIT, 21),
], key=lambda e: e.ns)
OBS = (ANCHORS, TARGET, (106, 166),
       [("write", 110, 117, WRITER, 24), ("timeout", 140, 160, None, None)],
       (OTHER, (106, 117), [("write", 107, 114, WRITER, 25)]))
SECRET = "private-kdebug-8127364"
FIELDS = ["time", "thread", "kdebug-id", "arg1", "arg2", "arg3"]


def xml(rows=ROWS, fields=FIELDS):
    root = ET.Element("trace-query-result")
    node = ET.SubElement(root, "node")
    schema = ET.SubElement(node, "schema", name=SECRET)
    for field in fields:
        col = ET.SubElement(schema, "col")
        ET.SubElement(col, "mnemonic").text = field
        ET.SubElement(col, "engineering-type").text = {
            "time": "sample-time", "thread": "thread"}.get(field, "uint64")
    threads, processes = set(), set()
    for e in rows:
        row = ET.SubElement(node, "row")
        for field in fields:
            if field == "thread":
                key, pid = str((e.pid << 64) | e.tid), str(e.pid)
                if key in threads:
                    ET.SubElement(row, "thread", ref=key)
                    continue
                threads.add(key)
                t = ET.SubElement(row, "thread", id=key, fmt=SECRET)
                ET.SubElement(t, "tid").text = str(e.tid)
                if pid in processes:
                    ET.SubElement(t, "process", ref=pid)
                else:
                    processes.add(pid)
                    p = ET.SubElement(t, "process", id=pid)
                    ET.SubElement(p, "pid").text = pid
            elif field == "time":
                ET.SubElement(row, "sample-time").text = str(e.ns)
            else:
                value = dict(zip(FIELDS[2:], e[3:]))[field]
                ET.SubElement(row, "uint64").text = hex(value)
    return ET.tostring(root, encoding="unicode")


def extra_column(data, kind, cell):
    col = f"<col><mnemonic>metadata</mnemonic><engineering-type>{kind}</engineering-type></col>"
    return data.replace("</schema>", col + "</schema>").replace("</row>", cell + "</row>")


def writer(entries):
    # Evaluate the actual XPath against the TOC, including run and attributes.
    toc = ET.Element("trace-toc")
    by_node, runs = {}, {}
    for number, flavor, data in entries:
        if number not in runs:
            runs[number] = ET.SubElement(ET.SubElement(toc, "run", number=number), "data")
        table = ET.SubElement(runs[number], "table", schema=SECRET, flavor=flavor)
        by_node[table] = data

    def write(trace, path, limit, *args):
        if args == ("--toc",):
            path.write_bytes(ET.tostring(toc))
            return
        assert args[0] == "--xpath" and args[1].startswith("/trace-toc/")
        table, = toc.findall("." + args[1][len("/trace-toc"):])
        data = by_node[table]
        if isinstance(data, Exception):
            raise data
        path.write_text(data)
    return write


def choose(entries, report):
    with tempfile.TemporaryDirectory() as temp:
        selected = selection.select(Path(temp) / "trace", report, writer(entries))
        return list(selection.decode(*selected, set()))


class Export(unittest.TestCase):
    def test_wake_export_selection(self):
        full = ("2", "main", xml(fields=FIELDS[::-1]))
        partial = ("2", "other", xml(fields=FIELDS[:-1]))
        decoy = ("1", "main", xml(fields=FIELDS[2:]))
        for order in [[full, partial, decoy], [decoy, partial, full]]:
            report = {}
            self.assertEqual(choose(order, report), ROWS)
            self.assertEqual((report["inspected"], report["complete"], report["repeated_names"],
                              report["attribute_variants"], report["missing"]["arg3"]), (3, 1, 1, 1, 1))
        for alias in ("time", "timestamp", "sample-time", "time_ns"):
            conflict = extra_column(xml(), "uint64", "<uint64>99</uint64>").replace("metadata", alias)
            with self.subTest(alias), self.assertRaisesRegex(Unsupported, "ambiguous fields"):
                choose([("1", "main", conflict)], {})
        for kind in ("debug-id", "kdebug-id"):
            cell = f"<{kind}>0</{kind}>"
            duplicate = extra_column(xml(), kind, cell)
            with self.subTest(kind), self.assertRaisesRegex(Unsupported, "ambiguous fields"):
                choose([("1", "main", duplicate)], {})
            # A different mnemonic cannot hide a second stream, even if its
            # debug IDs would fail every control.
            without_id = xml(fields=[f for f in FIELDS if f != "kdebug-id"])
            typed = extra_column(without_id, kind, cell)
            second = ("1", "main", typed)
            self.assertEqual(choose([second], {}), [e._replace(code=0) for e in ROWS])
            with self.subTest(kind), self.assertRaisesRegex(Unsupported, "multiple complete"):
                choose([full, second], {})
            missing = xml(fields=[f for f in FIELDS if f not in ("kdebug-id", "arg1")])
            conflict = extra_column(missing, kind, cell)
            with self.subTest(kind), self.assertRaisesRegex(Unsupported, "ambiguous fields"):
                choose([full, ("1", "main", conflict.replace("metadata", "arg1"))], {})
            for bad, reason in [(f'<{kind} ref="999"/>', "unresolved reference"),
                                (f"<{kind}>0x100000000</{kind}>", "invalid scalar")]:
                with self.subTest(bad), self.assertRaisesRegex(Unsupported, reason):
                    choose([full, ("1", "main", extra_column(missing, kind, bad))], {})
        for key in ("process", "pid", "tid", "thread-id", "process-id"):
            # A second identity must never be treated as unrelated metadata.
            cell = "<process><pid>99</pid></process>" if key == "process" else f"<{key}>99</{key}>"
            conflict = extra_column(xml(), key, cell)
            with self.subTest(key), self.assertRaisesRegex(Unsupported, "ambiguous identity"):
                choose([("1", "main", conflict)], {})
        for fields in (FIELDS, FIELDS[:-1]):
            base = xml(fields=fields)
            with_metadata = base.replace("<tid>", "<name>reader</name><tid>")
            tables = [] if fields == FIELDS else [full]
            self.assertEqual(choose(tables + [("1", "main", with_metadata)], {}), ROWS)
            for before, after in [
                ("<tid>", "<pid>99</pid><tid>"),
                ("<tid>", "<thread-id>99</thread-id><tid>"),
                ("<pid>", "<process-id>99</process-id><pid>"),
                ("<pid>", "<meta><pid>99</pid></meta><pid>"),
                ("<thread id=", '<thread pid="99" id='),
                ("<process id=", '<process process-id="99" id='),
            ]:
                bad = base.replace(before, after)
                with self.subTest(after), self.assertRaisesRegex(Unsupported, "ambiguous identity"):
                    choose(tables + [("1", "main", bad)], {})
        for kind, cell in [
            ("uint64", "<string/>"), ("uint64", "<uint64>invalid</uint64>"),
            ("int64", "<int64>invalid</int64>"), ("uint8", "<uint8>256</uint8>"),
            ("int8", "<int8>-129</int8>"), ("int8", "<int8>128</int8>"),
            ("address", "<address/>"),
        ]:
            malformed = extra_column(partial[2], kind, cell)
            with self.subTest(cell), self.assertRaisesRegex(Unsupported, "invalid scalar"):
                choose([full, ("1", "main", malformed)], {})
        valid = extra_column(partial[2], "int8", "<int8>-128</int8>")
        self.assertEqual(choose([full, ("1", "main", valid)], {}), ROWS)
        for entries, error in [
            ([partial, decoy], "no complete"),
            ([full, full], "unresolved table"),
            ([full, ("1", "main", xml([]))], "multiple complete"),
            ([full, ("1", "main", Unsupported("export failed"))], "export failed"),
            ([full, ("1", "main", xml(fields=FIELDS + ["arg1"]))], "ambiguous fields"),
            ([full, ("1", "main", xml().replace('<thread ref="', '<thread ref="999'))], "unresolved reference"),
            ([full, ("1", "main", xml().replace("</node>", "</node><node/>"))], "multiple tables"),
            ([full, ("1", "main", xml().replace("<pid>1</pid>", ""))], "invalid identity"),
            ([full, ("1", "main", xml(fields=FIELDS[:-1]).replace('<thread ref="', '<thread ref="999'))],
             "unresolved reference"),
            ([full, ("1", "main", xml().replace("uint64>", "string>"))], "invalid scalar type"),
            ([full, ("1", "main", xml().replace("<row>", "<row><extra/>"))], "invalid row"),
            ([full] * 33, "candidate limit"), ([full] * 129, "table limit")
        ]:
            with self.subTest(error), self.assertRaisesRegex(Unsupported, error):
                choose(entries, {})
        with self.assertRaises(ET.ParseError):
            choose([full, ("1", "main", xml(fields=FIELDS[:-1])[:-5])], {})
        for cap in ("MAX_XML", "MAX_TOTAL", "MAX_REFS", "MAX_ROWS"):
            with patch.object(selection, cap, 1), self.assertRaisesRegex(Unsupported, "limit"):
                choose([full], {})

    def test_wake_export_control(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "private.xml"

            def check(rows, anchors=ANCHORS):
                path.write_text(xml(rows))
                probe.test_stream((path, SECRET), (anchors, *OBS[1:]), WRITER, {})

            check(ROWS)
            for field in ("a", "b", "c"):
                with self.subTest(field), self.assertRaisesRegex(Unsupported, "mismatched initiating event"):
                    check([e._replace(**{field: 99}) if e.code == TIMER + 2 else e for e in ROWS])
            for code in (NEW, EXIT, BLOCK, READY, SWITCH, WRITE + 1, WRITE + 2, TIMER + 1, TIMER + 2):
                with self.subTest(code), self.assertRaises(Unsupported):
                    check([e for e in ROWS if e.code != code])
            for bad in [event(12, LOSS), event(12, RETRO), event(12, WRITE + 1, 24),
                        event(12, NEW, 20, 2), event(12, NEW, 21, 2), event(12, NEW, 10, 1),
                        event(12, READY, 20)]:
                with self.subTest(bad), self.assertRaises(Unsupported):
                    check(sorted(ROWS + [bad], key=lambda e: e.ns))
            with self.assertRaisesRegex(Unsupported, "off-CPU reader executing"):
                check([e._replace(pid=2, tid=20) if 50 <= e.ns <= 52 else e for e in ROWS])
            # OTHER switched out without blocking at 17. It can run the
            # timer only after redispatch, which needs no further READY.
            preempted = [e._replace(pid=2, tid=21) if 50 <= e.ns <= 52 else
                         e._replace(ns=60) if e.ns == 19 else e for e in ROWS]
            with self.assertRaisesRegex(Unsupported, "off-CPU reader executing"):
                check(sorted(preempted, key=lambda e: e.ns))
            for switch in (SWITCH, HANDOFF):
                resumed = [event(49, switch, 0, 21), event(53, switch, 0, 10, who=OTHER)]
                check(sorted(preempted + resumed, key=lambda e: e.ns))

            # Stable sorting puts each added event after existing rows
            # with the same timestamp, including the switch itself.
            for reader, first, ready, dispatch, out, exit_ns in [
                (TARGET, 4, 51, 55, 25, 69), (OTHER, 5, 9, 11, 17, 19)
            ]:
                def callout(ns):
                    return sorted(ROWS + [event(ns, TIMER + 1, 8, who=reader),
                                          event(ns + 1, TIMER + 2, 8, who=reader)],
                                  key=lambda e: e.ns)

                for ns in (first - 1, ready, out):
                    with self.subTest(reader=reader, ns=ns), self.assertRaisesRegex(
                            Unsupported, "off-CPU reader executing"):
                        check(callout(ns))
                check(callout(first))
                check(callout(dispatch))
                check(sorted(ROWS + [event(first - 1, READY, reader[1]),
                                     event(first, SWITCH, 0, reader[1], who=reader)],
                             key=lambda e: e.ns))
                with self.subTest(reader), self.assertRaisesRegex(Unsupported, "ambiguous self switch"):
                    check(sorted(ROWS + [event(dispatch + 1, HANDOFF, 0, reader[1], who=reader)],
                                 key=lambda e: e.ns))
                with self.subTest(reader), self.assertRaisesRegex(Unsupported, "ambiguous wake"):
                    check(sorted(ROWS + [event(out, READY, reader[1])], key=lambda e: e.ns))
                with self.subTest(reader), self.assertRaisesRegex(Unsupported, "off-CPU reader executing"):
                    check(sorted(ROWS + [event(out, SWITCH, 0, reader[1], who=reader)],
                                 key=lambda e: e.ns))
                # The terminating reader is named in arg1 by a different thread.
                with self.subTest(reader), self.assertRaisesRegex(Unsupported, "off-CPU reader executing"):
                    check([e._replace(pid=reader[0], tid=reader[1]) if e.ns == exit_ns else e
                           for e in ROWS])
                with self.subTest(reader), self.assertRaisesRegex(Unsupported, "reused thread ID"):
                    check(callout(exit_ns))
            timer_source = [e._replace(pid=3, tid=30) if 50 <= e.ns <= 52 else e for e in ROWS]
            check(timer_source)
            check(sorted(timer_source + [event(49, NEW, 30, 3)], key=lambda e: e.ns))
            for bad in [event(49, EXIT, 30), event(49, NEW, 30, 4), event(49, BLOCK, who=(4, 30))]:
                with self.subTest(bad), self.assertRaisesRegex(Unsupported, "reused thread ID"):
                    check(sorted(timer_source + [bad], key=lambda e: e.ns))
            with self.assertRaisesRegex(Unsupported, "reused thread ID"):
                check(sorted(timer_source + [event(50, EXIT, 30), event(50, NEW, 30, 3)],
                             key=lambda e: e.ns))
            for bad in [
                [e._replace(a=49-e.a) if e.code == WRITE + 1 and e.a in (24, 25) else e for e in ROWS],
                [e._replace(a=41-e.a) if e.code == READY and e.c == 0 else e for e in ROWS],
                [e._replace(tid=42) if e.code == WRITE + 1 and e.a == 25 else e for e in ROWS],
                [e for e in ROWS if e.ns not in (55, 67)],
                [e for e in ROWS if e.ns != 6],
                [e for e in ROWS if e.ns != 99],
                [e for e in ROWS if e.ns != 19],
                ROWS[:2] + [ROWS[3], ROWS[2]] + ROWS[4:]
            ]:
                with self.assertRaises(Unsupported):
                    check(bad)
            with self.assertRaisesRegex(Unsupported, "clock drift"):
                check(ROWS, [ANCHORS[0], (194, 205, 206)])

    def test_wake_export_report(self):
        workflow = Path(".github/workflows/idle-source.yml").read_text()
        self.assertIn("  pull_request:\n    types: [opened]\n    branches: [main]", workflow)
        self.assertIn("if: github.repository == 'harryy2510/openstorm' && "
                      "github.event.pull_request.head.repo.full_name == github.repository && "
                      "github.head_ref == 'agent/T138-wake-transport' && github.run_attempt == 1\n", workflow)
        self.assertEqual(workflow.count("idle-source/probe.py"), 1)
        self.assertIn("ref: ${{ github.event.pull_request.head.sha }}", workflow)
        self.assertIn("path: ${{ runner.temp }}/wake-report/report.json\n", workflow)
        self.assertNotIn("measure.py", workflow)
        self.assertNotIn("cargo ", workflow)
        self.assertNotIn("bin/openstorm", workflow)
        env = dict(REVIEWED_SOURCE="a"*40, GITHUB_RUN_ID="12345", GITHUB_RUN_ATTEMPT="1")
        for data, reason in [
            (xml(), None), (xml(fields=FIELDS[:-1]), "no complete stream"),
            (OSError(SECRET), "export failed"), (xml()[:-10], "malformed XML"),
            ('<?xml version="1.0" encoding="private-kdebug-8127364"?>' + xml(), "malformed XML"),
            (Unsupported("time limit"), "time limit"), (Unsupported(SECRET), "export failed"),
            (xml(ROWS[:-1]), "clock failure"), (xml([e for e in ROWS if e.ns != 9]), "missing event classes"),
            (xml([e for e in ROWS if e.ns != 52]), "source failure"),
        ]:
            with self.subTest(reason), tempfile.TemporaryDirectory() as temp:
                logs = io.StringIO()
                report = Path(temp) / "report.json"
                supply = writer([("1", "main", data)])
                def transfer(mode, trace, path, limit, *args):
                    supply(trace, path, limit, *args)
                    return "ok"
                with patch.dict(os.environ, env), patch.object(measure, "REPORT", report), \
                        patch.object(os, "uname") as uname, \
                        patch.object(measure, "record", side_effect=lambda f, *_: (f/"trace", *OBS)) as record, \
                        patch.object(measure, "builds") as builds, patch.object(measure, "sample") as sample, \
                        patch.object(transport, "transfer", side_effect=transfer), \
                        patch.object(probe.opening, "start", return_value=dict(head="a"*40, run="12345",
                                     attempt=1, scheduled=list(transport.ORDER))), \
                        patch.object(os, "getpid", return_value=WRITER[0]), \
                        patch.object(probe.threading, "get_native_id", return_value=WRITER[1]), \
                        patch.object(probe.signal, "alarm") as alarm, \
                        redirect_stderr(logs), redirect_stdout(logs):
                    uname.return_value.machine = "arm64"
                    probe.main()
                    self.assertEqual([c.args[0] for c in alarm.call_args_list], [900, 0])
                    record.assert_called_once()
                    builds.assert_not_called()
                    sample.assert_not_called()
                content = report.read_text()
                self.assertLessEqual(len(content), 4096)
                self.assertNotIn(SECRET, content + logs.getvalue())
                self.assertNotIn("<row>", content + logs.getvalue())
                saved = json.loads(content)
                self.assertEqual(saved.get("reason"), reason)
                self.assertEqual(saved["status"], "unsupported" if reason else "control proven")
                self.assertEqual((saved["head"], saved["run"], saved["attempt"]), ("a"*40, "12345", 1))
                if reason == "missing event classes":
                    self.assertFalse(saved["events"]["runnable"])
                if reason is None:
                    self.assertTrue(all(saved[k] for k in ("explicit", "timer", "unrelated")))


if __name__ == "__main__":
    unittest.main()
