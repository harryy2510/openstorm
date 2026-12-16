"""Hosted agent-scripts tests. No real probes, downloads, binaries or UI."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import collect


SHA = 'a' * 40
PROFILE = dict(model='Mac16,5', chip='Apple M4 Max', arch='arm64', macos='15.4.1')
PROBES = {
    ('/usr/bin/uname', '-s'): 'Darwin',
    ('/usr/bin/uname', '-m'): 'arm64',
    ('/usr/sbin/sysctl', '-n', 'hw.model'): 'Mac16,5',
    ('/usr/sbin/sysctl', '-n', 'machdep.cpu.brand_string'): 'Apple M4 Max',
    ('/usr/bin/sw_vers', '-productVersion'): '15.4.1',
    ('/usr/bin/pmset', '-g', 'batt'): ' -InternalBattery-0 (id=123)',
    ('/usr/bin/stat', '-f', '%u', '/dev/console'): '501',
    ('/bin/launchctl', 'managername'): 'Aqua',
}


def reports():
    samples = {
        'cold_start_ms': [130.] * 9, 'open_to_highlight_ms': [140.] * 9,
        'keystroke_p50_ms': [1.] * 3, 'keystroke_p99_ms': [1.] * 3, 'keystroke_missed': [0.] * 3,
        'scroll_p50_ms': [2.] * 3, 'scroll_p99_ms': [2.] * 3, 'scroll_frames_over_budget': [0.] * 3,
        'search_everywhere_p50_ms': [3.] * 3, 'search_everywhere_p99_ms': [4.] * 3,
        'find_in_files_first_ms': [40.] * 3, 'analysis_index_cold_ms': [124.] * 3,
        'analysis_saved_file_ms': [1.] * 3,
    }
    metrics = {key: values[0] for key, values in samples.items()}
    metrics.update(empty_window_rss_mb=94., idle_cpu_percent=.4)
    samples.update(keystroke_ms=[1.] * 3000, scroll_ms=[2.] * 3000)
    idle = dict(role='candidate', run_id=123, revision=SHA, process_cpu_seconds=.24,
                sample_seconds=60, elapsed_seconds=61, active_at_start=True, active_throughout=True)
    ordinary = dict(host='macos-aarch64', paired_launches=False, metrics=metrics, samples=samples, idle=idle)
    tools = dict(keystroke_p99_ms=2, keystroke_frames=1000, keystrokes_missed=0.,
                 scroll_p99_ms=3, scroll_frames=1000, scroll_late_frames=0,
                 scroll_missing_frames=0., budgets_passed=True)
    sessions = []
    for size, lines in [(100, 100 * 1024**2 // 32 - 254 + 1), (5, 1)]:
        for wrap in (False, True):
            for action in ('type', 'horizontal' if size == 5 and not wrap else 'vertical'):
                reading = dict(event='large', bytes=size * 1048576, lines=lines, action=action, wrap=wrap,
                               attempts=1000, missed=0, samples_us=[1200] * 1000,
                               row=8000 if action == 'vertical' else 0,
                               left=8000 if action == 'horizontal' else 0,
                               caret=1000 if action == 'type' else 0)
                sessions.append(dict(session=reading, budgets_passed=True, p99_ms=1.2, frames_over_budget=0))
    projects = dict(projects_under_60_mib_each=True, focused_cpu_under_0_5_percent=True,
                    empty_window_under_150_mib=True, empty_window_rss_mib=80,
                    rss_after_each_project_mib=[100, 120, 119, 130, 140],
                    incremental_project_rss_mib=[20, 20, -1, 11, 10], files_per_project=5000,
                    type_servers_after_each_project=[1, 2, 3, 4, 5], opened_server_pids=[11, 12, 13, 14, 15],
                    resumed_server_pid=16, reopened_server_pid=17, type_servers_after_background_grace=1,
                    type_servers_after_pressure=1, type_servers_after_reopen=1, type_servers_after_close=0,
                    focused_app_cpu_percent=.22, focused_sample_seconds=60,
                    inactive_app_cpu_percent=.08, inactive_sample_seconds=60)
    return dict(run=ordinary, tools=tools, large=dict(budgets_passed=True, sessions=sessions), projects=projects)


class Reference(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix='reference test ')
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.perf = self.root / 'storm-perf'
        self.bundle = self.root / 'OpenStorm.app'
        self.app = self.bundle / 'Contents/MacOS/openstorm'
        self.tsc = self.bundle / 'Contents/Resources/typescript/lib/tsc'
        for binary in (self.perf, self.app, self.tsc):
            binary.parent.mkdir(parents=True, exist_ok=True)
            binary.touch(mode=0o700)
        self.profile = self.root / 'approved.json'
        self.profile.write_text(json.dumps(PROFILE))
        self.inputs = reports()
        self.calls = []
        self.fail = self.stale = self.omit = self.replace = None
        self.probes = PROBES.copy()
        for mock in (patch.dict(os.environ, GITHUB_ACTIONS='true', RUNNER_ENVIRONMENT='self-hosted'),
                     patch.object(collect, 'probe', side_effect=lambda *args: self.probes[args]),
                     patch.object(os, 'getuid', return_value=501),
                     patch.object(subprocess, 'run', side_effect=self.harness)):
            mock.start()
            self.addCleanup(mock.stop)

    def harness(self, args, *, cwd, stdout, stderr, env):
        name = args[1]
        self.calls.append(args)
        self.assertEqual(env['OPENSTORM_TYPESCRIPT7'], str(self.tsc))
        self.assertNotIn('GITHUB_TOKEN', env)
        self.assertEqual(cwd, self.out)
        self.assertEqual(stderr, subprocess.STDOUT)
        stdout.write(b'workload diagnostics')
        if name != self.omit:
            output = args[args.index('--summary' if name == 'compare' else '--out') + 1]
            output.write_text('table' if name == 'compare' else json.dumps(self.inputs[name]))
            if name == self.stale:
                os.utime(output, (1, 1))
            if name == self.replace:
                (cwd / 'perf-report.json').write_text('{}')
        return subprocess.CompletedProcess(args, 4 if name == self.fail else 0)

    def attempt(self, label):
        self.calls.clear()
        self.out = self.root / label
        collect.collect(self.perf, self.bundle, SHA, 123, self.profile, self.out)

    def test_reference_commands(self):
        self.attempt('valid')
        d = self.out
        gate = ['--budgets', 'gate']
        idle = ['--idle-secs', '60']
        def measure(name, file):
            return [self.perf, name, '--app', self.app, '--out', d / file, '--work', d / 'work' / name]
        self.assertEqual(self.calls, [
            measure('run', 'perf-report.json') + ['--revision', SHA, '--run-id', '123'] + idle,
            [self.perf, 'compare', '--report', d / 'perf-report.json', '--require-idle',
             *gate, '--summary', d / 'summary.md'],
            measure('tools', 'perf-tools.json') + gate,
            measure('large', 'perf-large.json') + gate,
            measure('projects', 'perf-projects.json') + gate + ['--typescript', self.tsc] + idle,
        ])
        self.assertEqual(json.loads((d / 'hardware.json').read_text()), PROFILE)
        self.assertIn('Manual review required for inactive CPU', (d / 'assessment.txt').read_text())
        with self.assertRaises(FileExistsError):
            self.attempt('valid')
        self.assertFalse(self.calls)
        for name in ('run', 'compare', 'tools', 'large', 'projects'):
            self.fail = name
            with self.assertRaisesRegex(ValueError, name + ' exited 4'):
                self.attempt(name)
            self.assertEqual(len(self.calls), 5)
            self.assertEqual((self.out / (name + '.log')).read_text(), 'workload diagnostics')

    def test_reference_commands_require_approved_console(self):
        with patch.dict(os.environ, RUNNER_ENVIRONMENT='github-hosted'), self.assertRaises(ValueError):
            self.attempt('hosted')
        for args in PROBES:
            with self.subTest(args=args), patch.dict(self.probes, {args: 'unknown'}), self.assertRaises(ValueError):
                self.attempt(args[-1].replace('/', '_'))
            self.assertFalse(self.calls)
        self.profile.write_text(json.dumps(dict(PROFILE, model='VirtualMac2,1')))
        self.probes['/usr/sbin/sysctl', '-n', 'hw.model'] = 'VirtualMac2,1'
        with self.assertRaises(ValueError):
            self.attempt('vm')
        self.assertFalse(self.calls)

    def test_complete_reports_fresh_and_unique(self):
        for name in self.inputs:
            for fault in ('omit', 'stale'):
                setattr(self, fault, name)
                with self.assertRaises(ValueError):
                    self.attempt(f'{fault}-{name}')
                setattr(self, fault, None)
        self.replace = 'projects'
        with self.assertRaisesRegex(ValueError, 'changed'):
            self.attempt('replaced')
        for text in ('{"a":{"b":0,"b":1}}', '{', '[NaN]', '[1e400]'):
            with self.assertRaises(ValueError):
                collect.decode(text)

    def test_reference_idle_focus(self):
        def fixture(*, host='macos-aarch64', paired=False, percent=.4, **idle):
            report = reports()['run']
            report.update(host=host, paired_launches=paired)
            report['metrics']['idle_cpu_percent'] = percent
            report['idle'].update(idle)
            return json.dumps(report, separators=(',', ':')).encode()

        def validate(data):
            collect.validate('run', collect.decode(data), SHA, 123)

        raw = fixture()
        validate(raw)
        for field in ('active_at_start', 'active_throughout'):
            flag = f',"{field}":true'.encode()
            with self.subTest(missing=field), self.assertRaisesRegex(ValueError, 'idle focus'):
                validate(raw.replace(flag, b''))
            for value in (False, None, 0, 1, 1.0, 'true'):
                with self.subTest(field=field, value=value), self.assertRaisesRegex(ValueError, 'idle focus'):
                    validate(fixture(**{field: value}))
            # Insert the duplicate before a valid value. A last-wins decoder would pass it.
            for first in ('true', 'false'):
                duplicate = f',"{field}":{first}'.encode() + flag
                with self.subTest(field=field, first=first), self.assertRaisesRegex(ValueError, 'duplicate JSON'):
                    validate(raw.replace(flag, duplicate))

        cases = {
            'unknown': raw.replace(b',"active_at_start":true', b'').replace(b',"active_throughout":true', b''),
            'inactive': fixture(active_at_start=False, active_throughout=False),
            'host': fixture(host='macos-x86_64'),
            'baseline': fixture(role='baseline'),
            'paired': fixture(paired=True),
            'revision': fixture(revision='b' * 40),
            'nightly': fixture(run_id=124),
            'duration': fixture(sample_seconds=30),
            'short': fixture(elapsed_seconds=59.99),
            'denominator': fixture(percent=.24 / 61 * 100),
            'limit': fixture(process_cpu_seconds=.30, percent=.5),
            'rounded': fixture(process_cpu_seconds=.30, percent=.4999999999),
        }
        for label, data in cases.items():
            with self.subTest(label=label), self.assertRaisesRegex(ValueError, 'invalid '):
                validate(data)

    def test_complete_reports(self):
        # Three constant 100-query rounds at 2, 3 and 4 ms pool to p50 3 and p99 4.
        valid = reports()['run']
        valid['samples'].update(search_everywhere_p50_ms=[2., 3., 4.],
                                search_everywhere_p99_ms=[2., 3., 4.])
        collect.validate('run', valid, SHA, 123)

        self.inputs['run']['idle']['active_throughout'] = False
        with self.assertRaisesRegex(ValueError, 'run: invalid idle focus'):
            self.attempt('lost-focus')
        for name, report in self.inputs.items():
            path = 'perf-report.json' if name == 'run' else f'perf-{name}.json'
            self.assertEqual((self.out / path).read_text(), json.dumps(report))
            self.assertEqual((self.out / f'{name}.log').read_text(), 'workload diagnostics')
        self.assertEqual((self.out / 'summary.md').read_text(), 'table')
        assessment = (self.out / 'assessment.txt').read_text()
        self.assertIn('run: invalid idle focus', assessment)
        self.assertIn('Manual review required for inactive CPU', assessment)

        cases = [
            ('run', lambda r: r['samples'].update(search_everywhere_p50_ms=[2.] * 3)),
            ('run', lambda r: r['samples'].update(search_everywhere_p50_ms=[3.5] * 3)),
            ('run', lambda r: r['samples'].update(search_everywhere_p99_ms=[3.5] * 3)),
            ('run', lambda r: r['samples'].update(search_everywhere_p99_ms=[40.] * 3)),
            ('run', lambda r: r['samples'].update(analysis_index_cold_ms=[124., 0., 124.])),
            ('run', lambda r: r['samples'].update(analysis_saved_file_ms=[1., 0., 1.])),
            ('run', lambda r: r['idle'].update(revision='b' * 40)),
            ('run', lambda r: r['idle'].update(run_id=124)),
            ('run', lambda r: r['idle'].update(sample_seconds=30)),
            ('run', lambda r: r['idle'].update(process_cpu_seconds=.1)),
            ('run', lambda r: r['samples']['keystroke_ms'].pop()),
            ('run', lambda r: r['samples']['scroll_ms'].pop()),
            ('run', lambda r: r['samples']['cold_start_ms'].pop()),
            ('run', lambda r: r['metrics'].update(keystroke_missed=False)),
            ('tools', lambda r: r.update(budgets_passed=False)),
            ('tools', lambda r: r.update(keystroke_frames=999)),
            ('tools', lambda r: r.pop('scroll_missing_frames')),
            ('tools', lambda r: r.update(scroll_frames=999)),
            ('large', lambda r: r['sessions'].pop()),
            ('large', lambda r: r['sessions'].__setitem__(1, r['sessions'][0])),
            ('large', lambda r: r['sessions'][0]['session'].update(caret=0)),
            ('large', lambda r: r['sessions'][5]['session'].update(left=0)),
            ('large', lambda r: r['sessions'][6]['session']['samples_us'].pop()),
            ('large', lambda r: r['sessions'][7]['session']['samples_us'].__setitem__(0, 9000)),
            ('projects', lambda r: r.update(inactive_sample_seconds=59)),
            ('projects', lambda r: r.update(focused_sample_seconds=0)),
            ('projects', lambda r: r.update(type_servers_after_close=1)),
            ('projects', lambda r: r.update(type_servers_after_pressure=0)),
            ('projects', lambda r: r.update(resumed_server_pid=11)),
            ('projects', lambda r: r['incremental_project_rss_mib'].pop()),
            ('projects', lambda r: r['rss_after_each_project_mib'].__setitem__(3, 145)),
        ]
        for key in self.inputs['run']['metrics']:
            cases.append(('run', lambda r, k=key: r['metrics'].pop(k)))
        for index, (name, mutate) in enumerate(cases):
            with self.subTest(index=index, name=name):
                data = reports()[name]
                mutate(data)
                with self.assertRaises((ValueError, KeyError, TypeError)):
                    collect.validate(name, data, SHA, 123)


if __name__ == '__main__':
    unittest.main(verbosity=2)
