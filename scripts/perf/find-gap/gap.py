"""Offline account of the ordinary Find records on #146, attempt 1 only."""

from dataclasses import dataclass
from decimal import Decimal
from hashlib import sha1
from itertools import product
from pathlib import Path
from statistics import median


SOURCE = Path(__file__).with_name("original.txt")
BLOB = "17f1143ec658c82c12f6a677708d585b571bc080"
ARCHIVE = ("artifact 50657954491 1 17379168691 sha256:"
           "b26957de70765fd4ca8e6775f7b534586cbf5bb177594de968724d0261592284")
REPORTS = {
    "pr": ("perf-report.json", "candidate", "098da920abe247273a93496f36364711f60331ac",
           "50657954491"),
    "main": ("perf-main.json", "baseline", "48ecfd02a4c2f60f9d48399cd83dc5aeb702db2d",
             "50656795175"),
}
OPERATIONS = ("open", "initial_read", "eof_check")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def fields(line, tag):
    name, *pairs = line.split()
    require(name == tag, tag)
    row = {}
    for pair in pairs:
        key, value = pair.split("=")
        require(key not in row and value.isdigit(), pair)
        row[key] = int(value)
    return row


@dataclass(frozen=True)
class Sample:
    first: int
    metadata: int
    open: int
    initial: int
    eof: int
    slice: int
    joint: int


def sample(lines, path, micros):
    file, worker, stages, io = lines
    require(file == path, path)
    w = fields(worker, "find_worker")
    s = fields(stages, "find_stages")
    i = fields(io, "find_io")
    require(w["elapsed_us"] >= micros == s["first_hit_us"] == i["first_hit_us"], "hit")
    require(s["visited"] == s["searched"] == 2501 and s["bytes_read"] == 114494
            and s["skipped"] == s["streams"] == s["mixed_stream_us"] == 0, "workload")
    for op in OPERATIONS:
        count = i[op + "_count"]
        total = i[op + "_total_us"]
        peak = i[op + "_max_us"]
        require(count == 2501 and 1 <= i[op + "_first_max_visit"] <= count, op)
        require(peak <= total and total * 1000 <= count * (peak * 1000 + 999), "maximum")
    result = Sample(s["first_hit_us"], s["metadata_us"], i["open_total_us"],
                    i["initial_read_total_us"], i["eof_check_total_us"],
                    s["slice_match_us"], s["open_read_us"])
    bounds(result)
    return result


def sources(raw):
    require(len(raw) <= 8192, "oversize")
    lines = raw.decode("ascii").splitlines()
    require(len(lines) == 27 and lines[0] == ARCHIVE, "archive")
    rows = {}
    for role, expected in REPORTS.items():
        name, label, revision, run, metric, *values = lines.pop(1).split()
        require((name, label, revision, run) == expected, "source")
        times = [Decimal(value) * 1000 for value in values]
        require(len(times) == 3 and median(times) == Decimal(metric) * 1000, "report")
        for index, micros in enumerate(times):
            path = f"target/perf/{role}/find-in-files-{index}.log"
            rows[role, index] = sample(lines[1:5], path, micros)
            del lines[1:5]
    # Pin even plausible edits to otherwise unconstrained diagnostics such as CPU.
    blob = f"blob {len(raw)}\0".encode() + raw
    require(sha1(blob, usedforsecurity=False).hexdigest() == BLOB, "changed projection")
    return rows


@dataclass(frozen=True)
class Interval:
    shown: int  # arithmetic on displayed whole microseconds
    low: int    # inclusive bounds in nanoseconds
    high: int

    def __sub__(self, other):
        return Interval(self.shown - other.shown, self.low - other.high, self.high - other.low)

    def label(self):
        def us(ns):
            return f"{Decimal(ns) / 1000:+.3f}"

        return f"{self.shown:+} [{us(self.low)}, {us(self.high)}]"


def bounds(s):
    # Joint = open + initial + EOF exactly before printing. The fractional
    # nanoseconds of the three operations must sum to carry + joint_fraction.
    carry = 1000 * (s.joint - s.open - s.initial - s.eof)
    remainder = s.first - s.metadata - s.joint - s.slice
    require(0 <= carry <= 2000 and remainder >= 0, "impossible sum")
    joint_max = min(999, 3 * 999 - carry)
    reads_min = max(0, carry - 999)
    reads_max = min(2 * 999, carry + joint_max)
    reads = s.initial + s.eof
    outside = s.first - reads
    # With zero displayed remainder each additional joint ns must also
    # increase first-hit ns. It cannot further reduce time outside reads.
    reduction = min(reads_max, carry + remainder * 1000)
    result = {}
    for key in ("first", "metadata", "open", "initial", "eof", "slice"):
        value = getattr(s, key)
        lower = max(0, carry - 2 * 999) if key in ("open", "initial", "eof") else 0
        result[key] = Interval(value, value * 1000 + lower, value * 1000 + 999)
    result["reads"] = Interval(reads, reads * 1000 + reads_min, reads * 1000 + reads_max)
    result["outside"] = Interval(outside, outside * 1000 - reduction,
                                 outside * 1000 + 999 - reads_min)
    result["remainder"] = Interval(remainder, max(0, remainder * 1000 - 1998 - joint_max),
                                   remainder * 1000 + 999)
    return result


def contrast(candidate, baseline):
    a, b = bounds(candidate), bounds(baseline)
    return {key: a[key] - b[key] for key in a}


def contrasts(rows):
    return {(i, j): contrast(rows["pr", i], rows["main", j])
            for i, j in product(range(3), repeat=2)}


def table(rows):
    gaps = contrasts(rows)
    columns = list(gaps[0, 0])
    lines = [
        "### T179 | Original #146 Find gap",
        "",
        "Candidate minus main in µs. Log indices are zero-based. "
        "Each cell gives the displayed difference and inclusive bounds.",
        "",
        "| PR | main | same round | " + " | ".join(columns) + " |",
        "|---|" + "---|" * (2 + len(columns)),
    ]
    for (i, j), row in gaps.items():
        cells = " | ".join(row[key].label() for key in columns)
        lines.append(f"| {i} | {j} | {'yes' if i == j else 'no'} | {cells} |")
    lines.append("")
    for key in columns:
        positive = sum(row[key].low > 0 for row in gaps.values())
        negative = sum(row[key].high < 0 for row in gaps.values())
        lines.append(f"- {key} excludes zero in {positive + negative}/9 "
                     f"({positive} positive, {negative} negative).")
    lines += [
        "",
        "Reads combine initial and EOF. Outside subtracts both from first hit. "
        "Remainder subtracts metadata, joint open/read and slice from first hit. "
        "File identity, scheduling and cause remain unknown. No sample is adjusted.",
    ]
    return "\n".join(lines)


if __name__ == "__main__":
    with SOURCE.open("rb") as source:
        print(table(sources(source.read(8193))))
