#!/usr/bin/env bash
# Prints the merge gate state of one agent PR and the next action.
#
# Usage: scripts/agent/gate.sh <pr> [--merge | --json | --dump]
#   (default)  key=value lines, including decision= and reasons=
#   --json     the result as one JSON object
#   --dump     the filtered API input gate.jq reads (for testdata/ cases)
#   --merge    squash-merge if and only if the decision is MERGE, pinned to the
#              head sha so a late push cannot slip in. Beat the lock first.
#
# decision: MERGE (all keys present), FIX (hand back to an Implementer with
# the reasons), WAIT (do the reasons, then check again), SKIP (no agent label,
# a fork, a draft, a base other than main, or a BLOCKED comment), CLOSED.
#
# Exit codes: 0 ok, 1 a GitHub call or the decision failed (nothing was
# decided or merged), 2 usage or environment (bash older than 4.4, no GitHub
# remote), 5 --merge refused because the decision is not MERGE.
#
# Env: AGENT_REPO (owner/name, default from the origin remote),
# AGENT_REQUIRED_CHECKS (default "linux macos agent-scripts"),
# AGENT_PERF_CRATES (default "app|editor|syntax|analysis|workspace|perf"),
# AGENT_TRUSTED (author_association values that count, default "OWNER").

if ((BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 4))); then
  echo "gate: needs bash 4.4 or newer (macOS: brew install bash)" >&2
  exit 2
fi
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
  # https, ssh:// and scp-style remotes, with or without credentials.
  if [[ $url =~ github\.com[:/]+([^/]+)/([^/]+)$ ]]; then
    repo=${BASH_REMATCH[1]}/${BASH_REMATCH[2]%.git}
  else
    echo "gate: origin is not a GitHub remote; set AGENT_REPO=owner/name" >&2
    exit 2
  fi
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

# Keep only the fields gate.jq reads, so a huge diff or thread stays small,
# and combine through files on stdin, never through command-line arguments.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
get "repos/$repo/pulls/$n" object '{number, state, draft, mergeable,
  head: {sha: .head.sha, ref: .head.ref, repo: {full_name: .head.repo.full_name}},
  base: {ref: .base.ref, repo: {full_name: .base.repo.full_name}},
  labels: [.labels[] | {name}]}' > "$work/pr"
head=$(jq -r '.head.sha' "$work/pr")
paged "repos/$repo/commits/$head/check-runs" '.check_runs | map({id, name, status, conclusion})' > "$work/checks"
paged "repos/$repo/issues/$n/comments" 'map({author_association, body: ((.body // "") | split("\n")[0])})' > "$work/comments"
paged "repos/$repo/pulls/$n/files" 'map({filename, previous_filename})' > "$work/files"

input=$(jq -c -s '{pr: .[0], checks: .[1], comments: .[2], files: .[3]}' \
  "$work/pr" "$work/checks" "$work/comments" "$work/files")

if [ "$mode" = --dump ]; then
  printf '%s\n' "$input"
  exit 0
fi

result=$(jq -c \
  --arg required "${AGENT_REQUIRED_CHECKS:-linux macos agent-scripts}" \
  --arg perf_crates "${AGENT_PERF_CRATES:-app|editor|syntax|analysis|workspace|perf}" \
  --arg trusted "${AGENT_TRUSTED:-OWNER}" \
  -f "$here/gate.jq" <<<"$input") || { echo "gate: gate.jq failed" >&2; exit 1; }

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
