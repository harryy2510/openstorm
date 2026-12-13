#!/usr/bin/env bash
# Offline tests for the agent scripts: the gate decision (gate.jq) on recorded
# PR data, gate.sh end to end through a fake gh, and lock.sh against a local
# bare repo. No network.
# Run: bash scripts/agent/test.sh

set -uo pipefail

# Never inherit settings that could point the tests at a real lock or repo.
for v in $(compgen -e | grep -E '^(AGENT_|GIT_)'); do unset "$v"; done

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
real_git=$(command -v git)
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

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# ---------------------------------------------------------------- gate.jq

base="$here/testdata/pr4.json"

result() { # result <jq filter on the base PR> [trusted roles] -> result JSON
  jq "$1" "$base" | jq -c --arg required "linux macos" --arg trusted "${2:-OWNER}" \
    --arg perf_crates "app|editor|syntax|analysis|workspace|perf" -f "$here/gate.jq"
}
gate() { # gate <filter> [trusted] -> "decision|reasons|attempts|handed_off"
  result "$@" | jq -r '"\(.decision)|\(.reasons | join("; "))|\(.attempts)|\(.handed_off)"'
}
field() { # field <filter> <jq expression on the result>
  result "$1" | jq -r "$2"
}

# Replace the comments with owner verdicts for the base PR's head.
keys='.comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                   {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]'
old=f9193e38042b223b275d786be60aa9f39cb7e5ec
other=0123456789abcdef0123456789abcdef01234567

check "recorded PR #4: changes and perf fail" \
  "FIX|review changes; perf fail|0|false" "$(gate .)"
check "both keys at the head merge" \
  "MERGE||0|false" "$(gate "$keys")"
check "verdicts from outsiders are ignored" \
  "WAIT|start reviewer; start perf guard|0|false" \
  "$(gate '.comments = [{author_association: "NONE", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "CONTRIBUTOR", body: ("PERF OK " + .pr.head.sha)}]')"
check "members and collaborators do not count by default" \
  "WAIT|start reviewer; start perf guard|0|false" \
  "$(gate '.comments = [{author_association: "MEMBER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "COLLABORATOR", body: ("PERF OK " + .pr.head.sha)}]')"
check "members count when trusted" \
  "MERGE||0|false" \
  "$(gate '.comments = [{author_association: "MEMBER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]' "OWNER MEMBER")"
check "verdicts for an older head are ignored" \
  "WAIT|start reviewer; start perf guard|0|false" \
  "$(gate ".comments = [{author_association: \"OWNER\", body: \"REVIEW APPROVE $old\"},
                        {author_association: \"OWNER\", body: \"PERF OK $old\"}]")"
check "a short sha does not count" \
  "WAIT|start reviewer; start perf guard|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha[0:7])}]')"
check "whitespace and a body after the verdict line are fine" \
  "MERGE||0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("  REVIEW APPROVE " + .pr.head.sha + "  \n\nLooks good.")},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha + "\n| metric |")}]')"
check "changes after an approval block" \
  "FIX|review changes|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("REVIEW CHANGES " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]')"
check "an approval after changes still blocks" \
  "FIX|review changes|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("REVIEW CHANGES " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]')"
check "perf ok after perf fail still blocks" \
  "FIX|perf fail|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF FAIL " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]')"
check "a malformed CHANGES line for the head still blocks" \
  "FIX|review changes; perf fail|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("**REVIEW CHANGES " + .pr.head.sha[0:7] + "**")},
                        {author_association: "OWNER", body: ("PERF FAIL " + .pr.head.sha + " (see below)")},
                        {author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]')"
check "a lowercase, double-spaced CHANGES line for the head still blocks" \
  "FIX|review changes|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("review  changes: " + .pr.head.sha[0:7])},
                        {author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]')"
check "a malformed APPROVE does not count" \
  "WAIT|start reviewer|0|false" \
  "$(gate '.comments = [{author_association: "OWNER", body: ("**REVIEW APPROVE " + .pr.head.sha + "**")},
                        {author_association: "OWNER", body: ("PERF OK " + .pr.head.sha)}]')"
check "running ci waits" \
  "WAIT|wait for ci|0|false" \
  "$(gate "$keys | .checks[0].status = \"in_progress\" | .checks[0].conclusion = null")"
check "red ci is a fix with the failing check named" \
  "FIX|ci red: linux; review changes; perf fail|0|false" \
  "$(gate '(.checks[] | select(.name == "linux") | .conclusion) = "failure"')"
check "a timed-out check is red" \
  "FIX|ci red: macos|0|false" \
  "$(gate "$keys | (.checks[] | select(.name == \"macos\") | .conclusion) = \"timed_out\"")"
check "a cancelled check is a rerun, not a fix" \
  "WAIT|rerun ci: macos|0|false" \
  "$(gate "$keys | (.checks[] | select(.name == \"macos\") | .conclusion) = \"cancelled\"")"
check "the rerun names the job id" \
  "151115160803" \
  "$(field "$keys | (.checks[] | select(.name == \"macos\") | .conclusion) = \"cancelled\"" '.rerun_job_ids | join(",")')"
check "a missing required check waits" \
  "WAIT|wait for ci (missing: macos)|0|false" \
  "$(gate "$keys | .checks |= map(select(.name != \"macos\"))")"
check "a re-run replaces an older failed run of the same check" \
  "MERGE||0|false" \
  "$(gate "$keys | .checks += [{id: 1, name: \"linux\", status: \"completed\", conclusion: \"failure\"}]")"
check "skipped and neutral checks count as green" \
  "MERGE||0|false" \
  "$(gate "$keys | .checks += [{id: 9, name: \"agent-scripts\", status: \"completed\", conclusion: \"skipped\"}]")"
check "a PR outside the perf crates needs no perf guard" \
  "MERGE||0|false" \
  "$(gate '.files = [{filename: "CLAUDE.md"}, {filename: "crates/storm-buffer/src/lib.rs"}]
           | .comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)}]')"
check "a Cargo.lock change needs the perf guard" \
  "WAIT|start perf guard|0|false" \
  "$(gate '.files = [{filename: "Cargo.lock"}]
           | .comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)}]')"
check "a file renamed out of a perf crate needs the perf guard" \
  "WAIT|start perf guard|0|false" \
  "$(gate '.files = [{filename: "crates/storm-buffer/src/x.rs", previous_filename: "crates/storm-editor/src/x.rs"}]
           | .comments = [{author_association: "OWNER", body: ("REVIEW APPROVE " + .pr.head.sha)}]')"
check "crates come from the changed files, without shared docs" \
  ".github/workflows,Cargo.toml,storm-buffer" \
  "$(field '.files = [{filename: "crates/storm-buffer/src/lib.rs"}, {filename: ".github/workflows/ci.yml"},
                      {filename: "TASKS.md"}, {filename: "Cargo.toml"}, {filename: "crates/storm-buffer/Cargo.toml"}]' \
     '.crates | join(",")')"
check "unknown mergeability waits" \
  "WAIT|wait for mergeable|0|false" "$(gate "$keys | .pr.mergeable = null")"
check "a merge conflict is a fix" \
  "FIX|merge conflict with main|0|false" "$(gate "$keys | .pr.mergeable = false")"
check "a draft is skipped" \
  "SKIP|draft; agents open ready PRs only|0|false" "$(gate "$keys | .pr.draft = true")"
check "fork PRs are skipped" \
  "SKIP|head is on a fork; agents never gate fork PRs|0|false" \
  "$(gate "$keys | .pr.head.repo.full_name = \"someone/openstorm\"")"
check "PRs without the agent label are skipped" \
  "SKIP|no agent label|0|false" "$(gate "$keys | .pr.labels = []")"
check "a PR against another base is skipped" \
  "SKIP|base is not main|0|false" "$(gate "$keys | .pr.base.ref = \"release\"")"
check "a blocked PR is skipped" \
  "SKIP|blocked; see the BLOCKED comment|0|false" \
  "$(gate '.comments += [{author_association: "OWNER", body: "BLOCKED T3\nreason"}]')"
check "closed PRs are reported" \
  "CLOSED|pr is not open|0|false" "$(gate "$keys | .pr.state = \"closed\"")"
check "attempts count distinct handed-off heads, from the owner only" \
  "FIX|review changes; perf fail|2|true" \
  "$(gate ".comments += [{author_association: \"OWNER\", body: (\"ATTEMPT 1 T3 \" + .pr.head.sha + \"\\nitems\")},
                          {author_association: \"OWNER\", body: (\"ATTEMPT 1 T3 \" + .pr.head.sha)},
                          {author_association: \"OWNER\", body: \"ATTEMPT 2 PR4 $other\"},
                          {author_association: \"OWNER\", body: \"ATTEMPT 3 T3 short\"},
                          {author_association: \"NONE\", body: \"ATTEMPT 4 T3 $old\"}]")"
check "a REBASE for the head counts as handed off but not as an attempt" \
  "FIX|merge conflict with main|0|true" \
  "$(gate "$keys | .pr.mergeable = false | .comments += [{author_association: \"OWNER\", body: (\"REBASE \" + .pr.head.sha)}]")"

# ---------------------------------------------------------------- gate.sh

mkdir -p "$tmp/bin"
cat > "$tmp/bin/gh" <<'EOF'
#!/usr/bin/env bash
# Fake gh: serves one recorded PR from $FAKE_GH_DATA and logs every call.
[ "$1" = api ] || exit 2
shift
method=GET args=() path=
while [ $# -gt 0 ]; do
  case $1 in
    -X) method=$2; shift 2 ;;
    -f) args+=("$2"); shift 2 ;;
    *) path=$1; shift ;;
  esac
done
echo "$method $path ${args[*]}" >> "$FAKE_GH_LOG"
if [ -n "${FAKE_GH_FAIL:-}" ] && [[ $path == *"$FAKE_GH_FAIL"* ]]; then echo "HTTP 502" >&2; exit 1; fi
if [ -n "${FAKE_GH_HTML:-}" ] && [[ $path == *"$FAKE_GH_HTML"* ]]; then echo "<html>bad gateway</html>"; exit 0; fi
page=1
[[ $path =~ [?\&]page=([0-9]+) ]] && page=${BASH_REMATCH[1]}
first() { if [ "$page" = 1 ]; then jq -c "$1" "$FAKE_GH_DATA"; else echo "$2"; fi; }
case $path in
  */merge) echo '{"sha":"merged0","merged":true}' ;;
  */pulls/*/files*) first '.files' '[]' ;;
  */pulls/*) jq -c '.pr' "$FAKE_GH_DATA" ;;
  */check-runs*) first '{check_runs: .checks}' '{"check_runs":[]}' ;;
  */comments*) first '.comments' '[]' ;;
  *) exit 1 ;;
esac
EOF
chmod +x "$tmp/bin/gh"

head4=$(jq -r '.pr.head.sha' "$base")
jq "$keys | .checks += [{id: 7, name: \"agent-scripts\", status: \"completed\", conclusion: \"success\"}]" \
  "$base" > "$tmp/ready.json"
jq "$keys" "$base" > "$tmp/no-agent-scripts.json"

gate_sh() { # gate_sh <data file> <args...> -> "exit:<code> <first output line> puts:<merge calls>"
  local data=$1 out code
  shift
  : > "$tmp/gh.log"
  PATH="$tmp/bin:$PATH" AGENT_REPO=o/r FAKE_GH_DATA=$data FAKE_GH_LOG=$tmp/gh.log \
    "$here/gate.sh" "$@" > "$tmp/gate.out" 2>/dev/null
  code=$?
  out=$(head -1 "$tmp/gate.out")
  printf 'exit:%s %s puts:%s' "$code" "$out" "$(grep -c '^PUT' "$tmp/gh.log")"
}

check "gate.sh merges a ready PR pinned to its head" \
  "exit:0 merged: merged0 puts:1" "$(gate_sh "$tmp/ready.json" 4 --merge)"
check "the merge call carries the head sha" \
  "PUT repos/o/r/pulls/4/merge merge_method=squash sha=$head4" "$(grep '^PUT' "$tmp/gh.log")"
check "gate.sh refuses to merge a PR that is not ready" \
  "exit:5 not merged: decision=FIX reasons=review changes; perf fail puts:0" "$(gate_sh "$base" 4 --merge)"
check "agent-scripts is required by default" \
  "decision=WAIT" "$(PATH="$tmp/bin:$PATH" AGENT_REPO=o/r FAKE_GH_DATA=$tmp/no-agent-scripts.json \
    FAKE_GH_LOG=$tmp/gh.log "$here/gate.sh" 4 | grep '^decision=')"
check "a failed files page stops gate.sh before any merge" \
  "exit:1  puts:0" "$(FAKE_GH_FAIL=/files gate_sh "$tmp/ready.json" 4 --merge)"
check "a failed comments page stops gate.sh before any merge" \
  "exit:1  puts:0" "$(FAKE_GH_FAIL=/comments gate_sh "$tmp/ready.json" 4 --merge)"
check "a non-JSON page stops gate.sh before any merge" \
  "exit:1  puts:0" "$(FAKE_GH_HTML=/check-runs gate_sh "$tmp/ready.json" 4 --merge)"
check "a bad PR number is a usage error" "exit:2  puts:0" "$(gate_sh "$base" abc)"

# A huge diff and a long thread must not hit the argument size limit.
jq '.files[0].patch = ("x" * 200000)
    | .comments += [range(20) | {author_association: "NONE", body: ("y" * 10000)}]' \
  "$tmp/ready.json" > "$tmp/huge.json"
check "a PR with a 200 KB diff and 200 KB of comments still merges" \
  "exit:0 merged: merged0 puts:1" "$(gate_sh "$tmp/huge.json" 4 --merge)"

remote_repo() { # remote_repo <origin url> -> the owner/name gate.sh calls
  git init -q "$tmp/remote-$1-repo"
  git -C "$tmp/remote-$1-repo" remote add origin "$2"
  : > "$tmp/gh.log"
  (cd "$tmp/remote-$1-repo" && PATH="$tmp/bin:$PATH" FAKE_GH_DATA=$tmp/ready.json FAKE_GH_LOG=$tmp/gh.log \
    "$here/gate.sh" 4 >/dev/null 2>&1)
  head -1 "$tmp/gh.log" | sed -E 's|^GET repos/([^/]+/[^/]+)/.*|\1|'
}
check "an https remote with a token names the repo" "o/r" "$(remote_repo token https://x-access-token:abc@github.com/o/r.git)"
check "an ssh:// remote names the repo" "o/r" "$(remote_repo ssh ssh://git@github.com/o/r.git)"
check "an scp-style remote names the repo" "o/r" "$(remote_repo scp git@github.com:o/r)"

# ---------------------------------------------------------------- lock.sh

git init -q --bare "$tmp/remote.git"
for run in a b; do
  git init -q "$tmp/$run"
  git -C "$tmp/$run" remote add origin "$tmp/remote.git"
done

# A git that pushes, then reports an error anyway (a dropped connection).
mkdir -p "$tmp/gitwrap"
cat > "$tmp/gitwrap/git" <<EOF
#!/usr/bin/env bash
"$real_git" "\$@"
code=\$?
if [ "\${FAKE_PUSH_ERROR:-}" = 1 ] && [ "\$1" = push ]; then exit 128; fi
exit \$code
EOF
chmod +x "$tmp/gitwrap/git"

lock() { # lock <run> <args...> -> "exit:<code> <first word of output>"
  local run=$1 out code
  shift
  out=$(cd "$tmp/$run" && PATH="$tmp/gitwrap:$PATH" "$here/lock.sh" "$@" 2>/dev/null)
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
check "a releases again" "exit:0 released" "$(lock a release)"
check "take succeeds when the push lands but reports an error" "exit:0 taken" "$(FAKE_PUSH_ERROR=1 lock a take)"
check "beat succeeds when the push lands but reports an error" "exit:0 beat" "$(FAKE_PUSH_ERROR=1 lock a beat)"
check "the lock is really held after those errors" "exit:3 busy" "$(lock b take)"
check "release succeeds when the push lands but reports an error" "exit:0 released" "$(FAKE_PUSH_ERROR=1 lock a release)"
check "the lock is really free after that release" "exit:0 free" "$(lock b status)"

lock a take >/dev/null
check "a second take from the holder's own clone is busy" "exit:3 busy" "$(lock a take)"
git -C "$tmp/a" commit -q --allow-empty -m base 2>/dev/null ||
  git -C "$tmp/a" -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -q --allow-empty -m base
git -C "$tmp/a" worktree add -q --detach "$tmp/a-wt" 2>/dev/null
check "a take from a worktree of the holder's clone is busy" "exit:3 busy" "$(lock a-wt take)"
check "the holder still beats" "exit:0 beat" "$(lock a beat)"

parallel() { # parallel <run> <cmd1> <cmd2> -> "<exit1> <exit2>"
  (cd "$tmp/$1" && "$here/lock.sh" "$2" >/dev/null 2>&1; echo $? > "$tmp/p1") &
  (cd "$tmp/$1" && "$here/lock.sh" "$3" >/dev/null 2>&1; echo $? > "$tmp/p2") &
  wait
  echo "$(cat "$tmp/p1") $(cat "$tmp/p2")"
}
ok=0
for _ in 1 2 3 4 5 6 7 8 9 10; do
  r=$(parallel a beat beat)
  remote=$(git -C "$tmp/a" ls-remote origin refs/heads/agent-lock | cut -f1)
  [ "$r" = "0 0" ] && [ "$(cat "$tmp/a/.git/agent-lock-sha")" = "$remote" ] && ok=$((ok + 1))
done
check "parallel beats from one clone both succeed and agree with the remote" "10" "$ok"
ok=0
for _ in 1 2 3 4 5 6 7 8 9 10; do
  lock a take >/dev/null
  parallel a beat release >/dev/null
  [ "$(lock b status)" = "exit:0 free" ] && ok=$((ok + 1))
done
check "a release racing a beat from one clone leaves the lock free" "10" "$ok"

printf '%s passed, %s failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ]
