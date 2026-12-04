# Development handoff

## Current task and test scope

This repository's current work is defensive reliability and authorization engineering on locally owned Servo fixtures.
The current task is ordinary crash-recovery and document-lifecycle correctness in the P3.1 document-scope prototype.

- Every fixture uses local files, loopback HTTP, or intercepted local responses.
  There are no third-party targets, credentials, persistence mechanisms, or external services.
- Product dependency pins and the product's security configuration remain unchanged.
  The experimental engine patch applies only to isolated copies of the published Servo packages, never to the installed product configuration.
- Agents must not alter, disable, or circumvent their own execution sandbox.
- Native macOS graphical tests require native graphics and window-server access.
  Run them on the host. If the agent environment lacks that access, complete static checks and leave the graphical execution commands for the owner.
- Process-termination and fault-injection suites are separate, targeted validation tasks.
  Documentation and unrelated edits do not require them. Recovery-logic changes do; see [Focused acceptance checks](#focused-acceptance-checks).

The word "sandbox" has three unrelated meanings in these documents. Do not confuse them:

1. The coding agent's execution environment. Agents must leave it unchanged.
2. Servo's content-process sandbox, an engine process-isolation feature.
   It is disabled only in this local experimental fixture configuration, because the fixture runs unsandboxed content processes on macOS arm64.
   The product's content-process configuration is unchanged.
3. HTML document and iframe sandboxing flags, which restrict a page's origin and scripts.
   The engine patch works to preserve these flags correctly across crash recovery and reload.

## Current baseline

The current checkpoint starts from `31d5f9c`. It implements Next step 8, a crash fixture for a top-level `javascript:` URL result that has a frame of its own. It adds two shared cases in `frames`, `javascript-url-nested-frame-failure` and `javascript-url-nested-frame-history-failure`, and exit and kill variants of each in `processes`. The fixture, the runner, and its tests changed. The engine patch did not (hash `8e266d89…`). See the [nested frame evidence](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json) and [JavaScript URL result with a frame of its own](phase-3-document-scope.md#javascript-url-result-with-a-frame-of-its-own).
The patch was read first. `descendant_browsing_contexts` and the `inside` selection apply only to a frame's history. A top-level result passes `None`, and `handle_panic_in_webview` reads the top-level context's pipelines only, so a frame of the failed document closes with it. Both cases passed on the first run of their checked-in form, with no observation that differs from the step's expectation, so no baseline constant exists.
A host evaluation navigates a source page to a `javascript:` URL whose result holds an `<iframe src>` for a same-site path that the fixture serves. The frame loads and adds no history entry (history length 1, or 2 with a start page). The result renders once: one request for the frame's page, one console message from each script. In the first variant the result is the current document at the failure. In the second a later page makes it an inactive entry first.
The view fails as a whole with one crash notification and no frame notice. The crash document is Servo's error page with the reason, the origin `null`, no result, marker, or frame, and no running script. That matches the crash document of `javascript-url-crash-recovery`. First variant: reload fetches the source page, which has the real origin, no frame, and a running script, and the host sees a second request for the source page without a `Content-Type` header and none for the frame. `javascript-url-crash-recovery` records the same for reload, except that it has no frame. A later page, back, and forward never render the result or its frame again. Second variant: recovery dropped the result's entry (history length 2), back reaches the start page, forward restores the crash page, and a second back reaches the start page, as in `javascript-url-history-crash-recovery`. No later document requests the frame's page again or logs a second message.
The runner expects 17 cases in `frames` (was 15), 77 in `processes` (was 73), 102 in single-process mode (was 100), and 179 in multiprocess mode (was 173). Request counting uses the prefix `/js-nested-`, which only the source page and the frame's page match.
Multiprocess `frames` takes 40 seconds by log span (was 35), `frame-paths` 43, `processes` 53 (was 51 to 52), and `documents` 60, each against 80. A direct run of `processes` took 59 seconds of wall time, which includes engine start and teardown that the log spans exclude. The four process cases and two shared cases added about 5 seconds to `frames` and 1 to 2 to `processes` by log span. `processes` has about 21 seconds of headroom by wall time. No deadline changed and no part was split.
Two controls, each in its own scratch preparation of the unchanged patch, run as isolated direct runs (three runs of each variant in single-process, multiprocess script-thread unwind, exit, and kill, 12 per variant). Keeping the result in the top-level crash load failed the first variant in all 12 runs at the crash document and passed the second. Skipping the top-level entry drop (`if false && Some(pipeline_id) != active`) failed the second variant in all 12 runs, because back reached the result's marker, and passed the first. Both edits are the controls of earlier cases, which detect them first, so neither is specific to the frame. No edit that only the nested cases detect was found: the frame has no history entry and closes with its parent. The full parts were not run under the controls.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 102 and 179 cases. Its binary hash is `ff70c659…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

The previous checkpoint started from `aea1577`. It implemented Next step 7, a crash fixture for a `javascript:` URL document at `about:blank`. It adds one shared case, `javascript-url-blank-failure`, in `frames`, and exit and kill variants in `processes`. The fixture, the runner, and its tests changed. The engine patch did not (hash `8e266d89…`). See the [blank result evidence](../experiments/phase3/document-blank-javascript-url-evidence-2026-12-03.json) and [JavaScript URL document at about:blank](phase-3-document-scope.md#javascript-url-document-at-aboutblank).
The patch was read first. A `javascript:` URL result at `about:blank` keeps the URL `about:blank` and keeps `js_eval_result` in its load data. The top-level crash load drops the result through `without_javascript_result`, and the script thread then takes its synchronous `about:blank` path (the `frame_crash` exception covers frames only). The expected crash document is blank, with no result.
The case passed on the first run of its observation form. A popup from `window.open()` navigates its initial `about:blank` to a `javascript:` URL whose result has a marker, an image, and a console message. The result renders once. The popup shares its opener's event loop, so a script-thread unwind fails both views. The popup's crash document is blank. It has no result text, no marker, and no failure text. Reload, back, and forward never render the result again: the host sees no second image request and the page logs no second message.
One observation is new and differs from the recorded `about-blank-failure` result. That case's blank crash document has the origin `null`. The popup's blank crash document, and the documents that reload and back give, have the origin that the popup inherited from its opener (`https://bulwark.invalid`), and an inserted script runs. A recovery document is script-capable and same-origin with the opener's site. The cause is in the load data. The popup's crash load copies the result's `creator_pipeline_id` and `LoadOrigin::Script` snapshot (`..old_load_data`), and the script thread's synchronous `about:blank` branch in `pre_page_load` passes `preserved_origin().or(origin_from_snapshot())` as the source origin. `determine_the_origin` returns a source origin for `about:blank`. A view's own initial `about:blank` has neither, so its origin is the URL's opaque origin. The case asserts the observed behavior as a recorded baseline through the constant `BLANK_CRASH_KEEPS_OPENER_ORIGIN` (`true`), and its PASS detail says so. See [Owner decisions](#owner-decisions).
The proposed patch change is one edit in `servo-script/event_loop/script_thread.rs`, `pre_page_load`: in the synchronous branch for `about:blank` and `javascript:` URL loads, the source origin is `None` when `incomplete.load_data.crash` is set. It is not checked in. In a scratch preparation of the unchanged patch, with the constant `false`, the case passed in three single-process and three multiprocess runs of `frames`, and `documents` (single-process) and `processes` (multiprocess) passed once. The crash document then has the origin `null`. It still runs an inserted script, because the synchronous path applies no sandboxing flags. Reload and back give ordinary `about:blank` loads that keep the opener's origin either way. The checked-in baseline, with the constant `true`, failed against the edited engine in all six runs of `frames` at the crash document, which showed the origin `null`. A first, broader trial, routing every crash load through the fetch path (`frame_crash` without the `parent_info` clause), failed in one run: the third case of `frames` ended with "Must have a parser for errors" and "crash page crashed". It is not proposed. No change was tried that also removes the script capability. Whether the popup's crash document can reach its opener through `window.opener` after the opener recovers to a page of the same site is unchecked.
The runner expects 15 cases in `frames` (was 14), 73 in `processes` (was 71), 100 in single-process mode (was 99), and 173 in multiprocess mode (was 170). The case's exit and kill variants are `javascript-url-blank-process-exit` and `javascript-url-blank-process-kill`.
Multiprocess `frames` takes about 35 seconds (was 34), `frame-paths` about 43, `processes` 51 to 52, and `documents` 60, each against 80. The runner's output has no per-part durations, so these are whole-second log spans. No deadline changed and no part was split.
One control (made with the final fixture), in its own preparation of the unchanged patch: the top-level crash load keeps the result (`..Self::without_javascript_result(old_load_data.clone())` becomes `..old_load_data.clone()`). It failed `frames` in all six runs (three in each mode) and `processes` in all three at the exit variant, after 47 passing cases. Each failure printed the result's marker in the popup's crash document. The kill variant is not reached in the full part, and no isolated copy ran it. The same edit is the control of the earlier top-level `javascript:` URL crash cases, so this is not a control that only the new case detects.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 100 and 173 cases. Its binary hash is `1c2188f2…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

The previous checkpoint started from `3d38169`. It implements Next step 6, a fixture for a `javascript:` URL result that history eviction closes, outside crash recovery. It adds one shared case, `javascript-url-evicted-entry`, in `frames`. The fixture, the runner, and its tests changed. The engine patch did not. See the [evicted entry evidence](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json) and [Evicted JavaScript URL entry](phase-3-document-scope.md#evicted-javascript-url-entry).
The result is a defect of the kind that the crash rule removed. Back to the evicted entry renders the result again. `trim_history` copies the evicted pipeline's load data with its `js_eval_result`, and back rebuilds the document from it, with no fetch. The patch drops the result only in the crash load, `drop_javascript_url_entry`, and the history list of `contained_failed_frames`. Document discard (`handle_discard_document`) keeps the load data the same way and has no fixture.
The case uses a fresh view of its own. A host evaluation navigates the first page to a `javascript:` URL whose result has a marker, an image, and a script that logs once. With `session_history_max_length` at 1 (restored afterwards), a second and a third page load, and then back goes twice. Back to the live second entry fetches nothing. Back to the evicted entry gives the result's marker and text, history length 3, a second image request, a second console message, and no new request for the source page.
The owner's 2026-11-24 decision covers recovery only, so the patch is unchanged and the case is not a requirement. It asserts that observed behavior as a recorded baseline, through the constant `EVICTED_RESULT_RENDERS_AGAIN` (`true`). The PASS detail says so. A new open owner decision asks whether eviction and discard must also drop the result. See [Owner decisions](#owner-decisions).
The proposed patch change is one line in two places of `constellation.rs`: `trim_history` and `handle_discard_document` pass the load data through `Self::without_javascript_result`. It is not checked in. In a scratch preparation it made the case pass with the constant `false` in all three runs (marker `/js-evict-source`, a second request for the source page without a `Content-Type` header, one console message), and `documents` passed with it. The checked-in baseline, with the constant `true`, failed against the edited engine in all six runs (three in each mode) at its own assertion, which printed the observed marker, state, requests, and console. That is the case's control, and no diagnostic copy was needed.
The runner expects 14 cases in `frames` (was 13), 99 in single-process mode (was 98), and 170 in multiprocess mode (was 169). The case went in `frames`, not `documents`, whose time is near its deadline.
Multiprocess `frames` now takes 33.9 to 34.0 seconds (was 33.3 to 33.4), `frame-paths` 45.3 to 45.4, and `processes` 52.5 to 52.8. `documents` gained no case and took 61.4 to 61.7 seconds against its 80-second deadline, 1.3 seconds above the last checkpoint. `frame-paths` rose by about 0.9 seconds without a change, so the cause is probably the host. No deadline changed and no part was split. The owner's question about `documents` stays open.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 99 and 170 cases. Its binary hash is `60602da3…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

The previous checkpoint started from `82dd7a9`. It implemented Next step 5 of the owner's 2026-12-01 decisions, the fixture for the inactive `javascript:` URL entry in a frame's history. It added two shared cases in `frames` and four process cases in `processes`, and recorded two negative controls. The fixture, the runner, and its tests changed. The engine patch did not. See the [frame history evidence](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json) and [frame history with a JavaScript URL entry](phase-3-document-scope.md#frame-history-with-a-javascript-url-entry).
The source reading found one removal path. Only a contained frame failure reaches it. In `contained_failed_frames`, an inactive pipeline of the failed event loop whose load data holds a result is marked for reload and passed to `drop_javascript_url_entry`. That function removes the entries that show the document, through `remove_document_entries`, with only the document's own diffs for a frame. If no diff enters the document, it drops the result from the entry's reload data instead. A whole-view crash drops a frame's history with the failed document, as the owner accepted on 2026-11-28, so it has no such path.
`frame-javascript-url-entry-failure` makes a diff enter the result. The child's first document pushes a second, the second navigates itself to the `javascript:` URL, the result replaces the second entry, and the host navigates the frame on. After the failure, the parent's history is one entry shorter, back rebuilds the first document with no new image request or result message, and forward restores the error page.
`frame-javascript-url-first-failure` is the first entry that no diff enters. The entry stays, and back fetches the frame's own source, not the result. Both have exit and kill variants in `processes`. All six cases passed on the first run with the unchanged patch (hash `8e266d89…`).
The runner expects 13 cases in `frames` (was 11), 71 in `processes` (was 67), 98 in single-process mode (was 96), and 169 in multiprocess mode (was 163). `documents` stays at 70 and gained no time. Multiprocess `documents` took 60.1 to 60.3 seconds against its 80-second deadline. No deadline changed and no part was split. The owner's question about that part stays open.
Multiprocess `frames` now takes 33.3 to 33.4 seconds (was 27.8 to 28.3), `frame-paths` 44.5, and `processes` 52.7 to 52.8 (was 49.1 to 49.6), each against 80.
Two controls, each in its own preparation of the unchanged patch. One skips the frame's `javascript:` URL history handling (`if javascript_url && !frame`). It failed `frames` in all six runs at the entry case, `processes` in all three at the entry exit variant, and all 12 isolated runs. One drops the reload-data fallback. It failed the first-entry cases only: `frames` in all six runs, `processes` in all three, and all six isolated first runs, while the entry cases passed. Every failing run ended with `E4 process deadline exceeded`. A diagnostic copy of the fixture (not checked in) showed the intended failures in one isolated run of each: the drop control left the parent's history length at 3 instead of 2, and the fallback control's back rendered the result again (image request, second result message). An unmodified preparation with the same isolation hook passed all eight isolated runs.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 98 and 169 cases. Its binary hash is `06ef4fe9…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

The previous checkpoint started from `da4b55a`. It implemented Next step 4 of the owner's 2026-12-01 decisions, the fixtures for the 2026-11-30 interruption decision. It adds two shared cases and records one negative control. The fixture, the runner, and its tests changed. The engine patch did not. See the [interruption host work evidence](../experiments/phase3/document-interruption-host-work-evidence-2026-12-02.json) and [interruption of host-bound work](phase-3-document-scope.md#interruption-of-host-bound-work).
The audit of the existing fixtures found that they prove the loop, the `finally` block, one `Cancelled` callback, a host rejection of that reply, and the survival of the promise reaction and the timer. They did not prove three things: that no second delivery, pending entry, or allocation follows the page timer, that revoking one evaluation spares another of the same view, and that a callback which the interruption delivers can submit surviving work.
`interruption-revokes-host-work` checks the first. `interruption-spares-sibling-evaluations` checks the other two, with an evaluation queued behind the interrupted one and a reentrant evaluation from its callback. The source reading found the contract already enforced, and both cases passed on the first run with the unchanged patch (hash `8e266d89…`).
Two parts of the contract have no fixture. A timer or promise job cannot call the evaluation's host callback, because no page API reaches the callback or its id. A fixture would need a contrived engine function that sends a second reply. Interruption by lifecycle revocation of a running evaluation (`StaleDocument`) is not covered either, because the fixture interrupts only through the embedder's cancellation.
The runner expects 70 cases in `documents` (was 68), 96 in single-process mode (was 94), and 163 in multiprocess mode (was 161). `processes` stays at 67.
Multiprocess `documents` took 60.0 to 60.5 seconds against its 80-second fixture deadline, as before. The two cases added no measurable time. No deadline changed and no part was split. The owner's open question about that part stays: it is at 75 percent, and a case with a real cost needs a split or a longer deadline.
The control makes `take_cancelled` drop every pending evaluation of the view. It failed `documents` in all six full runs at the queued evaluation of `interruption-spares-sibling-evaluations`, with `Document callback dropped`. The other three parts passed in all runs. `interruption-revokes-host-work` has no control, because the edits that fail it are detected earlier by existing cases.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 96 and 163 cases. Its binary hash is `049be2fb…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

The previous checkpoint started from `2b0288a`. It implements Next step 3 of the owner's 2026-12-01 decisions. It adds inherited sandboxing fixtures for two more sources of a popup's flags, and records a negative control for each. The fixture, the runner, and its tests changed. The engine patch did not. See the [inherited sources evidence](../experiments/phase3/document-inherited-sources-evidence-2026-12-01.json) and [link and CSP sources](phase-3-document-scope.md#link-and-content-security-policy-sources).
The sources are a popup that the activation of a `target=_blank` link opens in a frame with `sandbox='allow-scripts allow-popups'`, and a popup of a top-level document whose response has `Content-Security-Policy: sandbox allow-scripts allow-popups`. The existing three inherited sandbox functions now take the source as a parameter. The frame source's case names, markers, and PASS details are unchanged.
Each source has three shared cases in `documents` (`embedder-load`, `evicted-entry`, `crash-reload`) and two in `processes` (`process-exit`, `process-kill`), named `inherited-sandbox-link-*` and `inherited-sandbox-csp-*`. The link source has no popup with no URL, because a link always has a URL. The CSP source has no unsandboxed control popup, because its opener's own document is sandboxed.
All new cases passed on the first run with the unchanged patch. No source dropped the inherited flags. The source reading found that the sources differ before popup creation, and that a link navigation takes its load data's creation flags from the link's document where `window.open` takes them from the target. The document explains why the fixture repeats every case for each source anyway.
The runner expects 68 cases in `documents` (was 62), 67 in `processes` (was 63), 94 in single-process mode (was 88), and 161 in multiprocess mode (was 151).
Multiprocess `documents` now takes 60.1 to 60.5 seconds against its 80-second fixture deadline, 75 percent. It took 47 seconds before. `processes` takes 49.3 to 49.4 seconds. Both parts are the closest to the deadline.
The CSP control reads the popup's flag set from the opener's creation flags instead of its active flags. It failed `documents` in all six full runs at `inherited-sandbox-csp-embedder-load` and `processes` in all three at `inherited-sandbox-csp-process-exit`. The link control gives a link navigation's load data an empty creation flag set. It failed `documents` in all six full runs at `inherited-sandbox-link-evicted-entry` and `processes` in all three at `inherited-sandbox-link-process-exit`. The full parts do not reach the later variants, so isolated runs of a fixture copy reached them: every isolated run failed, including both kill variants, except the link `embedder-load` case, which passes under the link control. An unmodified copy passed all 16 isolated runs.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 94 and 161 cases. Its binary hash is `9430a53d…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

An earlier checkpoint started from `ccf322c`. It implemented Next step 2 of the owner's 2026-12-01 decisions. It adds a test-only probe that reads the load data of a frame's error page, asserts with it in the frame `javascript:` URL cases, and records the control that the audit found. The engine patch and the fixture changed. The runner, its tests, and the case counts (88 and 151) did not. See the [frame load data evidence](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json) and [the load data probe](phase-3-document-scope.md#the-load-data-probe).
The probe is `WebView::frame_load_data_for_document_scope_probe`, in the same form as the other frame probes. It reads the current pipeline of the active top-level document's newest child frame, and reports that pipeline, the load data's URL, its `javascript:` URL result, and its `Content-Type` request header. It changes no state. The engine patch hash is `8e266d89…` (was `ec2ebebf…`).
`frame-javascript-url-failure` and its exit and kill variants now assert two things. Before the failure, the live result's load data holds the result and a `Content-Type` header, so the probe is shown to see them. After the failure, the error page's pipeline has the frame's own URL as its load data URL, and no result and no `Content-Type` header.
Their PASS detail gains one clause: the error page's "load data held neither the result nor its Content-Type header". No marker or case name changed.
The control is the audit's edit: a contained frame's crash load keeps the failed document's load data, so it keeps the result and its header. In its own preparation of the changed patch, it failed `frames` in all six runs (three in each mode) at `frame-javascript-url-failure`, and `processes` in all three runs at `frame-javascript-url-process-exit`, with exit status 1. The full `processes` part stops at the exit variant, so isolated runs of a fixture copy reached the variants. The exit and kill variants each failed in all three isolated runs. `frame-paths` passed in all six runs, because it has no such case. With the edit reverted, the copy passed.
The probe reported the result's markup and the header `text/html; charset=utf-8` in the error page's load data under the control.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 88 and 151 cases. Its binary hash is `f0e7a897…`. All 12 runner tests, the Rust formatting check, the Python syntax check, `cargo clippy --no-deps -- -D warnings` on the isolated candidate, and `git diff --check` passed.

An earlier checkpoint started from `ab6e37d`. It implemented Next step 1 of the owner's 2026-12-01 decisions. It records negative controls and changes no engine patch, fixture, runner, or test. The case counts stay at 88 and 151. See the [sibling controls evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) and [Recorded controls for the healthy-sibling cases](phase-3-document-scope.md#recorded-controls-for-the-healthy-sibling-cases).
The audit's sibling edits are now the recorded controls. Two edits cover the three cases and their exit and kill variants. The owner's decision and the old paragraph say "three one-line edits". The audit's third edit is the frame `javascript:` URL edit, which no case detects. It becomes that case's control under Next step 2. This checkpoint reads the decision as two edits for the three sibling cases. Each edit is in its own preparation of the unchanged patch.
One edit makes the close loop in `contained_failed_frames` select every pending change of the view. It fails `frame-sibling-pending-failure` and `frame-sibling-third-loop-failure`, and their exit and kill variants. One edit drops the "not pending" clause of the history test. It fails `frame-sibling-failed-loop-failure` and its variants.
Each control ran the full parts, three runs of each in each mode. The first edit failed `frame-paths` at `frame-sibling-pending-failure` and `processes` at `frame-sibling-pending-process-exit` in every run, and `frames` passed. The second edit failed an earlier case in every full part: `cross-site-frame-pending-navigation-failure` in `frames`, `frame-child-same-site-navigation-failure` in `frame-paths`, and `cross-site-frame-pending-process-exit` in `processes`. Three single-process runs exited with status 139 after the same error.
The full parts never reach the later cases or the kill variants, so each control also ran a fixture copy in its own preparation. The copy runs one chosen case or variant first and alone, selected by two environment variables. The checked-in fixture is unchanged.
In the isolated runs every case failed in every run, including the kill variants: three single-process and three multiprocess `frame-paths` runs, and three exit and three kill `processes` runs, for each of the three target cases (36 runs). With the unmodified patch, the copy passed every case and variant.
A fresh unmodified build passed the runner natively in three repeats of each mode, with 88 and 151 cases. Its binary hash is `b10239d0…`, not `ac79a7ec…`. The hash differs, the patch and the checked-in sources hash the same as before, and the cause is not established. All 12 runner tests passed. The frame `javascript:` URL cases had no control then. It is recorded at the next checkpoint.

An earlier checkpoint started from `9cad031`. It recorded negative controls and changes no engine patch, fixture, runner, or test. The case counts stay at 88 and 151. See the [parent-loop control evidence](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json) and [Negative control for the parent-loop case](phase-3-document-scope.md#negative-control-for-the-parent-loop-case).
A control for `frame-parent-loop-pending-failure` keeps a failed frame's healthy pending pipelines open. It adds one filter to the close loop at the end of `contained_failed_frames`, so the loop closes nothing.
The case fails at the barrier with `The frame script-thread unwind was not handled within the barrier`, and the frame still has a pending pipeline. In isolated runs of a fixture copy that runs it first, it fails in all six runs of `frame-paths` (three in each mode), and its exit variant fails in all three `processes` runs.
The same edit also fails earlier cases of each full part, so the full parts do not reach the case: `frame-child-navigation-failure` in `frame-paths`, `frame-healthy-pending-navigation-failure` in `frames`, `frame-healthy-pending-process-exit` in `processes`. The kill variant was not reached.
The owner expected the healthy-sibling and frame `javascript:` URL cases to need contrived changes for a control. The audit did not confirm that. See [the controls that follow the parent-loop case](phase-3-document-scope.md#controls-for-the-cases-that-follow-the-parent-loop-case).
One edit removes the failed frame's browsing context from the close loop's selection, so the loop closes a sibling's pending pipeline too. It fails `frame-sibling-pending-failure` in the full parts and `frame-sibling-third-loop-failure` in isolated runs, with their exit variants. One edit that drops the "not pending" clause of the frame test in `contained_failed_frames` fails `frame-sibling-failed-loop-failure` in isolated runs.
No edit that the frame `javascript:` URL cases detect was found at that checkpoint. Keeping the result in a contained frame's crash load data passed all of them, because that load takes the fetch path anyway and no probe read the error page's load data. The checkpoint after `ccf322c` added that probe and recorded the control.
These three sibling edits are audit evidence, not a requirement. The owner decides whether to keep them as controls.
The unmodified rebuild gave the binary hash `ac79a7ec…`, the same as the previous native runs. All 12 runner tests passed.

The previous checkpoint started from `3674898`. It implemented the owner's 2026-11-30 decisions on sandboxing. See the [inherited sandboxing audit](phase-3-document-scope.md#inherited-sandboxing-audit).
A popup keeps the sandboxing flags that it inherited from a sandboxed frame for the life of its browsing context, including after an embedder load. The constellation now keeps a popup sandboxing flag set for each top-level browsing context. A browsing context that `window.open()` creates gets the set at creation. An embedder load takes it as its target snapshot flags and creation flags. A view without inherited sandboxing has the empty set, so its loads do not change.
A new shared case, `inherited-sandbox-embedder-load`, opens a popup from a sandboxed frame with `window.open()` and no URL. Two embedder loads keep the origin `null` with running scripts. An unsandboxed popup keeps an ordinary origin through its own embedder load.
A new shared case, `inherited-sandbox-evicted-entry`, sets `session_history_max_length` to 1 with `Servo::set_preference`, so loading a third page closes the first entry's pipeline outside crash recovery. Back to the live second entry keeps its page state. Back to the first entry rebuilds it with the origin `null`, running scripts, and no page state.
The engine patch changed (hash `ec2ebebf…`, was `15f8594e…`). The fixture, the runner, and the runner tests changed. The runner expects 88 cases in single-process mode and 151 in multiprocess mode.
One detail string changed. The three inherited sandbox cases (`inherited-sandbox-crash-reload`, `-process-exit`, `-process-kill`) now require the embedder's next page to keep the inherited flags. They no longer record the observed origin `https://frame-site.invalid`. The detail now says "the embedder's next page kept the inherited flags (origin null, scripts run)". No marker or case name changed.
The native runs passed on the host in three repeats of each mode. Two negative controls each fail their own case. See the [inherited embedder load evidence](../experiments/phase3/document-inherited-embedder-load-evidence-2026-11-30.json).

The previous checkpoint started from `a7c73bb`. It implemented the owner's 2026-11-30 decisions on the frame failure notice. See [two failed pipelines of one frame](phase-3-document-scope.md#two-failed-pipelines-of-one-frame) and the [frame path mark](phase-3-document-scope.md#frame-path).
When a frame's current and pending pipelines fail together, the notice names both. `FailedFrame.pipeline_id` and the path's last step name the current pipeline, `pending_pipeline_id` names the pending one, and the error page uses the current pipeline's load data. The merge rule no longer depends on hash-map order.
`FramePath` carries a `resolution` mark: `Complete`, `RootWithoutIdentity`, or `UnresolvedChain`. The host must not treat a marked path as a complete location.
The engine patch changed (hash `15f8594e…`), and so did the fixture. The runner and the runner tests did not change. The runner expected 86 cases in single-process mode and 149 in multiprocess mode.
The same-site child navigation cases now require both pipelines in every run. No fixture can produce the two unresolved marks. The fixture checks the host rule on copies of real paths that carry each mark.
The native runs passed on the host in three repeats of each mode, and one negative control fails the same-site case as expected. See the [frame notice pipelines evidence](../experiments/phase3/document-frame-notice-pipelines-evidence-2026-11-30.json).

The `1f84b88` checkpoint added the shared [frame `javascript:` URL case](phase-3-document-scope.md#javascript-url-document-in-a-frame) and its exit and kill variants.
A cross-site child frame navigates itself to a `javascript:` URL. The result becomes the frame's document in the child's event loop, and then that event loop fails.
The case checks the containment rule and the `javascript:` URL rule together. Only the frame fails. The parent keeps its document, scope, and pending callbacks, and one notice names the result's pipeline.
The frame's error page runs in a new event loop. It does not request the result's image again, and the result's script does not post to the parent again.
Reload of the view loads the frame's original source, not the result.
The engine patch was unchanged. The fixture, the runner, and the runner tests changed.
The runner expected 86 cases in single-process mode and 149 in multiprocess mode.
The native runs passed on the host in three repeats of each mode. See the [frame `javascript:` URL evidence](../experiments/phase3/document-frame-javascript-url-evidence-2026-11-30.json).

The `1f84b88` checkpoint added the shared [third-loop sibling case](phase-3-document-scope.md#sibling-frame-with-a-pending-navigation-in-a-third-event-loop) and its exit and kill variants, from `ea5d8c0`.
Frame A fails while Frame B's pending navigation runs in a third event loop, which is neither the parent's nor Frame A's. Frame B's current document runs in the parent's healthy event loop.
The case checks the containment rule. Only Frame A fails. The parent keeps its document, scope, and pending callbacks, and one notice names only Frame A's current pipeline.
Frame A's error page runs in a new event loop. Frame B keeps its current document and its pending pipeline. After release, its navigation completes in the third event loop.
Its runner expected 85 cases in single-process mode and 146 in multiprocess mode.

The `ea5d8c0` checkpoint added the shared [failed-loop sibling case](phase-3-document-scope.md#sibling-frame-with-a-pending-navigation-in-the-failed-event-loop) and its exit and kill variants, from `c35b826`.
Frame A fails while Frame B's pending navigation runs in Frame A's event loop. Frame B's current document runs in the parent's healthy event loop, and an earlier document of Frame B is in history.
The case checks the owner's child-frame recovery rule. Both frames get error pages. The parent keeps its document, scope, and pending callbacks.
One notice has two paths. Frame A's path names its current pipeline, and Frame B's path names its pending pipeline.
Frame B's error page replaces its current entry. Back reaches Frame B's first document, and forward restores the error page.
Its runner expected 84 cases in single-process mode and 143 in multiprocess mode.
Its native runs were also the first native runs of the page timer, loading child, and parser-blocking open cases. All three passed in both modes.

The `c05a2e6` checkpoint added the shared parser-blocking open case from `459ee50`. [Parser-blocking open](phase-3-document-scope.md#parser-blocking-open)
The host calls `document.open()` while the parser waits for an external script.
The case checks that the reset replaces the scope and that the host rejects the retained reply.
After the reset, the host supplies the script responses and checks that neither the script nor the old parser tail takes effect.
Its runner expected 83 cases in single-process mode and 140 in multiprocess mode.

The `459ee50` checkpoint added the shared [loading child open case](phase-3-document-scope.md#loading-child-open) from `080c356`.
The parent calls `document.open()` on its same-origin child while the loopback listener holds the response tail.
The case checks that the child resets in place and ignores the tail.
It checks that the parent keeps its scope and accepts a retained reply.
Its runner expected 82 cases in single-process mode and 139 in multiprocess mode.

The `080c356` checkpoint added the shared [page timer open case](phase-3-document-scope.md#page-timer-open) from `a42abb5`.
The page timer opens the document while the loopback listener holds the response tail.
The case checks the new scope, the lifecycle order, the rejected old reply, and the ignored late body.
Its runner expected 81 cases in single-process mode and 138 in multiprocess mode.

The previous `a42abb5` checkpoint records negative controls for four shared cases from `18b4eac` on `main`.
Each control edits one copied engine source in its own preparation of the unchanged patch. Each failed in three direct runs of the `documents` part in each mode, with exit status 1.
Moving the reset identity in `Document::Open` before the script nesting guard fails `parser-open-guard`. Moving it before the parser abort fails `parser-active-open-reset` at its lifecycle check.
A top-level activation notice for a frame's activity change fails `srcdoc-replacement`. Removing the fresh incarnation on history reactivation fails the earlier same-site `history` case first. Run alone, `cross-origin-history` fails too.
A fresh unmodified build then passed the runner natively in three repeats of each mode, with 80 and 137 cases. All 12 runner tests passed.

The `18b4eac` checkpoint added the shared [parser-active open case](phase-3-document-scope.md#parser-active-open), from `3071934`. It changed the fixture and the runner, not the engine patch.
The case calls `document.open()` from a host evaluation while the network parser waits for body data.
It checks the fresh scope, the ignored late body, the exact lifecycle events, and the early return of a second open. It records Servo's abort behavior as observed values.
It passed natively in three repeats of each mode, with 80 and 137 cases. Clippy passed with the unchanged isolated engine patch. All 12 runner tests passed.

The `3071934` checkpoint recorded the first native runs of three shared cases, from `539d5b1`. It changed no fixture, runner, or patch source.
The `539d5b1` checkpoint added a [parser-time `document.open()` case](phase-3-document-scope.md#parser-time-open). It checks the parser guard and the completed-document reset.
The `6483ea5` checkpoint added a [same-origin `srcdoc` replacement case](phase-3-document-scope.md#srcdoc-replacement).
It checks the new child content and pipeline, and the retained parent identity and scope.
The `cc6f123` checkpoint added a [cross-origin history case](phase-3-document-scope.md#cross-origin-history-reactivation).
It checks back and forward activation, fresh identities, stale scopes, and retained reply rejection.
Their earlier native attempt stopped at a graphics preflight failure in an agent environment. This time native graphics was available.
All three cases passed natively in three repeats of each mode, with 79 and 136 cases.

The [inherited sandboxing audit](phase-3-document-scope.md#inherited-sandboxing-audit) starts from `905f3ec` on `main`.
This checkpoint adds one shared case and two multiprocess cases for a popup that inherited a sandboxed frame's flags.
The engine patch changed. Reload from a crash page and a rebuilt top-level history entry now restore the stored target snapshot sandboxing flags.
The patch hash changed from `a7e2e8fe…` to `9f829d18…`. The native runs of this checkpoint passed on the host.
The preceding checkpoint `905f3ec` added the [exit and kill variants of the three-step frame path](phase-3-document-scope.md#exit-and-kill-variants-of-the-three-step-path).
The checkpoint `93cad2f` added the shared case [a sibling frame with a pending navigation in the parent's event loop](phase-3-document-scope.md#sibling-frame-with-a-pending-navigation-in-the-parents-event-loop), and its two multiprocess [exit and kill variants](phase-3-document-scope.md#exit-and-kill-variants-of-the-sibling-case).
The checkpoint `860bc57` added the [exit and kill variants](phase-3-document-scope.md#exit-and-kill-variants) of the failed frame's own pending navigation in the parent's event loop.
The checkpoint `8a2553c` added the shared case [a healthy pending navigation in the parent's event loop](phase-3-document-scope.md#healthy-pending-navigation-in-the-parents-event-loop). Its runs were the first native runs of the split and of the three-step case.
The checkpoint `4b8d00b` added a shared case with two healthy ancestor frames and an exact three-step path.
The earlier split puts the existing frame cases in two engine processes with independent deadlines.
The engine patch hash is `8e266d89…`. It did not change at the inherited sources checkpoint. It was `ec2ebebf…` until the frame load data checkpoint, and `15f8594e…` before the inherited embedder load checkpoint.
Servo remains at `0.7.0`. Clojurust remains at `540e42181ad06046116f0e2007e7f0c449efaa65`.
The two AOT workarounds remain until a replacement pin passes their regressions.
The [nested frame evidence](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json) records the most recent native runs and the controls, with patch hash `8e266d89…`, binary hash `ff70c659…`, and three repeats in each mode.
The [blank result evidence](../experiments/phase3/document-blank-javascript-url-evidence-2026-12-03.json) records the native runs before them, with binary hash `1c2188f2…`.
The [evicted entry evidence](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json) records the native runs before those, the scratch trial of the proposed patch change, and the control, with patch hash `8e266d89…`, binary hash `60602da3…`, and three repeats in each mode.
The [frame history evidence](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json) records the native runs before them and two controls, with patch hash `8e266d89…`, binary hash `06ef4fe9…`, and three repeats in each mode.
The [interruption host work evidence](../experiments/phase3/document-interruption-host-work-evidence-2026-12-02.json) records the native runs before them, with binary hash `049be2fb…`.
The [inherited sources evidence](../experiments/phase3/document-inherited-sources-evidence-2026-12-01.json) records the native runs and controls before those, with patch hash `8e266d89…`, binary hash `9430a53d…`, and three repeats in each mode.
The [frame load data evidence](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json) records the native runs and the control before them, with patch hash `8e266d89…`, binary hash `f0e7a897…`, and three repeats in each mode.
The [sibling controls evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) records the controls and native runs before them, with patch hash `ec2ebebf…` and binary hash `b10239d0…`.
The [parent-loop control evidence](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json) records the controls before those. It has no native runner runs.
The [inherited embedder load evidence](../experiments/phase3/document-inherited-embedder-load-evidence-2026-11-30.json) records the native runs before those, with patch hash `ec2ebebf…`, binary hash `ac79a7ec…`, three repeats in each mode, and two negative controls.
The [frame notice pipelines evidence](../experiments/phase3/document-frame-notice-pipelines-evidence-2026-11-30.json) records the runs before them, with patch hash `15f8594e…` and one negative control.
The [frame `javascript:` URL evidence](../experiments/phase3/document-frame-javascript-url-evidence-2026-11-30.json) records the runs before them, with patch hash `9f829d18…` and no negative control.
The [third-loop sibling evidence](../experiments/phase3/document-sibling-third-loop-evidence-2026-11-30.json) records the runs before them, with no negative control.
The [failed-loop sibling evidence](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json) records the runs before them, with no negative control.
The [case controls evidence](../experiments/phase3/document-case-controls-evidence-2026-11-29.json) records the four negative controls and the runs before them.
The [parser-active open evidence](../experiments/phase3/document-parser-active-open-evidence-2026-11-29.json) records the runs before them, with no negative control.
The [history, `srcdoc`, and open evidence](../experiments/phase3/document-history-srcdoc-open-evidence-2026-11-29.json) records the runs before them, with no negative control.
The [inherited sandbox evidence](../experiments/phase3/document-inherited-sandbox-evidence-2026-11-29.json) records the runs before them, with two negative controls.
The [three-step process evidence](../experiments/phase3/document-three-step-process-evidence-2026-11-29.json) records the runs before them, with patch hash `a7e2e8fe…`.
The [sibling pending evidence](../experiments/phase3/document-sibling-pending-evidence-2026-11-28.json) records the runs before those.
The [parent-loop process evidence](../experiments/phase3/document-parent-loop-process-evidence-2026-11-28.json) records the runs before those.
The [parent-loop pending evidence](../experiments/phase3/document-parent-loop-pending-evidence-2026-11-28.json) records earlier runs. They cover the split, the three-step case, and the shared case.
The [frame path evidence](../experiments/phase3/document-frame-path-evidence-2026-11-28.json) records the earlier native runs, before the split.
Its patch implements the owner decision on frame failure notices. Each failed frame has a structured path from the document that contains it, including an inactive back or forward entry.
The [whole-view crash history evidence](../experiments/phase3/document-view-crash-history-evidence-2026-11-28.json) records an earlier checkpoint with patch hash `0fb160a5…`.

## Current engineering task

Crash-recovery and document-lifecycle correctness for the S1 document-scope prototype.
The owner required three behaviors. The experimental engine patch implements them. The retained fixture evidence covers each behavior.

| Required behavior | Status |
|---|---|
| Contain a nested frame's failure to that frame, preserving a healthy top-level document and unrelated views | Implemented. The parent keeps its document, scope, and pending callbacks, and receives one frame failure notice. Only the frame shows Servo's error page. Several frames that fail together, and a frame inside a failed frame, also receive one notice that names only the outermost failed frames. Each failed frame carries a path from its containing document, which can be an inactive history entry, and the notice grants no scope. See [frame failure containment](phase-3-document-scope.md#frame-failure-containment), [frame failure notice](phase-3-document-scope.md#frame-failure-notice), and [frame group failure](phase-3-document-scope.md#frame-group-failure). |
| Prevent crash recovery from rendering a `javascript:` URL document's result again | Implemented. The crash document is Servo's error page, reload fetches the document's URL, and recovery removes an inactive `javascript:` URL history entry, including one in a frame's history. A `javascript:` URL document in a cross-site frame gets a contained error page that does not render the result again. See [JavaScript URL crash page](phase-3-document-scope.md#javascript-url-crash-page), [JavaScript URL document in a frame](phase-3-document-scope.md#javascript-url-document-in-a-frame), [frame history with a JavaScript URL entry](phase-3-document-scope.md#frame-history-with-a-javascript-url-entry), and [JavaScript URL history entry](phase-3-document-scope.md#javascript-url-history-entry). |
| Preserve the correct original document sandboxing state during recovery and reload | Implemented. The crash page's load data carries the original sandboxing flags, and reload restores them even after history rebuilds the crash page. This includes flags that a popup inherited from a sandboxed frame, and back to a top-level page that recovery closed. See [crash error page audit](phase-3-document-scope.md#crash-error-page-audit) and [inherited sandboxing audit](phase-3-document-scope.md#inherited-sandboxing-audit). |

The other documented P3.1 prerequisites stay explicitly open; see [Open requirements](#open-requirements).
The fixture covers a failed frame whose healthy pending navigation shares the top-level document's event loop, and a healthy sibling whose pending navigation shares it. Both have script-thread unwind, content-process exit, and host SIGKILL. They passed natively.
The three-step frame path now also has script-thread unwind, content-process exit, and host SIGKILL. All three passed natively.
A healthy sibling whose pending navigation runs in the failed frame's event loop has script-thread unwind, content-process exit, and host SIGKILL cases. All three passed natively.
A healthy sibling whose pending navigation runs in a third event loop has the same three cases. All three passed natively.
A `javascript:` URL document in a cross-site frame has the same three cases. All three passed natively.
A `javascript:` URL result that is an inactive entry of a frame's history has two shared cases, and exit and kill variants of each. Recovery removes the entry that a diff enters and cleans the reload data of a first entry that none enters. All six passed natively, and both outcomes have a control.
A popup that inherited a sandboxed frame's flags keeps them through reload from its crash page, back to a page that recovery closed, and an embedder load. Script-thread unwind, content-process exit, and host SIGKILL passed natively.
A popup's page that history eviction closed, outside crash recovery, keeps them too when back rebuilds it. A shared case covers it. See [Next steps](#next-steps).
A `javascript:` URL result that history eviction closes is not dropped. Back renders the result again. A shared case records that baseline, and whether eviction must drop the result is an open owner decision. See [Owner decisions](#owner-decisions).
Popups from a `target=_blank` link in a sandboxed frame and from a document with a CSP `sandbox` directive have the same cases: embedder load, eviction rebuild, and reload and back after script-thread unwind, content-process exit, and host SIGKILL. All passed natively.
Interruption of running JavaScript revokes the interrupted evaluation's host callback and reply, and leaves page-owned timers and promise jobs and the document's scope in place. Two shared cases check this, and the patch needed no change.
No new milestone is authorized.

## Files expected to change

Continued work in this area touches only:

- `experiments/e4-dom-channel/src/document_scope.rs`: the S1 fixture and probes.
- `experiments/phase3/patches/servo-0.7-document-scope.patch`: the experimental engine patch, applied only by the preparation script to isolated package copies.
- `experiments/run_document_scope.py` and `experiments/test_document_scope_runner.py`: the runner and its tests.
- `docs/phase-3-document-scope.md`, `docs/phase-3-mechanisms.md`, and this handoff.
- New evidence JSON under `experiments/phase3/`.

Do not change product manifests, `Cargo.lock` pins, installed natives, product security configuration, or the accepted display scope.
Do not rewrite retained evidence JSON or historical logs.
Do not rename code identifiers, test markers, or output strings. Propose any such rename separately.

## Required behavioral outcome

- A child frame's failure (script-thread failure, content-process exit, forced termination of the fixture-owned child process, or a failed send) stays inside that frame when the parent's own top-level document runs in another event loop.
  The parent keeps its document, identity, scope, and pending callbacks. It receives exactly one frame failure notice and no crash notification.
  Each outermost failed frame navigates to Servo's error page in a new event loop. The error page has every sandboxing flag, an opaque origin, and no scripts.
- A view whose own top-level document ran in the failed event loop still fails as a whole view, with revocation and its own crash document.
  One failure can therefore notify several views.
- Crash recovery of a `javascript:` URL document shows Servo's error page with the failure reason, the origin `null`, and no running scripts.
  Reload fetches the document's URL without the result's `Content-Type` header. Back and forward cannot reach a removed `javascript:` URL history entry.
  This covers crash recovery. An entry that history eviction closes still renders its result again on back, until the owner decides otherwise.
- Reload from a crash page restores the failed load's original sandboxing flags, origin, and script behavior, including after history rebuilds the crash page in a new pipeline.
  This includes flags that a top-level document inherited, such as a popup of a sandboxed frame. Back to a top-level page whose pipeline recovery or history eviction closed restores them too.
- A popup keeps its inherited sandboxing flags for the life of its browsing context, including after a URL that the embedder loads. A view without inherited sandboxing loads as before. The fixture checks this for three sources: `window.open()` and a `target=_blank` link in a sandboxed frame, and `window.open()` in a document with a CSP `sandbox` directive.
- Every revocation reaches the host before its terminal callbacks. Retained replies from failed documents never pass the host allocation check.
  Views outside the failed event loop keep their scope and accept evaluation.

## Focused acceptance checks

Prepare, build, and run the fixture as described in [Reproduction](phase-3-document-scope.md#reproduction):

```sh
python3 experiments/prepare_document_scope.py --out target/phase3-document-backend
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_TARGET_DIR="$PWD/target" cargo build --offline --locked \
  --manifest-path target/phase3-document-backend/candidate/Cargo.toml \
  -p bulwark-experiment-e4 --features document-scope-multiprocess
python3 experiments/run_document_scope.py \
  --binary target/debug/bulwark-experiment-e4 \
  --preparation target/phase3-document-backend \
  --output target/phase3-document-backend-single-evidence
python3 experiments/run_document_scope.py \
  --binary target/debug/bulwark-experiment-e4 \
  --preparation target/phase3-document-backend \
  --output target/phase3-document-backend-multiprocess-evidence --multiprocess
python3 -m unittest discover -s experiments -p test_document_scope_runner.py -v
```

Expected results at this checkpoint:

- The same-site child navigation cases require the current pipeline in `pipeline_id` and in the path's last step, and the pending pipeline in `pending_pipeline_id`. Every frame notice path has `resolution` `Complete`.
- Single-process mode runs 102 scope cases. It runs 70 in `documents`, 17 in `frames`, and 15 in `frame-paths`.
- Multiprocess mode adds 77 cases in `processes` for a total of 179.
- Both modes expect `javascript-url-nested-frame-failure` and `javascript-url-nested-frame-history-failure` in `frames`, after `javascript-url-blank-failure`. Multiprocess mode expects `javascript-url-nested-frame-process-exit`, `-process-kill`, `javascript-url-nested-frame-history-process-exit`, and `-process-kill` in `processes`, after the `javascript-url-blank-process` variants. A host evaluation navigates a view to a `javascript:` URL whose result has an `<iframe src>` for a same-site path. The result and its frame render once (one request for the frame's page, one console message from each script), and loading the frame adds no history entry. The failure takes the whole view with its frame, with one crash notification and no frame notice. The crash document is Servo's error page with the reason, the origin `null`, no result, marker, or frame, and no running script. First variant (the result is current): reload fetches the source page, with the real origin, no frame, and a running script, and a later page, back, and forward never render the result or frame again. Second variant (a later page follows the result): recovery drops the result's entry (history length 2), back reaches the start page, forward restores the crash page, and a second back reaches the start page. Neither variant requests the frame's page a second time or logs a second message.
- Both modes expect `javascript-url-blank-failure` in `frames`, after `javascript-url-evicted-entry`. Multiprocess mode expects `javascript-url-blank-process-exit` and `-process-kill` in `processes`, after the `frame-javascript-url-first` variants. A popup from `window.open()` with no URL navigates its initial `about:blank` to a `javascript:` URL. The result renders once (one image request, one console message). The failure takes the popup and its opener. The opener's error page shows the reason. The popup's crash document is blank at `about:blank`, with the origin that the popup inherited, no result, marker, or failure text, and a running inserted script. The inherited origin is a recorded baseline (`BLANK_CRASH_KEEPS_OPENER_ORIGIN` is `true`), not a requirement, and it differs from the `null` origin of `about-blank-failure`. Reload, back, and forward give blank documents with the opener's origin and no result, with no second image request or message.
- Both modes expect `javascript-url-evicted-entry` in `frames`, after `frame-javascript-url-first-failure`. It runs in a fresh view with a history limit of one, and restores the limit. The result must render once first (one image request, one console message). Back to the evicted entry must show the recorded baseline: the result's marker and text, history length 3, a second image request, a second console message, and no new request for the source page. The case is a baseline, not a requirement.
- Both modes expect `frame-javascript-url-entry-failure` and `frame-javascript-url-first-failure` in `frames`, after `frame-javascript-url-failure`. Multiprocess mode expects their exit and kill variants in `processes` (`frame-javascript-url-entry-process-exit`, `-process-kill`, `frame-javascript-url-first-process-exit`, `-process-kill`), each after `frame-javascript-url-process-exit` or `-process-kill` of the same kind. In the entry case the parent's history is one entry shorter after recovery, and back must rebuild the first document, not the result. In the first case back must fetch the frame's own source again. Neither may request the result's image again or post a new result message.
- Both modes expect `interruption-revokes-host-work` and `interruption-spares-sibling-evaluations` in `documents`. They run after `interrupted-scheduled-work` and before `uninterrupted-long-evaluation`. The first interrupts a running script that scheduled a promise reaction and a timer, and requires one `Cancelled` callback, no allocation for it, no second delivery after the timer ran, and an unchanged scope. The second requires that an evaluation queued behind the interrupted one, and one that its callback submits, each succeed and pass the allocation check.
- Both modes expect `inherited-sandbox-link-embedder-load`, `-evicted-entry`, and `-crash-reload`, and the same three with `csp`, in `documents`. They follow the frame source's `inherited-sandbox-evicted-entry` and run before `inherited-sandbox-crash-reload`. Multiprocess mode expects `inherited-sandbox-link-process-exit`, `-process-kill`, and the same two with `csp`, in `processes`.
- The link and CSP cases check the same states as the frame source's cases: the popup's origin `null` and running scripts before each failure, after reload, after back to a closed page, and after the embedder's next page. The CSP opener's own origin must be `null` first. The link source has no popup with no URL, and the CSP source has no unsandboxed control popup.
- Both modes expect `inherited-sandbox-embedder-load` and `inherited-sandbox-evicted-entry` in `documents`. They run before `inherited-sandbox-crash-reload`. Neither has exit or kill variants, because neither is a failure path.
- The three frame `javascript:` URL cases read the error page's load data through the load data probe. The load data's URL must be the frame's own URL, with no `javascript:` URL result and no `Content-Type` header. Before the failure, the live result's load data must hold both, which shows that the probe sees them.
- Both modes expect `frame-javascript-url-failure` in `frames`. Multiprocess mode expects `frame-javascript-url-process-exit` and `frame-javascript-url-process-kill` in `processes`.
- Both modes expect `frame-sibling-third-loop-failure` in `frame-paths`. Multiprocess mode expects `frame-sibling-third-loop-process-exit` and `frame-sibling-third-loop-process-kill` in `processes`.
- Both modes expect `frame-sibling-failed-loop-failure` in `frame-paths`. Multiprocess mode expects `frame-sibling-failed-loop-process-exit` and `frame-sibling-failed-loop-process-kill` in `processes`.
- Every frame notice case checks the exact path. Active roots have cases with one, two, and three steps. Each depth has script-thread unwind, content-process exit, and host SIGKILL cases. Inactive back and forward roots have a one-step case with `active: false`. The inactive root grants no scope.
- The frame source's inherited sandbox cases check the popup's origin `null` and running scripts before each failure, after reload, after back to a closed page, and after the embedder's next page. Each crash page has the origin `null` and runs no scripts.
- Both modes expect `parser-blocking-open-reset`, `parser-child-open-reset`, and `parser-timer-open-reset` in `documents`.
- Both modes also expect `cross-origin-history`, `srcdoc-replacement`, `parser-open-guard`, and `parser-active-open-reset` in `documents`.
- Each part runs in its own engine process, prints exactly its own markers, and reports its own case count. Each repeat covers every case of its mode once.
- Both backend loss cases pass in their own engine processes in each mode. Both existing Servo controls pass.

The nested frame checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, in 94 seconds, with the final runner and test files). The fixture's per-part constants (`FRAME_CASES` 17, `PROCESS_CASES` 77, `DOCUMENT_CASES` 70, `FRAME_PATH_CASES` 15) match the runner.
A fresh preparation applied the unchanged patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature. The E4 crate had no Clippy warning. The build used the worktree's own target directory, and the patched Servo crates built in 47 seconds. The binary came from the final fixture (sha256 `0ee8c229…`), and the runner's results record that fixture hash.
The native runs passed on the host. Single-process mode ran 102 cases in each of three repeats, in 1:44 of wall time. Multiprocess mode ran 179 cases in each of three repeats, in 10:02. Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds by log span for the three repeats: single-process `documents` 8 to 9, `frames` 10, `frame-paths` 12. Multiprocess `documents` 60, `frames` 40, `frame-paths` 43, `processes` 53. Each is against an 80-second fixture deadline (30 in single-process mode). A direct run of multiprocess `processes` took 59 seconds of wall time and `frames` 39.7.
The first build of the cases passed on the first run, so no fixture error needed a fix. The Markdown link check was not run, because the local script is not a repository file. The portable tests and portable Clippy were not run.

The blank result checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, in 90 seconds, with the final runner and test files). The fixture's per-part constants (`FRAME_CASES` 15, `PROCESS_CASES` 73, `DOCUMENT_CASES` 70, `FRAME_PATH_CASES` 15) match the runner. A first test run failed on the two stale constants in the test file, which the final files fix.
A fresh preparation applied the unchanged patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature. The E4 crate had no Clippy warning. The worktree had no cached target directory, so the build was cold and the whole candidate built in the worktree's own `target` in under two minutes.
The native runs passed on the host. Single-process mode ran 100 cases in each of three repeats, in 1:46 of wall time. Multiprocess mode ran 173 cases in each of three repeats, in 9:46. Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0. The part times are in the evidence, from log spans.
The review round changed the fixture (the constant, the PASS clause), so the build, the native runs, the tests, and the checks were repeated with the final files; the numbers above are from that round. The scratch trial of the proposed change and the control ran against that fixture too.
The first build of the case failed once at its own assertion, because its next page's path started with the interception prefix `/js-blank-`. The fixture bug, not the engine, counted that request. The path was renamed before any native run.
The Markdown link check was not run, because the local script is not a repository file. The portable tests and portable Clippy were not run.

The evicted entry checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, in 103 seconds, with the final runner and test files). The fixture's per-part constants (`FRAME_CASES` 14, `PROCESS_CASES` 71, `DOCUMENT_CASES` 70, `FRAME_PATH_CASES` 15) match the runner.
A fresh preparation applied the unchanged patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature. The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one warning. The build used the main checkout's cached target directory. The patched Servo crates built in 52 seconds.
The native runs passed on the host. Single-process mode ran 99 cases in each of three repeats, in 1:51 of wall time. Multiprocess mode ran 170 cases in each of three repeats, in 9:49. Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 9.1 to 9.5, `frames` 10.3 to 10.6, `frame-paths` 14.3 to 14.8. Multiprocess `documents` 61.4 to 61.7, `frames` 33.9 to 34.0, `frame-paths` 45.3 to 45.4, `processes` 52.5 to 52.8. Each is against an 80-second fixture deadline.
The control edits one copied `servo-constellation/constellation.rs` in its own preparation of the unchanged patch (hash `e0f53b12…`, was `fd4f627c…`): `trim_history` and `handle_discard_document` drop the result from the load data. The checked-in baseline failed against it in all six direct runs of `frames`, with exit status 1, at its own named assertion. The same edit with the constant `false` in a fixture copy passed three runs of `frames` and one of `documents`.
The Markdown link check was not run, because the local script is not a repository file. `git diff --check` passed. The portable tests and portable Clippy were not run.

The frame history checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, in 97 seconds, with the final runner and test files). The fixture's per-part constants then were `FRAME_CASES` 13, `PROCESS_CASES` 71, `DOCUMENT_CASES` 70, and `FRAME_PATH_CASES` 15.
A fresh preparation applied the unchanged patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature. `cargo check` was not run separately.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one warning. The build used the main checkout's cached target directory. The patched Servo crates built in 47 seconds. The binary came from the final formatted fixture.
The native runs passed on the host. Single-process mode ran 98 cases in each of three repeats, in 1:45 of wall time. Multiprocess mode ran 169 cases in each of three repeats, in 9:40.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 9.1 to 9.4, `frames` 10.2 to 10.3, `frame-paths` 13.0 to 13.1. The single-process fixture deadline is 30 seconds. No repeat was slow at its first `documents` run this time. The runner tests ran before the native runs.
Multiprocess `documents` 60.1 to 60.3, `frames` 33.3 to 33.4, `frame-paths` 44.5, `processes` 52.7 to 52.8. Each is against an 80-second fixture deadline. The six new cases added about 5 seconds to multiprocess `frames` and about 3 seconds to `processes`.
Two negative controls each edit one copied `servo-constellation/constellation.rs` in their own preparation of the unchanged patch. The drop control (`if javascript_url && !frame`) failed `frames` in all six runs at `frame-javascript-url-entry-failure` and `processes` in all three at `frame-javascript-url-entry-process-exit`. The fallback control (no reload-data cleanup of an entry that no diff enters) failed `frames` at `frame-javascript-url-first-failure` in all six runs and `processes` at `frame-javascript-url-first-process-exit` in all three, and the entry cases passed.
The isolated runs used a binary with an env-gated hook that the checked-in fixture lacks. They failed in all 12 runs of the drop control and in all six first-case runs of the fallback control. The entry variants passed in all six runs under the fallback control. An unmodified preparation with the hook passed all eight runs it was given.
Each failing run ended with `E4 process deadline exceeded`, so the log does not name the assertion. The last passing marker names the case, and one diagnosed isolated run of each control showed the intended blocked wait. `documents` and `frame-paths` passed in the first repeat of each mode under both controls. Repeats 2 and 3 ran only `frames` and `processes`.
The Markdown link check was not run, because the local script is not a repository file. `git diff --check` passed. The portable tests and portable Clippy were not run.

The interruption checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, in 95 seconds, with the final runner and test files).
A fresh preparation applied the unchanged patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one warning. The build used the main checkout's cached target directory. The patched Servo crates built in 56 seconds. A first build and its runs missed the new `DOCUMENT_CASES` constant of the fixture, and its `documents` summary reported 68 cases, so the runner marked it incomplete. The native runs below are of the corrected build.
The native runs passed on the host. Single-process mode ran 96 cases in each of three repeats, in 1:45 of wall time. Multiprocess mode ran 163 cases in each of three repeats, in 9:14.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 9.1 to 11.6, `frames` 8.9 to 10.7, `frame-paths` 13.0. The single-process fixture deadline is 30 seconds.
Multiprocess `documents` 60.0 to 60.5, `frames` 27.8 to 28.3, `frame-paths` 44.4 to 44.7, `processes` 49.1 to 49.6. Each is against an 80-second fixture deadline.
The first single-process `documents` repeat was slow again (11.6 seconds against 9.1). The runner tests did not run during it. The cause is not established.
One negative control edits one copied `servo/javascript_evaluator.rs` in its own preparation of the unchanged patch, so that cancelling one evaluation drops every pending evaluation of its view. It ran three times against every part in each mode, as direct runs of a private binary. `documents` failed in all six runs at the queued evaluation of `interruption-spares-sibling-evaluations`, after 16 markers had passed, with exit status 1. `frames`, `frame-paths`, and `processes` passed in all runs.
The Markdown link check was not run, because the local script is not a repository file. `git diff --check` passed. The portable tests and portable Clippy were not run.

The inherited sources checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, in 93 seconds, with the final runner and test files).
A fresh preparation applied the unchanged patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature. `cargo check` was not run separately.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one warning. The build used the main checkout's cached target directory. The patched Servo crates built in 46 seconds. The binary came from the final formatted fixture.
The native runs passed on the host. Single-process mode ran 94 cases in each of three repeats, in 1:43 of wall time. Multiprocess mode ran 161 cases in each of three repeats, in 9:15.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 9.0 to 11.3, `frames` 8.9 to 9.0, `frame-paths` 13.0. The single-process fixture deadline is 30 seconds.
Multiprocess `documents` 60.1 to 60.5, `frames` 28.0 to 28.1, `frame-paths` 44.7 to 44.8, `processes` 49.3 to 49.4. Each is against an 80-second fixture deadline. `documents` is at 75 percent of it, up from 47 seconds.
The first single-process `documents` repeat was slow again (11.3 seconds against 9.0). The cause is not established.
Two negative controls each edit one copied `servo-script` source in their own preparation of the unchanged patch. Each ran three times against every part in each mode.
The CSP control reads the popup's flag set from the opener's creation flags. `documents` failed in all six runs at `inherited-sandbox-csp-embedder-load`, and `processes` in all three at `inherited-sandbox-csp-process-exit`. The link control gives a link navigation an empty creation flag set. `documents` failed in all six runs at `inherited-sandbox-link-evicted-entry`, and `processes` in all three at `inherited-sandbox-link-process-exit`. `frames` and `frame-paths` passed under both.
The isolated fixture copies ran the later cases first and alone, three runs each. Every run failed, including both kill variants, with exit status 1: 24 runs for the CSP control, and 18 for the link control, whose `embedder-load` case passed in all six runs. The error text of the CSP runs varied between runs, and its cause is not established.
An unmodified preparation with the same fixture copy passed all 16 isolated runs.
The Markdown link check was not run, because the local script is not a repository file. `git diff --check` passed. The portable tests and portable Clippy were not run.

The frame load data checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, after the final edits, in 92 seconds).
A fresh preparation applied the changed patch without fuzz. The isolated candidate passed offline, locked `cargo build` and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature. `cargo check` was not run separately.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one warning. The build used the main checkout's cached target directory. The patched Servo crates rebuilt in 47 seconds.
A first build had a fixture that rustfmt would reformat. It was formatted and rebuilt, and the native runs are of the final fixture. A multiprocess run of the first build was stopped before it finished and is not recorded.
The native runs passed on the host. Single-process mode ran 88 cases in each of three repeats, in 1:41 of wall time. Multiprocess mode ran 151 cases in each of three repeats, in 8:31.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 8.3 to 10.7, `frames` 9.0, `frame-paths` 13.0 to 13.2. The single-process fixture deadline is 30 seconds.
Multiprocess `documents` 47.1 to 47.3, `frames` 28.5 to 28.6, `frame-paths` 45.6 to 45.9, `processes` 46.5. Each is against an 80-second fixture deadline.
The first single-process `documents` repeat was slow again (10.7 seconds against 8.3). The runner tests did not run during it. The cause is not established.
One negative control edits one copied engine source in its own preparation of the changed patch. A contained frame's crash load keeps the failed document's load data. It failed `frames` in all six full runs at `frame-javascript-url-failure`, and `processes` in all three at `frame-javascript-url-process-exit`, with exit status 1. `frame-paths` passed.
The isolated fixture copy ran each variant first and alone. The exit variant and the kill variant each failed in all three runs. The copy with the edit reverted passed all four runs that it was given.
The Markdown link check was not run, because the local script is not a repository file. `git diff --check` passed. The portable tests and portable Clippy were not run.

The inherited embedder load checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, with the final runner and test files).
A fresh preparation applied the changed patch without fuzz. The patch adds one patched file, `servo-constellation/constellation_webview.rs`. The isolated candidate passed offline, locked `cargo build`, `cargo check`, and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one `__eh_frame` size warning. The build used the main checkout's cached target directory. The binary came from the final source edit, and a later rebuild gave the same hash.
The native runs passed on the host. Single-process mode ran 88 cases in each of three repeats, in 1:41 of wall time. Multiprocess mode ran 151 cases in each of three repeats, in 8:23.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 8.3 to 10.9, `frames` 8.9, `frame-paths` 13.0 to 13.1. The single-process fixture deadline is 30 seconds.
The first single-process `documents` repeat was slow again (10.9 seconds against 8.3). The runner tests did not run during it. The cause is not established.
Multiprocess `documents` 45.9 to 46.2, `frames` 27.8 to 28.0, `frame-paths` 44.7 to 44.8, `processes` 46.4 to 46.5. Each is against an 80-second fixture deadline.
The two new cases added about 2 seconds to single-process `documents` and about 1 second in multiprocess mode.
Two negative controls each edit one copied engine source in their own preparation of the unchanged patch. Each failed in all six direct runs of the `documents` part, three in each mode, with exit status 1.
Restoring the default embedder load fails `inherited-sandbox-embedder-load` at its first embedder load, with the origin `https://frame-site.invalid`. Restoring the default parameters in the history rebuild fails `inherited-sandbox-evicted-entry`, with the origin `https://bulwark.invalid`. The embedder load case passes under that control.
The new cases run before `inherited-sandbox-crash-reload`, so each control fails at a new case. Each control stops at its first failure.
The Markdown link check was not run, because the local script is not a repository file. The portable tests and portable Clippy were not run.

The frame notice pipelines checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests (run without `-v`, before the native runs).
A fresh preparation applied the changed patch without fuzz, and a second preparation gave byte-identical copies of the two changed engine sources. The isolated candidate passed offline, locked `cargo build`, `cargo check`, and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings, and the linker printed one `__eh_frame` size warning. The build used the main checkout's cached target directory.
The native runs passed on the host. Single-process mode ran 86 cases in each of three repeats, in 1:37 of wall time. Multiprocess mode ran 149 cases in each of three repeats, in 8:19.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 8.0 to 8.1, `frames` 8.8, `frame-paths` 13.0. Multiprocess `documents` 44.2 to 45.1, `frames` 27.4 to 27.8, `frame-paths` 44.4 to 44.8, `processes` 46.5 to 47.0.
One negative control restores the first-seen choice in a copied engine source. It failed in all six direct runs of `frame-paths`, three in each mode, at `frame-child-same-site-navigation-failure`. Five runs exited with status 1 and one single-process run with signal 11 after the same error.
The Markdown link check was not run, because the local script is not a repository file. `git diff --check` passed. The portable tests and portable Clippy were not run.

The frame `javascript:` URL checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests with a fake binary.
A fresh preparation applied the unchanged patch. The isolated candidate passed offline, locked `cargo build`, `cargo check`, and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings. The binary was built after the final source edit, and the runs recorded the final fixture hash.
The native runs passed on the host. Single-process mode ran 86 cases in each of three repeats, in 1:40 of wall time. Multiprocess mode ran 149 cases in each of three repeats, in 8:19.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 8.1 to 10.9, `frames` 8.9 to 9.0, `frame-paths` 12.9 to 13.0. The single-process fixture deadline is 30 seconds.
The first single-process `documents` repeat was slow again (10.9 seconds against 8.1). The runner tests ran before the native runs. The cause is not established.
Multiprocess `documents` 45.0 to 45.2, `frames` 27.8 to 28.1, `frame-paths` 44.4 to 44.6, `processes` 46.2 to 46.5. Each is against an 80-second fixture deadline.
The new shared case added about 0.5 seconds to the single-process `frames` part and about 3 seconds to the multiprocess one. The two new process cases added about 1.5 seconds to `processes`.
The Markdown link check and `git diff --check` passed. The link check is a local script, not a repository file.
No negative control was recorded. The portable tests and portable Clippy were not run.

The third-loop sibling checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests with a fake binary.
A fresh preparation applied the unchanged patch. The isolated candidate passed offline, locked `cargo build`, `cargo check`, and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings. The binary was built after the final source edit.
The native runs passed on the host. Single-process mode ran 85 cases in each of three repeats, in 1:37 of wall time. Multiprocess mode ran 146 cases in each of three repeats, in 8:09.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 8.1 to 8.3, `frames` 8.2 to 8.6, `frame-paths` 12.9 to 13.3. The single-process fixture deadline is 30 seconds.
Multiprocess `documents` 44.8 to 45.9, `frames` 24.9 to 25.5, `frame-paths` 44.2 to 45.8, `processes` 44.7 to 45.1. Each is against an 80-second fixture deadline.
The Markdown link check and `git diff --check` passed. The link check is a local script, not a repository file.
No negative control was recorded. The portable tests and portable Clippy were not run.

The failed-loop sibling checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests with a fake binary.
A fresh preparation applied the unchanged patch. The isolated candidate passed offline, locked `cargo build`, `cargo check`, and `cargo clippy --no-deps -- -D warnings` with the `document-scope-multiprocess` feature.
The E4 crate had no Clippy warning. Servo dependencies printed their existing compiler warnings.
The native runs passed on the host. Single-process mode ran 84 cases in each of three repeats, in 1:34 of wall time. Multiprocess mode ran 143 cases in each of three repeats, in 8:00.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0.
Part times in seconds for the three repeats: single-process `documents` 8.2, `frames` 8.2 to 8.3, `frame-paths` 12.3 to 12.4. The single-process fixture deadline is 30 seconds.
Multiprocess `documents` 45.7 to 48.2, `frames` 25.2 to 25.6, `frame-paths` 41.9 to 42.6, `processes` 43.0 to 43.2. Each is against an 80-second fixture deadline.
The Markdown link check and `git diff --check` passed. The link check is a local script, not a repository file.
No negative control was recorded. The portable tests and portable Clippy were not run.

The parser-blocking open checkpoint passed the Rust formatting check, the Python syntax check, and all 12 runner tests with a fake binary.
The isolated candidate passed offline, locked `cargo check` and `cargo clippy --no-deps` with the `document-scope-multiprocess` feature.
Both Cargo commands used the cached SpiderMonkey archive.
At `459ee50`, the child checkpoint passed the same checks and all 12 runner tests with a fake binary.
At `080c356`, the timer checkpoint passed the same Rust formatting and Python syntax checks, the 12 runner tests, and the isolated Cargo check.
A native preflight with the previous binary stopped in Surfman IOSurface setup.
The failed-loop sibling checkpoint's native runs then covered the page timer, loading child, and parser-blocking open cases.

The `a42abb5` checkpoint passed all 12 runner tests with a fake binary.
The patch applied without fuzz to fresh copies of the published packages for each of seven preparations. The Markdown link check and `git diff --check` passed.
Each negative control edited one copied engine source after the preparation script applied the unchanged patch. Each ran from a private binary copy, as direct invocations of the `documents` part. The edit diffs and their hashes are in the evidence.
The cross-origin control also ran from a fixture copy in its preparation that runs that case first and alone. With the unchanged patch, that copy passed.
The native runs of a fresh unmodified build passed on the host. Single-process mode ran 80 cases in each of three repeats, in 1:29 of wall time. Multiprocess mode ran 137 cases in each of three repeats, in 7:48.
Every part, both backend loss cases, the Servo contracts, and the E4 baseline exited 0. The binary was built with `--offline --locked`.
Part times in seconds for the three repeats: single-process `documents` 6.9 to 9.7, `frames` 7.9 to 8.1, `frame-paths` 11.1 to 11.7. The single-process fixture deadline is 30 seconds.
Multiprocess `documents` 45.7 to 45.8, `frames` 25.8 to 25.9, `frame-paths` 40.1 to 40.3, `processes` 41.4 to 41.6. Each is against an 80-second fixture deadline.
The first single-process `documents` repeat was slow again (9.7 seconds against 6.9). The runner tests ran during it. The cause of the slow first repeat is not established.
At the failed-loop sibling checkpoint, no single-process repeat was slow. The runner tests ran before the native runs.
The earlier checkpoints also compared marker sites, ran 61 portable tests and portable Clippy, and reviewed the notice integration. This checkpoint did not repeat those checks.
See [Local evidence](phase-3-document-scope.md#local-evidence) for the negative controls and timing.

These fixture runs need native macOS graphics and window-server access.
Run them on the host. Do not change or attempt to circumvent the agent's execution environment.
If that access is unavailable, complete static checks and leave the graphical execution commands for the owner.

## Explicitly excluded or deferred work

- No product dependency pin, product engine configuration, installed native, or product security configuration changes.
  The experimental patch never enters the product build.
- Process-termination cases (child exit, host SIGKILL of a fixture-owned child) and fault-injection cases (intentional test-triggered engine failure, backend loss) are targeted validation.
  Run them when recovery logic changes. They are not required for documentation or unrelated edits.
- Servo content-process sandboxing stays disabled only in this local experimental fixture configuration. Do not generalize that to the product.
- E5 (simultaneous live web splits) remains deferred. The accepted display scope is one visible webview per native window.
- The small Linux investigation remains deferred. No remote CI, native-input, Linux, or release-latency result applies to this checkpoint.
- Owner review remains pending for the D6/E5 prerequisite, the extension format, the reader-site tasks, and the decision timeout policy.

## Implementation summary

The [mechanism report](phase-3-mechanisms.md) records the P3.1 probes.
Deferred navigation, deferred resource responses, bounded observer drains, and local `bulwark://` rendering passed under one visible view.
The final release DOM prototype used two requests, with p50 values of 0.095333 ms in Tiered and 0.090500 ms in TreeWalk.
These measurements exclude the future node registry and JSON schema conversion. C6 remains pending.

The [document scope report](phase-3-document-scope.md) records the S1 prototype in detail:

- The engine patch assigns each document a pipeline plus an engine-issued incarnation, checked at execution and after serialization.
  Lifecycle notifications activate and revoke top documents. History reactivation receives a fresh incarnation.
  A host allocation check rejects obsolete replies before any host state changes.
- Pending callbacks close execution permits on revocation, cancellation, release, and shutdown.
  A per-script-thread watcher interrupts running JavaScript when a permit closes. Interruption cannot undo earlier effects or revoke already-scheduled promise reactions and timers.
- The process lifeline connects child exit and forced termination to the same recovery path as an intentional test-triggered engine failure.
  Constellation loss revokes every view and finishes shutdown locally.
- Construction, partial-response, synchronous-construction, cross-site parsing, pending-frame, and frame-path audits characterize failure behavior at each lifecycle point.
  Frame containment, the frame failure notice, the send-error rule, and the crash-page fixes implement the owner decisions.

The callback and delegate audits established that one panicking callback or delegate must not skip terminal delivery to the rest of a revoked batch.
The prototype attempts every delegate notification and terminal callback before it resumes the first panic.
The host must revoke local scope before any fallible work in those notifications.

## Open requirements

P3.1 remains open on these requirements:

- Engine document identity and protocol-source binding to the current privileged document.
  Custom-protocol metadata distinguishes four frame contexts, but the binding remains unproven.
- Navigation redirect and outbound request rewrite mechanisms.
- Evaluator authority across asynchronous work.
  Both evaluator modes reproduce missing authorization checks under namespace-only restriction. No restricted extension loader is exposed.
- Production subscription scheduling and registry memory measurements.

The [contract draft](phase-3-contracts.md) and two proposed ADRs record intended boundaries without changes to product behavior or pins.
The namespace-only counterexamples demonstrate missing restriction. They do not establish capability enforcement or authorize restricted extension loading.
Page-controlled agent data is not authenticated host metadata. A custom protocol alone does not establish a privileged bridge.

## Owner decisions

The [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-24) in the Phase 3 plan are authoritative.
They cover crash-page replacement for a failed pending navigation, recoverable error pages with a native error state, frame failure containment,
the `javascript:` URL crash rule, failed views at `about:blank`, the `servo-net` patch approval, the frame failure notice, the send-error rule, and the history drop.
The 2026-11-30 decisions cover the sibling recovery rule, two failed pipelines of one frame, unresolved path roots, popup sandboxing after an embedder load, sandboxed entry rebuilds, the aborted-parser baseline, interrupted-script work, and negative controls. The development rounds through `8f24688` implemented them.
The 2026-12-01 decisions adopt the healthy-sibling controls, require a load-data probe for the frame `javascript:` URL cases, and add two inherited sandboxing sources.
They accept the newest-pending notice rule, the source evidence for unresolved path marks, and Servo's CSP-including target snapshot flags. They put the interruption fixtures next.
The next development rounds implement them before other P3.1 work.
Open since the evicted entry checkpoint: back to an evicted `javascript:` URL entry renders the result again, because the 2026-11-24 drop covers crash recovery only. The owner decides whether eviction, and document discard, must drop the result as recovery does. The proposed change is one line in `trim_history` and one in `handle_discard_document` (`Self::without_javascript_result`). A yes means that a round applies it, flips `EVICTED_RESULT_RENDERS_AGAIN` to `false`, and adds a discard fixture. A no keeps the recorded baseline.
Open since the blank result checkpoint: a popup's crash document at `about:blank` keeps the origin that the popup inherited from its opener and runs scripts. This differs from the `about-blank-failure` observation, where the blank crash document has the origin `null`. The 2026-11-24 decision relies on the native error state for failed views at `about:blank`, and it does not cover a popup's origin. The cause is that the popup's crash load keeps `creator_pipeline_id` and the script-load origin snapshot, and the synchronous `about:blank` path aliases the creator's origin. The owner decides whether a popup's blank crash document must have an opaque origin, and whether it must also run no scripts. The proposed change for the origin is one edit in `script_thread.rs`, `pre_page_load`: a crash load takes `None` as its source origin in the synchronous branch. A yes means that a round applies it, flips `BLANK_CRASH_KEEPS_OPENER_ORIGIN` to `false`, and, if scripts must stop too, finds a further change for the sandboxing flags, which no trial covered. A no keeps the recorded baseline. The case asserts the observed origin as a baseline, not a requirement. The scratch trial passed `frames` and the full `processes` and `documents` parts (see the checkpoint paragraph). Whether the crash document can reach its opener through `window.opener` after the opener recovers to a same-site page is unchecked.
The 2026-11-28 decisions require a structured frame path in the frame failure notice, rooted at the document that contains the frame tree, including an inactive back or forward entry.
They also accept the current drop of frame history after whole-view crash recovery, with a recursive history left as future work.

## Limitations of current evidence

- Servo content-process sandboxing is disabled only in this local experimental fixture configuration (macOS arm64, software rendering).
  The product keeps its existing single-process configuration.
- The actual-unwind fixture uses Servo's public panic-reporting setup with `hard_fail = false`. The product keeps its existing engine configuration.
- These builds retained the previous line-table debug configuration. Backend cleanup completed 1,472 to 1,501 milliseconds after the crash request; the unwind delay's cause is not established.
- The inactive parent cases fail an inactive parent's frame through a popup of the frame's site, because the frame probes read only the active document's frames.
  The notice's `document` field names the active document as context. The frame's path starts at the inactive document, with `active` false and the identity that the engine last issued for it. The fixture asserts that path, that the host admission check rejects the root, and that the engine rejects a scoped evaluation for it.
  The same-site child navigation case now requires both of the frame's failed pipelines in every run: the current one in the path's last step and `pipeline_id`, the pending one in `pending_pipeline_id`. A child frame's navigation of the top-level document has no fixture.
- The `frame-parent-loop-pending-failure` case fails the loaded child's script thread while the frame's same-site navigation waits in the top-level document's event loop. Multiprocess mode checks that the pending pipeline shares the parent's process. Single-process mode has no probe for that pipeline's event loop.
  The case treats the pending navigation as the failed frame's own, so the late response competes with the crash page.
  The case has a negative control, which fails it only in isolation. See [Negative control for the parent-loop case](phase-3-document-scope.md#negative-control-for-the-parent-loop-case).
  Content-process exit and kill at this layout have fixtures in `processes`. Native runs passed. See the [parent-loop pending evidence](../experiments/phase3/document-parent-loop-pending-evidence-2026-11-28.json) and the [parent-loop process evidence](../experiments/phase3/document-parent-loop-process-evidence-2026-11-28.json).
- The `frame-sibling-pending-failure` case fails a cross-site frame while a sibling's same-site navigation waits in the top-level document's event loop. The sibling is the first frame and the failed frame is the last, because the frame probes read the newest frame.
  The engine kept the sibling's current document and pending pipeline, as required. The fixture checks the sibling's record from the child frames probe, and in multiprocess mode that the pending pipeline stays in the parent's process.
  The probes give no identifier for the sibling's pending pipeline, and none reads the sibling's current process or the top-level event loop's identifier. The completed navigation after release is the evidence that the pending pipeline survived. Single-process mode has no probe for the pending pipeline's event loop.
  Exit and kill at this layout have fixtures in `processes`. Native runs passed. The case has a recorded negative control (see [Recorded controls for the healthy-sibling cases](phase-3-document-scope.md#recorded-controls-for-the-healthy-sibling-cases)). It fails the case and its exit variant at the first failure of their parts, and the kill variant only in an isolated run. See the [sibling pending evidence](../experiments/phase3/document-sibling-pending-evidence-2026-11-28.json).
- The `frame-sibling-failed-loop-failure` cases fail Frame A's event loop through Frame B's pending pipeline, because the probes read the newest frame and its newest pending pipeline. Frame B is the last frame.
  Frame A's closed pipeline is the evidence that both pipelines shared one event loop. No probe reads Frame A's process. Single-process mode has no probe for the pending pipeline's event loop.
  No probe reads the URL of Frame B's error page. The crash load skips the request hook, and the page has an opaque origin. The source shows that the crash load uses the load data of the pending pipeline that the notice names.
  Frame B's current document runs in the parent's event loop. A Frame B whose current document runs in a third event loop has no fixture. The cases have a recorded negative control, which fails them only in isolated runs. See the [sibling controls evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) and the [failed-loop sibling evidence](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json).
- The `frame-sibling-third-loop-failure` cases fail Frame A, the newest frame, while Frame B's navigation to a third site waits in a third event loop. Frame B is the first frame.
  The probes give no identifier for Frame B's pending pipeline. In multiprocess mode, the fixture checks that the pending pipeline's process stays the same through the failure. The completed navigation after release is the evidence that the pipeline survived.
  No probe reads the process of Frame B's new document. Its event loop identifier differs from the parent's, the failed event loop, and Frame A's crash page's. Single-process mode has no probe for the pending pipeline's event loop before it completes.
  The cases have a recorded negative control, which fails them only in isolated runs. See the [sibling controls evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) and the [third-loop sibling evidence](../experiments/phase3/document-sibling-third-loop-evidence-2026-11-30.json).
- The `frame-future-parent-failure` cases fail the frame's event loop through a popup of the frame's site, as the inactive parent cases do. Multiprocess mode asserts that the popup and the frame share one process. Single-process mode has no probe for the popup's event loop, so the closed frame pipeline is the evidence.
  The path for a failed frame in a future-entry parent starts at the future document, as for a past entry.
  The readiness of the plain page that back reactivated is an observed value (empty: no new `dom-ready` or `load-complete`). The fixture requires it not to change.
- The `frame-view-crash-history` cases fail the parent's own event loop, so the view fails as a whole. A frame's error page cannot be reloaded alone: the embedding API reloads only a view, and the error page has an opaque origin and no scripts. The cases cover reload of the view's crash page, which loads the frame again.
  The owner accepted the resulting history for now (2026-11-28): the crash page replaces the parent's entry and the frame's entries (history length 2), back reaches the page before the parent, and forward rebuilds the crash page. The fixture asserts it exactly.
  Back and forward inside the reloaded frame leave the frame's reported path and load count unchanged, also observed. The closed frame pipelines are not read after the failure, because the child frames probe lists only live frames. The empty list is the evidence. The fixture's frame has no sandbox attribute, so the frame's own sandboxing after reload is not checked.
- The `frame-in-healthy-frame-failure` cases fail the inner frame's event loop through a popup of the inner frame's site, because the frame probes read only the active document's newest direct child.
  The path for a failed frame whose parent is another frame has two steps, the healthy outer frame and the failed inner frame, under the top-level document. The fixture asserts it.
  The `frame-nested-cross-failure` cases do not read the inner frame's process after the failure. The inner frame closes with its failed parent, and the case checks its browsing context is gone.
- The `frame-send-dead-thread` and `frame-send-dead-process` cases cover a send that reaches a really dead script thread or killed content process before the constellation reads the panic report or lifeline. The probe holds the constellation's thread to fix that order. The other order is the existing report and lifeline cases.
  A serialization error to a live event loop has no fixture, and the Servo sources have no message whose serialization can fail without an engine change. The other send-error callers (pipeline creation, frame navigation and load sends to a parent, focus) and a send to a group of frames have no fixture.
- A failed send to a group of frames has no notice fixture.
  The [three-step frame path](phase-3-document-scope.md#three-step-frame-path) has a script-thread unwind case for both modes, and [content-process exit and kill variants](phase-3-document-scope.md#exit-and-kill-variants-of-the-three-step-path) in `processes`. All passed natively.
  No probe reads the middle frame's process. It shares the outer frame's event loop identifier, which the fixture checks.
  The group fixtures cover script-thread unwind, content-process exit, and host SIGKILL for sibling frames and for a frame inside a failed frame.
- The engine marks a path whose root is unresolved. `RootWithoutIdentity` means the root pipeline has yet to receive an identity. `UnresolvedChain` means the parent chain broke and `frames` holds the steps that the engine could follow.
  No fixture layout produces either mark. A surviving frame has no broken chain, and the engine issues the root's identity at activation, before any frame of that document can fail. A fixture would need a contrived engine change.
  The fixture checks that every notice path is `Complete`, and that the host rule treats copies of real paths with each mark as incomplete. The engine's production of the marks is checked only by compilation and by reading the source.
- When several pending pipelines of one frame fail without its current pipeline, the notice names only the newest. No fixture covers that layout.
  The error page's use of the current pipeline's load data is read from the source. The load data probe that the `javascript:` URL cases use is not used by the same-site cases. The control for the same-site case is one regression edit to the merge rule.
- The group fixtures do not read the error page's sandboxing flags.
  The content-process id probe (`frame_content_process_id_for_document_scope_probe`) reports only the newest child frame's process, so the nested inner frame's process is never read.
  Its membership in the failed event loop rests on the event loop identifier that the child frames probe reports before the failure, which equals the outer frame's.
- The `frame-javascript-url-failure` cases have the child navigate itself to the `javascript:` URL, because the host has no evaluation path into a frame.
  No probe reads the frame error page's origin, sandboxing flags, scripts, or the URL that it was fetched from. The parent reads `SecurityError` for the child's site and for an opaque origin alike.
  The load data probe reads the error page's load data, not the page. The cases require the load data's URL to be the frame's own URL, with no result and no `Content-Type` header. That does not show what the crash fetch requested.
  The evidence that the result did not render or run again is the crash details, the new event loop, no new request for the result's image, and no new result message.
  A frame's error page cannot be reloaded alone, so the case reloads the view. The cases have a recorded negative control, which keeps the result in the frame's crash load data. It fails them in all full part runs of `frames` and `processes`, and the kill variant only in isolated runs. See the [frame load data evidence](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json).
  The control is one edit. A second plausible edit of the load data, such as keeping only the `Content-Type` header or only the result, is not recorded. The assertion checks both, and a run with one of them was not made.
- The load data probe reads the newest child frame of the active top-level document only. It reads the load data that the constellation keeps for the current pipeline. It does not show what a later reload of the frame would request, because the embedding API cannot reload one frame.
- A `javascript:` URL document at `about:blank` has a fixture, which records the popup's crash origin as a baseline.
- The nested frame cases (`javascript-url-nested-frame-failure`, `javascript-url-nested-frame-history-failure`, and their exit and kill variants) load a same-site frame into a top-level result and never navigate it, so no diff of the frame's browsing context lies inside the result's entries. They read the frame through the child frames probe, the parent's `contentWindow`, the host's request list, and console messages. The frame is not read after the failure, because the probe lists live frames only. The controls are direct runs of private binaries with an isolation hook, not runner runs. See the [nested frame evidence](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json).
- The `javascript-url-evicted-entry` case is a recorded baseline of a defect, not a requirement. It sets the history limit to one at run time, so the case closes the first entry's pipeline. It does not show a frame's evicted entry or a discarded document, which `handle_discard_document` keeps in the same way. The load data probe reads frame load data only, so the case reads the result through requests, a console message, the marker, and the view's text. The control and the trial of the proposed change are direct runs of private binaries, not runner runs. See the [evicted entry evidence](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json).
- The frame history cases (`frame-javascript-url-entry-failure`, `frame-javascript-url-first-failure`, and their exit and kill variants) have the host navigate the frame on after the result, because the host has no evaluation path into a frame. They read the removal through the parent's `history.length` and the rebuilt entry through the host's request list and the load data probe. No probe lists a frame's session history entries. The first-entry case shows the reload-data fallback only through the rebuilt entry's request. A frame's result that has frames of its own (the `inside` selection of diffs) has no fixture. The top-level result with a frame of its own has the nested frame cases, and a top-level result whose frame navigates after it loaded is Next step 9. A whole-view crash drops the frame's history with the failed document, so it has no such case.
  Both outcomes have a recorded control. Each failing control run ended with `E4 process deadline exceeded`, not a named assertion. One diagnosed isolated run of each showed the intended failure. The controls ran as direct runs of private binaries with an isolation hook, not as runner runs. Repeats 2 and 3 of each control ran only `frames` and `processes`. See the [frame history evidence](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json).
- The `parser-active-open-reset` case opens the document from a host evaluation. The `parser-timer-open-reset` case opens it from a page timer.
  In both cases, the loopback listener holds the body tail until after the reset.
  The write that follows the open is ignored, and a second open returns early, because Servo never clears the aborted-parser flag. These are observed upstream values.
- The `parser-child-open-reset` case checks the same write behavior in a child document. The frame probe exposes the browsing context and pipeline.
  A console marker orders the child case. The scoped evaluation checks the parsed state.
- The `parser-blocking-open-reset` case holds the speculative and actual script requests from the intercepted fixture page.
  It checks that the late responses leave the reset document and its scope intact.
- The four negative controls at `a42abb5` ran directly in the `documents` part.
  The `srcdoc` control's extra snapshot leaves the host gate unchanged. The cross-origin history control is caught first by the same-site `history` case, so its isolated run uses a reordered fixture copy.
- The inherited sandbox cases cover three sources of inherited flags: `window.open()` from a frame with `sandbox='allow-scripts allow-popups'`, a `target=_blank` link in such a frame, and `window.open()` in a top-level document with `Content-Security-Policy: sandbox allow-scripts allow-popups`. The probes read the origin and whether scripts run, not each flag.
  Other sources have no fixture, such as a link in a document with a CSP sandbox, an opener that navigates the popup, or a sandboxed frame that navigates the top-level document. A link navigation takes its load data's creation flags from the link's document, which lack CSP-derived flags. The effect for a link in a CSP-sandboxed document is not checked.
  The link source has no popup with no URL, and the CSP source has no unsandboxed control popup. The CSP opener's header comes from the fixture's intercepted response, not from a loopback listener. The allowed tokens are only `allow-scripts allow-popups`, so no source checks `allow-popups-to-escape-sandbox`.
  The fixture repeats each case for each source, because the source reading does not show the paths to be the same. The link and CSP controls each edit one source file, and the CSP control's isolated error text varied between runs.
  The stored flags are Servo's target snapshot when the pipeline was created. The specification appears to take a new snapshot when traversal rebuilds an entry. This audit did not check that closely. In the fixture's layout both give the popup's flags.
  The embedder load takes the browsing context's popup sandboxing flag set instead, which the specification names for a navigation of a top-level traversable.
  A load without the stored field uses its creation flags at reload. Pipelines that script creates, such as a popup's initial `about:blank`, have no such field, and no fixture covers them.
  A rebuilt frame entry keeps the upstream default target snapshot. A frame with a sandbox attribute after recovery has no fixture.
  The rebuild change applies to any closed top-level entry. A shared case covers one that history eviction closed, with `session_history_max_length` set to 1 at run time. Document discard has no fixture.
  The eviction case covers a popup whose first page the script navigation created. A rebuild of the initial `about:blank` has no fixture.
- An embedder load in the sandboxed popup keeps the inherited flags, through the popup sandboxing flag set that the constellation keeps for each top-level browsing context. The fixture requires the origin `null` and running scripts. The popup's flags allow scripts, so no fixture checks an inherited set that blocks scripts.
  Servo's script navigations still derive their target snapshot flags from the active document's flags, which also hold CSP-derived flags. The patch does not change that upstream approximation.
- One single-process run of the first negative control printed its error and then exited with signal 11 during teardown.
  In multiprocess mode, the send-error control reached the runner deadline because the engine destructor waited for shutdown completion after the fixture returned its error.
- One preliminary repeat timed out at the redirect. The final fixture waits for explicit history-traversal completion and exposes HTTP worker errors.
  Five diagnostic repeats passed after that change. The earlier timeout's exact cause remains unproven.
- The prior audit exposed a nonblocking read error on an accepted loopback socket. The fixture now explicitly selects blocking reads with a timeout.
  This change does not prove the earlier timeout's cause.

## Evidence

The [reproduction guide](phase-3-document-scope.md#reproduction) prepares the engine patch without product overrides.
Each evidence file records runs, source and binary hashes, negative controls, and local checks for its checkpoint.

| Evidence | Checkpoint |
|---|---|
| [Nested frame, 2026-12-03](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json) | Native runs of a top-level `javascript:` URL result with a same-site frame of its own, as the current document and as an inactive entry, failing with the whole view (script-thread unwind, exit, kill). Reload, back, and forward never render the result or its frame again. The patch is unchanged (hash `8e266d89…`). Two controls. They cover 102 and 179 cases. |
| [Blank result, 2026-12-03](../experiments/phase3/document-blank-javascript-url-evidence-2026-12-03.json) | Native runs of a `javascript:` URL result at a popup's `about:blank` that fails with its opener's event loop, with script-thread unwind, exit, and kill. Reload, back, and forward never render the result again. The patch is unchanged (hash `8e266d89…`). One control. They cover 100 and 173 cases. |
| [Evicted entry, 2026-12-03](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json) | Native runs of a `javascript:` URL result that history eviction closes. Back renders the result again, so the case asserts that as a recorded baseline. The patch is unchanged (hash `8e266d89…`). The proposed patch change ran in a scratch preparation, and the baseline fails against it. They cover 99 and 170 cases. |
| [Frame history, 2026-12-02](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json) | Native runs of a `javascript:` URL result that is an inactive entry of a frame's history, for an entry that a diff enters and for a first entry that none enters, with script-thread unwind, exit, and kill. Two negative controls, one for each outcome. The patch is unchanged (hash `8e266d89…`). They cover 98 and 169 cases. |
| [Interruption host work, 2026-12-02](../experiments/phase3/document-interruption-host-work-evidence-2026-12-02.json) | Native runs of two interruption fixtures for the owner's 2026-11-30 decision: the interrupted evaluation's callback and reply are revoked, page work runs, siblings survive, and scope is unchanged. One negative control. The patch is unchanged (hash `8e266d89…`). They cover 96 and 163 cases. |
| [Inherited sources, 2026-12-01](../experiments/phase3/document-inherited-sources-evidence-2026-12-01.json) | Native runs of inherited sandboxing fixtures for a popup from a `target=_blank` link in a sandboxed frame and from a document with a CSP `sandbox` directive, with one negative control for each source. The patch is unchanged (hash `8e266d89…`). They cover 94 and 161 cases. |
| [Frame load data, 2026-12-01](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json) | A test-only probe that reads a frame error page's load data, the assertions in the three frame `javascript:` URL cases, the control that keeps the result in the crash load data, and native runs of the changed build: three repeats in each mode, 88 and 151 cases. Patch hash `8e266d89…`. |
| [Sibling controls, 2026-12-01](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json) | Recorded negative controls for the three healthy-sibling cases and their exit and kill variants: two edits, full parts, and isolated fixture copies that reach the kill variants. No engine, fixture, or runner change. Native runner runs of an unmodified build cover 88 and 151 cases. |
| [Parent-loop control, 2026-11-30](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json) | A negative control for the parent-loop pending case, three audit controls for the healthy-sibling cases, and a probe of the frame `javascript:` URL case that no edit fails. No engine, fixture, or runner change, and no native runner run. |
| [Inherited embedder load, 2026-11-30](../experiments/phase3/document-inherited-embedder-load-evidence-2026-11-30.json) | Native runs of the owner's 2026-11-30 sandboxing decisions: a popup keeps its inherited flags through an embedder load, and back rebuilds an evicted sandboxed entry outside crash recovery. The patch changed (hash `ec2ebebf…`). They cover 88 and 151 cases, with two negative controls. |
| [Frame notice pipelines, 2026-11-30](../experiments/phase3/document-frame-notice-pipelines-evidence-2026-11-30.json) | Native runs of the owner's 2026-11-30 decisions on the frame failure notice: both pipelines of a frame are named deterministically, and a path with an unresolved root carries a mark. The patch changed (hash `15f8594e…`). They cover 86 and 149 cases, with one negative control. |
| [Frame `javascript:` URL, 2026-11-30](../experiments/phase3/document-frame-javascript-url-evidence-2026-11-30.json) | Native runs of a failed cross-site frame whose current document is a `javascript:` URL result, with script-thread unwind, exit, and kill. The patch is unchanged. They cover 86 and 149 cases, with no negative control. |
| [Third-loop sibling, 2026-11-30](../experiments/phase3/document-sibling-third-loop-evidence-2026-11-30.json) | Native runs of a failed frame whose sibling's pending navigation runs in a third event loop, with script-thread unwind, exit, and kill. The patch is unchanged. They cover 85 and 146 cases, with no negative control. |
| [Failed-loop sibling, 2026-11-30](../experiments/phase3/document-sibling-failed-loop-evidence-2026-11-30.json) | Native runs of a failed frame whose sibling's pending navigation runs in the failed event loop, with script-thread unwind, exit, and kill. The patch is unchanged. They cover 84 and 143 cases, with no negative control. They are the first native runs of the page timer, loading child, and parser-blocking open cases. |
| [Case controls, 2026-11-29](../experiments/phase3/document-case-controls-evidence-2026-11-29.json) | Negative controls for the parser-time open, parser-active open, `srcdoc` replacement, and cross-origin history cases, and native runs of the unchanged fixture and patch. They cover 80 and 137 cases. |
| [Parser-active open, 2026-11-29](../experiments/phase3/document-parser-active-open-evidence-2026-11-29.json) | Native runs of `document.open()` from a host evaluation while the network parser waits. The patch is unchanged. They cover 80 and 137 cases, with no negative control. |
| [History, `srcdoc`, and open, 2026-11-29](../experiments/phase3/document-history-srcdoc-open-evidence-2026-11-29.json) | First native runs of the cross-origin history, `srcdoc` replacement, and parser-time open cases. The fixture and patch are unchanged from `539d5b1`. They cover 79 and 136 cases, with no negative control. |
| [Inherited sandbox, 2026-11-29](../experiments/phase3/document-inherited-sandbox-evidence-2026-11-29.json) | Native runs of a popup that inherited a sandboxed frame's flags, with script-thread unwind, exit, and kill. Reload and back after recovery restore the flags. They cover 76 and 133 cases, with two negative controls. |
| [Three-step process, 2026-11-29](../experiments/phase3/document-three-step-process-evidence-2026-11-29.json) | Native runs with exit and kill variants of a failed leaf frame under two healthy ancestor frames. They cover 75 and 130 cases, with no negative control. |
| [Sibling pending, 2026-11-28](../experiments/phase3/document-sibling-pending-evidence-2026-11-28.json) | Native runs of a failed frame whose sibling has a same-site pending navigation in the parent's event loop, with script-thread unwind, exit, and kill. They cover 75 and 128 cases, with no negative control. |
| [Parent-loop process, 2026-11-28](../experiments/phase3/document-parent-loop-process-evidence-2026-11-28.json) | Native runs with exit and kill variants of a failed frame whose same-site pending navigation waits in the parent's event loop. They cover 74 and 125 cases, with no negative control. |
| [Parent-loop pending, 2026-11-28](../experiments/phase3/document-parent-loop-pending-evidence-2026-11-28.json) | Native runs of the split harness, the three-step case, and a failed frame whose same-site pending navigation waits in the parent's event loop. They cover 74 and 123 cases, with no negative control. |
| [Frame path, 2026-11-28](../experiments/phase3/document-frame-path-evidence-2026-11-28.json) | Native runs before the split. The notice names each failed frame by a path from its containing document. The runs cover 72 and 121 cases and two negative controls. |
| [Whole-view crash history, 2026-11-28](../experiments/phase3/document-view-crash-history-evidence-2026-11-28.json) | A whole-view crash with a frame in history, then back, forward, reload, and traversal inside the frame, seventy-two and one hundred twenty-one cases, one negative control |
| [Future-entry parent, 2026-11-28](../experiments/phase3/document-future-parent-evidence-2026-11-28.json) | A failed frame in a parent that is a future history entry, seventy-one and one hundred eighteen cases, one negative control |
| [Nested failure, 2026-11-28](../experiments/phase3/document-nested-failure-evidence-2026-11-28.json) | A failed frame that contains a frame in a healthy event loop, and a failed frame inside a healthy frame, seventy and one hundred fifteen cases, two negative controls |
| [Inactive parent, 2026-11-27](../experiments/phase3/document-inactive-parent-evidence-2026-11-27.json) | A failed frame in an inactive parent, a child-started navigation, and a pending traversal inside a frame, sixty-eight and one hundred nine cases, four negative controls |
| [Dead event loop, 2026-11-27](../experiments/phase3/document-dead-send-evidence-2026-11-27.json) | A send to a dead script thread and to a killed content process, sixty-four and ninety-seven cases, two negative controls |
| [Frame groups, 2026-11-27](../experiments/phase3/document-frame-groups-evidence-2026-11-27.json) | Sibling frames and a nested frame in one failure, sixty-three and ninety-five cases, two negative controls |
| [Owner decisions, 2026-11-27](../experiments/phase3/document-owner-decisions-evidence-2026-11-27.json) | Frame failure notice, send-error rule, history drop; three negative controls |
| [Frame paths, 2026-11-27](../experiments/phase3/document-frame-paths-evidence-2026-11-27.json) | Frame path checkpoint and two isolation controls |
| [JavaScript URL crash, 2026-11-26](../experiments/phase3/document-javascript-crash-evidence-2026-11-26.json) | JavaScript URL crash page and three negative controls |
| [Frame containment, 2026-11-26](../experiments/phase3/document-frame-containment-evidence-2026-11-26.json) | Frame containment checkpoint and three negative controls |
| [Pending frame, 2026-11-26](../experiments/phase3/document-pending-frame-evidence-2026-11-26.json) | First seventy-eight-case checkpoint, before frame containment |
| [Cross-site parsing, 2026-11-26](../experiments/phase3/document-cross-site-parse-evidence-2026-11-26.json) | Fifty-three-case checkpoint |
| [Synchronous construction, 2026-11-26](../experiments/phase3/document-synchronous-evidence-2026-11-26.json) | Fifty-case checkpoint and its fixture race |
| [Partial response, 2026-11-26](../experiments/phase3/document-partial-evidence-2026-11-26.json) | Forty-four-case checkpoint |
| [Crash history, 2026-11-26](../experiments/phase3/document-crash-history-evidence-2026-11-26.json) | Fifty-two-case checkpoint and its negative control |
| [Crash page, 2026-11-26](../experiments/phase3/document-crash-page-evidence-2026-11-26.json) | Fifty-one-case crash page checkpoint and two negative controls |
| [Recovery, 2026-11-24](../experiments/phase3/document-recovery-evidence-2026-11-24.json) | First fifty-one-case checkpoint and its negative controls |
| [Construction, 2026-11-24](../experiments/phase3/document-construction-evidence-2026-11-24.json) | Forty-six-case checkpoint |
| [Shared process, 2026-11-24](../experiments/phase3/document-shared-evidence-2026-11-24.json) | Forty-four-case checkpoint and its negative control |
| [Backend loss, 2026-11-24](../experiments/phase3/document-backend-evidence-2026-11-24.json) | Forty-case checkpoint and both backend loss controls |
| [Content-process termination, 2026-11-24](../experiments/phase3/document-kill-evidence-2026-11-24.json) | First forty-case multiprocess checkpoint |
| [Process lifeline, 2026-11-24](../experiments/phase3/document-process-evidence-2026-11-24.json) | Thirty-nine-case multiprocess checkpoint |
| [Interruption, 2026-11-24](../experiments/phase3/document-interruption-evidence-2026-11-24.json) | First thirty-eight-case checkpoint and earlier cancellation baseline |
| [Cancellation, 2026-11-24](../experiments/phase3/document-cancellation-evidence-2026-11-24.json) | Thirty-four-case checkpoint |
| [Delegate panics, 2026-11-24](../experiments/phase3/document-delegate-evidence-2026-11-24.json) | Thirty-one-case checkpoint |
| [Callback panics, 2026-11-24](../experiments/phase3/document-callback-evidence-2026-11-24.json) | Twenty-seven-case checkpoint |
| [Cleanup, 2026-11-23](../experiments/phase3/document-cleanup-evidence-2026-11-23.json) | Twenty-two-case checkpoint |
| [Audit, 2026-11-23](../experiments/phase3/document-audit-evidence-2026-11-23.json) | Nineteen-case checkpoint |
| [Lifecycle, 2026-11-23](../experiments/phase3/document-lifecycle-evidence-2026-11-23.json) | Sixteen-case checkpoint |
| [Earlier scope, 2026-11-22](../experiments/phase3/document-scope-evidence-2026-11-22.json) | Nine-case checkpoint before lifecycle notifications |
| [Mechanism evidence, 2026-11-22](../experiments/phase3/evidence-2026-11-22.json) | Six passing probes, timing samples, and source hashes |

After the [documented builds](phase-3-mechanisms.md#reproduction-and-checks), run `python3 experiments/run_phase3.py` to reproduce the six mechanism cases.

## Next steps

The owner's [2026-12-01 decisions](phase-3-plan.md#recorded-decisions-2026-12-01) set the order. Implement them first, in this order:

1. Done in the checkpoint after `ab6e37d`: the healthy-sibling edits are recorded as negative controls, run against the full parts, with isolated copies that reach the kill variants. See the [sibling controls evidence](../experiments/phase3/document-sibling-controls-evidence-2026-12-01.json). What remains: the controls are direct runs of private binaries, not runner runs, and the full parts reach only the first sibling case. The owner may want a runner mode for them.
2. Done in the checkpoint after `ccf322c`: a test-only probe reads the load data of a frame's error page. The frame `javascript:` URL shared, exit, and kill cases assert that it holds neither the result nor its `Content-Type` header, and the control that keeps the result in that load data fails all three. See the [frame load data evidence](../experiments/phase3/document-frame-javascript-load-data-evidence-2026-12-01.json). What remains: the control is a direct run of private binaries, not a runner run. The full `processes` part reaches only the exit variant under it, so isolated fixture copies reached the kill variant. The probe reads the load data of the newest child frame only.
3. Done in the checkpoint after `2b0288a`: inherited sandboxing fixtures for a popup from a `target=_blank` link in a sandboxed frame, and for a popup from a document with a Content-Security-Policy `sandbox` directive. They passed with the unchanged patch, and each source has a recorded control. See the [inherited sources evidence](../experiments/phase3/document-inherited-sources-evidence-2026-12-01.json). What remains: the controls are direct runs of private binaries, not runner runs, and isolated fixture copies reached the cases that the full parts do not. A link in a CSP-sandboxed document has no fixture. Multiprocess `documents` takes about 60 of its 80 seconds, so a further case in that part may need a split or a longer deadline, which is the owner's decision.
4. Done in the checkpoint after `da4b55a`: two fixtures for the [2026-11-30 interruption decision](phase-3-plan.md#recorded-decisions-2026-11-30). They passed with the unchanged patch, and one has a recorded control. See the [interruption host work evidence](../experiments/phase3/document-interruption-host-work-evidence-2026-12-02.json). What remains: the control is a direct run of private binaries, not a runner run. A timer's call to the evaluation's callback is not producible without a contrived engine change, and lifecycle-revocation interruption of a running evaluation has no fixture. Multiprocess `documents` still takes about 60 of its 80 seconds, so the owner's split or deadline question stands for the next case that adds real time to it.
5. Done in the checkpoint after `82dd7a9`: two shared cases and four process cases for the inactive `javascript:` URL entry in a frame's history, in `frames` and `processes`. They passed with the unchanged patch, and each of the two outcomes has a control. See the [frame history evidence](../experiments/phase3/document-frame-javascript-history-evidence-2026-12-02.json). What remains: the controls are direct runs of private binaries with an isolation hook, not runner runs, and each failing run ended at the fixture deadline, not at a named assertion. One diagnosed run of each control showed the intended failure. Multiprocess `frames` now takes about 33 of its 80 seconds and `processes` about 53. `documents` still takes about 60, so the owner's split or deadline question stands for the next case that adds real time to it.
6. Done in the checkpoint after `3d38169`: a fixture for the evicted `javascript:` URL entry, outside crash recovery, in `frames`. Back renders the result again, so the patch is unchanged and the case asserts the observed behavior as a recorded baseline. See the [evicted entry evidence](../experiments/phase3/document-evicted-javascript-url-evidence-2026-12-03.json). What remains: the owner decision on eviction and discard, listed in [Owner decisions](#owner-decisions). The trial of the proposed change and the control are direct runs of private binaries, not runner runs. Multiprocess `frames` takes about 34 of its 80 seconds, `frame-paths` about 45, and `processes` about 53. `documents` took 61.4 to 61.7 seconds this time, so the owner's split or deadline question stands for the next case that adds real time to it.
7. Done in the checkpoint after `aea1577`: a crash fixture for a `javascript:` URL document at a popup's `about:blank`, in `frames`, with exit and kill variants in `processes`. It passed with the unchanged patch. See the [blank result evidence](../experiments/phase3/document-blank-javascript-url-evidence-2026-12-03.json). What remains: the owner decision on the popup's blank crash document, which keeps the opener's origin and runs scripts, unlike the `null` origin of `about-blank-failure`. The proposed change and its scratch trial are in [Owner decisions](#owner-decisions). Whether the crash document can reach its opener through `window.opener` is unchecked. The control is a direct run of private binaries, and an earlier case detects the same edit. A frame's `javascript:` URL result that started at the frame's initial `about:blank` has no fixture. Multiprocess `frames` takes about 35 of its 80 seconds, `processes` about 52, and `documents` about 60.
8. Done in the checkpoint after `31d5f9c`: a fixture for a top-level `javascript:` URL result that has a same-site frame of its own, in `frames`, with exit and kill variants in `processes`. Two variants: the result is the current document at the failure, or a later page made it an inactive entry. All passed with the unchanged patch. See the [nested frame evidence](../experiments/phase3/document-nested-frame-javascript-url-evidence-2026-12-03.json). What remains: the frame never navigates after it loads, so no diff of the frame's browsing context lies in the result's entries (Next step 9). Two controls ran as direct runs of private binaries, not runner runs. The edit that keeps the result in the top-level crash load fails the current variant only and is not specific to these cases, and the edit that skips the top-level entry drop fails the inactive variant only and is detected earlier by `javascript-url-history-crash-recovery` (see the evidence for the runs). No edit that only the nested cases detect was found. Multiprocess `frames` now takes about 40 of its 80 seconds by log span, `processes` about 53 (59 by wall time of a direct run), and `documents` about 60, so `processes` and `documents` have about 20 seconds of headroom, and a case that adds more than a few seconds to either needs the owner's split or deadline decision.
9. Add a fixture for a top-level `javascript:` URL result whose frame navigates itself after it loads, observation first. Extend `javascript_url_nested_frame_failure` with a second page for the frame (a same-site path under `/js-nested-`, served by the fixture, counted by the request prefix). After the result and its frame load, the host evaluation sets the frame's `src` in the result's document, as `frame_view_crash_history` does, and waits for the second page. Read the patch first: `remove_document_entries` with `inside` `None` removes every diff between the result's entering and leaving diffs, including `BrowsingContext` diffs of the frame. `javascript_url_documents` lists only the top-level context's diffs. `handle_panic_in_webview` marks only the top-level context's pipelines for reload, so a frame diff that survives would name a closed frame pipeline. Observe the parent's `history.length` after the frame navigates (expect one more than without it), then fail the view's script thread in `frames`, in the part's own fresh view, for both variants. For the inactive variant, check that the history length after recovery is 2, that back reaches the start page, forward restores the crash page, and neither frame page is requested again or logs again, and that no traversal activates a closed frame pipeline (no crash, no second failure notice, no engine error). For the current variant, record the history length after recovery against the accepted 2026-11-28 whole-view drop. Add shared cases only. Add exit and kill variants only if a direct run of `processes` stays under about 65 seconds of wall time. If a case fails, do not change the patch or check in a failing case. Record the observation, the source path, and a proposed change, and list the owner decision apart, as step 6 did. Record a control only if one plausible one-line edit exists, such as dropping the `inside` filter's frame diffs. The step needs no open owner decision.

The 2026-12-01 decisions also accept three current behaviors. They need no new work:

- When several pending pipelines of one frame fail without its current pipeline, the notice names only the newest. This is the contract.
- Compilation and the source reading are enough evidence for the two unresolved path marks.
- Script navigations keep Servo's CSP-including target snapshot flags, as a known difference from the specification.

The [2026-11-30 decisions](phase-3-plan.md#recorded-decisions-2026-11-30) that need engine, fixture, or control work are done:


- Done at `3674898`: the notice names both pipelines when a frame's current and pending pipelines fail together, and it marks a path whose root is unresolved. See the [frame notice pipelines evidence](../experiments/phase3/document-frame-notice-pipelines-evidence-2026-11-30.json).
- Done at `9cad031`: a popup keeps its inherited sandboxing flags after an embedder load, and a shared case covers a rebuilt sandboxed entry outside recovery. See the [inherited embedder load evidence](../experiments/phase3/document-inherited-embedder-load-evidence-2026-11-30.json).
- Done at `8f24688`: a negative control for the parent-loop pending case, and an audit of the reasons for the cases without controls. See the [parent-loop control evidence](../experiments/phase3/document-parent-loop-control-evidence-2026-11-30.json).

Then continue with the items below.

1. Continue P3.1 from the [required mechanisms](phase-3-mechanisms.md#required-upstream-and-integration-contracts).
   - The `frame-parent-loop-pending-failure` case holds a failed frame's same-site pending navigation in the top-level document's healthy event loop. The `frame-sibling-pending-failure` case holds a sibling's there. Both have exit and kill variants. They passed natively.
     The three-step frame path now has exit and kill variants too.
     The `frame-sibling-failed-loop-failure` case holds Frame B's pending navigation in Frame A's failed event loop. It has exit and kill variants. All three passed natively, and the patch needed no change.
     They check the owner's child-frame recovery rule: two error pages, one notice with Frame A's current pipeline and Frame B's pending pipeline, and Back to Frame B's earlier entry.
     The `frame-sibling-third-loop-failure` case holds Frame B's pending navigation in a third event loop. It has exit and kill variants. All three passed natively, and the patch needed no change.
     They check the containment rule: one notice that names only Frame A, and Frame B's navigation completes in the third event loop after release.
     The `processes` part now takes 46.2 to 46.5 seconds against its 80-second deadline. `frame-paths` takes 44.4 to 44.6 seconds in multiprocess mode.
     No probe reads the URL of Frame B's error page in the failed-loop case. A Frame B whose current document runs in a third event loop remains unchecked.
     Owner decision (2026-11-30): record a negative control only where one plausible regression edit exists, such as for the parent-loop case. The parent-loop control is recorded.
     The audit found one-line edits that fail the three healthy-sibling cases in isolated runs, so the expectation of a contrived change did not hold for them. They are recorded as controls now. No edit that the frame `javascript:` URL cases detect was found.
   - The owner's 2026-11-30 decisions on the [notice integration review](phase-3-document-scope.md#frame-failure-notice-integration-review) are implemented.
     When a frame's current and pending pipelines fail together, the notice names both, deterministically, and the error page uses the current pipeline's load data.
     A path whose root the engine cannot resolve is marked as unresolved. The mark distinguishes an unresolved chain from a root pipeline that has no identity yet. No fixture can produce either mark.
     The host mapping proposal still needs an owner review before integration. It must treat a marked path as a diagnostic, not a location.
   - A send to a really dead script thread and to a killed content process now has fixtures. A serialization error to a live event loop remains unchecked and cannot be produced without a contrived engine change.
     The other send-error callers and a failed send to a group of frames remain unchecked.
   - A failed frame in an inactive parent, a navigation that the child starts, and a pending traversal inside a frame now have fixtures. The patch changed only for the notice's path.
     The host now receives the notice at once, and its path starts at the inactive document, back or forward entry, as the owner decided on 2026-11-28. The root carries the identity that the engine last issued for that document, with `active` false, and it grants no scope.
     A failed frame in a future-entry parent has fixtures and the same kind of path, rooted at the future document.
     A child frame's navigation of the top-level document remains unchecked.
   - Failed views at `about:blank` rely on the product's native error state. Their blank crash documents have the origin `null` and run inserted scripts.
     The product must not treat them as usable pages.
   - A `javascript:` URL document in a cross-site frame now has script-thread unwind, exit, and kill cases. All three passed natively, and the patch needed no change.
     They check that the frame's error page does not render the result again or run its script, and that reload of the view loads the frame's original source.
     No probe reads the frame error page's origin, sandboxing flags, or scripts. A load data probe now checks that its load data holds neither the result nor its `Content-Type` header, and the recorded control that keeps them fails all three cases.
   - A `javascript:` URL document at a popup's `about:blank` now has script-thread unwind, exit, and kill cases. All three passed natively, and the patch needed no change. The result does not render again after recovery, reload, back, or forward. The crash document is blank and keeps the popup's inherited origin. A frame's `javascript:` URL result at its initial `about:blank` has no fixture.
   - Recovery removes an inactive `javascript:` URL entry from a frame's history too. Two shared cases and four process cases cover an entry that a diff enters and a first entry that none enters. They passed natively with the unchanged patch, and each outcome has a control.
     A top-level result that has a same-site frame of its own has shared, exit, and kill cases, and the unchanged patch passed them. A result whose frame navigates itself has no fixture (Next step 9). An evicted top-level `javascript:` URL entry has a shared case. Eviction rebuilds the entry from load data that keeps the result, outside crash recovery, which the patch does not change, so back renders the result again. The case records that baseline, and the owner decision on eviction and discard is open. A frame's evicted entry and a discarded document have no fixture.
   - Reload from a crash page dropped sandboxing that a popup inherited from a sandboxed frame. Back to a top-level page that recovery closed dropped it too.
     The patch now stores the target snapshot sandboxing flags with each load and restores them in both paths. Script-thread unwind, exit, and kill cases passed natively. Each of two negative controls fails at its own check.
     An embedder load in a sandboxed popup now keeps the inherited flags, as the owner decided on 2026-11-30. The constellation keeps the popup sandboxing flag set for each top-level browsing context and applies it to the load. Both new shared cases passed natively, and each of two negative controls fails its own case.
     The link and CSP sources have the same cases now. Other sources of inherited sandboxing and a sandboxed frame's rebuilt entry after recovery remain unchecked.
     The rebuild change also changes behavior outside recovery. Any closed top-level entry, such as an evicted or discarded one, now gets its stored flags instead of the upstream default.
     Owner decision (2026-11-30): this wider change is accepted. A shared case now covers an evicted entry. A discarded document and a rebuilt frame entry have no fixture.
   - A whole-view crash with a cross-site frame in history now has fixtures. The patch needed no change. A frame's error page cannot be reloaded alone through the embedding API, so reload of the view's crash page covers the frame.
     Owner decision (2026-11-28): dropping the failed document's frame history entries is accepted for now. A rich, recursive history that keeps them is future work.
     A frame with a sandbox attribute after reload, and frame history entries in a `javascript:` URL or `about:blank` parent, remain unchecked.
   - Error pages must be recoverable by back, reload, or a new URL. A failed buffer shows a native, platform-styled error until the user recovers or closes it.
     The [recorded decisions](phase-3-plan.md#recorded-decisions-2026-11-24) give details. No milestone schedules that work yet.
   - Extend teardown-race evidence beyond the single ordered close-then-terminate case.
   - Forced termination during JavaScript execution and IPC writes also remains untested.
   - A hung constellation, a process abort, and panics without an event-loop identity also remain untested.
   - Review the queued cancellation, interruption, process-lifeline, and backend loss contracts before integration.
   - Owner decision (2026-11-30): interruption revokes host-bound work tied to the interrupted evaluation, its host callbacks and evaluation replies. Page-owned timers and promise jobs may still run. Two shared cases check this now, and the patch needed no change. A page timer's attempt to call a host callback of the evaluation has no fixture, because no page API reaches one. Interruption by lifecycle revocation of a running evaluation has none either. Only `interruption-spares-sibling-evaluations` has a control.
   - The cross-origin history, `srcdoc` replacement, parser-time open, and parser-active open cases passed natively in both modes. Each has a negative control.
     The `srcdoc` control adds only a repeated activation snapshot, so no control shows a change of the parent's scope.
     The cross-origin history control is detected first by the same-site `history` case. No control that only the cross-origin case detects was found without a contrived edit.
   - The page timer, loading child, and parser-blocking open cases passed natively in both modes. They have no negative control. [Parser-blocking open](phase-3-document-scope.md#parser-blocking-open)
   - In Servo 0.7.0 an open while the network parser waits aborts the parser. The aborted document reports `LoadComplete` before the reset activates.
     The aborted-parser flag then makes the following `document.write()` and a later `document.open()` return early.
     Owner decision (2026-11-30): accept these observed values as the baseline. The aborted document's `LoadComplete` is advisory. The product must not treat it as evidence that the new scope is ready.
   - Review the explicit shutdown contract, callback ownership cycles, and delegate and callback panic policy before product integration.
   - Review the proposed history reactivation policy before product integration.
   - The current host counter still needs a production registry and handle revocation.
   - Protocol-source binding, redirect/rewrite, and evaluator authority mechanisms also remain open.
2. Review the remaining Phase 3 scope decisions and acceptance criteria with the owner before dependent implementation.
   Preserve the accepted single-visible-webview scope until E5 supplies evidence for simultaneous live web splits.
3. Keep the [small Linux investigation](phase-2-small-linux-follow-up.md) deferred under the owner's desktop focus.
   Startup and introspection failures remain unresolved. The latest browser-history repeat passed. Earlier timing variation remains unexplained.
4. Evaluate a fixed Clojurust pin for closed issues [#500](https://github.com/csm/clojurust/issues/500) and [#501](https://github.com/csm/clojurust/issues/501).
   The product pin remains `540e4218`. Remove the two AOT workarounds only after the replacement pin passes their regressions.

## Accepted baseline and prior work

The owner accepted Phase 2 on 2026-11-22 at product checkpoint `cf3e6be`.
The accepted work is integrated into `main` at `b9b0ded`.
The [acceptance review](phase-2-acceptance.md#owner-acceptance-2026-11-22) records the desktop scope, Linux deferral, input limits, and passing keyboard checks.
No required Phase 2 keyboard validation remains. macOS defaults to native Option character input, and Escape immediately cancels prompts.

Rust owns native mechanisms and bounded transport. Clojure owns commands, state, bindings, and browser policy.
The installed inventory retains 25 documented natives. Only one webview is visible per native window. Text and REPL panes support splits.

E5 remains deferred beyond Phase 2. Broader IME, clipboard, display-scale transitions, and interactive Linux behavior remain unverified.

The [Phase 2 handoff history](handoff-2026-11-22.md) preserves the detailed results, measurements, CI links, and investigation limits.
The [earlier handoff](handoff-2026-11-14.md) preserves the Phase 0, Phase 1, and earlier Phase 2 detail.
