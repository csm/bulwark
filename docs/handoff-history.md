# Handoff history

Completed rounds, newest first. Each entry preserves what left
`docs/handoff.md` when its `## Last completed` section was replaced,
as required by the handoff-hygiene section of `AGENTS.md`.
`docs/handoff.md` itself keeps only the most recent round.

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
