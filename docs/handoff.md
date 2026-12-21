# Development handoff

Status: Phase 3, P3.1 document-scope prototype — steps 1–44 done.
Head: `0c4a77e` (2026-12-17, step 44).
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

- Steps 1–44 done. Latest: step 44 discarded a popup's initial
  `about:blank` entry when a same-site load reuses its window, so back
  rebuilds an empty, host-readable `about:blank` (2026-12-17 decision).
- Counts at head: 127 cases single-process, 214 multiprocess, across
  `documents-lifecycle`, `documents-failures`, `frames-core`,
  `frames-javascript-url`, `frame-paths-core`, `frame-paths-results`,
  `processes-core`, `processes-nested`. 28 negative controls,
  106 runs. Patch hash `666e2d6a…`.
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

2026-12-20 — Added a "Handoff hygiene" section to `AGENTS.md` and
created [handoff-history.md](handoff-history.md) (newest first),
preserving this round's and the handoff-rewrite round's entries.
No code or next-step item was changed. Head: `0c4a77e`.

## Next steps (in order)

All five are the unordered items left by step 44. Write the prediction
to the new evidence file before any edit, build, or run, as in prior
steps. Run the affected parts in both modes; a patch or fixture change
needs three runner repeats per mode, the 26 runner tests, and
`rustfmt` / `clippy -D warnings` / `py_compile` / `git diff --check`.
Commands: [phase-3-document-scope.md, Reproduction](phase-3-document-scope.md#reproduction).

1. **Frame error page fails while its parent is inactive.**
   Only known predicted defect after step 43. By source reading, the
   `failed_frame_pages` mark is read only by `change_session_history`,
   so back to an inactive parent reactivates a document whose frame
   stays closed with no error page. First add a fixture in the layout
   of `frame-in-inactive-parent` (a popup of the frame's site fails
   the frame's event loop after the view navigated away), then fail
   the error page and check back. Record what actually happens before
   deciding whether the mark must live where reactivation can read it;
   do not fix first. Add a negative control if a plausible one-line
   regression exists.

2. **Frame history under a frame document at `about:blank`.**
   Unblocked by the step 42 split (the four frame parts now run
   33–47 s of their 80 s deadline, instead of ~70 s). Step 35 covered a `javascript:`
   URL parent and step 36 a popup's initial `about:blank` parent;
   neither covered a *frame* document at `about:blank`. Add the
   contained-failure layout (frame's first page in history, then the
   frame fails) and check recovery leaves the parent alive and no
   traversal rebuilds it from `about:blank`. Source reading predicts
   no new engine path; verify that rather than assuming it. Also
   cover a sandboxed frame explicitly navigated to `about:blank` if
   the layout extends cleanly.

3. **Fix `lifecycle-callback-panics` message masking.**
   When that case's check fails, `Servo`'s `Drop` resumes a callback
   panic and the process exits 101 before the assertion message
   prints (seen under the `close-keeps-running-evaluation` control).
   Diagnose and repair the delivery order so a failing check surfaces
   its named assertion and still fails, without weakening the rule
   that every terminal callback/delegate notification is attempted
   before the first panic is resumed. Acceptance: the control run
   prints the named assertion instead of exiting silently at 101.

4. **Check whether a rebuilt `about:blank` keeps its initial-document flag.**
   Step 44's case cannot observe this. From a rebuilt `about:blank`,
   do a second same-site embedder load and check whether the window
   is reused and the entry discarded again (or a new pipeline/window
   is used). Small `documents-lifecycle` check; no engine change
   expected unless the outcome contradicts the step 44 rule.

5. **Keep measuring `close-release-interruption` (background, idle host only).**
   Owner decision 2026-12-17: keep measuring, no engine change.
   Last recorded rate: 1 failure in 294 whole-part multiprocess runs
   at the step 32 diagnosis, 0 in 220 instrumented scratch runs; no
   recurrence in steps 33–44 runner repeats. Run the instrumented
   scratch build on an idle host until a failure is captured with
   traces; do not choose the repeated-interrupt or explicit-cancel
   hardening without an owner decision.
