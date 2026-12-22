# Handoff history

Completed rounds, newest first. Each entry preserves what left
`docs/handoff.md` when its `## Last completed` section was replaced,
as required by the handoff-hygiene section of `AGENTS.md`.
`docs/handoff.md` itself keeps only the most recent round.

### 2026-12-21 — Owner decision: keep the empty frame (step 45)

The owner chose option 1 of former next step 5: when a frame's error
page fails while its parent is inactive, back to the parent keeps the
frame empty (its closed error page); no rebuild at reactivation and no
reload of the parent. Recorded in `docs/phase-3-plan.md` (Recorded
decisions, 2026-12-21), `docs/phase-3-document-scope.md` (Error page
failure in an inactive parent), and the step 45 evidence
(`owner_decision`). No code changed; the step 45 case's assertion
"Back to the inactive parent rebuilt the failed error page" is the
decided rule.

Verification: `git diff --check`; evidence JSON parses with its
prediction hash unchanged. Head before this change: `f6ba360`.

### 2026-12-21 — Step 45: frame error page fails under an inactive parent

Former next step 1. A frame's error page runs in its own unshared
event loop (`SandboxingFlagSet::all()`), so the popup trick of
`frame-inactive-parent-failure` cannot fail it. Added a test-only
probe `crash_pipeline_script_thread_for_document_scope_probe`
(patch `666e2d6a…` → `9b078fdf…`, no engine behavior change; hunk
headers of 18 controls shifted +23) and the case
`frame-inactive-parent-error-page-failure` in `frames-core` (counts
127/214 → 128/215). Prediction held (sha256 `f9349553…`, written
before any edit): one notice rooted at the inactive parent
(`active` false), no crash load, and back reactivates the parent with
its frame still the closed error page, empty; a frame navigation then
consumes `failed_frame_pages` and back rebuilds an error page. The step
43 controls `error-page-failure-recovers-again` and
`error-page-entry-not-marked-for-reload` gained runs of the new case.
Work was delegated to `muse-glimmer-1.5` in three phases. The parent
review added a settle before the key assertion, a fresh barrier,
and formatting.

Verification: runner three repeats per mode (128 and 215 cases), full
control mode 28/28 controls, 110/110 runs, 27:06; 26 runner tests;
clippy `-D warnings`; rustfmt; `py_compile`; `git diff --check`.
Binary `2e45b680…`, fixture `e3b6f2ec…`. Evidence:
`experiments/phase3/document-frame-error-page-inactive-parent-evidence-2026-12-21.json`.
Head: step 45 commit on `f8c80fc`. Open: owner decision on rebuilding
the error page at reactivation (next step 5).

### 2026-12-20 — Handoff-hygiene rule

Added a "Handoff hygiene" section to `AGENTS.md`: unless instructed
otherwise, agents work on the first item in `docs/handoff.md`'s
"Next steps"; after working, they remove that item, add one short
`## Last completed` section (removing the previous one), and prepend
the update here. Created this file.

Verification: `AGENTS.md` and `docs/handoff.md` inspected; no code
changed. Head at time of writing: `0c4a77e`.

### 2026-12-20 — Handoff rewrite

Rewrote `docs/handoff.md` from 1,384 lines (714,517 bytes) to 119
lines: guardrails, confirmed Phase 3 status, and five next steps.
Archived the previous contents verbatim to
[handoff-2026-12-17.md](handoff-2026-12-17.md).

Confirmed status: Phase 3 is at P3.1 only (steps 1–44 done, head
`0c4a77e`, 127 single-process / 214 multiprocess cases, 28 controls);
no `bulwark.dom` or node registry exists, and S1 is not closed by the
prototype.

Verification: sha256 of the archive matched the pre-rewrite handoff
(`977f2eb1…`); linked documents checked to exist.
