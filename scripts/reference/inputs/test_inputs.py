"""Offline GitHub responses and ZIPs for the reference resolver."""

import hashlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import candidate
from resolve import resolve


SHA = 'a' * 40
REPO = 'harryy2510/openstorm'
ZIP = 'OpenStorm-macos-arm64.zip'
CI = f'actions/workflows/ci.yml/runs?event=push&branch=main&head_sha={SHA}'
NIGHTLY = f'actions/workflows/nightly.yml/runs?event=push&branch=main&head_sha={SHA}'
JOBS = 'actions/runs/22/attempts/2/jobs'
CI_JOBS = 'actions/runs/11/attempts/2/jobs?per_page=100'
ARTIFACTS = 'actions/runs/11/artifacts'
ASSETS = 'releases/44/assets'
RELEASE = 'releases/tags/nightly'
MAIN = 'git/ref/heads/main'
TAG = 'git/ref/tags/nightly'
APP = 'releases/assets/55'
TOOLS = 'actions/artifacts/33/zip'


def archive(name):
    data = io.BytesIO()
    with zipfile.ZipFile(data, 'w') as bundle:
        bundle.writestr(name, 'fixture')
    return data.getvalue()


def checksum(data):
    return 'sha256:' + hashlib.sha256(data).hexdigest()


def run(file, number):
    repo = dict(full_name=REPO, id=1, fork=False)
    return dict(id=number, path=f'.github/workflows/{file}', repository=repo,
                head_repository=repo.copy(), event='push', head_branch='main', head_sha=SHA,
                run_attempt=2, status='completed', conclusion='success')


class FakeGitHub:
    def __init__(self):
        self.downloads = {TOOLS: archive('storm-perf'), APP: archive('OpenStorm.app/Contents/MacOS/openstorm')}
        self.ci = run('ci.yml', 11)
        self.nightly = run('nightly.yml', 22)
        self.step = dict(name='Publish nightly prerelease', status='completed', conclusion='success',
                         started_at='2026-12-15T10:00:00Z', completed_at='2026-12-15T10:00:10Z')
        self.job = dict(name='macos', run_id=22, head_sha=SHA, run_attempt=2, steps=[self.step],
                        status='completed', conclusion='success')
        self.artifact = dict(id=33, name='macos-binaries', expired=False, digest=checksum(self.downloads[TOOLS]),
                             workflow_run=dict(id=11, head_sha=SHA, head_branch='main',
                                               repository_id=1, head_repository_id=1))
        self.asset = dict(id=55, name=ZIP, state='uploaded', created_at='2026-12-15T10:00:06Z',
                          digest=checksum(self.downloads[APP]))
        self.data = {
            CI: [dict(total_count=1, workflow_runs=[self.ci])],
            NIGHTLY: [dict(total_count=1, workflow_runs=[self.nightly])],
            JOBS: [dict(total_count=1, jobs=[self.job])],
            ARTIFACTS: [dict(total_count=2, artifacts=[dict(name='perf-report')]),
                        dict(total_count=2, artifacts=[self.artifact])],
            RELEASE: dict(id=44, draft=False, prerelease=True, tag_name='nightly',
                          body=f'Built from {SHA}. Download {ZIP} for Apple silicon and unzip it.'),
            ASSETS: [[dict(name='other')], [self.asset]],
            MAIN: dict(ref='refs/heads/main', object=dict(type='commit', sha=SHA)),
            TAG: dict(ref='refs/tags/nightly', object=dict(type='commit', sha=SHA)),
        }
        self.calls = []
        self.download_flags = {}
        self.move = lambda: None
        self.fail = None

    def request(self, args, *, stdout=None, check=True, timeout=None):
        assert args[:6] == ['gh', 'api', '--hostname', 'github.com', '--method', 'GET']
        assert args[6].startswith(f'repos/{REPO}/') and check
        path = args[6].split('/', 3)[3]
        self.calls.append(path)
        if path == self.fail:
            raise subprocess.CalledProcessError(1, args)
        if path in self.downloads:
            self.download_flags[path] = args[7:]
            stdout.write(self.downloads[path])
            if path == APP:
                self.move()
            return subprocess.CompletedProcess(args, 0)
        data = self.data[path]
        if path == CI_JOBS:
            self.move()
        assert args[7:] == (['--paginate', '--slurp'] if isinstance(data, list) else [])
        return subprocess.CompletedProcess(args, 0, stdout=json.dumps(data).encode())


def candidate_api():
    api = FakeGitHub()

    def job(name, number, steps):
        return dict(name=name, id=number, head_sha=SHA, run_id=11, run_attempt=2,
                    status='completed', conclusion='success',
                    steps=[dict(name=label, number=index, status='completed', conclusion='success')
                           for index, label in steps])

    api.linux = job('linux', 101, [
        (9, 'Run cargo test --locked --workspace'),
        (17, 'JavaScript debug adapter stdio smoke test'),
    ])
    api.mac = job('macos', 202, [
        (6, 'Run cargo test --locked --workspace'),
        (9, 'Verify the Mac Nightly bundle'),
        (25, 'packaged_debug and packaged_debug_stop'),
        (26, 'tsgolint_archive and reject_tsgolint_package'),
        (27, 'packaged_lint and packaged_lint_failure'),
    ])
    api.mac['steps'].append(dict(name="Main's binaries", number=10,
                                 status='completed', conclusion='skipped'))
    api.other = job('agent-scripts', 303, [])
    api.data[CI_JOBS] = [dict(total_count=3, jobs=[api.mac, api.other]),
                         dict(total_count=3, jobs=[api.linux])]
    return api


class Candidate(unittest.TestCase):
    def invoke(self, api, output, sha=SHA):
        with patch('subprocess.run', side_effect=api.request), patch('sys.stdout', output):
            candidate.main(sha)

    def rejected(self, api, sha=SHA):
        output = io.StringIO()
        with self.assertRaises(SystemExit) as failure:
            self.invoke(api, output, sha)
        self.assertTrue(failure.exception.code)
        self.assertEqual(output.getvalue(), '')

    def test_candidate_steps(self):
        api = candidate_api()
        output = io.StringIO()
        self.invoke(api, output)
        linux = 'https://github.com/harryy2510/openstorm/actions/runs/11/job/101'
        mac = 'https://github.com/harryy2510/openstorm/actions/runs/11/job/202'
        self.assertEqual(json.loads(output.getvalue()), {
            'sha': SHA, 'ci_run_id': 11, 'ci_attempt': 2,
            'jobs': {
                'linux': {'url': linux, 'steps': {
                    'Run cargo test --locked --workspace': linux + '#step:9:1',
                    'JavaScript debug adapter stdio smoke test': linux + '#step:17:1',
                }},
                'macos': {'url': mac, 'steps': {
                    'Run cargo test --locked --workspace': mac + '#step:6:1',
                    'Verify the Mac Nightly bundle': mac + '#step:9:1',
                    'packaged_debug and packaged_debug_stop': mac + '#step:25:1',
                    'tsgolint_archive and reject_tsgolint_package': mac + '#step:26:1',
                    'packaged_lint and packaged_lint_failure': mac + '#step:27:1',
                }},
            },
        })
        self.assertEqual(api.calls.count(CI_JOBS), 1)
        self.assertEqual(api.download_flags, {})

    def test_candidate_stale(self):
        for change in (lambda a: a.ci.update(run_attempt=3),
                       lambda a: a.asset.update(id=56),
                       lambda a: a.data[MAIN]['object'].update(sha='b' * 40),
                       lambda a: setattr(a, 'fail', TAG)):
            api = candidate_api()
            api.move = lambda: change(api)
            self.rejected(api)
            self.assertIn(CI_JOBS, api.calls)

    def test_candidate_mixed(self):
        for sha in ('main', SHA[:7], SHA + '&page=2'):
            api = candidate_api()
            self.rejected(api, sha)
            self.assertEqual(api.calls, [])
        for field, value in [('head_sha', 'b' * 40), ('run_id', 22), ('run_attempt', 1)]:
            for job in ('linux', 'mac', 'other'):
                with self.subTest(field=field, job=job):
                    api = candidate_api()
                    getattr(api, job)[field] = value
                    self.rejected(api)
        for change in (lambda a: a.data[CI_JOBS][1].update(total_count=4),
                       lambda a: a.mac.update(id=101),
                       lambda a: a.linux['steps'][0].update(number=17),
                       lambda a: a.mac['steps'][1].update(number=False),
                       lambda a: setattr(a, 'fail', CI_JOBS)):
            api = candidate_api()
            change(api)
            self.rejected(api)

    def test_candidate_skipped(self):
        for platform, count in [('linux', 2), ('mac', 5)]:
            for index in [None, *range(count)]:
                for case in ('missing', 'duplicate', 'skipped', 'failure', 'in_progress'):
                    with self.subTest(platform=platform, step=index, case=case):
                        api = candidate_api()
                        job = getattr(api, platform)
                        row = job if index is None else job['steps'][index]
                        if case == 'missing':
                            row['name'] += ' extra'
                        elif case == 'duplicate':
                            if index is None:
                                pages = api.data[CI_JOBS]
                                pages[1]['jobs'].append(dict(row, id=404))
                                for page in pages:
                                    page['total_count'] = 4
                            else:
                                job['steps'].append(dict(row, number=99))
                        elif case == 'in_progress':
                            row['status'] = case
                        else:
                            row['conclusion'] = case
                        self.rejected(api)


class Inputs(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name) / 'candidate'

    def fetch(self, api, sha=SHA):
        with patch('subprocess.run', side_effect=api.request):
            resolve(sha, self.out)

    def test_download_media_types(self):
        api = FakeGitHub()
        self.fetch(api)
        self.assertEqual(api.download_flags, {
            TOOLS: [],
            APP: ['-H', 'Accept: application/octet-stream'],
        })

    def test_exact_inputs(self):
        api = FakeGitHub()
        self.fetch(api)
        self.assertEqual({p.name for p in self.out.iterdir()}, {'manifest.json', ZIP, 'macos-binaries.zip'})
        self.assertEqual((self.out / 'macos-binaries.zip').read_bytes(), api.downloads[TOOLS])
        self.assertEqual((self.out / ZIP).read_bytes(), api.downloads[APP])
        self.assertEqual(json.loads((self.out / 'manifest.json').read_text()), {
            'repository': REPO, 'repository_id': 1, 'sha': SHA, 'ci_run_id': 11, 'ci_attempt': 2,
            'nightly_run_id': 22, 'nightly_attempt': 2, 'release_id': 44, 'artifact_id': 33,
            'asset_id': 55, 'artifact_digest': checksum(api.downloads[TOOLS]),
            'asset_digest': checksum(api.downloads[APP]),
            'notes_sha256': hashlib.sha256(api.data[RELEASE]['body'].encode()).hexdigest(),
        })
        for path in api.data:
            self.assertEqual(api.calls.count(path), 2)
            self.assertLess(api.calls.index(path), api.calls.index(TOOLS))
            self.assertIn(path, api.calls[api.calls.index(APP) + 1:])
        with self.assertRaises(FileExistsError):
            self.fetch(api)

    def rejected(self, api, sha=SHA):
        with self.assertRaises((ValueError, KeyError, subprocess.CalledProcessError)):
            self.fetch(api, sha)
        self.assertFalse(self.out.exists())

    def test_reject_inputs(self):
        for sha in ('main', SHA[:7], 'z' * 40, SHA + '&page=2'):
            self.rejected(FakeGitHub(), sha)
        for case, mutate in {
            'fork': lambda a: a.ci['head_repository'].update(full_name='fork/openstorm', fork=True),
            'foreign repository': lambda a: a.nightly['repository'].update(id=42),
            'PR': lambda a: a.ci.update(event='pull_request'),
            'workflow': lambda a: a.nightly.update(path='.github/workflows/ci.yml'),
            'branch': lambda a: a.ci.update(head_branch='topic'),
            'revision': lambda a: a.nightly.update(head_sha='b' * 40),
            'failed CI': lambda a: a.ci.update(conclusion='failure'),
            'failed Nightly': lambda a: a.nightly.update(conclusion='failure'),
            'skipped job': lambda a: a.job.update(conclusion='skipped'),
            'skipped step': lambda a: a.step.update(conclusion='skipped'),
            'missing step': lambda a: a.job.update(steps=[]),
            'old attempt': lambda a: a.job.update(run_attempt=1),
            'unpublished': lambda a: a.asset.update(created_at='2026-12-14T10:00:00Z'),
            'unrelated artifact': lambda a: a.artifact['workflow_run'].update(id=12),
            'expired': lambda a: a.artifact.update(expired=True),
            'not uploaded': lambda a: a.asset.update(state='new'),
            'draft': lambda a: a.data[RELEASE].update(draft=True),
            'not prerelease': lambda a: a.data[RELEASE].update(prerelease=False),
            'missing asset': lambda a: a.data[ASSETS].pop(),
            'missing artifact': lambda a: a.artifact.update(name='other'),
            'duplicate asset': lambda a: a.data[ASSETS].append([a.asset]),
            'duplicate artifact': lambda a: a.data[ARTIFACTS][0].update(artifacts=[a.artifact]),
            'missing digest': lambda a: a.artifact.pop('digest'),
            'bad digest': lambda a: a.asset.update(digest=''),
            'corrupt CI': lambda a: a.downloads.update({TOOLS: b'corrupt'}),
            'corrupt Nightly': lambda a: a.downloads.update({APP: b'corrupt'}),
            'wrong main': lambda a: a.data[MAIN]['object'].update(sha='b' * 40),
            'wrong tag': lambda a: a.data[TAG]['object'].update(sha='b' * 40),
            'wrong notes': lambda a: a.data[RELEASE].update(body=f'previous build {SHA}'),
        }.items():
            with self.subTest(case=case):
                api = FakeGitHub()
                mutate(api)
                self.rejected(api)
        for path in (CI, NIGHTLY, JOBS, ARTIFACTS, RELEASE, ASSETS, MAIN, TAG, TOOLS, APP):
            with self.subTest(failed_request=path):
                api = FakeGitHub()
                api.fail = path
                self.rejected(api)

    def test_reject_inputs_moving_during_download(self):
        for case, change in {
            'same SHA and digest, replacement asset': lambda a: a.asset.update(id=56),
            'same SHA, changed digest': lambda a: a.asset.update(digest=checksum(b'new')),
            'different CI artifact': lambda a: a.artifact.update(id=34),
            'moved tag': lambda a: a.data[TAG]['object'].update(sha='b' * 40),
            'new main': lambda a: a.data[MAIN]['object'].update(sha='b' * 40),
            'edited notes': lambda a: a.data[RELEASE].update(body=f'Built from {SHA}. Changed'),
            'late API failure': lambda a: setattr(a, 'fail', TAG),
        }.items():
            with self.subTest(case=case):
                api = FakeGitHub()
                api.move = lambda: change(api)
                self.rejected(api)
                self.assertIn(APP, api.calls)


if __name__ == '__main__':
    unittest.main(verbosity=2)
