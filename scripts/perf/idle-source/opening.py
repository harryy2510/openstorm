"""Bind the one-shot private control to the reviewed opening event."""
import json
import os
from pathlib import Path
import re

import measure
from transport import ORDER
from wake import need

REPO = "harryy2510/openstorm"


def initial(env, event):
    pr = event["pull_request"]
    head = env["REVIEWED_SOURCE"]
    run = env["GITHUB_RUN_ID"]
    image = env["ImageVersion"]
    approvals = [line for line in (pr.get("body") or "").splitlines()
                 if line.startswith("Independent GO ")]
    need(env["GITHUB_EVENT_NAME"] == "pull_request" and event["action"] == "opened"
         and env["GITHUB_REPOSITORY"] == pr["head"]["repo"]["full_name"]
         == pr["base"]["repo"]["full_name"] == REPO
         and pr["head"]["ref"] == "agent/T138-wake-transport" and pr["base"]["ref"] == "main"
         and env["GITHUB_RUN_ATTEMPT"] == "1" and env["RUNNER_ENVIRONMENT"] == "github-hosted"
         and env["RUNNER_OS"] == "macOS" and env["RUNNER_ARCH"] == "ARM64"
         and re.fullmatch("[0-9.]{1,40}", image) and re.fullmatch("[0-9]{1,20}", run)
         and re.fullmatch("[0-9a-f]{40}", head) and head == env["CHECKED_HEAD"] == pr["head"]["sha"]
         and approvals == ["Independent GO " + head],
         "invalid opening")
    return dict(head=head, run=run, attempt=1, image=image, platform="macOS ARM64",
                scheduled=list(ORDER), observed=[], patches=[], attribution="open",
                status="unsupported", reason="control incomplete")


def save(report):
    content = json.dumps(report, indent=2)
    need(len(content) <= 4096, "report limit")
    tmp = measure.REPORT.with_suffix(".tmp")
    tmp.write_text(content)
    tmp.replace(measure.REPORT)


def start():
    return initial(os.environ, json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes()))


if __name__ == "__main__":
    os.umask(0o077)
    save(start())
