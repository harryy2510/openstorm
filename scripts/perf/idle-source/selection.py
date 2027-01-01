"""Private, bounded xctrace discovery. Inspect every candidate before joining."""
from collections import Counter
import re
import resource
import subprocess as sp
import xml.etree.ElementTree as ET

from wake import Event, Unsupported, need

MAX_TABLES, MAX_CANDIDATES = 128, 32
MAX_XML, MAX_TOTAL = 512 << 20, 2 << 30
MAX_REFS, MAX_ROWS = 3_000_000, 2_000_000
FIELDS = ("ns", "thread", "debugid", "arg1", "arg2", "arg3")


def export(trace, path, limit, *args):
    # Bound output while xctrace writes it. Reaching the cap is inconclusive,
    # even with a zero exit status and a well formed XML prefix.
    def cap():
        resource.setrlimit(resource.RLIMIT_FSIZE, (limit, limit))

    result = sp.run(["xcrun", "xctrace", "export", "--input", trace, "--output", path,
                     *args], stdout=sp.DEVNULL, stderr=sp.DEVNULL, preexec_fn=cap)
    need(not path.exists() or path.stat().st_size < limit, "byte limit")
    need(result.returncode == 0 and path.is_file(), "export failed")


def candidates(root, report):
    need(root.tag == "trace-toc", "invalid toc")
    entries = [(run.get("number", ""), table.attrib)
               for run in root.findall("run") for table in run.findall("./data/table")]
    need(len(entries) == len(root.findall(".//table")), "invalid toc")
    report["tables"] = min(len(entries), MAX_TABLES)
    need(len(entries) <= MAX_TABLES, "table limit")
    need(all(a.get("schema") for _, a in entries), "invalid toc")
    raw = [(n, a) for n, a in entries if re.search("kdebug|kdbg|kernel-event", a["schema"], re.I)]
    counts = Counter(a["schema"] for _, a in raw)
    report.update(candidates=len(raw), repeated_names=sum(v > 1 for v in counts.values()),
                  attribute_variants=len({tuple(sorted(a.items())) for _, a in raw}) - len(counts))
    need(len(raw) <= MAX_CANDIDATES, "candidate limit")
    runs = Counter(run.get("number") for run in root.findall("run"))
    queries = {}
    for number, attrs in raw:
        need(re.fullmatch("[0-9]{1,10}", number) and runs[number] == 1, "unresolved run")
        query = f'/trace-toc/run[@number="{number}"]/data/table'
        # Use the narrowest positive predicate. Reject even subset collisions
        # rather than depending on order or XPath extension support.
        need(len(attrs) <= 32, "attribute limit")
        for key, value in sorted(attrs.items()):
            need(re.fullmatch(r"[a-zA-Z_][\w.-]{0,79}", key, re.ASCII) and
                 '"' not in value and len(value) <= 512, "unresolved attributes")
            query += f'[@{key}="{value}"]'
        need(sum(n == number and attrs.items() <= a.items() for n, a in raw) == 1,
             "unresolved table")
        queries[query] = attrs["schema"]
    return queries


def identity_name(value):
    return re.sub("[-_ ]", "", value.rsplit("}", 1)[-1].lower()) in {
        "process", "pid", "processid", "processidentifier", "processpid",
        "thread", "tid", "threadid", "threadidentifier", "threadtid",
    }


INTEGER = re.compile(r"(u?)int(8|16|32|64)?")
TYPED_FIELDS = {"sample-time": "ns", "thread": "thread",
                "debug-id": "debugid", "kdebug-id": "debugid"}


def columns(schema):
    fields, types = {}, []
    need(len(schema) and all(c.tag == "col" for c in schema), "invalid schema")
    for i, col in enumerate(schema):
        need(len(col.findall("mnemonic")) == len(col.findall("engineering-type")) == 1,
             "invalid schema")
        name, kind = col.findtext("mnemonic"), col.findtext("engineering-type")
        need(name and kind, "invalid schema")
        # Only the nested thread -> process -> PID and thread -> TID
        # projection is supported. Never silently prefer it over a peer.
        need(not identity_name(kind) or kind == "thread", "ambiguous identity")
        need(not identity_name(name) or (kind == "thread" and name.lower() == "thread"),
             "ambiguous identity")
        need(INTEGER.fullmatch(kind) or kind in TYPED_FIELDS or kind in ("address", "string"),
             "invalid scalar type")
        types.append(kind)
        key = re.sub("[-_ ]", "", name.lower())
        if key in ("time", "sampletime", "timestamp", "timens", "timestampns"):
            key = "ns"
        elif key == "kdebugid":
            key = "debugid"
        if kind in TYPED_FIELDS:
            typed = TYPED_FIELDS[kind]
            need(key not in FIELDS or key == typed, "ambiguous fields")
            key = typed
        elif key in ("ns", "thread"):
            raise Unsupported("ambiguous fields")
        if key in FIELDS:
            need(key not in fields, "ambiguous fields")
            if key not in ("ns", "thread"):
                need(kind != "string", "invalid scalar type")
            fields[key] = i
    return fields, types


def decode(path, name, missing):
    # Validate row width and references even for an incomplete projection.
    refs = {}
    stack = []
    fields = None
    nodes = rows = 0

    def resolve(el):
        # Validate each definition once before interning it. Never traverse
        # an expanded reference graph to check metadata or identity aliases.
        need(not any(identity_name(key) for key in el.attrib), "ambiguous identity")
        if "ref" in el.attrib:
            key = el.tag, el.get("ref")
            need(key in refs and "id" not in el.attrib and not len(el) and not el.text,
                 "unresolved reference")
            return refs[key]
        for i, child in enumerate(el):
            if identity_name(child.tag):
                need((el.tag == "thread" and child.tag in ("tid", "process")) or
                     (el.tag == "process" and child.tag == "pid"), "ambiguous identity")
            el[i] = resolve(child)
        if "id" in el.attrib:
            key = el.tag, el.get("id")
            need(key[1] and key not in refs, "ambiguous reference")
            need(len(refs) < MAX_REFS, "reference limit")
            refs[key] = el
        return el

    def integer(el):
        value = el.text or ""
        need(not len(el) and re.fullmatch(r"0x[0-9a-fA-F]{1,16}|-?[0-9]{1,20}", value),
             "invalid scalar")
        n = int(value, 16 if value.startswith("0x") else 10)
        kind = INTEGER.fullmatch(el.tag)
        if kind:
            bits = int(kind[2] or 64)
            signed = not kind[1]
        else:
            bits = 32 if el.tag in {"pid", "kdebug-id", "debug-id"} else 64
            signed = False
        end = 1 << (bits - signed)
        need(((-end if signed else 0) <= n < end) and (signed or not value.startswith("-")),
             "invalid scalar")
        return n

    def child(el, tag):
        need(len(el.findall(tag)) == 1, "invalid identity")
        return el.find(tag)

    for action, el in ET.iterparse(path, events=("start", "end")):
        if action == "start":
            depth = len(stack)
            need(depth < 32, "depth limit")
            if depth == 0:
                need(el.tag == "trace-query-result", "invalid export")
            elif depth == 1:
                nodes += 1
                need(el.tag == "node" and nodes == 1, "multiple tables")
            elif depth == 2:
                need(el.tag in ("schema", "row"), "invalid export")
            else:
                need(el.tag not in ("node", "row", "schema"), "invalid export")
            stack.append(el)
            continue
        stack.pop()
        if el.tag == "schema":
            need(fields is None and el.get("name") == name, "unresolved schema")
            fields, types = columns(el)
            missing.update(set(FIELDS) - fields.keys())
        elif el.tag == "row":
            need(fields is not None and len(el) == len(types), "invalid row")
            rows += 1
            need(rows <= MAX_ROWS, "row limit")
            scalars = {}
            for i, cell in enumerate(el):
                need(cell.tag == types[i], "invalid scalar type")
                el[i] = resolve(cell)
                if types[i] == "string":
                    need(not len(el[i]), "invalid scalar")
                elif types[i] != "thread":
                    scalars[i] = integer(el[i])
            values = {}
            for key, index in fields.items():
                cell = el[index]
                if key == "thread":
                    need(cell.tag == "thread", "invalid identity")
                    values[key] = (integer(child(child(cell, "process"), "pid")),
                                   integer(child(cell, "tid")))
                else:
                    values[key] = scalars[index]
                    need(values[key] >= 0, "invalid scalar")
            if "debugid" in values:
                need(values["debugid"] < 2**32, "invalid debug ID")
            if not missing:
                yield Event(values["ns"], *values["thread"], values["debugid"],
                            values["arg1"], values["arg2"], values["arg3"])
            stack[-1].remove(el)
    need(fields is not None, "missing schema")


def select(trace, report, writer=export):
    budget = MAX_TOTAL

    def fetch(path, cap, *args):
        nonlocal budget
        limit = min(budget, cap)
        need(limit > 0, "byte limit")
        writer(trace, path, limit, *args)
        size = path.stat().st_size
        need(size < limit, "byte limit")
        budget -= size

    toc = trace.parent / "toc.xml"
    fetch(toc, 2 << 20, "--toc")
    queries = candidates(ET.parse(toc).getroot(), report)
    return inspect_all(trace, report, queries, fetch)


def inspect_all(trace, report, queries, fetch):
    report.update(inspected=0, complete=0, missing=dict.fromkeys(FIELDS, 0))
    for i, (query, name) in enumerate(queries.items()):
        xml = trace.parent / f"private-{i}.xml"
        fetch(xml, MAX_XML, "--xpath", query)
        missing = set()
        for _ in decode(xml, name, missing):
            pass
        report["inspected"] += 1
        for key in missing:
            report["missing"][key] += 1
        if not missing:
            report["complete"] += 1
            selected = xml, name
    need(report["complete"] > 0, "no complete stream")
    need(report["complete"] == 1, "multiple complete streams")
    return selected
