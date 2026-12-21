# Which source does a Run frame mean?

The Linux **Run frame evidence** step records Node 24.24.0 and its full V8 version, the head, tested commit, supplying main and run attempt. Each JSON row pairs a CallSite's fields with its own rendered text. The tests use script names as data and never fetch a URL or consult the filesystem.

[V8's formatter](https://github.com/nodejs/node/blob/v24.24.0/deps/v8/src/objects/call-site-info.cc#L864-L897) adds the async prefix and parentheses around a named call's location. [Run](https://github.com/harryy2510/openstorm/blob/7c5e36e8e8b107797d3557a3c09ffb216d45c15a/crates/storm-run/src/session.rs#L248-L264) receives a line of text with the usual indentation and `at ` marker. It has no CallSite fields. It trims the line, removes the marker, splits a closing wrapper at the first opening parenthesis and takes the last two colon fields as coordinates.

## Evidence for the DM

- **run_frame_collision** checks `render (preview/v2).draw (a)b.mjs:2:9)`. With function `render (preview/v2).draw`, the source is `a)b.mjs`. With function `render`, the source is `preview/v2).draw (a)b.mjs`. Both yield the same bytes. The current first split gives the longer source.
- The anonymous source `render (preview/v2).draw (https://example.org/start.mjs` yields what looks like an incomplete named frame at 2:9. The complete named control has just one more closing parenthesis and source `https://example.org/start.mjs`.
- **run_async_collision** checks an anonymous await in `file:///project/main.mjs` against a synchronous script named `async file:///project/main.mjs`. The same ambiguity holds for `https://example.org/start.mjs` and `async https://example.org/start.mjs`. Run currently retains the prefix on these unwrapped lines. A synchronous function named `async` has a parenthesized location.

Which source wins for each identical line? Should the anonymous script that resembles a missing close be excluded? The DM must decide explicitly. These checks do not change navigation or clear either blocked review.

Retain [T201's review](https://github.com/harryy2510/openstorm/pull/237#issuecomment-7922017166). Expect exactly `a)b.mjs`, frame true and (1, 8), reject the missing close, and preserve the complete named HTTPS URL during syntax extraction. Keep the async marker specific to frames and preserve a function named `async`.

Retain [T203's decoy cases](https://github.com/harryy2510/openstorm/pull/229#issuecomment-7919222735). At 2:9 the async file frame must open the canonical module at (1, 8) and the async HTTPS frame must leave the tab and caret unchanged, even with both literal cwd decoys. Without `at `, both literal paths must open their own files. T203 still needs T201, T202 and T204, all earlier assertions and mounted child coverage.
