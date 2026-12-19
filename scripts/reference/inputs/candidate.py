#!/usr/bin/env python3
"""Locate public CI logs for T66. Inspect individual test results before accepting a candidate."""

import argparse
import json
import re
import subprocess
import sys

from resolve import REPO, items, named, positive, require, snapshot, successful


WORKSPACE = 'Run cargo test --locked --workspace'
REQUIRED = {
    'linux': (WORKSPACE, 'JavaScript debug adapter stdio smoke test'),
    'macos': (
        WORKSPACE,
        'Verify the Mac Nightly bundle',
        'packaged_debug and packaged_debug_stop',
        'tsgolint_archive and reject_tsgolint_package',
        'packaged_lint and packaged_lint_failure',
    ),
}


def collect(sha):
    require(re.fullmatch(r'[0-9a-f]{40}', sha), 'expected a full lowercase commit SHA')
    before = snapshot(sha)
    run, attempt = before['ci_run_id'], before['ci_attempt']
    jobs = items(f'actions/runs/{run}/attempts/{attempt}/jobs?per_page=100', 'jobs')
    ids = set()
    for job in jobs:
        require(job['head_sha'] == sha and positive(job['run_id']) == run
                and positive(job['run_attempt']) == attempt, 'wrong CI job origin')
        ids.add(positive(job['id']))
    require(len(ids) == len(jobs), 'duplicate CI job ID')

    links = {}
    for platform, names in REQUIRED.items():
        job = named(jobs, platform)
        successful(job, platform)
        url = f"https://github.com/{REPO}/actions/runs/{run}/job/{job['id']}"
        steps = job['steps']
        numbers = {positive(step['number']) for step in steps}
        require(len(numbers) == len(steps), f'duplicate step number in {platform}')
        logs = {}
        for name in names:
            step = named(steps, name)
            successful(step, f'{platform} {name}')
            logs[name] = f"{url}#step:{step['number']}:1"
        links[platform] = {'url': url, 'steps': logs}

    require(snapshot(sha) == before, 'published inputs changed during log collection')
    return {'sha': sha, 'ci_run_id': run, 'ci_attempt': attempt, 'jobs': links}


def main(sha):
    try:
        print(json.dumps(collect(sha), indent=2))
    except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.CalledProcessError) as error:
        sys.exit(f'Cannot locate candidate logs: {error}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('sha')
    main(parser.parse_args().sha)
