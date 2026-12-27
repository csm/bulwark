# Development handoff

Status: Phase 3, P3.1 document-scope prototype — steps 1–46 done.
Head: `01591c5` (step 46 is uncommitted on top).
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

- Steps 1–46 done. Latest: step 46 covered a failed frame inside a
  frame at `about:blank` (initial, and navigated there under a
  sandbox that keeps its origin), with no engine change.
- Counts: 130 cases single-process, 217 multiprocess, across
  `documents-lifecycle`, `documents-failures`, `frames-core`,
  `frames-javascript-url`, `frame-paths-core`, `frame-paths-results`,
  `processes-core`, `processes-nested`. 31 negative controls,
  114 runs. Patch hash `4b124243…`.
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

2026-12-27 — Step 46: frame history under a frame document at
`about:blank`. The prediction was written to
[document-frame-blank-frame-parent-history-evidence-2026-12-27.json](../experiments/phase3/document-frame-blank-frame-parent-history-evidence-2026-12-27.json)
before any edit, build, or run, and held with the unchanged patch:
only the inner frame is contained, back rebuilds only its first page,
and no traversal builds the middle frame again. Two shared cases in
`frame-paths-results`; one control,
`rebuilt-frame-entry-under-top-document`, which no earlier case
detects. A `sandbox='allow-scripts'` frame at `about:blank` cannot
take the layout: the host cannot reach its opaque-origin document
(scratch probe). Verification: each case 10 of 10 in each mode; three
runner repeats per mode (130 / 217); 26 runner tests; full control
mode 31 of 31 (114 runs); `rustfmt`, `clippy -D warnings`, `py_compile`,
and `git diff --check`. Left open: exit/kill variants, deeper or
cross-site middle frames, an inactive parent. See
[Frame history in an about:blank frame](phase-3-document-scope.md#frame-history-in-an-aboutblank-frame).

## Next steps (in order)

The three are the unordered items left by step 44 (steps 45 and 46
are done). Write the prediction to the new evidence file before any
edit, build, or run, as in prior steps. Run the affected parts in both
modes; a patch or fixture change needs three runner repeats per mode,
the 26 runner tests, and `rustfmt` / `clippy -D warnings` /
`py_compile` / `git diff --check`.
Commands: [phase-3-document-scope.md, Reproduction](phase-3-document-scope.md#reproduction).

1. **Fix `lifecycle-callback-panics` message masking.**
   When that case's check fails, `Servo`'s `Drop` resumes a callback
   panic and the process exits 101 before the assertion message
   prints (seen under the `close-keeps-running-evaluation` control).
   Diagnose and repair the delivery order so a failing check surfaces
   its named assertion and still fails, without weakening the rule
   that every terminal callback/delegate notification is attempted
   before the first panic is resumed. Acceptance: the control run
   prints the named assertion instead of exiting silently at 101.

2. **Check whether a rebuilt `about:blank` keeps its initial-document flag.**
   Step 44's case cannot observe this. From a rebuilt `about:blank`,
   do a second same-site embedder load and check whether the window
   is reused and the entry discarded again (or a new pipeline/window
   is used). Small `documents-lifecycle` check; no engine change
   expected unless the outcome contradicts the step 44 rule.

3. **Keep measuring `close-release-interruption` (background, idle host only).**
   Owner decision 2026-12-17: keep measuring, no engine change.
   Last recorded rate: 1 failure in 294 whole-part multiprocess runs
   at the step 32 diagnosis, 0 in 220 instrumented scratch runs; no
   recurrence in steps 33–46 runner repeats. Run the instrumented
   scratch build on an idle host until a failure is captured with
   traces; do not choose the repeated-interrupt or explicit-cancel
   hardening without an owner decision.
