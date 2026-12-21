# Development handoff

Status: Phase 3, P3.1 document-scope prototype — steps 1–45 done.
Head: step 45 commit on `f8c80fc` (2026-12-21).
Previous handoff, archived verbatim (1,384 lines, sha256 `977f2eb1…`):
[handoff-2026-12-17.md](handoff-2026-12-17.md). It contains the full
per-step record, evidence links, and control history. This file keeps
only current status and next steps.

## Guardrails (unchanged)

- Fixtures use local files, loopback HTTP, or intercepted local
  responses only. No third-party targets, credentials, persistence, or
  external services.
- The experimental Servo patch applies only to isolated copies made by
  `experiments/prepare_document_scope.py`. Product pins and product
  configuration are unchanged: Servo 0.7.0, Clojurust `50dbee11`,
  single-process product configuration. The fixture disables Servo's
  content-process sandbox only in its isolated macOS arm64
  configuration.
- Do not alter or circumvent the coding agent's execution sandbox.
  Native macOS graphical tests require window-server access: run them
  on the host. Without that access, do static checks only and leave
  graphical runs for the owner.

## Where Phase 3 actually is (confirmed)

Phases 0, 1, and 2 are complete and accepted (Phase 2 accepted
2026-11-22). Phase 3 ([development-plan.md §6](development-plan.md#phase-3-deep-web-integration),
[phase-3-plan.md](phase-3-plan.md)) is at **P3.1 only**. P3.2–P3.8 have
not started: there is no `bulwark.dom` API, no node registry, and no
C1–C6 acceptance evidence in the product.

What P3.1 has produced so far is the isolated document-scope
prototype in `experiments/` ([phase-3-document-scope.md](phase-3-document-scope.md)),
not product code:

- Steps 1–45 done. Latest: step 45 recorded that a frame's error
  page failing while its parent is inactive leaves the frame closed
  and empty after back (see Last completed).
- Counts at head: 128 cases single-process, 215 multiprocess, across
  `documents-lifecycle`, `documents-failures`, `frames-core`,
  `frames-javascript-url`, `frame-paths-core`, `frame-paths-results`,
  `processes-core`, `processes-nested`. 28 negative controls,
  110 runs. Patch hash `9b078fdf…`.
- All four 2026-12-17 owner decisions are implemented: the
  `frames`/`frame-paths` split (step 42), stopping recovery when a
  frame's error page fails (step 43), the `about:blank` discard
  (step 44), and keeping measurement (no engine change) for
  `close-release-interruption`.
- This prototype does **not** close S1 and does not permit a
  restricted DOM API. S2 (protocol-source provenance /
  current-document binding), S3 (navigation redirect / resource
  rewrite), and R1 (evaluator authority across async work) remain
  open in [phase-3-mechanisms.md](phase-3-mechanisms.md#required-upstream-and-integration-contracts).
  P3.2 is gated on S1 plus the authority mechanism; do not start
  P3.2–P3.8 until the owner settles those and the open scope decisions
  in [phase-3-plan.md](phase-3-plan.md#owner-review-for-dependent-implementation)
  (D6/E5 for custom HTML buffers, Q6 extension format, reader sites,
  timeout policy).

## Last completed

2026-12-21 — Step 45 (former next step 1): a frame's error page fails
while its parent is an inactive history entry. The popup trick cannot
reach an error page (its own unshared event loop), so the patch gained
a test-only named-pipeline crash probe (no engine behavior change;
18 control headers shifted). New case
`frame-inactive-parent-error-page-failure` (`frames-core`). Observed,
as predicted (prediction sha256 `f9349553…`, written before any edit):
one notice rooted at the inactive parent, no crash load, and back
reactivates the parent with the frame still the closed error page,
empty — `failed_frame_pages` is read only when the frame itself
navigates. A frame navigation then consumes the mark and back rebuilds
an error page. Verification: three runner repeats per mode (128/215),
full control mode 28/28 controls, 110/110 runs (the two step 43
controls catch the new case), 26 runner tests, clippy `-D warnings`,
rustfmt, `py_compile`, `git diff --check`. Evidence:
[document-frame-error-page-inactive-parent-evidence-2026-12-21.json](../experiments/phase3/document-frame-error-page-inactive-parent-evidence-2026-12-21.json),
[phase-3-document-scope.md](phase-3-document-scope.md#error-page-failure-in-an-inactive-parent).
Open: whether reactivation should rebuild the error page is an owner
decision (new next step 5).

## Next steps (in order)

Items 1–4 are the unordered items left by step 44; item 5 is left
by step 45. Write the prediction to the new evidence file before any
edit, build, or run, as in prior steps. Run the affected parts in both modes; a patch or fixture change
needs three runner repeats per mode, the 26 runner tests, and
`rustfmt` / `clippy -D warnings` / `py_compile` / `git diff --check`.
Commands: [phase-3-document-scope.md, Reproduction](phase-3-document-scope.md#reproduction).

1. **Frame history under a frame document at `about:blank`.**
   Unblocked by the step 42 split (the four frame parts now run
   33–49 s of their 80 s deadline, instead of ~70 s; `frames-core`
   is 48.8 s since step 45). Step 35 covered a `javascript:`
   URL parent and step 36 a popup's initial `about:blank` parent;
   neither covered a *frame* document at `about:blank`. Add the
   contained-failure layout (frame's first page in history, then the
   frame fails) and check recovery leaves the parent alive and no
   traversal rebuilds it from `about:blank`. Source reading predicts
   no new engine path; verify that rather than assuming it. Also
   cover a sandboxed frame explicitly navigated to `about:blank` if
   the layout extends cleanly.

2. **Fix `lifecycle-callback-panics` message masking.**
   When that case's check fails, `Servo`'s `Drop` resumes a callback
   panic and the process exits 101 before the assertion message
   prints (seen under the `close-keeps-running-evaluation` control).
   Diagnose and repair the delivery order so a failing check surfaces
   its named assertion and still fails, without weakening the rule
   that every terminal callback/delegate notification is attempted
   before the first panic is resumed. Acceptance: the control run
   prints the named assertion instead of exiting silently at 101.

3. **Check whether a rebuilt `about:blank` keeps its initial-document flag.**
   Step 44's case cannot observe this. From a rebuilt `about:blank`,
   do a second same-site embedder load and check whether the window
   is reused and the entry discarded again (or a new pipeline/window
   is used). Small `documents-lifecycle` check; no engine change
   expected unless the outcome contradicts the step 44 rule.

4. **Keep measuring `close-release-interruption` (background, idle host only).**
   Owner decision 2026-12-17: keep measuring, no engine change.
   Last recorded rate: 1 failure in 294 whole-part multiprocess runs
   at the step 32 diagnosis, 0 in 220 instrumented scratch runs; no
   recurrence in steps 33–44 runner repeats. Run the instrumented
   scratch build on an idle host until a failure is captured with
   traces; do not choose the repeated-interrupt or explicit-cancel
   hardening without an owner decision.

5. **Owner decision: frame error page after an inactive parent's reactivation.**
   Step 45 recorded that back to a parent whose frame's error page
   failed while the parent was inactive shows an empty frame (the
   closed error page), not an error page. Options: (1) keep it and
   document it; (2) read `failed_frame_pages` when a parent is
   reactivated and rebuild the frame's error page; (3) mark the parent's
   own entry for reload so back rebuilds the whole parent. The case's
   named assertion "Back to the inactive parent rebuilt the failed
   error page" records the current behavior and must change with any
   option other than (1). Do not implement without the decision.
