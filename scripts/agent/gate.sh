#!/usr/bin/env bash
# Prints the merge gate state of one agent PR and the next action.
#
# Usage: scripts/agent/gate.sh <pr> [--merge | --json | --dump]
#   (default)  key=value lines, including decision= and reasons=
#   --json     the result as one JSON object
#   --dump     the raw API input (to build a test case in testdata/)
#   --merge    squash-merge if and only if the decision is MERGE, pinned to the
#              head sha so a late push cannot slip in. Beat the lock first.
#
# decision: MERGE (all keys present), FIX (hand back to an Implementer with
# the reasons), WAIT (do the reasons, then check again), SKIP (no agent label,
# a fork, or a draft), CLOSED.
#
# Exit codes: 0 ok, 1 a GitHub call failed (nothing was decided or merged),
# 2 usage, 5 --merge refused because the decision is not MERGE.
#
# Env: AGENT_REPO (owner/name, default from the origin remote),
# AGENT_REQUIRED_CHECKS (default "linux macos agent-scripts"),
# AGENT_PERF_CRATES (default "app|editor|syntax|analysis|workspace|perf"),
# AGENT_TRUSTED (author_association values that count, default "OWNER").

set -euo pipefail
shopt -s inherit_errexit

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
n=${1:-}
mode=${2:-}
[[ $n =~ ^[0-9]+$ ]] || { echo "usage: gate.sh <pr> [--merge|--json|--dump]" >&2; exit 2; }

if [ -n "${AGENT_REPO:-}" ]; then
  repo=$AGENT_REPO
else
  url=$(git remote get-url origin)
  repo=${url#https://github.com/}
  repo=${repo#git@github.com:}
  repo=${repo%.git}
fi

# Calls gh api and fails unless the output is JSON of the expected type.
get() { # get <path> <jq type: object|array> [jq path inside the response]
  local out
  out=$(gh api "$1") || { echo "gate: gh api $1 failed" >&2; return 1; }
  out=$(jq -c "${3:-.}" <<<"$out") || { echo "gate: bad JSON from $1" >&2; return 1; }
  [ "$(jq -r 'type' <<<"$out")" = "$2" ] || { echo "gate: $1 did not return an $2" >&2; return 1; }
  printf '%s' "$out"
}

# Fetches every page of a list endpoint and prints one JSON array.
paged() { # paged <path> [jq path to the array inside each page]
  local path=$1 inner=${2:-.} page=1 all='[]' chunk sep
  case $path in *\?*) sep='&' ;; *) sep='?' ;; esac
  while :; do
    chunk=$(get "$path${sep}per_page=100&page=$page" array "$inner") || return 1
    all=$(jq -c -s 'add' <<<"$all $chunk") || return 1
    [ "$(jq 'length' <<<"$chunk")" -lt 100 ] && break
    page=$((page + 1))
  done
  printf '%s' "$all"
}

pr=$(get "repos/$repo/pulls/$n" object)
head=$(jq -r '.head.sha' <<<"$pr")
checks=$(paged "repos/$repo/commits/$head/check-runs" '.check_runs')
comments=$(paged "repos/$repo/issues/$n/comments")
files=$(paged "repos/$repo/pulls/$n/files")

input=$(jq -n --argjson pr "$pr" --argjson checks "$checks" --argjson comments "$comments" --argjson files "$files" \
  '{pr: $pr, checks: $checks, comments: $comments, files: $files}')

if [ "$mode" = --dump ]; then
  printf '%s\n' "$input"
  exit 0
fi

result=$(jq -c \
  --arg required "${AGENT_REQUIRED_CHECKS:-linux macos agent-scripts}" \
  --arg perf_crates "${AGENT_PERF_CRATES:-app|editor|syntax|analysis|workspace|perf}" \
  --arg trusted "${AGENT_TRUSTED:-OWNER}" \
  -f "$here/gate.jq" <<<"$input")

case $mode in
  --json)
    printf '%s\n' "$result"
    ;;
  --merge)
    if [ "$(jq -r '.decision' <<<"$result")" != MERGE ]; then
      jq -r '"not merged: decision=\(.decision) reasons=\(.reasons | join("; "))"' <<<"$result"
      exit 5
    fi
    out=$(gh api -X PUT "repos/$repo/pulls/$n/merge" -f merge_method=squash -f sha="$head") ||
      { echo "gate: merge call failed" >&2; exit 1; }
    jq -r '"merged: \(.sha)"' <<<"$out"
    ;;
  "")
    jq -r 'to_entries[] | "\(.key)=\(.value | if type == "array" then map(tostring) | join("; ") else tostring end)"' <<<"$result"
    ;;
  *)
    echo "unknown mode: $mode" >&2
    exit 2
    ;;
esac
