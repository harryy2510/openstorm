#!/usr/bin/env bash
# Offline tests for the agent scripts: the gate decision (gate.jq) on recorded
# PR data, and the lock (lock.sh) against a local bare repo. No network.
# Run: bash scripts/agent/test.sh

set -uo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
fail=0
pass=0

check() { # check <name> <expected> <actual>
  if [ "$2" = "$3" ]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    printf 'FAIL %s\n  expected: %s\n  actual:   %s\n' "$1" "$2" "$3"
  fi
}

# ---------------------------------------------------------------- gate.jq

base="$here/testdata/pr4.json"

gate() { # gate <jq filter applied to the base PR> -> "decision|reasons|attempts"
  jq "$1" "$base" | jq -r --arg required "linux macos" \
    --arg perf_crates "app|editor|syntax|analysis|workspace|perf" -f "$here/gate.jq" |
    jq -r '"\(.decision)|\(.reasons | join("; "))|\(.attempts)"'
}

# Verdict comments for the base PR's head, from the owner account.
keys='.comments += [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                    {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]'
old=f9193e38042b223b275d786be60aa9f39cb7e5ec

check "recorded PR #4: changes and perf fail" \
  "FIX|review changes; perf fail|0" "$(gate .)"
check "both keys at the head merge" \
  "MERGE||0" "$(gate "$keys")"
check "verdicts from outsiders are ignored" \
  "WAIT|start reviewer; start perf guard|0" \
  "$(gate '.comments = [{author_association: "NONE", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "CONTRIBUTOR", body: ("PERF OK " + .pr.head.sha)}]')"
check "verdicts for an older head are ignored" \
  "WAIT|start reviewer; start perf guard|0" \
  "$(gate ".comments = [{author_association: \"OWNER\", body: \"REVIEW APPROVE $old\"},
                        {author_association: \"OWNER\", body: \"PERF OK $old\"}]")"
check "a short sha does not count" \
  "WAIT|start reviewer; start perf guard|0" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha[0:7])}]')"
check "whitespace and a body after the verdict line are fine" \
  "MERGE||0" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("  REVIEW APPROVE " + .pr.head.sha + "  \n\nLooks good.")},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha + "\n| metric |")}]')"
check "the latest verdict wins" \
  "FIX|review changes|0" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("REVIEW CHANGES " + .pr.head.sha)}]')"
check "running ci waits" \
  "WAIT|wait for ci|0" \
  "$(gate "$keys | .checks[0].status = \"in_progress\" | .checks[0].conclusion = null")"
check "red ci is a fix with the failing check named" \
  "FIX|ci red: linux; review changes; perf fail|0" \
  "$(gate '(.checks[] | select(.name == "linux") | .conclusion) = "failure"')"
check "a missing required check waits" \
  "WAIT|wait for ci (missing: macos)|0" \
  "$(gate "$keys | .checks |= map(select(.name != \"macos\"))")"
check "a re-run replaces an older failed run of the same check" \
  "MERGE||0" \
  "$(gate "$keys | .checks += [{id: 1, name: \"linux\", status: \"completed\", conclusion: \"failure\"}]")"
check "skipped and neutral checks count as green" \
  "MERGE||0" \
  "$(gate "$keys | .checks += [{id: 9, name: \"agent-scripts\", status: \"completed\", conclusion: \"skipped\"}]")"
check "a PR outside the perf crates needs no perf guard" \
  "MERGE||0" \
  "$(gate '.files = [{filename: "CLAUDE.md"}, {filename: "crates/storm-buffer/src/lib.rs"}]
           | .comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)}]')"
check "unknown mergeability waits" \
  "WAIT|wait for mergeable|0" "$(gate "$keys | .pr.mergeable = null")"
check "a merge conflict is a fix" \
  "FIX|merge conflict with main|0" "$(gate "$keys | .pr.mergeable = false")"
check "a draft waits" \
  "WAIT|mark ready for review|0" "$(gate "$keys | .pr.draft = true")"
check "fork PRs are skipped" \
  "SKIP|head is on a fork; agents never gate fork PRs|0" \
  "$(gate "$keys | .pr.head.repo.full_name = \"someone/openstorm\"")"
check "PRs without the agent label are skipped" \
  "SKIP|no agent label|0" "$(gate "$keys | .pr.labels = []")"
check "closed PRs are reported" \
  "CLOSED|pr is not open|0" "$(gate "$keys | .pr.state = \"closed\"")"
check "attempts are counted from ATTEMPT comments" \
  "FIX|review changes; perf fail|2" \
  "$(gate '.comments += [{author_association: "OWNER", body: "ATTEMPT 1 T3 37c961c\nfindings"},
                         {author_association: "OWNER", body: "ATTEMPT 2 T3 abcdef0"},
                         {author_association: "NONE", body: "ATTEMPT 3 T3 spoofed"}]')"

# ---------------------------------------------------------------- lock.sh

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git init -q --bare "$tmp/remote.git"
for run in a b; do
  git init -q "$tmp/$run"
  git -C "$tmp/$run" remote add origin "$tmp/remote.git"
done

lock() { # lock <run> <args...> -> "exit:<code> <first word of output>"
  local run=$1 out code
  shift
  out=$(cd "$tmp/$run" && "$here/lock.sh" "$@" 2>/dev/null)
  code=$?
  printf 'exit:%s %s' "$code" "${out%%[: ]*}"
}

raw_lock() { # raw_lock <message> [backdated]: a lock written by an older run
  local tree sha
  tree=$(git -C "$tmp/b" hash-object -t tree -w /dev/null)
  if [ "${2:-}" = backdated ]; then
    sha=$(cd "$tmp/b" && GIT_COMMITTER_DATE='2001-01-01T00:00:00Z' GIT_AUTHOR_DATE='2001-01-01T00:00:00Z' \
      git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit-tree "$tree" -m "$1")
  else
    sha=$(cd "$tmp/b" && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit-tree "$tree" -m "$1")
  fi
  git -C "$tmp/b" push -q -f origin "$sha:refs/heads/agent-lock" 2>/dev/null
}

check "status with no lock is free" "exit:0 free" "$(lock a status)"
check "a takes a free lock" "exit:0 taken" "$(lock a take)"
check "b cannot take a fresh lock" "exit:3 busy" "$(lock b take)"
check "status shows busy" "exit:0 busy" "$(lock b status)"
check "a beats" "exit:0 beat" "$(lock a beat)"
check "b takes over a stale lock" "exit:0 taken" "$(AGENT_LOCK_STALE=0 lock b take)"
check "a learns it lost the lock" "exit:4 lost" "$(lock a beat)"
check "a release after losing changes nothing" "exit:0 release" "$(lock a release)"
check "b still holds the lock" "exit:3 busy" "$(lock a take)"
check "b releases" "exit:0 released" "$(lock b release)"
check "an unlock commit reads as free" "exit:0 free" "$(lock a status)"
check "a takes after an unlock" "exit:0 taken" "$(lock a take)"
check "a releases" "exit:0 released" "$(lock a release)"
raw_lock lock
check "a fresh lock from an older run is busy" "exit:3 busy" "$(lock a take)"
raw_lock lock backdated
check "an old lock from an older run is stale" "exit:0 taken" "$(lock a take)"
check "beat without holding is lost" "exit:4 lost" "$(lock b beat)"

printf '%s passed, %s failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
