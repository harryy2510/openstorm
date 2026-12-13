# Gate decision for one PR. Input: {pr, checks, comments, files} as returned
# by the GitHub REST API (see gate.sh). Output: one JSON object.
#
# Only comments from OWNER, MEMBER or COLLABORATOR count, because the repo is
# public and anyone can comment. A verdict counts only for the exact head sha.

def first_line: (. // "") | split("\n")[0] | sub("^\\s+"; "") | sub("\\s+$"; "");
def trusted: [.[] | select(.author_association == "OWNER" or .author_association == "MEMBER" or .author_association == "COLLABORATOR")];
def latest_verdict($kind; $head):
  [.[] | (.body | first_line) as $l
       | select($l | test("^" + $kind + " [A-Z]+ " + $head + "$"))
       | ($l | split(" ")[1])]
  | last;

($required | split(" ") | map(select(length > 0))) as $required_checks
| .pr as $pr
| $pr.head.sha as $head
| (.comments | trusted) as $comments
| ([.checks[]] | group_by(.name) | map(max_by(.id))) as $runs
| ($runs | map(.name)) as $names
| ($required_checks - $names) as $missing
| ([$runs[] | select(.status != "completed") | .name]) as $running
| ([$runs[] | select(.status == "completed" and ((.conclusion // "") | IN("success", "skipped", "neutral") | not)) | .name]) as $failing
| (if ($failing | length) > 0 then "red"
   elif ($running | length) > 0 or ($missing | length) > 0 then "pending"
   else "green" end) as $ci
| ($comments | latest_verdict("REVIEW"; $head)) as $review_word
| ($comments | latest_verdict("PERF"; $head)) as $perf_word
| ([.files[].filename | select(test("^crates/storm-(" + $perf_crates + ")/"))] | length > 0) as $perf_required
| (if $review_word == "APPROVE" then "approve" elif $review_word == "CHANGES" then "changes" else "none" end) as $review
| (if ($perf_required | not) then "not-required"
   elif $perf_word == "OK" then "ok" elif $perf_word == "FAIL" then "fail" else "none" end) as $perf
| ([$comments[] | (.body | first_line) | select(test("^ATTEMPT [0-9]+ "))] | length) as $attempts
| (if $pr.mergeable == true then "yes" elif $pr.mergeable == false then "no" else "unknown" end) as $mergeable
| ([ (if $ci == "red" then "ci red: " + ($failing | join(", ")) else empty end),
     (if $review == "changes" then "review changes" else empty end),
     (if $perf == "fail" then "perf fail" else empty end),
     (if $mergeable == "no" then "merge conflict with main" else empty end) ]) as $blockers
| ([ (if $review == "none" then "start reviewer" else empty end),
     (if $perf == "none" then "start perf guard" else empty end),
     (if $ci == "pending" then "wait for ci" + (if ($missing | length) > 0 then " (missing: " + ($missing | join(", ")) + ")" else "" end) else empty end),
     (if $mergeable == "unknown" then "wait for mergeable" else empty end),
     (if $pr.draft == true then "mark ready for review" else empty end) ]) as $todo
| {
    pr: $pr.number,
    head: $head,
    branch: $pr.head.ref,
    ci: $ci,
    failing: $failing,
    review: $review,
    perf_required: $perf_required,
    perf: $perf,
    mergeable: $mergeable,
    attempts: $attempts,
    decision: (
      if $pr.state != "open" then "CLOSED"
      elif ($pr.head.repo.full_name // "") != $pr.base.repo.full_name then "SKIP"
      elif ([$pr.labels[].name] | index("agent")) == null then "SKIP"
      elif ($blockers | length) > 0 then "FIX"
      elif ($todo | length) == 0 then "MERGE"
      else "WAIT" end),
    reasons: (
      if $pr.state != "open" then ["pr is not open"]
      elif ($pr.head.repo.full_name // "") != $pr.base.repo.full_name then ["head is on a fork; agents never gate fork PRs"]
      elif ([$pr.labels[].name] | index("agent")) == null then ["no agent label"]
      elif ($blockers | length) > 0 then $blockers
      else $todo end)
  }
