#!/usr/bin/env bash
# Prints the merge gate state of one agent PR and the next action.
#
# Usage: scripts/agent/gate.sh <pr> [--merge | --json | --dump]
#   (default)  key=value lines, ending with decision= and reasons=
#   --json     the decision as JSON
#   --dump     the raw API input (to build a test case in testdata/)
#   --merge    squash-merge if and only if the decision is MERGE, pinned to the
#              head sha so a late push cannot slip in
#
# decision: MERGE (all keys present), FIX (send back to an Implementer with
# the reasons), WAIT (do the listed todo items, then check again), SKIP (not
# an agent PR, or a fork), CLOSED.
#
# Env: AGENT_REPO (owner/name, default from the origin remote),
# AGENT_REQUIRED_CHECKS (default "linux macos"),
# AGENT_PERF_CRATES (default "app|editor|syntax|analysis|workspace|perf").

set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
n=${1:?usage: gate.sh <pr> [--merge|--json|--dump]}
mode=${2:-}

if [ -n "${AGENT_REPO:-}" ]; then
  repo=$AGENT_REPO
else
  url=$(git remote get-url origin)
  repo=${url#https://github.com/}
  repo=${repo#git@github.com:}
  repo=${repo%.git}
fi

# Fetches every page of a list endpoint and prints one JSON array.
# Usage: paged <path> [jq path to the array inside each page]
paged() {
  local path=$1 inner=${2:-.} page=1 all='[]' chunk count sep
  case $path in *\?*) sep='&' ;; *) sep='?' ;; esac
  while :; do
    chunk=$(gh api "$path${sep}per_page=100&page=$page" --jq "$inner")
    count=$(jq 'length' <<<"$chunk")
    all=$(jq -s 'add' <(printf '%s' "$all") <(printf '%s' "$chunk"))
    [ "$count" -lt 100 ] && break
    page=$((page + 1))
  done
  printf '%s' "$all"
}

pr=$(gh api "repos/$repo/pulls/$n")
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
  --arg required "${AGENT_REQUIRED_CHECKS:-linux macos}" \
  --arg perf_crates "${AGENT_PERF_CRATES:-app|editor|syntax|analysis|workspace|perf}" \
  -f "$here/gate.jq" <<<"$input")

case $mode in
  --json)
    printf '%s\n' "$result"
    ;;
  --merge)
    decision=$(jq -r '.decision' <<<"$result")
    if [ "$decision" != MERGE ]; then
      jq -r '"not merged: decision=\(.decision) reasons=\(.reasons | join("; "))"' <<<"$result"
      exit 5
    fi
    gh api -X PUT "repos/$repo/pulls/$n/merge" -f merge_method=squash -f sha="$head" \
      --jq '"merged: \(.sha)"'
    ;;
  "")
    jq -r 'to_entries[] | "\(.key)=\(.value | if type == "array" then join("; ") else tostring end)"' <<<"$result"
    ;;
  *)
    echo "unknown mode: $mode" >&2
    exit 2
    ;;
esac
