"""Join T84 to T86 on the isolated Mac. Publish only the evidence directory."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import stat
import subprocess
import sys
import traceback
import unicodedata
from zipfile import ZipFile

HERE = Path(__file__).resolve().parent
APP = 'OpenStorm.app'
MAIN = 'Contents/MacOS/openstorm'
TSC = 'Contents/Resources/typescript/lib/tsc'
NIGHTLY = 'OpenStorm-macos-arm64.zip'
CI = 'macos-binaries.zip'
REQUIRED = ('hardware.json', 'perf-report.json', 'perf-tools.json', 'perf-large.json',
            'perf-projects.json', 'summary.md', 'assessment.txt', 'run.log', 'compare.log',
            'tools.log', 'large.log', 'projects.log')


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as src:
        for chunk in iter(lambda: src.read(1 << 20), b''):
            h.update(chunk)
    return 'sha256:' + h.hexdigest()


def regular(path, empty=False):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and (empty or info.st_size),
            f'invalid file {path}')
    return path


def unpack(archive, dest, ci):
    # Never restore links, attributes, device nodes or arbitrary executable bits.
    seen = set()
    with ZipFile(archive) as z:
        require(len(z.filelist) <= 4096 and sum(i.file_size for i in z.filelist) <= 1 << 30,
                'archive too large')
        for i in z.infolist():
            name = i.filename.removesuffix('/')
            parts = name.split('/')
            key = unicodedata.normalize('NFD', name).casefold()
            require(i.orig_filename == i.filename and key not in seen and '\\' not in name
                    and ':' not in name and all(p not in ('', '.', '..') for p in parts),
                    'unsafe or duplicate path')
            seen.add(key)
            mode = i.external_attr >> 16
            require((stat.S_ISDIR(mode) if i.is_dir() else stat.S_ISREG(mode))
                    and not i.external_attr & 0x400, 'link or unsupported member')
            if ci:
                require(name in ('openstorm', 'storm-perf') and not i.is_dir(), 'unexpected CI entry')
                if name == 'openstorm':
                    continue
            else:
                require(parts[0] == APP, 'unexpected Nightly entry')
            path = dest / name
            if i.is_dir():
                path.mkdir(parents=True, exist_ok=True)
                continue
            path.parent.mkdir(parents=True, exist_ok=True)
            with z.open(i) as src, path.open('xb') as dst:
                shutil.copyfileobj(src, dst)
            if name in ('storm-perf', f'{APP}/{MAIN}', f'{APP}/{TSC}'):
                require(mode & 0o111, 'missing execute permission')
                path.chmod(0o755)
    if ci:
        require(seen == {'openstorm', 'storm-perf'}, 'incomplete CI artifact')


def verify(inputs, manifest, dest):
    dest.mkdir(mode=0o700)
    for name, field in ((CI, 'artifact_digest'), (NIGHTLY, 'asset_digest')):
        archive = regular(inputs / name)
        require(digest(archive) == manifest[field], 'archive changed')
        unpack(archive, dest, name == CI)
    app = dest / APP
    perf = dest / 'storm-perf'
    plist = regular(app / 'Contents/Info.plist')
    subprocess.run(['/usr/bin/plutil', '-lint', plist], check=True)
    info = plistlib.loads(plist.read_bytes())
    require(info['CFBundleIdentifier'] == 'io.github.harryy2510.openstorm'
            and info['CFBundleExecutable'] == 'openstorm' and info['CFBundlePackageType'] == 'APPL',
            'unexpected bundle identity')
    for resource in ('typescript/LICENSE', 'typescript/lib/lib.d.ts', 'js-debug/LICENSE',
                     'js-debug/src/flatSessionLauncher.js'):
        regular(app / 'Contents/Resources' / resource)
    for exe in (perf, app / MAIN, app / TSC):
        arch = subprocess.check_output(['/usr/bin/lipo', '-archs', regular(exe)], text=True)
        require(arch.strip() == 'arm64', 'expected arm64 executable')
    subprocess.run(['/usr/bin/codesign', '--verify', '--deep', '--strict', app], check=True)
    return perf, app


def save_reports(out, evidence, index):
    missing = []
    paths = [Path(name) for name in REQUIRED]
    base = out / 'work'
    require(not base.is_symlink() and not (base / 'tools').is_symlink(), 'linked work tree')
    tools = [p for p in (base / 'tools').glob('*') if re.fullmatch(r'\d+-\d+', p.name)]
    if len(tools) != 1:
        missing.append('unique tools session')
    paths.extend(Path('work/tools') / d.name / f'tool_{m}.log' for d in tools for m in ('type', 'scroll'))
    paths.append(Path('work/projects/projects.log'))
    labels = ['startup', 'open', 'type', 'scroll']
    labels.extend(f'{name}-{r}' for r in range(3) for name in ('search', 'find-in-files', 'analysis'))
    paths.extend(Path('work/run/pr') / f'{label}.log' for label in labels)
    for size in (100, 5):
        for wrap in ('false', 'true'):
            axis = 'horizontal' if size == 5 and wrap == 'false' else 'vertical'
            for action in ('type', axis):
                paths.append(Path('work/large') / f'{size << 20}-{wrap}-{action}.log')
    for rel in paths:
        try:
            for parent in reversed(rel.parents):
                require(not (out / parent).is_symlink(), 'linked log directory')
            src = regular(out / rel, empty=len(rel.parts) > 1)
            dst = evidence / rel
            dst.parent.mkdir(parents=True, exist_ok=True)
            with src.open('rb') as f, dst.open('xb') as g:
                shutil.copyfileobj(f, g)
            index['files'][str(rel)] = digest(dst)
        except (OSError, ValueError):
            missing.append(str(rel))
    require(not missing, f'missing evidence: {missing}')


def attempt(sha, root):
    inputs, evidence, out = root / 'inputs', root / 'evidence', root / 'results'
    index = dict(candidate=sha, reference_run_id=os.environ['GITHUB_RUN_ID'],
                 attempt=os.environ['GITHUB_RUN_ATTEMPT'], repository=os.environ['GITHUB_REPOSITORY'],
                 workflow=os.environ['GITHUB_SHA'], helpers=os.environ['HELPER_SHA'], files={}, passed=False)
    with (evidence / 'reference.log').open('x') as log:
        try:
            require(re.fullmatch('[a-f0-9]{40}', sha) and not os.getenv('GH_TOKEN')
                    and not os.getenv('GITHUB_TOKEN'), 'invalid SHA or credential in measurement')
            raw = regular(inputs / 'manifest.json').read_bytes()
            manifest = json.loads(raw)
            require(manifest['sha'] == sha and manifest['repository'] == 'harryy2510/openstorm',
                    'wrong resolver manifest')
            for key in ('repository_id', 'ci_run_id', 'ci_attempt', 'artifact_id', 'nightly_run_id',
                        'nightly_attempt', 'release_id', 'asset_id'):
                require(type(manifest[key]) is int and manifest[key] > 0, 'invalid manifest ' + key)
            require(re.fullmatch('[a-f0-9]{64}', manifest['notes_sha256']), 'missing release provenance')
            for key in ('workflow', 'helpers'):
                require(re.fullmatch('[a-f0-9]{40}', index[key]), 'invalid private revision')
            for key in ('reference_run_id', 'attempt'):
                require(re.fullmatch('[1-9][0-9]*', index[key]), 'invalid private attempt')
            (evidence / 'manifest.json').write_bytes(raw)
            index['files']['manifest.json'] = digest(evidence / 'manifest.json')
            perf, app = verify(inputs, manifest, root / 'verified')
            pair = {'storm-perf': perf, f'{APP}/{MAIN}': app / MAIN}
            index['executables'] = {name: digest(path) for name, path in pair.items()}
            require(not os.path.lexists(out), 'stale results')
            try:
                subprocess.run([sys.executable, HERE / 'measure/collect.py', '--perf', perf,
                                '--app', app, '--revision', sha, '--nightly-run-id',
                                str(manifest['nightly_run_id']), '--profile', HERE / 'profile.json',
                                '--out', out], check=True, stdout=log, stderr=subprocess.STDOUT)
            finally:
                require(not out.is_symlink(), 'linked evidence directory')
                save_reports(out, evidence, index)
            require(index['executables'] == {n: digest(regular(p)) for n, p in pair.items()},
                    'measured binary changed')
            index['passed'] = True
        except Exception:
            traceback.print_exc(file=log)
            raise
        finally:
            log.flush()
            index['files']['reference.log'] = digest(evidence / 'reference.log')
            (evidence / 'attempt.json').write_text(json.dumps(index, indent=2) + '\n')


if __name__ == '__main__':
    attempt(sys.argv[1], Path(sys.argv[2]))
