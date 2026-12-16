"""Hosted CI only. No Mac, network, archives or credentials from outside this test."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile, ZipInfo

import reference as ref

SHA = 'a' * 40
ENV = dict(GITHUB_RUN_ID='123', GITHUB_RUN_ATTEMPT='2', GITHUB_SHA='b' * 40,
           HELPER_SHA='c' * 40, GITHUB_REPOSITORY='private/openstorm-reference')
PLIST = dict(CFBundleIdentifier='io.github.harryy2510.openstorm', CFBundleExecutable='openstorm',
             CFBundlePackageType='APPL')
TEMPLATE = ref.HERE / 'private.yml.template'


def template():
    # Use the Ubuntu runner's Ruby standard library rather than installing a parser.
    raw = subprocess.check_output(['ruby', '-ryaml', '-rjson', '-e',
                                   'puts JSON.generate(YAML.safe_load(File.read(ARGV[0])))', TEMPLATE])
    return json.loads(raw)


class Workflow(unittest.TestCase):
    def test_private_only(self):
        doc = template()
        self.assertEqual(set(doc), {'name', 'on', 'permissions', 'jobs'})
        self.assertEqual(doc['permissions'], {'contents': 'read'})
        self.assertEqual(list(doc['on']), ['workflow_dispatch'])
        self.assertEqual(list(doc['on']['workflow_dispatch']['inputs']), ['candidate'])
        self.assertEqual(list(doc['jobs']), ['reference'])
        job = doc['jobs']['reference']
        self.assertEqual(set(job), {'if', 'runs-on', 'steps', 'timeout-minutes'})
        self.assertEqual(job['runs-on'], {'group': 'openstorm-reference', 'labels': 'openstorm-macbook'})
        context = dict(event_name='workflow_dispatch', repository='REPLACE_ORG/openstorm-reference',
                       ref='refs/heads/main', ref_protected=True, actor_id='7416971',
                       actor='harryy2510', triggering_actor='harryy2510')
        context.update({'event.repository.private': True, 'event.repository.visibility': 'private',
                        'event.repository.default_branch': 'main'})

        def schedule(values):
            for clause in job['if'].split(' && '):
                field, value = clause.split(' == ')
                self.assertTrue(field.startswith('github.'))
                if values[field[7:]] != (True if value == 'true' else value.strip("'")):
                    return False
            return True

        self.assertTrue(schedule(context))
        for field in context:
            bad = {**context, field: False if context[field] is True else 'other'}
            self.assertFalse(schedule(bad), field)
        for event in ('pull_request', 'pull_request_target', 'push'):
            self.assertFalse(schedule(dict(context, event_name=event)))
        checkout, prepare, resolve, measure, upload, receipt = job['steps']
        self.assertEqual(checkout, {'id': 'helpers', 'uses': 'actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1',
                                    'with': {'ref': '0' * 40, 'persist-credentials': False}})
        self.assertIn('mktemp -d', prepare['run'])
        self.assertEqual(resolve['env'], {'GH_TOKEN': '${{ secrets.OPENSTORM_READ }}', 'SHA': '${{ inputs.candidate }}'})
        self.assertEqual(resolve['run'].strip().splitlines(), ['test -n "$GH_TOKEN"',
                         'python3 scripts/reference/inputs/resolve.py "$SHA" "$ROOT/inputs"'])
        self.assertEqual(measure['env'], {'HELPER_SHA': '${{ steps.helpers.outputs.commit }}',
                                          'SHA': '${{ inputs.candidate }}'})
        self.assertEqual(measure['run'], 'python3 scripts/reference/reference.py "$SHA" "$ROOT"')
        self.assertEqual(json.dumps(doc).count('secrets.'), 1)
        self.assertEqual(json.dumps(doc).count('inputs.'), 2)

    def test_evidence_upload_receipt(self):
        upload, receipt = template()['jobs']['reference']['steps'][-2:]
        self.assertEqual(upload, {'id': 'upload', 'if': "always() && steps.prepare.outcome == 'success'",
            'uses': 'actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9', 'with': {
                'name': 'reference-${{ github.run_id }}-${{ github.run_attempt }}',
                'path': '${{ env.ROOT }}/evidence', 'if-no-files-found': 'error'}})
        self.assertEqual(receipt['if'], 'always()')
        self.assertEqual(receipt['env'], {'UPLOAD': '${{ steps.upload.outcome }}',
            'RECEIPT': '${{ steps.upload.outputs.artifact-id }}',
            'DIGEST': '${{ steps.upload.outputs.artifact-digest }}'})
        self.assertNotIn('continue-on-error', receipt)
        for override in ({}, {'UPLOAD': 'failure'}, {'RECEIPT': ''}, {'DIGEST': ''}):
            env = dict(UPLOAD='success', RECEIPT='123', DIGEST='a' * 64)
            result = subprocess.run(['bash', '-ec', receipt['run']], env={**env, **override})
            self.assertEqual(result.returncode == 0, not override)


def archive(path, entries):
    with ZipFile(path, 'w') as z:
        for name, mode, data in entries:
            member = ZipInfo(name)
            member.external_attr = mode << 16
            z.writestr(member, data)


# This contract belongs to the test. A production omission must leave it intact.
COLLECTOR = {name: f'diagnostic for {name}'.encode() for name in (
    'hardware.json', 'summary.md', 'assessment.txt',
    'perf-report.json', 'perf-tools.json', 'perf-large.json', 'perf-projects.json',
    'run.log', 'compare.log', 'tools.log', 'large.log', 'projects.log',
    'work/projects/projects.log', 'work/tools/111-22/tool_type.log', 'work/tools/111-22/tool_scroll.log',
    'work/run/pr/startup.log', 'work/run/pr/open.log', 'work/run/pr/type.log', 'work/run/pr/scroll.log',
    *(f'work/run/pr/{name}-{n}.log' for n in range(3) for name in ('search', 'analysis', 'find-in-files')),
    'work/large/5242880-false-type.log', 'work/large/5242880-false-horizontal.log',
    'work/large/5242880-true-type.log', 'work/large/5242880-true-vertical.log',
    'work/large/104857600-false-type.log', 'work/large/104857600-false-vertical.log',
    'work/large/104857600-true-type.log', 'work/large/104857600-true-vertical.log',
)}


def checksum(data):
    return 'sha256:' + hashlib.sha256(data).hexdigest()


class Attempt(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.ci = [('openstorm', 0o100755, b'wrong'), ('storm-perf', 0o100755, b'harness')]
        self.app = [('OpenStorm.app/', 0o40755, b''),
                    ('OpenStorm.app/Contents/Info.plist', 0o100644, plistlib.dumps(PLIST)),
                    ('OpenStorm.app/Contents/MacOS/openstorm', 0o100755, b'nightly'),
                    ('OpenStorm.app/Contents/Resources/typescript/lib/tsc', 0o100755, b'tsc')]
        self.app.extend(('OpenStorm.app/Contents/Resources/' + name, 0o100644, b'resource')
                        for name in ('typescript/LICENSE', 'typescript/lib/lib.d.ts',
                                     'js-debug/LICENSE', 'js-debug/src/flatSessionLauncher.js'))
        self.measured = False
        self.omit = self.bad_arch = None
        self.fail_sign = self.fail_gate = False

    def mock_run(self, args, **kwargs):
        self.assertTrue(kwargs['check'])
        if args[0] == '/usr/bin/plutil':
            self.assertEqual(args[1:], ['-lint', self.root / 'verified/OpenStorm.app/Contents/Info.plist'])
            return
        app = self.root / 'verified/OpenStorm.app'
        if args[0] == '/usr/bin/codesign':
            self.assertEqual(args[1:], ['--verify', '--deep', '--strict', app])
            if self.fail_sign:
                raise subprocess.CalledProcessError(1, args)
            return
        self.measured = True
        perf = self.root / 'verified/storm-perf'
        out = self.root / 'results'
        self.assertEqual(args[1:], [ref.HERE / 'measure/collect.py', '--perf', perf, '--app', app,
                         '--revision', SHA, '--nightly-run-id', '101', '--profile',
                         ref.HERE / 'profile.json', '--out', out])
        self.assertEqual(perf.read_bytes(), b'harness')
        self.assertEqual((app / ref.MAIN).read_bytes(), b'nightly')
        self.assertFalse((perf.parent / 'openstorm').exists())
        kwargs['stdout'].write('collector log')
        for name, data in COLLECTOR.items():
            if name != self.omit:
                path = out / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
        if self.fail_gate:
            raise subprocess.CalledProcessError(1, args)

    def arch(self, args, **kwargs):
        self.assertEqual(args[:2], ['/usr/bin/lipo', '-archs'])
        return 'x86_64' if args[-1].name == self.bad_arch else 'arm64\n'

    def attempt(self, ci=None, app=None, env=None, **changes):
        self.root = Path(tempfile.mkdtemp(dir=self.base))
        self.measured = False
        inputs = self.root / 'inputs'
        inputs.mkdir()
        self.evidence = self.root / 'evidence'
        self.evidence.mkdir()
        archive(inputs / ref.CI, ci if ci is not None else self.ci)
        archive(inputs / ref.NIGHTLY, app if app is not None else self.app)
        manifest = dict(sha=SHA, repository='harryy2510/openstorm', nightly_run_id=101,
                        repository_id=91, ci_run_id=99, ci_attempt=1, artifact_id=100, nightly_attempt=1,
                        release_id=102, asset_id=103, notes_sha256='e' * 64,
                        artifact_digest=checksum((inputs / ref.CI).read_bytes()),
                        asset_digest=checksum((inputs / ref.NIGHTLY).read_bytes()))
        (inputs / 'manifest.json').write_text(json.dumps({**manifest, **changes}))
        with patch.dict(os.environ, {**ENV, **(env or {})}, clear=True), \
             patch.object(subprocess, 'run', self.mock_run), patch.object(subprocess, 'check_output', self.arch):
            ref.attempt(SHA, self.root)

    def reject(self, **args):
        with self.assertRaises((ValueError, KeyError, OSError, subprocess.CalledProcessError, plistlib.InvalidFileException)):
            self.attempt(**args)
        self.assertFalse(self.measured)

    def test_verified_bundle(self):
        for name in ('../escape', '/absolute', 'OpenStorm.app/../x', 'OpenStorm.app/a\\b',
                     'OpenStorm.app/./x', 'OpenStorm.app/contents/info.plist'):
            self.reject(app=self.app + [(name, 0o100644, b'x')])
        self.reject(app=self.app + [('OpenStorm.app/link', stat.S_IFLNK | 0o777, b'../')])
        self.reject(ci=[self.ci[0], ('storm-perf', 0o120777, b'openstorm')])
        self.reject(ci=self.ci + [('other', 0o100755, b'other')])
        for field in ('artifact_digest', 'asset_digest', 'sha'):
            self.reject(**{field: 'wrong'})
        self.reject(ci_run_id=0)
        self.reject(env={'HELPER_SHA': ''})
        for key in ('GH_TOKEN', 'GITHUB_TOKEN'):
            self.reject(env={key: 'must not reach measurement'})
        for item in self.app[1:]:
            self.reject(app=[entry for entry in self.app if entry != item])
        for data in (b'bad', plistlib.dumps(dict(PLIST, CFBundleIdentifier='other'))):
            self.reject(app=[self.app[0], (*self.app[1][:2], data), *self.app[2:]])
        for self.bad_arch in ('storm-perf', 'openstorm', 'tsc'):
            self.reject()
        self.bad_arch = None
        self.fail_sign = True
        self.reject()

    def test_evidence_upload(self):
        self.attempt()
        index = json.loads((self.evidence / 'attempt.json').read_text())
        self.assertTrue(index['passed'])
        self.assertEqual((index['candidate'], index['reference_run_id'], index['attempt']), (SHA, '123', '2'))
        self.assertEqual(index['executables'], {'storm-perf': checksum(b'harness'),
                         'OpenStorm.app/Contents/MacOS/openstorm': checksum(b'nightly')})
        expected = {**COLLECTOR, 'manifest.json': (self.root / 'inputs/manifest.json').read_bytes(),
                    'reference.log': b'collector log'}
        self.assertEqual(index['files'], {name: checksum(data) for name, data in expected.items()})
        for name, data in expected.items():
            self.assertEqual((self.evidence / name).read_bytes(), data, name)
        for self.omit in COLLECTOR:
            with self.subTest(missing=self.omit), self.assertRaisesRegex(ValueError, 'missing evidence'):
                self.attempt()
        self.omit = None
        self.fail_gate = True
        with self.assertRaises(subprocess.CalledProcessError):
            self.attempt()
        self.assertFalse(json.loads((self.evidence / 'attempt.json').read_text())['passed'])
        self.assertEqual((self.evidence / 'projects.log').read_bytes(), COLLECTOR['projects.log'])
        self.assertIn('CalledProcessError', (self.evidence / 'reference.log').read_text())


if __name__ == '__main__':
    unittest.main(verbosity=2)
