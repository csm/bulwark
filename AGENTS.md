# Bulwark

## Project Purpose

Bulwark is an open-source, programmable web browser written in Rust,
built around the Servo browser engine. Inspired by Emacs, it aims to
provide a highly customizable and extensible browsing environment
through a programmable core and a Clojure dialect that runs on Rust.

The goal is to make Bulwark suitable both as a general-purpose daily
driver and as a foundation for specialized browsing workflows.

## Development Style

- Favor simplicity, composability, and clear architectural boundaries.
- Prefer idiomatic Rust and explicit, well-defined interfaces.
- Build functionality from reusable, scriptable primitives.
- Build functionality in the Clojure layer first, drop down to Rust when needed for capability or performance.
- Treat extensibility and user customization as first-class concerns.
- Develop incrementally, keeping the browser functional throughout.
- Accompany behavioral changes with appropriate tests.
- Follow established repository conventions and architectural decisions.
- Keep documentation aligned with the implementation.
- Run experiments to gain actual evidence of the suitability of approaches.

## Handoff hygiene

- Unless the user instructs otherwise, work on the first item in the
  "Next steps" list in `docs/handoff.md`. An explicit user instruction
  overrides the list.
- After finishing work, update `docs/handoff.md` in the same change:
  - Remove the item just worked on from "Next steps" and renumber the
    remaining items. If the work was user-instructed and was not a
    listed item, leave the list unchanged. If the work is incomplete,
    keep the item and record the partial progress instead.
  - Update the status, head, and counts at the top of
    `docs/handoff.md` when the work changed them.
  - Add one short `## Last completed` section covering what was done,
    the outcome and evidence, the verification run, and any follow-up
    left open. Keep it short: full detail belongs in evidence files
    and linked documents, not in the handoff.
  - Remove the previous `## Last completed` section, if any. Only the
    most recent round's section stays in `docs/handoff.md`.
- Also prepend that same update to the top of
  `docs/handoff-history.md` (newest first), so completed work is
  preserved after it leaves `docs/handoff.md`. Each history entry
  should include the date, what was done, evidence or verification,
  and the head or commit when known.
- Do not grow `docs/handoff.md` back into a step-by-step log.
  Archived detail stays in `docs/handoff-*.md`,
  `docs/handoff-history.md`, and the linked evidence.
