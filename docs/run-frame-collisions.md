# Which source does a Run frame mean?

The Linux **Run frame evidence** step records Node 24.24.0 and its full V8 version, the head, tested commit, supplying main and run attempt. Each JSON row pairs a CallSite's fields with its own rendered text. The tests use script names as data and never fetch a URL or consult the filesystem.

[V8's formatter](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L864-L897) adds the async prefix and parentheses around a named call's location. [Run](https://github.com/harryy2510/openstorm/blob/7c5e36e8e8b107797d3557a3c09ffb216d45c15a/crates/storm-run/src/session.rs#L248-L264) receives a line of text with the usual indentation and `at ` marker. It has no CallSite fields. It trims the line, removes the marker, splits a closing wrapper at the first opening parenthesis and takes the last two colon fields as coordinates.

## Evidence for the DM

- **run_frame_collision** checks `render (preview/v2).draw (a)b.mjs:2:9)`. With function `render (preview/v2).draw`, the source is `a)b.mjs`. With function `render`, the source is `preview/v2).draw (a)b.mjs`. Both yield the same bytes. The current first split gives the longer source.
- The anonymous source `render (preview/v2).draw (https://example.org/start.mjs` yields what looks like an incomplete named frame at 2:9. The complete named control has just one more closing parenthesis and source `https://example.org/start.mjs`.
- **run_async_collision** checks an anonymous await in `file:///project/main.mjs` against a synchronous script named `async file:///project/main.mjs`. The same ambiguity holds for `https://example.org/start.mjs` and `async https://example.org/start.mjs`. Run currently retains the prefix on these unwrapped lines. A synchronous function named `async` has a parenthesized location.

[D31](DECISIONS.md#d31-choose-one-source-from-a-run-frame-2026-12-21) records the DM’s choice. Select once from syntax, with no filesystem fallback. These checks do not change navigation or clear any blocked review.

Retain [T201's review](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922017166). Expect exactly `a)b.mjs`, frame true and (1, 8), reject the missing close, and preserve the complete named HTTPS URL during syntax extraction. Keep the async marker specific to frames and preserve a function named `async`.

Retain [T203's decoy cases](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919222735). At 2:9 the async file frame must open the canonical module at (1, 8) and the async HTTPS frame must leave the tab and caret unchanged, even with both literal cwd decoys. Without `at `, both literal paths must open their own files. T203 still needs T201, T202 and T204, all earlier assertions and mounted child coverage.

## Receiver and alias controls for #248

The Linux step prints the actual Node and V8 versions alongside the evidence. The [T209 baseline](https://github.com/harryy2510/openstorm/actions/runs/50883920436/job/157062400257#step:17:1) used Node 24.24.0 and V8 13.6.233.17-node.66. For each new case, compare the first CallSite with the first default stack frame from a second identical call after restoring the hook. The JSON `line` retains all four leading spaces. The expected UTF-8 lines at 2:9 are

```text
    at render(preview/v2).draw (https://example.org/start.mjs:2:9)
    at render(preview/v2).draw (a)b.mjs:2:9)
    at render(preview/v2).draw [as draw[0]] (https://example.org/start.mjs:2:9)
    at render(preview/v2).draw (https://example.org/start.mjs:2:9
```

- **run_receiver_group** checks the first two lines. The type is `render(preview/v2)`, function and method are each `draw`, and the call is not top-level. The files are `https://example.org/start.mjs` and `a)b.mjs`.
- **run_receiver_alias** replaces the property with `draw[0]`. Only the method field changes from the first case. [V8 prints the alias literally](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L843-L849). The last line comes from a top-level script named `render(preview/v2).draw (https://example.org/start.mjs` with null type, function and method. Adding one closing byte must give the first line.

Retain [#248’s selection checks](https://github.com/harryy2510/openstorm/pull/248#issuecomment-7926462525) for the attached group and nested async variant. Borrow the exact complete URL for resolver rejection or the exact `a)b.mjs` for navigation. Reject the missing close before resolution. Keep the separator and literal path controls. T214 still needs T212, T213 and T202. The T203 prerequisites and mounted clicks above remain separate.
