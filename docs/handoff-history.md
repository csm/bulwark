# Handoff history

Completed rounds, newest first. Each entry preserves what left
`docs/handoff.md` when its `## Last completed` section was replaced,
as required by the handoff-hygiene section of `AGENTS.md`.
`docs/handoff.md` itself keeps only the most recent round.

### 2026-12-27 — Step 46: frame history under an about:blank frame

Added `frame-blank-frame-parent-history-failure` and
`frame-sandboxed-blank-frame-parent-history-failure`
(`frame-paths-results`, both modes): a cross-site frame with an earlier
document in history fails inside a frame at `about:blank`, initial or
navigated there under `sandbox='allow-scripts allow-same-origin'`.
The prediction was written before any edit, build, or run (sha256
`4590d131…`) and held with the unchanged patch (`4b124243…`): only the
inner frame is contained, back rebuilds only its first page, forward
restores the crash page, and a top-level load and back reactivate the
same middle frame. A reload at the end shows that the checks can tell
a new frame from the built one. A `sandbox='allow-scripts'` frame
cannot take the layout: its `about:blank` is cross-origin to the
parent and runs no script (scratch probe). One control,
`rebuilt-frame-entry-under-top-document` (the rebuild names the
top-level pipeline as the frame's parent): all 128 / 215 earlier cases
pass with it, and the new cases fail. Counts: 130 / 217 cases, 31
controls, 114 runs.

Verification: each new case 10 of 10 isolated runs in each mode; three
runner repeats per mode; 26 runner tests; full control mode
31 of 31 (114 runs); `rustfmt`, `clippy -D warnings`, `py_compile`, and
`git diff --check`. Evidence:
[document-frame-blank-frame-parent-history-evidence-2026-12-27.json](../experiments/phase3/document-frame-blank-frame-parent-history-evidence-2026-12-27.json).
Head at time of writing: `01591c5` (step 46 uncommitted on top).

### 2026-12-22 — Step 45 review follow-up: rebuild only on reaching the parent

Review found the step 45 traversal scan matched ancestors by
browsing context, so back to an intermediate document rebuilt the
frame while its parent was still inactive. The scan now requires
each ancestor pipeline to be the current pipeline of its browsing
context, and skips a frame this traversal already activates, a
frame with a pending change, and an ancestor with a pending change.
The fixture loads a third page and requires back to the second
document to leave the closed error page; a second control,
`inactive-error-page-rebuilt-while-parent-inactive`, removes the
current-pipeline check and fails the case at the new named
assertion in both modes. The "keeps its mark" claim for an ancestor
rebuild was removed: closing the old parent closes child contexts
and drops the mark. Counts: 128 / 215 cases, 30 controls, 110 runs;
patch hash `4b124243…`.

Verification: case 10 of 10 isolated runs in each mode; three
runner repeats per mode; 26 runner tests; full control mode 30 of
30 (110 runs; a first full run had one flake in
`error-page-failure-recovers-again` multiprocess, passing on
rerun); `rustfmt`, `clippy -D warnings`, `py_compile`, and
`git diff --check` — all exit 0. Committed as `8ae21ed`.

### 2026-12-22 — Step 45: inactive-parent error page rebuilt on back

Added `frame-inactive-parent-error-page-failure` (frame-paths-core,
both modes): the first failure gives the frame an error page while
its parent is inactive, a new by-browsing-context crash probe fails
that error page, and back must rebuild an error page. On the
unchanged patch (probe only) the case failed at "Back to the
inactive parent did not rebuild an error page" in both modes: the
frame stayed on the closed error-page pipeline. Fixed by scanning
`failed_frame_pages` in `apply_session_history_traversal_request`
and rebuilding marked frames whose ancestor is reactivated in place
with all ancestor pipelines live. Added the
`inactive-error-page-not-rebuilt-on-back` control; rebased 18
existing control diffs after patch regeneration. Counts: 128
single-process / 215 multiprocess cases, 29 controls, 108 runs;
patch hash `23594cfd…`.

Verification: prediction written before any edit/build/run; case
passed 10 of 10 isolated runs in each mode; three runner repeats
per mode, 26 runner tests, full control mode 29 of 29, `rustfmt`,
`clippy -D warnings`, `py_compile`, and `git diff --check` — all
exit 0. Evidence:
[document-inactive-parent-error-page-evidence-2026-12-22.json](../experiments/phase3/document-inactive-parent-error-page-evidence-2026-12-22.json).
Head at time of writing: `f8c80fc` (step 45 uncommitted on top).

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
