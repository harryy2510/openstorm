#!/usr/bin/env bash
# The run lock: one orchestrator at a time, across any harness.
#
# The lock is the branch `agent-lock` on the remote. Its tip commit's date is
# the heartbeat. A lock is free when the branch is missing, its tip message
# starts with "unlock", or its tip is older than AGENT_LOCK_STALE seconds.
# Every write uses --force-with-lease, so two runs can never both win.
# Releasing pushes a backdated "unlock" commit instead of deleting the branch,
# because some proxies (Claude Code cloud) refuse branch deletion.
#
# Usage: scripts/agent/lock.sh take|beat|release|status [note]
# Safe to call in parallel from one clone (a background beat loop and a beat
# before a merge): a beat that loses to its sibling adopts the sibling's commit.
# One orchestrator per clone: the state files live in the clone's git dir.
# Exit codes: 0 ok, 1 error (network or git), 3 busy, 4 lost (another run
# took the lock: stop working at once).
#
# Env: AGENT_LOCK_REMOTE (default origin), AGENT_LOCK_STALE (default 600),
# AGENT_LOCK_STATE (default <git dir>/agent-lock-sha).

set -uo pipefail

# Lock commits need an identity even on a CI runner with no git config.
export GIT_AUTHOR_NAME=${GIT_AUTHOR_NAME:-openstorm-agent} GIT_AUTHOR_EMAIL=${GIT_AUTHOR_EMAIL:-agent@openstorm.invalid}
export GIT_COMMITTER_NAME=${GIT_COMMITTER_NAME:-openstorm-agent} GIT_COMMITTER_EMAIL=${GIT_COMMITTER_EMAIL:-agent@openstorm.invalid}

remote=${AGENT_LOCK_REMOTE:-origin}
stale=${AGENT_LOCK_STALE:-600}
ref=refs/heads/agent-lock
git_dir=$(git rev-parse --git-common-dir 2>/dev/null) || { echo "lock: not in a git repo" >&2; exit 1; }
state=${AGENT_LOCK_STATE:-$git_dir/agent-lock-sha}
# Every lock commit this clone has pushed since its take. A beat that loses a
# lease race to a parallel beat from the same clone finds the winner here.
# Unlock commits are never listed, so a beat after a release reads as lost.
mine_log=$state.mine

# Prints "<sha>" of the remote lock, or nothing when there is none.
remote_sha() {
  local out
  out=$(git ls-remote "$remote" "$ref") || return 1
  printf '%s' "${out%%[[:space:]]*}"
}

# Fetches the lock commit so its date and message can be read.
fetch_lock() {
  git fetch -q "$remote" "+$ref:refs/agent-lock/remote" 2>/dev/null
}

new_commit() {
  local message=$1 tree
  tree=$(git hash-object -t tree -w /dev/null) || return 1
  if [ "${2:-}" = backdated ]; then
    GIT_AUTHOR_DATE='2000-01-01T00:00:00Z' GIT_COMMITTER_DATE='2000-01-01T00:00:00Z' \
      git -c commit.gpgsign=false commit-tree "$tree" -m "$message"
  else
    git -c commit.gpgsign=false commit-tree "$tree" -m "$message"
  fi
}

# push <new sha> <expected remote sha or empty>
push_lease() {
  git push -q "--force-with-lease=$ref:$2" "$remote" "$1:$ref" 2>/dev/null
}

# The nonce keeps two lock commits made in the same second distinct; without
# it they hash the same and a run that lost the lock could still beat.
# No hostname: the repo is public. Pass a note (harness name) to tell runs apart.
holder_note() {
  printf 'lock pid=%s nonce=%s%s %s' "$$" "$RANDOM" "$RANDOM" "${1:-}"
}

is_mine() { [ -n "$1" ] && [ -f "$mine_log" ] && grep -qx "$1" "$mine_log"; }

cmd=${1:-status}
note=${2:-}

case $cmd in
  status)
    sha=$(remote_sha) || { echo "lock: cannot reach $remote" >&2; exit 1; }
    if [ -z "$sha" ]; then echo "free: no lock"; exit 0; fi
    fetch_lock || { echo "lock: fetch failed" >&2; exit 1; }
    msg=$(git log -1 --format=%s refs/agent-lock/remote)
    age=$(( $(date +%s) - $(git log -1 --format=%ct refs/agent-lock/remote) ))
    if [[ $msg == unlock* ]] || [ "$age" -ge "$stale" ]; then
      echo "free: $sha age=${age}s msg=$msg"
    else
      echo "busy: $sha age=${age}s msg=$msg"
    fi
    ;;

  take)
    sha=$(remote_sha) || { echo "lock: cannot reach $remote" >&2; exit 1; }
    if [ -n "$sha" ]; then
      fetch_lock || { echo "lock: fetch failed" >&2; exit 1; }
      # Lease on the commit whose age was judged, not on the earlier ls-remote.
      sha=$(git rev-parse refs/agent-lock/remote)
      msg=$(git log -1 --format=%s refs/agent-lock/remote)
      age=$(( $(date +%s) - $(git log -1 --format=%ct refs/agent-lock/remote) ))
      # A fresh lock is busy even when this clone wrote it: a second
      # orchestrator in the same clone or a worktree must never get in.
      if [[ $msg != unlock* ]] && [ "$age" -lt "$stale" ]; then
        echo "busy: age=${age}s msg=$msg"
        exit 3
      fi
    fi
    new=$(new_commit "$(holder_note "$note")") || exit 1
    printf '%s\n' "$new" > "$mine_log"
    if push_lease "$new" "$sha" || [ "$(remote_sha)" = "$new" ]; then
      # The second test covers a push that landed but reported an error.
      printf '%s\n' "$new" > "$state"
      echo "taken: $new"
    else
      now=$(remote_sha) || exit 1
      if [ "$now" != "$sha" ]; then echo "busy: another run took the lock first"; exit 3; fi
      echo "lock: push failed" >&2
      exit 1
    fi
    ;;

  beat)
    for _ in 1 2 3; do
      [ -f "$state" ] || { echo "lost: this run does not hold the lock"; exit 4; }
      mine=$(cat "$state")
      new=$(new_commit "$(holder_note "$note")") || exit 1
      printf '%s\n' "$new" >> "$mine_log"
      # Keep the log short; only recent commits can win a race.
      if [ "$(wc -l < "$mine_log")" -gt 200 ]; then tail -n 50 "$mine_log" > "$mine_log.tmp" && mv "$mine_log.tmp" "$mine_log"; fi
      if push_lease "$new" "$mine"; then
        printf '%s\n' "$new" > "$state"
        echo "beat: $new"
        exit 0
      fi
      now=$(remote_sha) || { echo "lock: cannot reach $remote, retry" >&2; exit 1; }
      [ "$now" = "$mine" ] && continue  # nothing moved: a transient push failure
      if is_mine "$now"; then
        # This push landed but reported an error, or a parallel beat from
        # this clone moved the lock first. Either way this run still holds it.
        printf '%s\n' "$now" > "$state"
        echo "beat: $now"
        exit 0
      fi
      rm -f "$state" "$mine_log"
      echo "lost: lock is now $now"
      exit 4
    done
    echo "lock: push failed, retry" >&2
    exit 1
    ;;

  release)
    [ -f "$state" ] || { echo "release: this run does not hold the lock"; exit 0; }
    new=$(new_commit unlock backdated) || exit 1
    for _ in 1 2 3; do
      mine=$(cat "$state" 2>/dev/null) || { echo "released"; exit 0; }
      if push_lease "$new" "$mine"; then
        rm -f "$state" "$mine_log"
        echo "released"
        exit 0
      fi
      # Keep the state file on a network error so release can be retried.
      now=$(remote_sha) || { echo "lock: cannot reach $remote, retry" >&2; exit 1; }
      if [ "$now" = "$new" ]; then rm -f "$state" "$mine_log"; echo "released"; exit 0; fi
      [ "$now" = "$mine" ] && continue
      # A parallel beat from this clone moved the lock: release that commit.
      if is_mine "$now"; then printf '%s\n' "$now" > "$state"; continue; fi
      rm -f "$state" "$mine_log"
      echo "released: another run already holds it"
      exit 0
    done
    echo "lock: release push failed, retry" >&2
    exit 1
    ;;

  *)
    echo "usage: $0 take|beat|release|status [note]" >&2
    exit 2
    ;;
esac
