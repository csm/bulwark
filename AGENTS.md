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
