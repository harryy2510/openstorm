"""Validate complete storm-perf evidence, including data outside the compare table."""

import math


LIMITS = {
    'cold_start_ms': 300, 'open_to_highlight_ms': 500, 'keystroke_p99_ms': 8,
    'idle_cpu_percent': 0.5, 'empty_window_rss_mb': 150, 'search_everywhere_p99_ms': 30,
    'find_in_files_first_ms': 300, 'analysis_index_cold_ms': 2000, 'analysis_saved_file_ms': 10,
}
COUNTS = {'keystroke_missed', 'scroll_frames_over_budget'}
METRICS = set(LIMITS) | COUNTS | {
    'keystroke_p50_ms', 'scroll_p50_ms', 'scroll_p99_ms', 'search_everywhere_p50_ms',
}
FRAME = 1000 / 120


def check(ok, field):
    if not ok:
        raise ValueError(f'invalid {field}')


def number(x):
    return type(x) in (int, float) and math.isfinite(x) and x >= 0


def integer(x):
    return type(x) is int and x >= 0


def vector(xs, size, valid=number):
    return isinstance(xs, list) and len(xs) == size and all(valid(x) for x in xs)


def percentile(values, p):
    return sorted(values)[math.ceil(len(values) * p / 100) - 1]


def ordinary(report, revision, nightly):
    check(report['host'] == 'macos-aarch64' and report['paired_launches'] is False, 'host or pairing')
    metrics, samples, idle = report['metrics'], report['samples'], report['idle']
    check(set(metrics) == METRICS and all(number(v) for v in metrics.values()), 'metric table')
    for key, limit in LIMITS.items():
        check(metrics[key] < limit, key)
    check(metrics['empty_window_rss_mb'] > 0, 'RSS')
    check(isinstance(idle, dict) and idle.get('active_at_start') is True
          and idle.get('active_throughout') is True, 'idle focus')
    check(idle['role'] == 'candidate' and idle['revision'] == revision and integer(idle['run_id'])
          and idle['run_id'] == nightly and idle['sample_seconds'] == 60
          and number(idle['elapsed_seconds']) and idle['elapsed_seconds'] >= 60
          and number(idle['process_cpu_seconds']), 'idle')
    percent = idle['process_cpu_seconds'] / 60 * 100
    check(percent < LIMITS['idle_cpu_percent']
          and math.isclose(percent, metrics['idle_cpu_percent'], abs_tol=1e-9), 'idle')
    # run defaults to three rounds, each with three launches and opens.
    launches = {'cold_start_ms', 'open_to_highlight_ms'}
    for key in METRICS - {'idle_cpu_percent', 'empty_window_rss_mb'}:
        check(vector(samples[key], 9 if key in launches else 3), key)
        if key in ('analysis_index_cold_ms', 'analysis_saved_file_ms'):
            check(min(samples[key]) > 0, key)
        if key in ('search_everywhere_p50_ms', 'search_everywhere_p99_ms'):
            # Equal 100-query rounds bound the pooled nearest rank, but their median need not equal it.
            check(min(samples[key]) <= metrics[key] <= max(samples[key]), key)
        if key in COUNTS:
            check(metrics[key] == 0 and not any(samples[key]), key)
        if key in launches | {'find_in_files_first_ms', 'analysis_index_cold_ms', 'analysis_saved_file_ms'}:
            check(metrics[key] == percentile(samples[key], 50), key)
    for kind in ('scroll', 'keystroke'):
        raw = samples[kind + '_ms']
        # The 10,000-line fixture scrolls ten rows per move to the last row at the top.
        check(vector(raw, 3000), kind + ' frames')
        if kind == 'scroll':
            check(max(raw) <= FRAME, 'late scroll frame')
        for p in (50, 99):
            key = f'{kind}_p{p}_ms'
            check(metrics[key] == percentile(raw, p), key)
            check(samples[key] == [percentile(raw[i:i + 1000], p) for i in range(0, 3000, 1000)], key)
    for kind in ('scroll', 'keystroke', 'search_everywhere'):
        lo, hi = kind + '_p50_ms', kind + '_p99_ms'
        check(metrics[lo] <= metrics[hi] and all(x <= y for x, y in zip(samples[lo], samples[hi])), kind)


def tools(report):
    check(report['budgets_passed'] is True, 'tools gate')
    check(integer(report['keystroke_frames']) and report['keystroke_frames'] == 1000
          and integer(report['scroll_frames']) and report['scroll_frames'] == 1000, 'tools frames')
    for key in ('keystrokes_missed', 'scroll_missing_frames', 'scroll_late_frames'):
        check(number(report[key]) and report[key] == 0, key)
    check(number(report['keystroke_p99_ms']) and report['keystroke_p99_ms'] < 8, 'tools typing')
    check(number(report['scroll_p99_ms']) and report['scroll_p99_ms'] <= FRAME, 'tools scroll')


def large(report):
    check(report['budgets_passed'] is True and vector(report['sessions'], 8, lambda x: isinstance(x, dict)),
          'large matrix')
    many, single = 100 * 1024**2, 5 * 1024**2
    expected = {(size, wrap, action) for size in (many, single) for wrap in (True, False)
                for action in ('type', 'horizontal' if size == single and not wrap else 'vertical')}
    for result in report['sessions']:
        s = result['session']
        check(result['budgets_passed'] is True and s['event'] == 'large', 'large gate')
        for key in ('bytes', 'lines', 'attempts', 'missed', 'row', 'left', 'caret'):
            check(integer(s[key]), key)
        case = s['bytes'], s['wrap'], s['action']
        check(type(s['wrap']) is bool and case in expected, 'duplicate or unknown large session')
        expected.remove(case)
        lines = 1 if s['bytes'] == single else many // 32 - 2 * (4096 // 32 - 1) + 1
        check(s['lines'] == lines and s['attempts'] == 1000 and s['missed'] == 0, 'fixture or attempts')
        raw = s['samples_us']
        check(vector(raw, 1000, lambda us: integer(us) and 0 < us <= 120_000_000), 'large samples')
        late = sum(us / 1000 > FRAME for us in raw)
        p99 = percentile(raw, 99) / 1000
        check(integer(result['frames_over_budget']) and result['frames_over_budget'] == late
              and number(result['p99_ms']) and result['p99_ms'] == p99, 'large timings')
        row, left, caret = s['row'], s['left'], s['caret']
        if s['action'] == 'type':
            position = (left == 0 and row <= caret) if s['wrap'] else (row == 0 and left <= caret)
            check(caret == 1000 and position and p99 < 8, 'large typing')
        else:
            end = (8000, 0, 0) if s['action'] == 'vertical' else (0, 8000, 0)
            check((row, left, caret) == end and late == 0, 'large scrolling')


def projects(report):
    for key in ('projects_under_60_mib_each', 'focused_cpu_under_0_5_percent', 'empty_window_under_150_mib'):
        check(report[key] is True, key)
    check(report['files_per_project'] == 5000, 'project size')
    previous = report['empty_window_rss_mib']
    rss, delta = report['rss_after_each_project_mib'], report['incremental_project_rss_mib']
    check(number(previous) and 0 < previous < 150 and vector(rss, 5)
          and vector(delta, 5, lambda x: type(x) in (int, float) and math.isfinite(x)), 'RSS samples')
    for current, increase in zip(rss, delta):
        check(current > 0 and increase < 60 and math.isclose(current - previous, increase, abs_tol=1e-8),
              'project increment')
        previous = current
    counts = report['type_servers_after_each_project']
    check(vector(counts, 5, integer) and counts == [1, 2, 3, 4, 5], 'server counts')
    pids = report['opened_server_pids']
    check(vector(pids, 5, integer), 'opened servers')
    pids = pids + [report['resumed_server_pid'], report['reopened_server_pid']]
    check(all(integer(pid) and 0 < pid < 2**32 for pid in pids) and len(set(pids)) == 7, 'server PIDs')
    for event in ('background_grace', 'pressure', 'reopen', 'close'):
        count = report['type_servers_after_' + event]
        check(integer(count) and count == (0 if event == 'close' else 1), event)
    for mode in ('focused', 'inactive'):
        check(report[mode + '_sample_seconds'] == 60 and number(report[mode + '_app_cpu_percent']), mode)
    check(report['focused_app_cpu_percent'] < 0.5, 'focused CPU')


def validate(name, report, revision, nightly):
    if name == 'run':
        ordinary(report, revision, nightly)
    else:
        {'tools': tools, 'large': large, 'projects': projects}[name](report)
