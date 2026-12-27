"""Replay the inline runner choice without a network or credentials."""

import json
import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch

WORKFLOW = (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text()
SCRIPT = textwrap.dedent(
    WORKFLOW.split("  mac:\n", 1)[1].split("        run: |\n", 1)[1].split("\n  verify-os:", 1)[0]
)
ARM = "macos-latest"
INTEL = "macos-26-intel"
NO_RUNNER = "The job was not acquired by Runner of type hosted even after multiple attempts"


def mac(number=1, label=ARM, **changes):
    return dict(
        id=1000 + number, run_id=99, run_attempt=number, head_sha="test-head",
        name=f"verify ({label})", labels=[label], status="completed",
        conclusion="cancelled", runner_id=0, runner_name="", steps=[],
    ) | changes


def replay(*jobs, attempt=None, marker=None, reason=NO_RUNNER, total=None, offline=False):
    attempt = attempt or len(jobs) + 1
    prefix = "repos/test/example/"
    calls = []

    def fixture(argv):
        calls.append(argv)
        if offline:
            raise subprocess.CalledProcessError(1, argv)
        assert argv[:2] == ["gh", "api"] and len(argv) == 3
        if argv[2] == prefix + "actions/runs/99/jobs?filter=all&per_page=100":
            return json.dumps({"jobs": jobs, "total_count": total or len(jobs)})
        assert argv[2] in {prefix + f"check-runs/{job['id']}/annotations" for job in jobs}
        return json.dumps([{"message": reason}])

    with tempfile.TemporaryDirectory() as tmp:
        output = Path(tmp, "output")
        env = dict(
            GITHUB_RUN_ATTEMPT=str(attempt), FULL_ATTEMPT=str(marker or attempt),
            GITHUB_RUN_ID="99", GITHUB_REPOSITORY="test/example",
            GITHUB_OUTPUT=str(output), RUN_HEAD="test-head",
        )
        with patch.dict(os.environ, env, clear=True), patch.object(subprocess, "check_output", fixture):
            exec(compile(SCRIPT, "inline runner selector", "exec"), {})
        if attempt == 1:
            assert not calls
        return output.read_text().strip()


class RunnerChoice(unittest.TestCase):
    def test_first_run_and_capacity_retry(self):
        self.assertEqual(replay(), f"label={ARM}")
        self.assertEqual(replay(mac()), f"label={INTEL}")
        self.assertEqual(replay(mac(), mac(2)), f"label={INTEL}")

    def test_no_switch_after_any_arm_assignment_or_manual_cancellation(self):
        for change in [
            dict(conclusion="failure"), dict(conclusion="success"), dict(runner_id=1),
            dict(runner_name="worker"), dict(steps=[{"name": "Set up job"}]),
        ]:
            self.assertEqual(replay(mac(**change), mac(2)), f"label={ARM}")
        self.assertEqual(replay(mac(), reason="cancelled by user"), f"label={ARM}")
        failed = mac(2, INTEL, conclusion="failure", runner_id=1)
        self.assertEqual(replay(mac(), failed), f"label={INTEL}")

    def test_require_consistent_evidence_for_a_full_retry(self):
        for data, options in [
            ([mac(head_sha="another")], {}), ([mac(run_id=98)], {}),
            ([mac(status="queued")], {}), ([mac(labels=["untrusted"])], {}),
            ([mac()], {"marker": 1}), ([mac()], {"total": 2}),
            ([mac()], {"attempt": 3}), ([mac(), mac()], {}),
            ([mac(label=INTEL)], {}), ([mac(conclusion="failure"), mac(2, INTEL)], {}),
        ]:
            with self.assertRaises((SystemExit, ValueError)):
                replay(*data, **options)
        with self.assertRaises(subprocess.CalledProcessError):
            replay(mac(), offline=True)

    def test_gate_still_depends_on_every_platform(self):
        selector, matrix = WORKFLOW.split("\n  verify-os:")
        self.assertNotIn("uses:", selector)
        self.assertNotIn("write", selector)
        for rule in [
            "needs: mac", "os: [ubuntu-latest, '${{ needs.mac.outputs.label }}', windows-latest]",
            "runs-on: ${{ matrix.os }}", "run: ./check.sh", "cargo build --release --bin lss",
            "cargo check --locked --workspace --all-targets --target aarch64-apple-darwin",
            "needs: verify-os",
        ]:
            self.assertIn(rule, matrix)
        self.assertNotIn("continue-on-error", matrix)


if __name__ == "__main__":
    unittest.main()
