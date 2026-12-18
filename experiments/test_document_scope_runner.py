"""Check S1 runner mode admission and cleanup without graphics services."""
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import run_document_scope as runner


class DocumentScopeRunnerTests(unittest.TestCase):
    def run_markers(self, multiprocess, outputs=None, backend=None):
        """Run the runner against a fake binary. `outputs` maps argument strings to markers."""
        suffix = "-multiprocess" if multiprocess else ""
        if outputs is None:
            outputs = self.outputs(multiprocess)
        if backend is None:
            backend = self.backend_markers()
        outputs = {**outputs, f"--document-scope-backend{suffix}": backend}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / "probe"
            binary.write_text(
                f"#!{sys.executable}\nimport sys\n"
                f"print(chr(10).join({outputs!r}.get(' '.join(sys.argv[1:]), [])))\n"
            )
            binary.chmod(0o755)
            probe = "experiments/e4-dom-channel/src/main.rs"
            (root / "provenance.json").write_text(json.dumps({
                "patch_sha256": runner.sha256(
                    runner.ROOT / "experiments/phase3/patches/servo-0.7-document-scope.patch"),
                "product_hashes": {name: runner.sha256(runner.ROOT / name)
                                   for name in ("Cargo.toml", "Cargo.lock")},
                "probe_hashes": {probe: runner.sha256(runner.ROOT / probe)},
                "candidate": str(runner.ROOT),
            }))
            command = [sys.executable, str(runner.ROOT / "experiments/run_document_scope.py"),
                       "--binary", str(binary), "--preparation", str(root),
                       "--output", str(root / "results"), "--repeat", "1"]
            if multiprocess:
                command.append("--multiprocess")
            result = subprocess.run(command, capture_output=True, text=True, timeout=10)
            report = json.loads((root / "results/results.json").read_text())
            return result.returncode, report

    @staticmethod
    def markers(part, names=None):
        names = runner.PARTS[part] if names is None else names
        return [f"S1 {name}: PASS" for name in sorted(names)] + [
            f"S1 document-scope {part}: PASS ({len(names)} cases; probe)"]

    @classmethod
    def outputs(cls, multiprocess, flag=None):
        flag = flag or ("--document-scope-multiprocess" if multiprocess else "--document-scope")
        return {f"{flag} {part}": cls.markers(part) for part in runner.parts(multiprocess)}

    @staticmethod
    def backend_markers():
        names = runner.BACKEND_MARKERS - {"backend-loss prototype"}
        return [f"S1 {name}: PASS" for name in sorted(names)] + [
            f"S1 backend-loss prototype: PASS ({len(names)} cases; probe)"]

    def case(self, report, name):
        return next(case for case in report["cases"] if case["name"] == name)

    def test_single_process_mode(self):
        status, report = self.run_markers(False)
        self.assertEqual(status, 0)
        self.assertFalse(report["multiprocess"])
        self.assertEqual([case["command"][1:] for case in report["cases"][:7]], [
            ["--document-scope", "documents-lifecycle"],
            ["--document-scope", "documents-failures"], ["--document-scope", "frames-core"],
            ["--document-scope", "frames-javascript-url"],
            ["--document-scope", "frame-paths-core"], ["--document-scope", "frame-paths-results"],
            ["--document-scope-backend"]])
        self.assertEqual(report["repeats"], [{
            "repeat": 1, "cases": len(runner.SHARED_CASES), "assertions_complete": True}])

    def test_multiprocess_mode(self):
        status, report = self.run_markers(True)
        self.assertEqual(status, 0)
        self.assertTrue(report["multiprocess"])
        self.assertEqual([case["command"][1:] for case in report["cases"][:9]], [
            ["--document-scope-multiprocess", "documents-lifecycle"],
            ["--document-scope-multiprocess", "documents-failures"],
            ["--document-scope-multiprocess", "frames-core"],
            ["--document-scope-multiprocess", "frames-javascript-url"],
            ["--document-scope-multiprocess", "frame-paths-core"],
            ["--document-scope-multiprocess", "frame-paths-results"],
            ["--document-scope-multiprocess", "processes-core"],
            ["--document-scope-multiprocess", "processes-nested"],
            ["--document-scope-backend-multiprocess"]])
        self.assertEqual(report["repeats"], [{
            "repeat": 1, "cases": len(runner.MULTIPROCESS_CASES), "assertions_complete": True}])

    def test_backend_loss_requires_each_marker_and_summary(self):
        complete = self.backend_markers()
        for markers in (complete[:-1], complete[1:], complete[1:] + complete[:1], []):
            for multiprocess in (False, True):
                with self.subTest(markers=markers, multiprocess=multiprocess):
                    status, report = self.run_markers(multiprocess, backend=markers)
                    self.assertEqual(status, 1)
                    self.assertTrue(self.case(report, "document-scope-documents-lifecycle-1")[
                        "assertions_complete"])
                    self.assertFalse(self.case(report, "backend-loss-1")["assertions_complete"])

    def test_backend_markers_cannot_satisfy_scope_case(self):
        outputs = self.outputs(False)
        outputs["--document-scope frames-core"] = self.backend_markers()
        status, report = self.run_markers(False, outputs)
        self.assertEqual(status, 1)
        self.assertFalse(self.case(report, "document-scope-frames-core-1")["assertions_complete"])
        self.assertTrue(self.case(report, "backend-loss-1")["assertions_complete"])
        self.assertFalse(report["repeats"][0]["assertions_complete"])

    def test_each_part_requires_each_case(self):
        # Every case of the frame, frame path, failure, and process parts, and the first, last,
        # and parse cases of the lifecycle part.
        lifecycle = sorted(runner.DOCUMENT_LIFECYCLE_CASES)
        checked = dict(runner.PARTS)
        checked["documents-lifecycle"] = {
            lifecycle[0], lifecycle[-1], "inherited-sandbox-csp-crash-reload", "cross-origin-history",
            "srcdoc-replacement", "parser-open-guard", "parser-active-open-reset", "parser-timer-open-reset",
            "parser-child-open-reset", "parser-blocking-open-reset",
        }
        for multiprocess in (False, True):
            for part in runner.parts(multiprocess):
                for missing in sorted(checked[part]):
                    with self.subTest(multiprocess=multiprocess, part=part, missing=missing):
                        outputs = self.outputs(multiprocess)
                        flag = next(key for key in outputs if key.endswith(f" {part}"))
                        outputs[flag] = [line for line in outputs[flag]
                                         if line.removeprefix("S1 ").split(": PASS")[0] != missing]
                        status, report = self.run_markers(multiprocess, outputs)
                        self.assertEqual(status, 1)
                        self.assertFalse(self.case(report, f"document-scope-{part}-1")[
                            "assertions_complete"])

    def test_each_part_requires_its_own_process(self):
        # A part cannot pass by printing another part's markers, even when the total is right.
        for multiprocess in (False, True):
            for source, destination in (
                ("frames-core", "documents-lifecycle"), ("frames-javascript-url", "frames-core"),
                ("frame-paths-core", "frames-javascript-url"),
                ("frame-paths-results", "frame-paths-core"),
                ("documents-failures", "documents-lifecycle"),
                ("processes-nested", "processes-core"),
            ):
                if not multiprocess and "processes" in source:
                    continue
                with self.subTest(multiprocess=multiprocess, source=source, destination=destination):
                    flag = "--document-scope-multiprocess" if multiprocess else "--document-scope"
                    moved = {min(runner.PARTS[source])}
                    outputs = self.outputs(multiprocess)
                    outputs[f"{flag} {source}"] = self.markers(
                        source, runner.PARTS[source] - moved)
                    outputs[f"{flag} {destination}"] = self.markers(
                        destination, runner.PARTS[destination] | moved)
                    status, report = self.run_markers(multiprocess, outputs)
                    self.assertEqual(status, 1)
                    for part in (source, destination):
                        self.assertFalse(self.case(report, f"document-scope-{part}-1")[
                            "assertions_complete"])
                    self.assertFalse(report["repeats"][0]["assertions_complete"])

    def test_processes_parts_run_only_in_multiprocess_mode(self):
        self.assertEqual(runner.parts(False), [
            "documents-lifecycle", "documents-failures", "frames-core", "frames-javascript-url",
            "frame-paths-core", "frame-paths-results"])
        self.assertEqual(runner.parts(True), [
            "documents-lifecycle", "documents-failures", "frames-core", "frames-javascript-url",
            "frame-paths-core", "frame-paths-results",
            "processes-core", "processes-nested"])
        status, report = self.run_markers(False)
        self.assertEqual(status, 0)
        self.assertFalse(any("processes" in case["name"] for case in report["cases"]))

    def test_multiprocess_cannot_silently_run_single_process(self):
        status, _ = self.run_markers(True, self.outputs(True, "--document-scope"))
        self.assertEqual(status, 1)

    def test_duplicate_and_unexpected_markers_fail(self):
        for extra in ("S1 content-process-kill: PASS", "S1 unexpected: PASS"):
            with self.subTest(extra=extra):
                outputs = self.outputs(True)
                outputs["--document-scope-multiprocess processes-core"].insert(0, extra)
                status, _ = self.run_markers(True, outputs)
                self.assertEqual(status, 1)

    def test_stale_summary_count_fails(self):
        for multiprocess in (False, True):
            for part in runner.parts(multiprocess):
                with self.subTest(multiprocess=multiprocess, part=part):
                    outputs = self.outputs(multiprocess)
                    flag = next(key for key in outputs if key.endswith(f" {part}"))
                    count = len(outputs[flag]) - 1
                    outputs[flag][-1] = outputs[flag][-1].replace(
                        f"({count} cases;", f"({count - 1} cases;")
                    status, report = self.run_markers(multiprocess, outputs)
                    self.assertEqual(status, 1)
                    self.assertFalse(self.case(report, f"document-scope-{part}-1")[
                        "assertions_complete"])

    def test_documented_case_counts(self):
        # The scope guide and handoff state these counts. Keep them in step with the markers.
        self.assertEqual(len(runner.DOCUMENT_LIFECYCLE_CASES), 55)
        self.assertEqual(len(runner.DOCUMENT_FAILURE_CASES), 22)
        self.assertEqual(len(runner.DOCUMENT_CASES), 77)
        self.assertEqual(len(runner.FRAME_CORE_CASES), 11)
        self.assertEqual(len(runner.FRAME_JAVASCRIPT_URL_CASES), 13)
        self.assertEqual(len(runner.FRAME_CASES), 24)
        self.assertEqual(len(runner.FRAME_PATH_CORE_CASES), 11)
        self.assertEqual(len(runner.FRAME_PATH_RESULT_CASES), 14)
        self.assertEqual(len(runner.FRAME_PATH_CASES), 25)
        self.assertEqual(len(runner.PROCESS_CORE_CASES), 38)
        self.assertEqual(len(runner.PROCESS_NESTED_CASES), 49)
        self.assertEqual(len(runner.PROCESS_CASES), 87)
        self.assertEqual(len(runner.SHARED_CASES), 126)
        self.assertEqual(len(runner.MULTIPROCESS_CASES), 213)

    def test_fixture_constants_match_runner(self):
        # The fixture prints these counts in each part's summary marker.
        source = (runner.ROOT / "experiments/e4-dom-channel/src/document_scope.rs").read_text()
        for constant, cases in (
            ("DOCUMENT_LIFECYCLE_CASES", runner.DOCUMENT_LIFECYCLE_CASES),
            ("DOCUMENT_FAILURE_CASES", runner.DOCUMENT_FAILURE_CASES),
            ("FRAME_CORE_CASES", runner.FRAME_CORE_CASES),
            ("FRAME_JAVASCRIPT_URL_CASES", runner.FRAME_JAVASCRIPT_URL_CASES),
            ("FRAME_PATH_CORE_CASES", runner.FRAME_PATH_CORE_CASES),
            ("FRAME_PATH_RESULT_CASES", runner.FRAME_PATH_RESULT_CASES),
            ("PROCESS_CORE_CASES", runner.PROCESS_CORE_CASES),
            ("PROCESS_NESTED_CASES", runner.PROCESS_NESTED_CASES),
        ):
            with self.subTest(constant=constant):
                self.assertIn(f"\nconst {constant}: usize = {len(cases)};\n", source)

    def test_timeout_stops_content_processes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            escaped = root / "escaped"
            child = f"import time; from pathlib import Path; time.sleep(3); Path({str(escaped)!r}).touch()"
            parent = (
                "import subprocess, sys, time; "
                f"subprocess.Popen([sys.executable, '-c', {child!r}]); "
                "print('child started', flush=True); time.sleep(10)"
            )
            with (root / "output.log").open("w") as log:
                status = runner.run_case([sys.executable, "-c", parent], log, timeout=1.5)
            self.assertEqual(status, "timeout")
            self.assertIn("child started", (root / "output.log").read_text())
            # The child would touch the file 3 seconds after the parent started.
            time.sleep(2)
            self.assertFalse(escaped.exists(), "The content process survived the deadline")


class ControlModeTests(unittest.TestCase):
    """Check the negative control mode with a fake cargo and a fake binary, without a build."""

    ORIGINAL = "line one\nline two\nline three\nline four\nline five\n"

    @staticmethod
    def diff(old, new, name="servo/a.rs"):
        with tempfile.TemporaryDirectory() as directory:
            before, after = Path(directory, "before"), Path(directory, "after")
            before.write_text(old)
            after.write_text(new)
            result = subprocess.run(
                ["diff", "-u", "--label", f"a/sources/{name}", "--label", f"b/sources/{name}",
                 str(before), str(after)], capture_output=True, text=True)
        return result.stdout

    @staticmethod
    def run_entry(case="frames-javascript-url", name="javascript-url-blank-failure", **extra):
        return {"part": case, "case": name, "modes": ["single", "multiprocess"],
                "isolation": "case", "expect": "The named assertion", **extra}

    def test_checked_in_manifest_is_usable(self):
        manifest = runner.load_manifest()
        self.assertEqual(runner.check_manifest(manifest), [])
        for control in manifest["controls"]:
            diff = (runner.CONTROLS_DIR / control["diff"]).read_text()
            self.assertTrue(diff.startswith("--- a/sources/"), control["id"])
        # Every diff file belongs to a control, so a stale file cannot sit unused.
        self.assertEqual(
            {control["diff"] for control in manifest["controls"]},
            {path.name for path in runner.CONTROLS_DIR.glob("*.diff")})

    def test_manifest_problems_are_reported(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "good.diff").write_text("diff")
            good = {"id": "good", "diff": "good.diff", "runs": [self.run_entry()]}
            self.assertEqual(runner.check_manifest({"controls": [good]}, root), [])
            cases = {
                "unknown case": self.run_entry(name="no-such-case"),
                "wrong part": self.run_entry(case="frame-paths-results"),
                "case isolation in a whole part": self.run_entry(
                    case="documents-lifecycle", name="reload"),
                "single-process processes part": self.run_entry(
                    case="processes-nested", name="frame-send-dead-process"),
                "no expected assertion": self.run_entry(expect=""),
                "no modes": self.run_entry(modes=[]),
                "part run without the case before it": self.run_entry(
                    case="documents-lifecycle", name="reload", isolation="part"),
                "part run after an unknown case": self.run_entry(
                    case="documents-lifecycle", name="reload", isolation="part", after="nope"),
            }
            for label, run in cases.items():
                with self.subTest(label):
                    control = {**good, "runs": [run]}
                    self.assertTrue(runner.check_manifest({"controls": [control]}, root), label)
            for label, manifest in {
                "duplicate id": {"controls": [good, good]},
                "missing diff": {"controls": [{**good, "diff": "absent.diff"}]},
                "no runs": {"controls": [{**good, "runs": []}]},
                "not moved without a reason": {"controls": [good], "not_moved": [{"id": "x"}]},
                "not moved and a control": {
                    "controls": [good], "not_moved": [{"id": "good", "reason": "r"}]},
            }.items():
                with self.subTest(label):
                    self.assertTrue(runner.check_manifest(manifest, root), label)
            part_run = self.run_entry(
                case="documents-lifecycle", name="reload", isolation="part", after="history")
            self.assertEqual(runner.check_manifest(
                {"controls": [{**good, "runs": [part_run]}]}, root), [])

    def test_outcome_requires_the_named_assertion(self):
        run = self.run_entry()
        failure = "noise\nError: The named assertion\n\nCaused by:\n    detail\n"
        self.assertEqual(runner.control_outcome(1, failure, run)[0], True)
        # A signal during teardown, after the report, does not hide the assertion.
        self.assertTrue(runner.control_outcome(-11, failure, run)[0])
        # The assertion may be a context deeper in the error chain.
        self.assertTrue(runner.control_outcome(
            1, "Error: outer\n\nCaused by:\n    The named assertion: value\n", run)[0])
        both = {**run, "expect": ["Error: Unexpected", 'value: String("x")']}
        self.assertTrue(runner.control_outcome(
            1, 'Error: Unexpected result: value: String("x")\n', both)[0])
        self.assertFalse(runner.control_outcome(
            1, 'Error: Unexpected result: value: String("y")\n', both)[0])
        for label, status, log in (
            ("a pass", 0, "S1 javascript-url-blank-failure: PASS (x)\n"),
            ("a timeout", "timeout", failure),
            ("a panic", 101, failure),
            ("a signal with no error report", -11, "no report\n"),
            ("another assertion", 1, "Error: Another assertion\n"),
            ("a fixture deadline", 1, "Error: E4 process deadline exceeded\n"),
            ("no error report", 1, "The named assertion\n"),
            ("assertion text before the error", 1, "The named assertion\nError: other\n"),
            ("the case passed first", 1, "S1 javascript-url-blank-failure: PASS (x)\n" + failure),
            ("another case ran first", 1, "S1 reload: PASS\n" + failure),
        ):
            with self.subTest(label):
                self.assertFalse(runner.control_outcome(status, log, run)[0])

    def test_part_run_requires_the_case_before_it(self):
        run = self.run_entry(case="documents-lifecycle", name="reload", isolation="part",
                             after="history")
        failure = "Error: The named assertion\n"
        self.assertTrue(runner.control_outcome(1, "S1 history: PASS\n" + failure, run)[0])
        self.assertTrue(runner.control_outcome(
            1, "S1 history: PASS\nS1 other: PASS\n" + failure, run)[0])
        self.assertFalse(runner.control_outcome(1, "S1 other: PASS\n" + failure, run)[0])
        self.assertFalse(runner.control_outcome(1, failure, run)[0])

    def test_error_text_starts_at_the_first_error_line(self):
        self.assertEqual(runner.error_text("a\nError: one\nmore\nError: two"),
                         "Error: one\nmore\nError: two")
        self.assertEqual(runner.error_text("no report"), "")

    def test_apply_control_rejects_stale_diffs(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory, "work")
            (work / "sources/servo").mkdir(parents=True)
            target = work / "sources/servo/a.rs"
            target.write_text(self.ORIGINAL)
            edited = self.ORIGINAL.replace("line three", "line THREE")
            diff = Path(directory, "edit.diff")
            diff.write_text(self.diff(self.ORIGINAL, edited))
            self.assertEqual(runner.apply_control(work, diff), ["sources/servo/a.rs"])
            self.assertEqual(target.read_text(), edited)
            # Applying again finds no matching context, so a repeated control fails.
            with self.assertRaises(ValueError):
                runner.apply_control(work, diff)
            self.assertEqual(target.read_text(), edited)
            # An offset or a fuzzy match means that the sources moved. Both are stale.
            for label, text in (
                ("offset", "new first line\n" + self.ORIGINAL),
                ("fuzz", self.ORIGINAL.replace("line two", "line TWO")),
            ):
                with self.subTest(label):
                    target.write_text(text)
                    with self.assertRaises(ValueError):
                        runner.apply_control(work, diff)
                    self.assertEqual(target.read_text(), text)

    def test_apply_control_edits_several_files_and_hunks(self):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory, "work")
            (work / "sources/servo").mkdir(parents=True)
            many = "".join(f"line {number}\n" for number in range(1, 41))
            (work / "sources/servo/a.rs").write_text(many)
            (work / "sources/servo/b.rs").write_text(self.ORIGINAL)
            edited = many.replace("line 3\n", "THREE\n").replace("line 30\n", "THIRTY\nextra\n")
            diff = Path(directory, "edit.diff")
            diff.write_text(
                self.diff(many, edited) + self.diff(
                    self.ORIGINAL, self.ORIGINAL.replace("line five", "FIVE"), "servo/b.rs"))
            self.assertEqual(runner.apply_control(work, diff),
                             ["sources/servo/a.rs", "sources/servo/b.rs"])
            self.assertEqual((work / "sources/servo/a.rs").read_text(), edited)
            self.assertEqual((work / "sources/servo/b.rs").read_text(),
                             self.ORIGINAL.replace("line five", "FIVE"))

    def test_reset_restores_hash_and_mtime(self):
        with tempfile.TemporaryDirectory() as directory:
            preparation, work = Path(directory, "prep"), Path(directory, "work")
            for tree in (preparation, work):
                (tree / "sources").mkdir(parents=True)
            (preparation / "sources/a.rs").write_text("original")
            (work / "sources/a.rs").write_text("edited")
            os.utime(preparation / "sources/a.rs", (1, 1))
            runner.reset_files(preparation, work, ["sources/a.rs"])
            self.assertEqual((work / "sources/a.rs").read_text(), "original")
            # A restored file must look newer than the build that used the edit.
            self.assertGreater((work / "sources/a.rs").stat().st_mtime, time.time() - 60)

    FAKE_CARGO = (
        "#!{python}\n"
        "import os, sys\n"
        "from pathlib import Path\n"
        "manifest = Path(sys.argv[sys.argv.index('--manifest-path') + 1])\n"
        "source = (manifest.parent.parent / 'sources/servo/a.rs').read_text()\n"
        "if 'BROKEN' in source:\n"
        "    print('error: build failed'); sys.exit(101)\n"
        "binary = Path(os.environ['CARGO_TARGET_DIR']) / 'debug/bulwark-experiment-e4'\n"
        "binary.parent.mkdir(parents=True, exist_ok=True)\n"
        "binary.write_text(\n"
        "    '#!{python}\\nimport os, sys\\n'\n"
        "    'case = os.environ.get(\"S1_ONLY_CASE\", \"\")\\n'\n"
        "    'print(\"args\", sys.argv[1:], case)\\n'\n"
        "    + ('print(\"Error: The named assertion\\\\n\"); sys.exit(1)\\n' if 'EDITED' in source\n"
        "       else 'print(\"S1 javascript-url-blank-failure: PASS (x)\")\\n'))\n"
        "binary.chmod(0o755)\n"
    )

    def run_controls(self, controls, diffs, extra=()):
        """Run the mode against a fake preparation, a fake cargo, and fake binaries."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            preparation = root / "prep"
            (preparation / "sources/servo").mkdir(parents=True)
            (preparation / "candidate").mkdir()
            (preparation / "sources/servo/a.rs").write_text(self.ORIGINAL)
            probe = "experiments/e4-dom-channel/src/main.rs"
            (preparation / "provenance.json").write_text(json.dumps({
                "patch_sha256": runner.sha256(
                    runner.ROOT / "experiments/phase3/patches/servo-0.7-document-scope.patch"),
                "product_hashes": {name: runner.sha256(runner.ROOT / name)
                                   for name in ("Cargo.toml", "Cargo.lock")},
                "probe_hashes": {probe: runner.sha256(runner.ROOT / probe)},
                "candidate": str(runner.ROOT),
            }))
            controls_dir = root / "controls"
            controls_dir.mkdir()
            for name, text in diffs.items():
                (controls_dir / name).write_text(text)
            (controls_dir / "manifest.json").write_text(json.dumps({"controls": controls}))
            bin_dir = root / "bin"
            bin_dir.mkdir()
            cargo = bin_dir / "cargo"
            cargo.write_text(self.FAKE_CARGO.format(python=sys.executable))
            cargo.chmod(0o755)
            output = root / "out"
            argv = ["run_document_scope.py", "--controls", "--preparation", str(preparation),
                    "--output", str(output), "--work", str(root / "work"), *extra]
            with (mock.patch.object(runner, "CONTROLS_DIR", controls_dir),
                  mock.patch.dict(os.environ, {"PATH": f"{bin_dir}:{os.environ['PATH']}"}),
                  mock.patch.object(sys, "argv", argv),
                  contextlib.redirect_stdout(io.StringIO())):
                try:
                    runner.main()
                    status = 0
                except SystemExit as error:
                    status = error.code
            report = json.loads((output / "results.json").read_text())
            restored = (root / "work/sources/servo/a.rs").read_text()
            return status, report, restored

    def control(self, name, diff, **run):
        return {"id": name, "diff": diff, "runs": [self.run_entry(**run)]}

    def test_detected_control_passes_and_undetected_fails(self):
        edited = self.diff(self.ORIGINAL, self.ORIGINAL.replace("line two", "EDITED"))
        noop = self.diff(self.ORIGINAL, self.ORIGINAL.replace("line two", "line 2"))
        controls = [self.control("detected", "detected.diff"),
                    self.control("undetected", "undetected.diff")]
        status, report, restored = self.run_controls(
            controls, {"detected.diff": edited, "undetected.diff": noop})
        self.assertEqual(status, 1)
        detected, undetected = report["controls"]
        self.assertTrue(detected["passed"])
        self.assertEqual([run["mode"] for run in detected["runs"]], ["single", "multiprocess"])
        self.assertTrue(all(run["passed"] and run["status"] == 1 for run in detected["runs"]))
        self.assertFalse(undetected["passed"])
        self.assertTrue(all(run["status"] == 0 and not run["passed"] for run in undetected["runs"]))
        self.assertFalse(report["passed"])
        # The last edit is undone, so the copy ends as the preparation.
        self.assertEqual(restored, self.ORIGINAL)

    def test_control_run_names_mode_part_and_case(self):
        edited = self.diff(self.ORIGINAL, self.ORIGINAL.replace("line two", "EDITED"))
        controls = [self.control("detected", "detected.diff")]
        status, report, _ = self.run_controls(controls, {"detected.diff": edited})
        self.assertEqual(status, 0)
        self.assertTrue(report["passed"])
        self.assertEqual(report["controls"][0]["edited_files"], ["sources/servo/a.rs"])

    def test_only_selected_controls_run(self):
        edited = self.diff(self.ORIGINAL, self.ORIGINAL.replace("line two", "EDITED"))
        controls = [self.control("one", "one.diff"), self.control("two", "two.diff")]
        status, report, _ = self.run_controls(
            controls, {"one.diff": edited, "two.diff": edited}, ["--control", "two"])
        self.assertEqual(status, 0)
        self.assertEqual([control["id"] for control in report["controls"]], ["two"])

    def test_stale_diff_and_build_failure_fail_the_control(self):
        stale = self.diff("other one\nother two\n", "other one\nEDITED\n")
        broken = self.diff(self.ORIGINAL, self.ORIGINAL.replace("line two", "BROKEN"))
        edited = self.diff(self.ORIGINAL, self.ORIGINAL.replace("line two", "EDITED"))
        controls = [self.control("stale", "stale.diff"), self.control("broken", "broken.diff"),
                    self.control("after", "after.diff")]
        status, report, restored = self.run_controls(
            controls, {"stale.diff": stale, "broken.diff": broken, "after.diff": edited})
        self.assertEqual(status, 1)
        stale_entry, broken_entry, after_entry = report["controls"]
        self.assertIn("does not apply", stale_entry["error"])
        self.assertEqual(stale_entry["runs"], [])
        self.assertEqual(broken_entry["error"], "The build failed")
        self.assertEqual(broken_entry["runs"], [])
        # A failed control does not stop the next one, which starts from the preparation.
        self.assertTrue(after_entry["passed"])
        self.assertEqual(restored, self.ORIGINAL)

    def test_normal_mode_needs_a_binary(self):
        result = subprocess.run(
            [sys.executable, str(runner.ROOT / "experiments/run_document_scope.py"),
             "--preparation", "x", "--output", "y"], capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("--binary is required", result.stderr)


if __name__ == "__main__":
    unittest.main()
