#!/usr/bin/env python3
"""Fetch two verified archives for one OpenStorm main commit. Never unpack them."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
from datetime import datetime

REPO = 'harryy2510/openstorm'
NIGHTLY = 'OpenStorm-macos-arm64.zip'


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def positive(value):
    require(type(value) is int and value > 0, 'invalid GitHub ID or attempt')
    return value


def command(path):
    return ['gh', 'api', '--hostname', 'github.com', '--method', 'GET', f'repos/{REPO}/{path}']


def get(path, *flags):
    return json.loads(subprocess.check_output(command(path) + list(flags)))


def items(path, field=None):
    pages = get(path, '--paginate', '--slurp')
    rows = [row for page in pages for row in (page[field] if field else page)]
    if field:
        require(all(p['total_count'] == len(rows) for p in pages), f'incomplete {field}')
    return rows


def unique(rows, label):
    require(len(rows) == 1, f'expected exactly one {label}')
    return rows[0]


def named(rows, name):
    return unique([row for row in rows if row['name'] == name], name)


def successful(row, label):
    require(row['status'] == 'completed' and row['conclusion'] == 'success', f'{label} did not succeed')


def workflow(file, sha):
    path = f'actions/workflows/{file}/runs?event=push&branch=main&head_sha={sha}'
    run = unique(items(path, 'workflow_runs'), file)
    successful(run, file)
    require(run['path'] == f'.github/workflows/{file}' and run['event'] == 'push'
            and run['head_branch'] == 'main' and run['head_sha'] == sha, f'wrong {file} run')
    for key in ('repository', 'head_repository'):
        require(run[key]['full_name'] == REPO and run[key]['fork'] is False
                and positive(run[key]['id']) == run['repository']['id'], 'unexpected repository')
    return positive(run['id']), positive(run['run_attempt']), run['repository']['id']


def publication(run_id, attempt, sha):
    jobs = items(f'actions/runs/{run_id}/attempts/{attempt}/jobs', 'jobs')
    job = named(jobs, 'macos')
    successful(job, 'Nightly job')
    require(job['run_id'] == run_id and job['run_attempt'] == attempt and job['head_sha'] == sha,
            'wrong Nightly job')
    step = named(job['steps'], 'Publish nightly prerelease')
    successful(step, 'publication')
    return step


def timestamp(value):
    return datetime.fromisoformat(value.replace('Z', '+00:00'))


def digest(row):
    value = row['digest']
    require(re.fullmatch(r'sha256:[a-f0-9]{64}', value), 'missing or invalid SHA-256')
    return value


def snapshot(sha):
    ci, ci_attempt, repo_id = workflow('ci.yml', sha)
    nightly, attempt, source_id = workflow('nightly.yml', sha)
    require(source_id == repo_id and ci != nightly, 'workflow identity mismatch')
    step = publication(nightly, attempt, sha)
    artifact = named(items(f'actions/runs/{ci}/artifacts', 'artifacts'), 'macos-binaries')
    origin = artifact['workflow_run']
    require(artifact['expired'] is False and origin['id'] == ci and origin['head_sha'] == sha
            and origin['head_branch'] == 'main' and origin['repository_id'] == repo_id
            and origin['head_repository_id'] == repo_id, 'expired or unrelated CI artifact')

    release = get('releases/tags/nightly')
    release_id = positive(release['id'])
    require(release['tag_name'] == 'nightly' and release['prerelease'] is True
            and release['draft'] is False and release['body'].startswith(f'Built from {sha}. '),
            'wrong Nightly prerelease or build notes')
    asset = named(items(f'releases/{release_id}/assets'), NIGHTLY)
    # publish-nightly.sh can exit successfully without publishing if main moved.
    # A previous archive for the same SHA must not stand in for this attempt.
    require(asset['state'] == 'uploaded' and timestamp(step['started_at'])
            <= timestamp(asset['created_at']) <= timestamp(step['completed_at']),
            'Nightly archive was not uploaded during this publication')
    for ref in ('tags/nightly', 'heads/main'):
        target = get(f'git/ref/{ref}')
        require(target['ref'] == f'refs/{ref}' and target['object']['type'] == 'commit'
                and target['object']['sha'] == sha, f'wrong {ref} commit')
    return {
        'repository': REPO, 'repository_id': repo_id, 'sha': sha,
        'ci_run_id': ci, 'ci_attempt': ci_attempt, 'artifact_id': positive(artifact['id']),
        'artifact_digest': digest(artifact), 'nightly_run_id': nightly, 'nightly_attempt': attempt,
        'release_id': release_id, 'asset_id': positive(asset['id']), 'asset_digest': digest(asset),
        'notes_sha256': hashlib.sha256(release['body'].encode()).hexdigest(),
    }


def download(path, output, expected):
    args = command(path)
    if path.startswith('releases/assets/'):
        args += ['-H', 'Accept: application/octet-stream']
    with output.open('xb') as archive:
        subprocess.run(args, stdout=archive, check=True)
    actual = hashlib.sha256()
    with output.open('rb') as archive:
        for chunk in iter(lambda: archive.read(1024 * 1024), b''):
            actual.update(chunk)
    require(f'sha256:{actual.hexdigest()}' == expected, f'{output.name} digest mismatch')


def resolve(sha, out):
    require(re.fullmatch(r'[0-9a-f]{40}', sha), 'expected a full lowercase commit SHA')
    out.mkdir(mode=0o700)
    try:
        before = snapshot(sha)
        download(f"actions/artifacts/{before['artifact_id']}/zip", out / 'macos-binaries.zip',
                 before['artifact_digest'])
        download(f"releases/assets/{before['asset_id']}", out / NIGHTLY, before['asset_digest'])
        require(snapshot(sha) == before, 'published inputs changed during download')
        (out / 'manifest.json').write_text(json.dumps(before, indent=2) + '\n', encoding='utf-8')
    except BaseException:
        shutil.rmtree(out)
        raise


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('sha')
    parser.add_argument('out', type=Path, help='new directory for both ZIPs and manifest.json')
    args = parser.parse_args()
    try:
        resolve(args.sha, args.out)
    except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.CalledProcessError) as error:
        sys.exit(f'Cannot verify reference inputs: {error}')
