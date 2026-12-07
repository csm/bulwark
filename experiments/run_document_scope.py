"""Run the isolated S1 regressions and existing E4 controls with retained evidence."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import signal
import subprocess
import time


ROOT = Path(__file__).resolve().parent.parent
# Each part runs in its own engine process and prints its own summary marker.
# The documents part is two parts. The first runs the lifecycle, host gate, cancellation, interruption,
# crash recovery history, and inherited sandboxing cases. The second runs the script-thread failure
# cases of documents that Servo constructs, and the release, panic, and shutdown cases.
DOCUMENT_LIFECYCLE_CASES = {
    "initial-blank-and-tagged-result", "lifecycle-readiness-and-current-delivery",
    "same-document-navigation", "script-created-initial-document",
    "held-A-after-B-and-unscoped-control", "queued-reset-race-and-pipeline-collision",
    "serialization-reset", "delayed-host-delivery", "host-cancellation",
    "queued-engine-cancellation", "completed-engine-cancellation",
    "engine-cancellation-callback-panic", "active-engine-interruption",
    "serialization-interruption", "interrupted-scheduled-work", "interruption-revokes-host-work",
    "interruption-spares-sibling-evaluations", "uninterrupted-long-evaluation",
    "javascript-url-replacement", "reload", "history", "parser-open-guard",
    "parser-active-open-reset", "parser-timer-open-reset", "parser-child-open-reset",
    "parser-blocking-open-reset", "srcdoc-replacement", "cross-origin-history", "redirect",
    "failed-load", "cross-view", "subframe-isolation", "close", "injected-crash",
    "script-thread-failure-and-callback-cleanup", "unconstructed-view-failure",
    "crash-recovery-history", "pending-navigation-failure", "crash-history-reload",
    "inherited-sandbox-embedder-load", "inherited-sandbox-evicted-entry",
    "inherited-sandbox-link-embedder-load", "inherited-sandbox-link-evicted-entry",
    "inherited-sandbox-csp-embedder-load", "inherited-sandbox-csp-evicted-entry",
    "inherited-sandbox-crash-reload", "inherited-sandbox-link-crash-reload",
    "inherited-sandbox-csp-crash-reload",
}
DOCUMENT_FAILURE_CASES = {
    "headers-before-parse-failure", "parser-blocked-failure", "about-blank-failure",
    "about-blank-write-failure", "srcdoc-parser-blocked-failure",
    "document-write-parser-blocked-failure", "document-open-write-failure",
    "javascript-url-crash-recovery", "javascript-url-history-crash-recovery",
    "cross-site-parser-blocked-failure", "final-handle-release",
    "release-before-document-activation", "result-callback-panic", "lifecycle-callback-panics",
    "release-callback-panics", "release-during-host-unwind", "lifecycle-delegate-panic",
    "release-delegate-panic", "delegate-panic-during-host-unwind", "engine-shutdown-cleanup",
    "shutdown-callback-panics", "shutdown-delegate-panics",
}
DOCUMENT_CASES = DOCUMENT_LIFECYCLE_CASES | DOCUMENT_FAILURE_CASES
FRAME_CASES = {
    "cross-site-subframe-parser-blocked-failure", "sandboxed-srcdoc-parser-blocked-failure",
    "same-site-frame-pending-navigation-failure", "cross-site-frame-pending-navigation-failure",
    "cross-site-lone-frame-pending-navigation-failure", "frame-initial-navigation-failure",
    "frame-healthy-pending-navigation-failure", "frame-history-failure", "frame-send-failure",
    "frame-send-dead-thread", "frame-javascript-url-failure",
    "frame-javascript-url-entry-failure", "frame-javascript-url-first-failure",
    "javascript-url-evicted-entry", "javascript-url-blank-failure",
    "javascript-url-nested-frame-failure", "javascript-url-nested-frame-history-failure",
    "javascript-url-nested-frame-navigated-failure",
    "javascript-url-nested-frame-navigated-history-failure",
    "javascript-url-frame-blank-failure", "javascript-url-frame-history-failure",
    "javascript-url-frame-about-history-failure",
}
FRAME_PATH_CASES = {
    "frame-siblings-failure", "frame-nested-failure",
    "frame-nested-cross-failure", "frame-in-healthy-frame-failure",
    "frame-inactive-parent-failure", "frame-future-parent-failure",
    "frame-child-navigation-failure",
    "frame-child-same-site-navigation-failure", "frame-traversal-failure",
    "frame-view-crash-history", "frame-three-step-path-failure",
    "frame-parent-loop-pending-failure", "frame-sibling-pending-failure",
    "frame-sibling-failed-loop-failure", "frame-sibling-third-loop-failure",
    "frame-javascript-url-nested-failure",
    "frame-javascript-url-nested-cross-failure", "frame-sandboxed-history-failure",
    "frame-sandboxed-discarded-entry", "frame-javascript-url-discarded-entry",
}
# The processes part is two parts. The core part ends the content process of top-level documents and
# of the first frame cases. The nested part ends it under healthy ancestor frames, and in the
# javascript: URL, history, and inherited sandboxing frame cases.
PROCESS_CORE_CASES = {
    "shared-process-close", "content-process-failure", "shared-process-failure",
    "content-process-kill", "shared-process-kill", "shared-process-close-kill-race",
    "unconstructed-process-exit", "pending-navigation-process-exit", "unconstructed-process-kill",
    "pending-navigation-process-kill", "cross-site-parser-blocked-process-exit",
    "cross-site-subframe-process-exit", "cross-site-parser-blocked-process-kill",
    "cross-site-subframe-process-kill", "sandboxed-srcdoc-process-exit",
    "same-site-frame-pending-process-exit", "cross-site-frame-pending-process-exit",
    "cross-site-lone-frame-pending-process-exit", "sandboxed-srcdoc-process-kill",
    "same-site-frame-pending-process-kill", "cross-site-frame-pending-process-kill",
    "cross-site-lone-frame-pending-process-kill", "frame-initial-navigation-process-exit",
    "frame-healthy-pending-process-exit", "frame-history-process-exit",
    "frame-siblings-process-exit", "frame-nested-process-exit", "frame-nested-cross-process-exit",
    "frame-initial-navigation-process-kill", "frame-healthy-pending-process-kill",
    "frame-history-process-kill", "frame-siblings-process-kill", "frame-nested-process-kill",
    "frame-nested-cross-process-kill",
}
PROCESS_NESTED_CASES = {
    "frame-in-healthy-frame-process-exit", "frame-three-step-path-process-exit",
    "frame-inactive-parent-process-exit", "frame-future-parent-process-exit",
    "frame-child-navigation-process-exit", "frame-child-same-site-navigation-process-exit",
    "frame-parent-loop-pending-process-exit", "frame-sibling-pending-process-exit",
    "frame-sibling-failed-loop-process-exit", "frame-sibling-third-loop-process-exit",
    "frame-javascript-url-process-exit", "frame-javascript-url-entry-process-exit",
    "frame-javascript-url-first-process-exit", "javascript-url-blank-process-exit",
    "javascript-url-nested-frame-process-exit",
    "javascript-url-nested-frame-history-process-exit",
    "javascript-url-nested-frame-navigated-process-exit",
    "javascript-url-nested-frame-navigated-history-process-exit", "frame-traversal-process-exit",
    "frame-view-crash-history-process-exit", "inherited-sandbox-process-exit",
    "inherited-sandbox-link-process-exit", "inherited-sandbox-csp-process-exit",
    "frame-in-healthy-frame-process-kill", "frame-three-step-path-process-kill",
    "frame-inactive-parent-process-kill", "frame-future-parent-process-kill",
    "frame-child-navigation-process-kill", "frame-child-same-site-navigation-process-kill",
    "frame-parent-loop-pending-process-kill", "frame-sibling-pending-process-kill",
    "frame-sibling-failed-loop-process-kill", "frame-sibling-third-loop-process-kill",
    "frame-javascript-url-process-kill", "frame-javascript-url-entry-process-kill",
    "frame-javascript-url-first-process-kill", "javascript-url-blank-process-kill",
    "javascript-url-nested-frame-process-kill",
    "javascript-url-nested-frame-history-process-kill",
    "javascript-url-nested-frame-navigated-process-kill",
    "javascript-url-nested-frame-navigated-history-process-kill", "frame-traversal-process-kill",
    "frame-view-crash-history-process-kill", "inherited-sandbox-process-kill",
    "inherited-sandbox-link-process-kill", "inherited-sandbox-csp-process-kill",
    "frame-send-dead-process",
}
PROCESS_CASES = PROCESS_CORE_CASES | PROCESS_NESTED_CASES
# The processes parts end content processes, so they run only in multiprocess mode.
PARTS = {
    "documents-lifecycle": DOCUMENT_LIFECYCLE_CASES,
    "documents-failures": DOCUMENT_FAILURE_CASES,
    "frames": FRAME_CASES,
    "frame-paths": FRAME_PATH_CASES,
    "processes-core": PROCESS_CORE_CASES,
    "processes-nested": PROCESS_NESTED_CASES,
}
MULTIPROCESS_PARTS = {"processes-core", "processes-nested"}
SHARED_CASES = DOCUMENT_CASES | FRAME_CASES | FRAME_PATH_CASES
MULTIPROCESS_CASES = SHARED_CASES | PROCESS_CASES
assert sum(map(len, PARTS.values())) == len(MULTIPROCESS_CASES), "A case is in two parts"
# Backend loss stops the engine, so it runs in its own process after each scope case.
BACKEND_MARKERS = {"backend-disconnection", "drop-after-backend-loss", "backend-loss prototype"}


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def assertions_complete(markers, expected, summary):
    return (len(markers) == len(expected)
            and {line.removeprefix("S1 ").split(": PASS", 1)[0] for line in markers} == expected
            and all(": PASS" in line for line in markers)
            # The summary's own case count must match, so a stale count cannot pass.
            and markers[-1].startswith(f"S1 {summary}: PASS ({len(expected) - 1} cases;"))


def parts(multiprocess):
    return [part for part in PARTS if multiprocess or part not in MULTIPROCESS_PARTS]


def repeat_complete(part_markers, multiprocess):
    """Check one repeat across its parts. Each part's own markers must already be exact."""
    names = [line.removeprefix("S1 ").split(": PASS", 1)[0]
             for part in parts(multiprocess) for line in part_markers.get(part, [])[:-1]]
    expected = MULTIPROCESS_CASES if multiprocess else SHARED_CASES
    return len(names) == len(expected) and set(names) == expected


def run_case(command, log, timeout):
    # Servo content processes inherit this group. A deadline must stop them too.
    with subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                          start_new_session=True) as process:
        try:
            return process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            return "timeout"
        finally:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--preparation", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--multiprocess", action="store_true",
                        help="Run every S1 part with IPC, including the processes parts")
    args = parser.parse_args()
    if not 1 <= args.repeat <= 20:
        parser.error("--repeat must be between 1 and 20")
    binary = args.binary.resolve(strict=True)
    provenance = json.loads((args.preparation / "provenance.json").read_text())
    patch = ROOT / "experiments/phase3/patches/servo-0.7-document-scope.patch"
    if provenance["patch_sha256"] != sha256(patch):
        parser.error("The preparation does not match the current patch")
    for name, expected in provenance["product_hashes"].items():
        if sha256(ROOT / name) != expected:
            parser.error(f"The preparation does not match the product manifest: {name}")
    if not provenance.get("probe_hashes"):
        parser.error("Recreate the preparation to record candidate probe hashes")
    for name, expected in provenance["probe_hashes"].items():
        candidate_path = Path(provenance["candidate"]) / name
        if sha256(ROOT / name) != expected or sha256(candidate_path) != expected:
            parser.error(f"The preparation does not match the current probe: {name}")
    args.output.mkdir(parents=True, exist_ok=False)
    report = {
        "started_utc": datetime.now(timezone.utc).isoformat(),
        "binary_sha256": sha256(binary), "preparation": provenance,
        "platform": {"os": platform.platform(), "machine": platform.machine()},
        "source_hashes": {name: sha256(ROOT / name) for name in (
            "experiments/e4-dom-channel/Cargo.toml",
            "experiments/e4-dom-channel/src/document_scope.rs",
            "experiments/e4-dom-channel/src/main.rs",
            "experiments/e4-dom-channel/src/contracts.rs",
            "experiments/e4-dom-channel/agent.js",
            "experiments/e4-dom-channel/phase3-agent.js",
            "experiments/prepare_document_scope.py", "experiments/run_document_scope.py",
        )},
        "multiprocess": args.multiprocess,
        "scope": ("Experimental engine scope, host allocation gate, script-thread unwind, "
                  "final-handle release, explicit engine shutdown, queued execution cancellation, "
                  "interruption of running JavaScript, content-process exit and forced kill in multiprocess mode, "
                  "shared-process view revocation and ordinary sibling close, "
                  "script-thread failure and content-process exit or kill before document construction, "
                  "crash recovery through reload and history, "
                  "script-thread failure after response headers and in about:blank, srcdoc, "
                  "document.write, and document.open() construction, "
                  "crash recovery of a javascript: URL document to an error page without its result, "
                  "removal of an inactive javascript: URL history entry during crash recovery, "
                  "script-thread failure while a cross-site navigation, a cross-site subframe, "
                  "or a sandboxed srcdoc child parses in its own event loop, "
                  "content-process exit or kill while a cross-site document, a cross-site subframe, "
                  "or a sandboxed srcdoc child parses, "
                  "script-thread failure and content-process exit or kill while a same-site or "
                  "cross-site child frame's navigation waits for its response headers, "
                  "containment of a child frame's failure to that frame when the parent's own "
                  "top-level document runs in another event loop, including a frame's first "
                  "navigation, a failed frame with a healthy pending navigation, frame "
                  "history after a contained failure, a failed send to a frame's pipeline, "
                  "a send that reaches a dead script thread or a killed content process before "
                  "the panic report or lifeline, "
                  "several sibling frames that fail together, and a frame inside a failed frame, "
                  "with one frame failure notice for each surviving view and an exact path "
                  "for a failed frame under two healthy ancestors, "
                  "callback and delegate unwind safety, and constellation loss in a separate engine. "
                  "Remaining replacement audits remain open."),
        "cases": [],
    }
    suffix = "-multiprocess" if args.multiprocess else ""
    # Each S1 part must print exactly its own markers, ending with its summary marker.
    s1_modes = {
        (f"--document-scope{suffix}", part): (
            PARTS[part] | {f"document-scope {part}"}, f"document-scope {part}")
        for part in parts(args.multiprocess)
    }
    s1_modes[(f"--document-scope-backend{suffix}",)] = (BACKEND_MARKERS, "backend-loss prototype")
    cases = []
    for i in range(args.repeat):
        cases += [(f"document-scope-{part}-{i + 1}", [f"--document-scope{suffix}", part], i)
                  for part in parts(args.multiprocess)]
        cases.append((f"backend-loss-{i + 1}", [f"--document-scope-backend{suffix}"], None))
    cases += [("servo-contracts", ["--phase3"], None), ("e4-baseline", [], None)]
    report["parts"] = parts(args.multiprocess)
    report["repeats"] = []
    repeat_markers = {}
    for name, flags, repeat in cases:
        started = time.monotonic()
        command = [str(binary), *flags]
        log_path = args.output / f"{name}.log"
        mode = s1_modes.get(tuple(flags))
        with log_path.open("w") as log:
            status = run_case(command, log, timeout=(
                90 if args.multiprocess and mode else 35))
        log = log_path.read_text(errors="replace")
        markers = [line for line in log.splitlines() if line.startswith("S1 ")]
        # An unpatched E4 binary must not pass by silently running its baseline path.
        complete = mode is None or assertions_complete(markers, *mode)
        report["cases"].append({
            "name": name, "command": command, "status": status,
            "elapsed_seconds": time.monotonic() - started,
            "assertions_complete": complete, "markers": markers,
            "log_sha256": sha256(log_path),
        })
        if repeat is not None:
            repeat_markers.setdefault(repeat, {})[flags[1]] = markers if complete else []
            if len(repeat_markers[repeat]) == len(report["parts"]):
                # All parts of one repeat together must cover every case of this mode once.
                report["repeats"].append({
                    "repeat": repeat + 1,
                    "cases": sum(len(found) - 1 for found in repeat_markers[repeat].values()
                                 if found),
                    "assertions_complete": repeat_complete(
                        repeat_markers[repeat], args.multiprocess),
                })
        (args.output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
        print(f"{name}: {status}, assertions_complete={complete}", flush=True)
    if (any(case["status"] != 0 or not case["assertions_complete"] for case in report["cases"])
            or len(report["repeats"]) != args.repeat
            or not all(repeat["assertions_complete"] for repeat in report["repeats"])):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
