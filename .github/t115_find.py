"""Index the ordinary measure_project order and require both T113 records."""
import json
import os
from pathlib import Path

root = Path("evidence")
reports = {}
for side, name, revision, role in (
    ("pr", "report", "PATCHED", "candidate"),
    ("main", "main", "BASE", "baseline"),
):
    report = json.loads((root / f"perf-{name}.json").read_text())
    source = report["idle"]
    assert source["revision"] == os.environ[revision] and source["role"] == role
    assert source["run_id"] == int(os.environ["GITHUB_RUN_ID"])
    reports[side] = report["samples"]["find_in_files_first_ms"]
    assert len(reports[side]) == 3

rows = []
for number, sides in enumerate((("pr", "main"), ("main", "pr"), ("pr", "main"))):
    for position, side in enumerate(sides, 1):
        path = root / "target/perf" / side / f"find-in-files-{number}.log"
        lines = path.read_text().splitlines()
        row = dict(side=side, round=number, position=position, log=str(path))
        for key in ("find_stages", "find_io", "find_worker"):
            line, = [line for line in lines if line.startswith(key + " ")]
            fields = [field.split("=") for field in line.split()[1:]]
            row[key] = {k: int(v) for k, v in fields}
            assert len(row[key]) == len(fields)
        stages, io = row["find_stages"], row["find_io"]
        assert stages["first_hit_us"] == io["first_hit_us"]
        assert io["first_hit_us"] / 1000 == reports[side][number]
        assert stages["visited"] == stages["searched"] == 2501
        assert stages["bytes_read"] == 114494 and stages["skipped"] == stages["streams"] == 0
        total = 0
        for op in ("open", "initial_read", "eof_check"):
            assert io[op + "_count"] == 2501
            assert 1 <= io[op + "_first_max_visit"] <= 2501
            assert 0 <= io[op + "_max_us"] <= io[op + "_total_us"]
            total += io[op + "_total_us"]
        assert 0 <= stages["open_read_us"] - total <= 2
        for field in ("thread_cpu_us", "process_cpu_us", "elapsed_us", "index_jobs",
                      "index_overlap_us", "git_jobs", "git_overlap_us"):
            assert row["find_worker"][field] >= 0
        rows.append(row)
(root / "find.json").write_text(json.dumps(rows, indent=2))
