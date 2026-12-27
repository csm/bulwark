"""Run the isolated S1 regressions and existing E4 controls with retained evidence.

The default mode runs every part of the prepared candidate's binary. The `--controls` mode runs the
recorded negative controls: it applies each control's edit to an isolated copy of the preparation,
builds it, runs the named cases, and passes only if each case fails at its named assertion.
"""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import time


ROOT = Path(__file__).resolve().parent.parent
CONTROLS_DIR = ROOT / "experiments/phase3/controls"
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
    "lifecycle-revocation-interruption", "close-release-interruption",
    "opener-close-spares-popup-evaluation", "serialization-close-release-interruption",
    "popup-close-spares-opener-evaluation",
    "javascript-url-replacement", "reload", "history", "parser-open-guard",
    "parser-active-open-reset", "parser-timer-open-reset", "parser-child-open-reset",
    "parser-blocking-open-reset", "srcdoc-replacement", "cross-origin-history", "redirect",
    "failed-load", "cross-view", "subframe-isolation", "close", "injected-crash",
    "script-thread-failure-and-callback-cleanup", "unconstructed-view-failure",
    "crash-recovery-history", "pending-navigation-failure", "crash-history-reload",
    "inherited-sandbox-embedder-load", "inherited-sandbox-evicted-entry",
    "inherited-sandbox-discarded-entry",
    "inherited-sandbox-link-embedder-load", "inherited-sandbox-link-evicted-entry",
    "inherited-sandbox-csp-embedder-load", "inherited-sandbox-csp-evicted-entry",
    "inherited-sandbox-crash-reload", "inherited-sandbox-link-crash-reload",
    "inherited-sandbox-csp-crash-reload", "initial-blank-same-site-back",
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
# The frames part is two parts. The core part fails frames during parsing, navigation, and sends, and
# fails a frame's error page. The javascript-url part runs the `javascript:` URL results of frames,
# popups, and top-level documents with frames of their own.
FRAME_CORE_CASES = {
    "cross-site-subframe-parser-blocked-failure", "sandboxed-srcdoc-parser-blocked-failure",
    "same-site-frame-pending-navigation-failure", "cross-site-frame-pending-navigation-failure",
    "cross-site-lone-frame-pending-navigation-failure", "frame-initial-navigation-failure",
    "frame-healthy-pending-navigation-failure", "frame-history-failure", "frame-send-failure",
    "frame-send-dead-thread", "frame-error-page-failure", "frame-error-page-load-blocker",
}
FRAME_JAVASCRIPT_URL_CASES = {
    "frame-javascript-url-failure",
    "frame-javascript-url-entry-failure", "frame-javascript-url-first-failure",
    "javascript-url-evicted-entry", "javascript-url-blank-failure",
    "javascript-url-nested-frame-failure", "javascript-url-nested-frame-history-failure",
    "javascript-url-nested-frame-navigated-failure",
    "javascript-url-nested-frame-navigated-history-failure",
    "javascript-url-frame-blank-failure", "javascript-url-frame-history-failure",
    "javascript-url-frame-about-history-failure", "javascript-url-discarded-failure",
}
FRAME_CASES = FRAME_CORE_CASES | FRAME_JAVASCRIPT_URL_CASES
# The frame-paths part is two parts. The core part fails frame groups, nested frames, inactive and
# future parents, and frame history. The results part runs pending navigations of siblings and of the
# parent's event loop, and the `javascript:` URL, sandboxed, and `about:blank` results in frame history.
FRAME_PATH_CORE_CASES = {
    "frame-siblings-failure", "frame-nested-failure",
    "frame-nested-cross-failure", "frame-in-healthy-frame-failure",
    "frame-inactive-parent-failure", "frame-inactive-parent-error-page-failure",
    "frame-future-parent-failure",
    "frame-child-navigation-failure",
    "frame-child-same-site-navigation-failure", "frame-traversal-failure",
    "frame-view-crash-history", "frame-three-step-path-failure",
}
FRAME_PATH_RESULT_CASES = {
    "frame-parent-loop-pending-failure", "frame-sibling-pending-failure",
    "frame-sibling-failed-loop-failure", "frame-sibling-third-loop-failure",
    "frame-javascript-url-nested-failure",
    "frame-javascript-url-nested-cross-failure", "frame-sandboxed-history-failure",
    "frame-sandboxed-discarded-entry", "frame-javascript-url-discarded-entry",
    "frame-javascript-url-nested-third-failure", "frame-javascript-url-evicted-entry",
    "frame-javascript-url-discarded-failure", "frame-javascript-url-parent-history-failure",
    "frame-blank-parent-history-failure", "frame-blank-frame-parent-history-failure",
    "frame-sandboxed-blank-frame-parent-history-failure",
}
FRAME_PATH_CASES = FRAME_PATH_CORE_CASES | FRAME_PATH_RESULT_CASES
# The processes part is two parts. The core part ends the content process of top-level documents and
# of the first frame cases. The nested part ends it under healthy ancestor frames, and in the
# javascript: URL, history, and inherited sandboxing frame cases.
PROCESS_CORE_CASES = {
    "shared-process-close", "content-process-failure", "shared-process-failure",
    "content-process-kill", "shared-process-kill", "shared-process-close-kill-race",
    "shared-process-kill-close-race", "shared-process-kill-late-close",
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
    "frame-nested-cross-process-kill", "content-process-kill-during-javascript",
    "content-process-kill-during-page-script",
}
PROCESS_NESTED_CASES = {
    "frame-in-healthy-frame-process-exit", "frame-three-step-path-process-exit",
    "frame-inactive-parent-process-exit", "frame-future-parent-process-exit",
    "frame-child-navigation-process-exit", "frame-child-same-site-navigation-process-exit",
    "frame-parent-loop-pending-process-exit", "frame-sibling-pending-process-exit",
    "frame-sibling-failed-loop-process-exit", "frame-sibling-third-loop-process-exit",
    "frame-error-page-process-exit",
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
    "frame-error-page-process-kill",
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
    "frames-core": FRAME_CORE_CASES,
    "frames-javascript-url": FRAME_JAVASCRIPT_URL_CASES,
    "frame-paths-core": FRAME_PATH_CORE_CASES,
    "frame-paths-results": FRAME_PATH_RESULT_CASES,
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


def run_case(command, log, timeout, env=None):
    # Servo content processes inherit this group. A deadline must stop them too.
    with subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, env=env,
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



# Negative controls. A control is one recorded edit, a unified diff against the prepared sources,
# and the cases that must fail at a named assertion with that edit. The manifest names each one.
# The case parts that have one helper call per case can run a case alone (S1_ONLY_CASE). The
# other parts run whole, and the control must fail at the named assertion of the named case.
# `expect` is a text of the fixture's error report, or a list of texts that all appear in it.
CONTROL_MODES = ("single", "multiprocess")
ISOLATED_PARTS = {
    "frames-core", "frames-javascript-url", "frame-paths-core", "frame-paths-results",
    "processes-nested",
}


def load_manifest(path=None):
    path = path or CONTROLS_DIR / "manifest.json"
    return json.loads(path.read_text())


def check_manifest(manifest, controls_dir=None):
    """Return the problems of a control manifest. An empty list means that it is usable."""
    controls_dir = controls_dir or CONTROLS_DIR
    problems = []
    seen = set()
    for control in manifest["controls"]:
        name = control.get("id", "?")
        if name in seen:
            problems.append(f"{name}: the id is not unique")
        seen.add(name)
        diff = controls_dir / control.get("diff", "")
        if not diff.is_file():
            problems.append(f"{name}: the diff {control.get('diff')} does not exist")
        if not control.get("runs"):
            problems.append(f"{name}: no run")
        for run in control.get("runs", []):
            part, case = run.get("part"), run.get("case")
            where = f"{name}/{case}"
            if part not in PARTS or case not in PARTS[part]:
                problems.append(f"{where}: the part {part} has no such case")
            if run.get("isolation") not in ("case", "part"):
                problems.append(f"{where}: isolation must be case or part")
            if run.get("isolation") == "case" and part not in ISOLATED_PARTS:
                problems.append(f"{where}: the part {part} cannot run a case alone")
            modes = run.get("modes", [])
            if not modes or not set(modes) <= set(CONTROL_MODES):
                problems.append(f"{where}: modes must name single or multiprocess")
            if "single" in modes and part in MULTIPROCESS_PARTS:
                problems.append(f"{where}: the part {part} runs only in multiprocess mode")
            if not run.get("expect"):
                problems.append(f"{where}: no expected assertion")
            if run.get("isolation") == "part" and run.get("after") not in PARTS.get(part, ()):
                problems.append(f"{where}: a part run names the case that must pass before it")
    for item in manifest.get("not_moved", []):
        if not item.get("id") or not item.get("reason"):
            problems.append(f"not_moved needs an id and a reason: {item}")
        if item.get("id") in seen:
            problems.append(f"{item['id']}: both a control and not moved")
    return problems


def error_text(log):
    """The fixture's error report: from its first `Error:` line to the end of the log."""
    lines = log.splitlines()
    for index, line in enumerate(lines):
        if line.startswith("Error:"):
            return "\n".join(lines[index:])
    return ""


def control_outcome(status, log, run):
    """Judge one control run. It passes only when the case failed at the named assertion."""
    markers = [line for line in log.splitlines() if line.startswith("S1 ") and ": PASS" in line]
    if status == "timeout":
        return False, "The run reached the runner's timeout"
    if status == 0:
        return False, "The run passed, so the edit was not detected"
    # The engine's teardown after a failed case can end the process with a signal (a negative
    # status), after the fixture printed its error report. Any other status is not an assertion.
    if status != 1 and not (isinstance(status, int) and status < 0):
        return False, f"The run ended with status {status}, not an assertion failure"
    error = error_text(log)
    if not error:
        return False, "The run failed with no fixture error report"
    expected = [run["expect"]] if isinstance(run["expect"], str) else run["expect"]
    if not all(text in error for text in expected):
        first = error.splitlines()[0]
        return False, f"The run failed at another assertion: {first}"
    if f"S1 {run['case']}: PASS" in log:
        return False, "The named case passed before the failure"
    if run["isolation"] == "case" and markers:
        return False, "A case ran before the isolated case"
    if run["isolation"] == "part" and f"S1 {run['after']}: PASS" not in log:
        return False, f"The case before it, {run['after']}, did not pass first"
    return True, "The case failed at the named assertion"


def apply_control(work, diff):
    """Apply a control diff, a unified diff against the preparation, with no fuzz and no offset.

    Each hunk's old lines must match the file exactly at the line that the hunk header names, so a
    stale control fails here and never lands at another place.
    """
    lines = diff.read_text().splitlines(keepends=True)
    edits, index = {}, 0
    while index < len(lines):
        if not lines[index].startswith("--- a/"):
            raise ValueError(f"The control diff has an unexpected line: {lines[index]!r}")
        name = lines[index].removeprefix("--- a/").rstrip("\n")
        if lines[index + 1] != f"+++ b/{name}\n":
            raise ValueError(f"The control diff has no matching +++ line for {name}")
        index += 2
        source = (work / name).read_text().splitlines(keepends=True)
        result, position = [], 0
        while index < len(lines) and lines[index].startswith("@@ "):
            header = re.fullmatch(
                r"@@ -(\d+)(?:,(\d+))? \+\d+(?:,(\d+))? @@.*\n", lines[index])
            if not header:
                raise ValueError(f"The control diff has a bad hunk header: {lines[index]!r}")
            start = int(header[1]) - 1
            old_count = 1 if header[2] is None else int(header[2])
            new_count = 1 if header[3] is None else int(header[3])
            index += 1
            old, new = [], []
            # The counts end the hunk, because the next file's `--- a/` line also starts with `-`.
            while len(old) < old_count or len(new) < new_count:
                if index >= len(lines) or lines[index][:1] not in (" ", "-", "+"):
                    raise ValueError(f"A hunk of {name} is shorter than its header says")
                kind, text = lines[index][0], lines[index][1:]
                if kind != "+":
                    old.append(text)
                if kind != "-":
                    new.append(text)
                index += 1
            if start < position or source[start:start + len(old)] != old:
                raise ValueError(f"The control does not apply cleanly to {name} at line {start + 1}")
            result += source[position:start] + new
            position = start + len(old)
        if position == 0 and not result:
            raise ValueError(f"The control diff has no hunk for {name}")
        edits[name] = "".join(result + source[position:])
    for name, text in edits.items():
        (work / name).write_text(text)
    return list(edits)


def reset_files(preparation, work, files):
    """Restore edited files from the preparation. A new mtime makes cargo rebuild them."""
    for name in files:
        shutil.copyfile(preparation / name, work / name)
        os.utime(work / name)
        if sha256(work / name) != sha256(preparation / name):
            raise ValueError(f"The reset of {name} failed")


def build_candidate(work, log_path):
    environment = {**os.environ, "CARGO_INCREMENTAL": "0",
                   "CARGO_PROFILE_DEV_DEBUG": "line-tables-only",
                   "CARGO_TARGET_DIR": str(work / "target")}
    started = time.monotonic()
    with log_path.open("w") as log:
        status = subprocess.run(
            ["cargo", "build", "--offline", "--locked", "--manifest-path",
             str(work / "candidate/Cargo.toml"), "-p", "bulwark-experiment-e4",
             "--features", "document-scope-multiprocess"],
            env=environment, stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
        ).returncode
    return status, time.monotonic() - started


def run_controls(args, parser):
    manifest = load_manifest()
    problems = check_manifest(manifest)
    if problems:
        parser.error("The control manifest is not usable:\n" + "\n".join(problems))
    known = {control["id"] for control in manifest["controls"]}
    if set(args.control or []) - known:
        parser.error(f"Unknown control: {sorted(set(args.control) - known)}")
    selected = [control for control in manifest["controls"]
                if not args.control or control["id"] in args.control]
    preparation = args.preparation.resolve(strict=True)
    check_preparation(parser, preparation)
    if args.work is None:
        parser.error("--controls requires --work")
    args.output.mkdir(parents=True, exist_ok=False)
    work = args.work.resolve()
    if work.exists():
        parser.error("--work must not exist, so each run starts from the preparation")
    ignore = shutil.ignore_patterns("target", "__pycache__")
    work.mkdir(parents=True)
    for name in ("sources", "candidate"):
        shutil.copytree(preparation / name, work / name, ignore=ignore, copy_function=shutil.copy2)
    if args.target_seed:
        # Clone the seed's build products, so the registry crates are not built again. APFS
        # clones are cheap. The copy is private, so no control writes into the seed.
        seed = args.target_seed.resolve(strict=True)
        if subprocess.run(["cp", "-cR", str(seed), str(work / "target")]).returncode != 0:
            shutil.copytree(seed, work / "target", symlinks=True)
    binary = work / "target/debug/bulwark-experiment-e4"
    report = {
        "started_utc": datetime.now(timezone.utc).isoformat(), "mode": "controls",
        "preparation": json.loads((preparation / "provenance.json").read_text()),
        "platform": {"os": platform.platform(), "machine": platform.machine()},
        "fixture_sha256": sha256(ROOT / "experiments/e4-dom-channel/src/document_scope.rs"),
        "manifest_sha256": sha256(CONTROLS_DIR / "manifest.json"),
        "not_moved": manifest.get("not_moved", []), "controls": [],
    }
    edited = []
    for control in selected:
        started = time.monotonic()
        entry = {"id": control["id"], "diff_sha256": sha256(CONTROLS_DIR / control["diff"]),
                 "runs": [], "passed": False}
        report["controls"].append(entry)
        try:
            reset_files(preparation, work, edited)
            edited = apply_control(work, CONTROLS_DIR / control["diff"])
            entry["edited_files"] = edited
        except ValueError as error:
            entry["error"] = str(error)
            print(f"{control['id']}: FAIL ({error})", flush=True)
            continue
        status, seconds = build_candidate(work, args.output / f"{control['id']}-build.log")
        entry.update(build_status=status, build_seconds=seconds)
        if status != 0:
            entry["error"] = "The build failed"
            print(f"{control['id']}: FAIL (build exit {status})", flush=True)
            (args.output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
            continue
        entry["binary_sha256"] = sha256(binary)
        for run in control["runs"]:
            for mode in run["modes"]:
                for repeat in range(args.repeat):
                    name = f"{control['id']}-{run['case']}-{mode}-{repeat + 1}"
                    flag = "--document-scope-multiprocess" if mode == "multiprocess" else "--document-scope"
                    environment = dict(os.environ)
                    environment.pop("S1_ONLY_CASE", None)
                    if run["isolation"] == "case":
                        environment["S1_ONLY_CASE"] = run["case"]
                    log_path = args.output / f"{name}.log"
                    run_started = time.monotonic()
                    with log_path.open("w") as log:
                        status = run_case([str(binary), flag, run["part"]], log,
                                          timeout=90 if mode == "multiprocess" else 35,
                                          env=environment)
                    log_text = log_path.read_text(errors="replace")
                    passed, reason = control_outcome(status, log_text, run)
                    entry["runs"].append({
                        "case": run["case"], "part": run["part"], "mode": mode,
                        "isolation": run["isolation"], "status": status,
                        "elapsed_seconds": time.monotonic() - run_started,
                        "passed": passed, "reason": reason,
                        "error": " ".join(error_text(log_text).split())[:500],
                        "log_sha256": sha256(log_path)})
                    print(f"{name}: {'PASS' if passed else 'FAIL'} ({reason})", flush=True)
        entry["passed"] = all(item["passed"] for item in entry["runs"])
        entry["elapsed_seconds"] = time.monotonic() - started
        (args.output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    reset_files(preparation, work, edited)
    report["passed"] = all(control["passed"] for control in report["controls"])
    (args.output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"controls passed: {sum(c['passed'] for c in report['controls'])} of "
          f"{len(report['controls'])} (a control passes when each of its cases fails at its "
          "named assertion)", flush=True)
    if not report["passed"]:
        raise SystemExit(1)


def check_preparation(parser, preparation):
    """Stop unless the preparation matches the current patch, product manifest, and probe."""
    provenance = json.loads((preparation / "provenance.json").read_text())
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
    return provenance, patch


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--preparation", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repeat", type=int,
                        help="Repetitions: 3 for the parts (default), 1 for each control run")
    parser.add_argument("--multiprocess", action="store_true",
                        help="Run every S1 part with IPC, including the processes parts")
    parser.add_argument("--controls", action="store_true",
                        help="Run the recorded negative controls instead of the parts")
    parser.add_argument("--control", action="append",
                        help="With --controls, run only this control id (repeatable)")
    parser.add_argument("--work", type=Path,
                        help="With --controls, the new directory that holds the isolated copy")
    parser.add_argument("--target-seed", type=Path,
                        help="With --controls, a Cargo target directory to clone for the build")
    args = parser.parse_args()
    if args.repeat is None:
        args.repeat = 1 if args.controls else 3
    if not 1 <= args.repeat <= 20:
        parser.error("--repeat must be between 1 and 20")
    if args.controls:
        return run_controls(args, parser)
    if args.binary is None:
        parser.error("--binary is required unless --controls is given")
    binary = args.binary.resolve(strict=True)
    provenance, patch = check_preparation(parser, args.preparation)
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
