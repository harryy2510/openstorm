#!/usr/bin/env python3
"""Collect one private Actions attempt using T87's verified executables and trusted profile."""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys

from reports import validate


def require(ok, message):
    if not ok:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), 'duplicate JSON field')
    return obj


def finite(value):
    number = float(value)
    require(math.isfinite(number), 'nonfinite JSON value')
    return number


def decode(data):
    return json.loads(data, object_pairs_hook=unique, parse_float=finite, parse_constant=finite)


def probe(*args):
    return subprocess.check_output(args, text=True, timeout=30).strip()


def hardware(profile):
    require(os.getenv('GITHUB_ACTIONS') == 'true' and os.getenv('RUNNER_ENVIRONMENT') == 'self-hosted',
            'requires a self-hosted Actions job')
    require(probe('/usr/bin/uname', '-s') == 'Darwin', 'requires macOS')
    actual = {
        'model': probe('/usr/sbin/sysctl', '-n', 'hw.model'),
        'chip': probe('/usr/sbin/sysctl', '-n', 'machdep.cpu.brand_string'),
        'arch': probe('/usr/bin/uname', '-m'),
        'macos': probe('/usr/bin/sw_vers', '-productVersion'),
    }
    require(actual == profile, 'hardware or macOS differs from the approved profile')
    require(actual['arch'] == 'arm64' and re.fullmatch(r'Apple M[1-9]\d*( Pro| Max)?', actual['chip'])
            and re.fullmatch(r'Mac(BookPro|BookAir)?\d+,\d+', actual['model'])
            and re.fullmatch(r'\d+\.\d+(\.\d+)?', actual['macos']), 'unknown MacBook profile')
    # Recent desktops and notebooks both have MacNN,N identifiers. Require the built-in battery.
    require('InternalBattery-' in probe('/usr/bin/pmset', '-g', 'batt'), 'no internal battery')
    require(os.getuid() != 0 and probe('/usr/bin/stat', '-f', '%u', '/dev/console') == str(os.getuid())
            and probe('/bin/launchctl', 'managername') == 'Aqua', 'no active graphical console')
    return actual


def commands(perf, app, tsc, revision, nightly, out):
    gate = ['--budgets', 'gate']
    idle = ['--idle-secs', '60']
    for name in ('run', 'compare', 'tools', 'large', 'projects'):
        if name == 'compare':
            yield name, [perf, name, '--report', out / 'perf-report.json', '--require-idle',
                         *gate, '--summary', out / 'summary.md'], out / 'summary.md'
            continue
        report = out / ('perf-report.json' if name == 'run' else f'perf-{name}.json')
        args = [perf, name, '--app', app, '--out', report, '--work', out / 'work' / name]
        if name == 'run':
            args += ['--revision', revision, '--run-id', str(nightly), *idle]
        else:
            args += gate
        if name == 'projects':
            args += ['--typescript', tsc, *idle]
        yield name, args, report


def read_new(path, start):
    info = path.lstat()
    require(path.is_file() and not path.is_symlink() and info.st_nlink == 1
            and info.st_mtime_ns >= start and info.st_size > 0, f'stale or invalid {path.name}')
    return path.read_bytes()


def collect(perf, app, revision, nightly_run_id, profile, out):
    require(re.fullmatch('[a-f0-9]{40}', revision) and 0 < nightly_run_id < 2**64,
            'expected a full SHA and positive Nightly run ID')
    out = out.absolute()
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    bundle = app.absolute() / 'Contents'
    executable = bundle / 'MacOS/openstorm'
    tsc = bundle / 'Resources/typescript/lib/tsc'
    perf = perf.absolute()
    require(app.name == 'OpenStorm.app' and perf.name == 'storm-perf', 'unexpected input names')
    for binary in (perf, executable, tsc):
        require(binary.is_file() and not binary.is_symlink() and os.access(binary, os.X_OK),
                f'missing executable {binary.name}')
    actual = hardware(decode(profile.read_bytes()))
    (out / 'hardware.json').write_text(json.dumps(actual, indent=2) + '\n')
    env = {k: os.environ[k] for k in ('HOME', 'PATH', 'TMPDIR', 'USER', 'LANG') if k in os.environ}
    env['OPENSTORM_TYPESCRIPT7'] = str(tsc)
    digests = {}
    failures = []
    for name, args, output in commands(perf, executable, tsc, revision, nightly_run_id, out):
        # A failed gate must not suppress the other workloads or erase their diagnostics.
        try:
            require(not os.path.lexists(output), f'preexisting {output.name}')
            with (out / f'{name}.log').open('xb') as log:
                # Use the filesystem clock, which can trail wall time on Linux.
                start = os.fstat(log.fileno()).st_mtime_ns
                result = subprocess.run(args, cwd=out, env=env, stdout=log, stderr=subprocess.STDOUT)
            if result.returncode:
                failures.append(f'{name} exited {result.returncode}')
            data = read_new(output, start)
            digests[output] = hashlib.sha256(data).digest()
            if name != 'compare':
                validate(name, decode(data), revision, nightly_run_id)
        except (ValueError, KeyError, TypeError, OSError, OverflowError) as error:
            failures.append(f'{name}: {error}')
    for path, digest in digests.items():
        require(hashlib.sha256(read_new(path, 0)).digest() == digest, f'{path.name} changed')
    note = 'Manual review required for inactive CPU against the approximate zero target.'
    with (out / 'assessment.txt').open('x') as assessment:
        print(note, *failures, sep='\n', file=assessment)
    print(note)
    require(not failures, '\n'.join(failures))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ('perf', 'app', 'profile', 'out'):
        parser.add_argument('--' + flag, type=Path, required=True)
    parser.add_argument('--revision', required=True)
    parser.add_argument('--nightly-run-id', type=int, required=True)
    try:
        collect(**vars(parser.parse_args()))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'reference: {error}')
