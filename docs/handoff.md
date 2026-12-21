# Development handoff

Snapshot: 2026-12-20, state as of HEAD `daf3c4b` (2026-12-06).
The previous handoff is preserved in full in
[handoff-2026-12-20.md](handoff-2026-12-20.md).
The authoritative plan is [Phase 3 of the development plan](development-plan.md#phase-3-deep-web-integration),
expanded in [phase-3-plan.md](phase-3-plan.md); mechanism status is in
[phase-3-mechanisms.md](phase-3-mechanisms.md) and
[phase-3-document-scope.md](phase-3-document-scope.md).

## Confirmed status

- Phases 0, 1, and 2 are complete and accepted (Phase 2 accepted 2026-11-22).
- **Phase 3: only P3.1 (contracts and mechanism proofs) has started.**
  P3.2–P3.8 have no product code. Verified 2026-12-20: no `bulwark.dom`,
  `dom-query`, or extension-loading code in `clj/` or `crates/` (the only
  "extension" hits are unrelated AOT compiler types in
  `crates/bulwark-runtime/examples/shell-aot.rs`).
- The P3.1 work so far is an **isolated prototype, not product code**:
  `experiments/e4-dom-channel/src/document_scope.rs` plus
  `experiments/phase3/patches/servo-0.7-document-scope.patch`, applied only
  by `experiments/prepare_document_scope.py` to copies of the published
  Servo packages. Patch hash `8e266d89…`; pins unchanged (Servo `=0.7.0`,
  Clojurust `540e42181ad06046116f0e2007e7f0c449efaa65`).
- Last substantive fixture checkpoint: `3592ef2` (2026-12-03), Next step 9
  (top-level `javascript:` URL result whose frame navigates). Fixture
  constants verified in the source: `DOCUMENT_CASES` 70, `FRAME_CASES` 19,
  `FRAME_PATH_CASES` 15, `PROCESS_CASES` 81 — **104 cases single-process,
  185 multiprocess**. Its native pass (three repeats per mode) is recorded
  in `experiments/phase3/document-nested-frame-navigated-javascript-url-evidence-2026-12-03.json`;
  **it was not re-run during this rewrite.** Since then only doc-only
  integration reviews landed (`43c84a5`, `bdf5680`, `38b3b61`, 2026-12-04:
  cancellation/engine-loss, shutdown/panic, history-reactivation), plus an
  empty test commit. Working tree was clean.
- P3.1 is still open on: S1 document identity (the prototype does not close
  S1 — no product registry or handle revocation), S2 protocol-source binding
  to the current document incarnation, S3 navigation redirect / outbound
  request rewrite, R1 evaluator authority across async work (namespace-only
  restriction fails in both evaluator modes), and production subscription
  scheduling plus registry memory measurements.
  See [Remaining requirements](phase-3-document-scope.md#remaining-requirements).
- Guardrails from the archived handoff still apply: local fixtures only
  (loopback/intercepted); the experimental patch never enters the product
  build and product pins/security config do not change; native graphical
  runs happen on the host (agent environments lack window-server access);
  process-termination/fault-injection suites run when recovery logic
  changes, not for doc-only edits; **no milestone beyond P3.1 is authorized.**

## Last update

2026-12-20. Added a Handoff hygiene section to `AGENTS.md` (default to
the first `## Next steps` item in `docs/handoff.md` unless instructed
otherwise; after working, remove the completed item, replace the single
`## Last update` section, and prepend the update to
`docs/handoff-history.md`) and seeded `docs/handoff-history.md` with this
entry. This was user-instructed work, not a `## Next steps` item, so the
list is unchanged: Next step 1 (the cross-site `javascript:` URL fixture)
is still pending. The prior handoff rewrite and archive
(`handoff-2026-12-20.md`) remain uncommitted in the working tree.

## Next steps

1. **Finish Next step 10 — the last specified P3.1 fixture.**
   A `javascript:` URL result in a *cross-site* frame, where the result has
   a frame of its own that navigates. This is the only uncovered path:
   the `inside` selection of diffs (`descendant_browsing_contexts`, and the
   `nested` list `contained_failed_frames` builds only for a frame's
   `javascript:` URL entry). Shared cases only, in `frame-paths`
   (`frames` ~45s and `frame-paths` ~43s of 80s; add **no** exit/kill
   variants — `processes` is already ~57s). Read the patch first; add a
   `FramePath` variant beside `JavaScriptUrlEntry`; use a new request-path
   prefix no other case counts; the grandchild shares the child's event
   loop and, since the host cannot evaluate in the child, the result's
   script sets the grandchild's `src` on a `message` (as `JS_ENTRY_SECOND`
   does). Then the host navigates the child on, fail the child's script
   thread with the `frame-javascript-url-entry-failure` probe, and assert:
   the notice names the child, the parent keeps document/scope, parent
   `history.length` drops by both the result's and the grandchild's
   entries, back rebuilds the child's first document, neither the result's
   image nor the grandchild's pages are re-requested, and no traversal
   names a closed pipeline. Observation first: if behavior differs, record
   it through a named boolean constant with the source path and an
   un-checked-in proposed change, and list an owner decision — as Next
   step 6 did. Record a control only if a plausible one-line edit exists
   (e.g. `Vec::new()` for the `nested` descendants). Done when: fresh
   preparation, offline/locked build + clippy, three native repeats in
   each mode, 12 runner tests, new evidence JSON, and
   `phase-3-document-scope.md` updated.

2. **Owner decision: must eviction/discard drop a `javascript:` URL
   result?** Crash recovery drops it; history eviction does not — back to
   an evicted result re-renders it (`javascript-url-evicted-entry`
   asserts that baseline; `EVICTED_RESULT_RENDERS_AGAIN` is `true`).
   The proposed fix is already trial-tested in a scratch preparation
   (one line each in `trim_history` and `handle_discard_document`,
   via `Self::without_javascript_result`): it passed `frames` and
   `documents` with the constant flipped, and the checked-in baseline
   fails against it. If the owner says yes: land the patch, flip the
   constant, add a `handle_discard_document` fixture, re-run the full
   suite. If no: keep the baseline and close the item. Do not change the
   patch before the decision.

3. **Owner decision: popup `about:blank` crash-document origin and
   scripts.** A popup's `javascript:` URL crash document currently keeps
   the opener's origin and runs scripts (`BLANK_CRASH_KEEPS_OPENER_ORIGIN`
   is `true`), unlike `about-blank-failure` (`null` origin). The origin
   half is trial-tested: taking source origin `None` on crash loads in
   the synchronous `about:blank` branch of `pre_page_load`
   (`servo-script/event_loop/script_thread.rs`) passed `frames` and the
   full `processes`/`documents` parts with the constant flipped. The
   script-capability half is **not** covered by that edit — if no-scripts
   is required, a further change is needed and untried. Also unchecked:
   whether the crash document can reach its opener via `window.opener`
   after the opener recovers to a same-site page. Get a separate yes/no
   for origin and for scripts; land only the decided half, flip the
   constant accordingly, and re-run. Do not bundle scripts into the
   origin edit.

4. **Close the P3.1 exit gates before any P3.2 restricted DOM work.**
   P3.2 is blocked until S1 and an authority mechanism exist
   ([phase-3-mechanisms.md](phase-3-mechanisms.md#contract-and-scope-disposition)).
   Concrete work: (a) bind protocol messages to the current document
   *incarnation*, not just pipeline equality, which fails after
   reset/reactivation; replace the host allocation counter with a real
   node registry with revocation and measure memory against the
   [contract bounds](phase-3-contracts.md#bounds-for-implementation-review)
   (4,096 per document/principal, 16,384 process-wide); (b) settle S3
   redirect/rewrite or record an explicit scope decision; (c) convert the
   R1 counterexamples (direct native call, captured alias after `await`,
   trusted-state mutation, local file read, in both evaluator modes) into
   denials, or record the required upstream mechanism as a gap — a
   namespace prefix or caller-supplied map does not count. Also settle
   the open upstream/host questions from the 2026-12-04 integration
   reviews (permit/watcher failures, engine loss during panic or
   reentrant drains, shutdown owner/panic policy, history incarnation
   policy). Done when each contract has an ADR or a recorded gap plus
   regression evidence. Trusted-only prototype evidence does not satisfy
   this gate.

5. **Owner scope review to unlock P3.4–P3.7, in plan order.**
   Decisions still open in
   [phase-3-plan.md](phase-3-plan.md#owner-review-for-dependent-implementation):
   D6/E5 — custom HTML buffers under the one-visible-webview scope
   (coexistence/switching) versus waiting for full E5; Q6 — `.cljrs`-only
   or `.cljc` extensions; the five reader sites and their article tasks;
   ordinary navigation/resource decision timeout (draft: 200 ms,
   fail-open for ordinary traffic, fail-closed for privileged traffic)
   and the manifest grant procedure. Record outcomes in
   `phase-3-plan.md`. Until then P3.4 (restricted extension loading),
   P3.5 (hooks), P3.6 (extraction/reader mode), and P3.7 (custom buffer
   bridge) stay gated; P3.2 read-only-slice design may proceed only
   within step 4's limits. Separately, decide whether multiprocess
   `documents` (~60s of its 80s deadline) gets split or a longer deadline
   before adding cases with real time cost there.
