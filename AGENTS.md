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

- Unless the user instructs otherwise, work on the first (next) item in the
  `## Next steps` list in `docs/handoff.md`. Do not pick a later item or
  start unrelated Phase 3 work while an earlier item remains.
- In the same change as the work, update `docs/handoff.md` before handing
  back:
  - Remove the item just completed from `## Next steps` and renumber the
    list. If the work was user-instructed work that was not a list item,
    leave the list unchanged.
  - Add one short `## Last update` section (between `## Confirmed status`
    and `## Next steps`) stating what was done, the evidence for it, and
    anything left open. Replace the previous `## Last update` section, if
    any: the handoff keeps at most one.
  - Keep the handoff short: status, one last-update section, and the
    remaining next steps. Put detail in the relevant docs, evidence
    files, or commit messages, not in the handoff.
- Prepend that same update, dated and newest first, to the top of
  `docs/handoff-history.md`, creating the file if it does not exist.
  History entries are preserved as written; do not edit or remove
  earlier entries.
- If the work is blocked or partial (for example, an owner decision is
  needed or a host-only native run is unavailable), still record that
  state in the update, and leave the item in the list until it is
  actually done.
