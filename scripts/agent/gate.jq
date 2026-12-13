# Gate decision for one PR. Input: {pr, checks, comments, files} as returned
# by the GitHub REST API (see gate.sh). Output: one JSON object.
#
# Args: $required (check names that must exist), $perf_crates (regex
# alternation of storm-<x> suffixes), $trusted (author_association values
# whose comments count, space separated; default OWNER, because the repo is
# public and anyone can comment).
#
# A verdict counts only for the exact head sha. Any REVIEW CHANGES or PERF
# FAIL at the head blocks, even if an approval follows it.

def first_line: (. // "") | split("\n")[0] | sub("^\\s+"; "") | sub("\\s+$"; "");
def words: split(" ") | map(select(length > 0));

($required | words) as $required_checks
| ($trusted | words) as $trusted_roles
| .pr as $pr
| $pr.head.sha as $head
| [.comments[] | select(.author_association as $a | $trusted_roles | index($a)) | (.body | first_line)] as $lines
| ([.checks[]] | group_by(.name) | map(max_by(.id))) as $runs
| ($runs | map(.name)) as $names
| ($required_checks - $names) as $missing
| ([$runs[] | select(.status != "completed") | .name]) as $running
| ([$runs[] | select(.status == "completed" and ((.conclusion // "") | IN("cancelled", "stale"))) | {name, id}]) as $rerun
| ([$runs[] | select(.status == "completed" and ((.conclusion // "") | IN("success", "skipped", "neutral", "cancelled", "stale") | not)) | .name]) as $failing
| (if ($failing | length) > 0 then "red"
   elif ($running | length) > 0 or ($missing | length) > 0 or ($rerun | length) > 0 then "pending"
   else "green" end) as $ci
| ([$lines[] | select(test("^REVIEW (APPROVE|CHANGES) " + $head + "$")) | split(" ")[1]]) as $review_words
| ([$lines[] | select(test("^PERF (OK|FAIL) " + $head + "$")) | split(" ")[1]]) as $perf_words
| ([.files[] | .filename, (.previous_filename // empty)]) as $paths
| ([$paths[] | select(test("^crates/storm-(" + $perf_crates + ")/") or test("^Cargo\\.(toml|lock)$"))] | length > 0) as $perf_required
# What the PR edits, for the parallel-safety check. Shared docs that every
# task touches (TASKS.md, docs, skills) are left out; they merge by hand.
| ([$paths[] | if test("^crates/[^/]+/") then capture("^crates/(?<c>[^/]+)/").c
               elif test("^\\.github/workflows/") then ".github/workflows"
               else split("/")[0] end
             | select(IN("TASKS.md", "CLAUDE.md", "AGENTS.md", "README.md", "SPEC.md", "NOTICE", "docs", ".claude") | not)]
   | unique) as $crates
# Fail closed: a blocking verdict that names the head but is malformed
# (bold, trailing text, short sha) still blocks. Approvals must be exact.
| ([$lines[] | select(test("REVIEW\\W+CHANGES"; "i") and (ascii_downcase | contains($head[0:7])))] | length > 0) as $loose_changes
| ([$lines[] | select(test("PERF\\W+FAIL"; "i") and (ascii_downcase | contains($head[0:7])))] | length > 0) as $loose_fail
| (if ($review_words | index("CHANGES")) or $loose_changes then "changes"
   elif ($review_words | index("APPROVE")) then "approve" else "none" end) as $review
| (if ($perf_required | not) then "not-required"
   elif ($perf_words | index("FAIL")) or $loose_fail then "fail"
   elif ($perf_words | index("OK")) then "ok" else "none" end) as $perf
| ([$lines[] | select(test("^ATTEMPT [0-9]+ \\S+ [0-9a-f]{40}$")) | words[3]] | unique) as $attempt_shas
| (if $pr.mergeable == true then "yes" elif $pr.mergeable == false then "no" else "unknown" end) as $mergeable
| ([ (if $ci == "red" then "ci red: " + ($failing | join(", ")) else empty end),
     (if $review == "changes" then "review changes" else empty end),
     (if $perf == "fail" then "perf fail" else empty end),
     (if $mergeable == "no" then "merge conflict with main" else empty end) ]) as $blockers
| ([ (if $review == "none" then "start reviewer" else empty end),
     (if $perf == "none" then "start perf guard" else empty end),
     ($rerun[] | "rerun ci: " + .name),
     (if ($running | length) > 0 or ($missing | length) > 0 then
        "wait for ci" + (if ($missing | length) > 0 then " (missing: " + ($missing | join(", ")) + ")" else "" end)
      else empty end),
     (if $mergeable == "unknown" then "wait for mergeable" else empty end) ]) as $todo
| (if $pr.state != "open" then {d: "CLOSED", r: ["pr is not open"]}
   elif ($pr.head.repo.full_name // "") != $pr.base.repo.full_name then {d: "SKIP", r: ["head is on a fork; agents never gate fork PRs"]}
   elif ([$pr.labels[].name] | index("agent")) == null then {d: "SKIP", r: ["no agent label"]}
   elif $pr.draft == true then {d: "SKIP", r: ["draft; agents open ready PRs only"]}
   elif ($pr.base.ref // "main") != "main" then {d: "SKIP", r: ["base is not main"]}
   elif ([$lines[] | select(startswith("BLOCKED "))] | length) > 0 then {d: "SKIP", r: ["blocked; see the BLOCKED comment"]}
   elif ($blockers | length) > 0 then {d: "FIX", r: $blockers}
   elif ($todo | length) == 0 then {d: "MERGE", r: []}
   else {d: "WAIT", r: $todo} end) as $decision
| {
    pr: $pr.number,
    head: $head,
    branch: $pr.head.ref,
    crates: $crates,
    ci: $ci,
    failing: $failing,
    rerun_job_ids: [$rerun[].id],
    review: $review,
    perf_required: $perf_required,
    perf: $perf,
    mergeable: $mergeable,
    attempts: ($attempt_shas | length),
    handed_off: (($attempt_shas | index($head)) != null or ($lines | index("REBASE " + $head)) != null),
    decision: $decision.d,
    reasons: $decision.r,
    todo: $todo
  }
