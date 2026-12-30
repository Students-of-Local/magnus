"""Check the verification workflow without a network or credentials."""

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


def replay(*jobs, attempt=None, marker=None, peer=None, reason=NO_RUNNER, total=None, offline=False, seen=None):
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
        job_id = int(argv[2].split("/")[-2])
        if seen is not None:
            seen.append(job_id)
        message = reason[job_id] if isinstance(reason, dict) else reason
        return json.dumps([{"message": message}])

    with tempfile.TemporaryDirectory() as tmp:
        output = Path(tmp, "output")
        env = dict(
            GITHUB_RUN_ATTEMPT=str(attempt), FULL_ATTEMPT=str(marker or attempt),
            PEER_ATTEMPT=str(peer or attempt), GITHUB_RUN_ID="99", GITHUB_REPOSITORY="test/example",
            GITHUB_OUTPUT=str(output), RUN_HEAD="test-head",
        )
        with patch.dict(os.environ, env, clear=True), patch.object(subprocess, "check_output", fixture):
            exec(compile(SCRIPT, "inline runner selector", "exec"), {})
        if attempt == 1:
            assert not calls
        return output.read_text().strip()


class RustCache(unittest.TestCase):
    def test_restore_on_every_platform_save_only_on_main_push(self):
        matrix = WORKFLOW.split("\n  verify-os:", 1)[1].split("\n  verify:", 1)[0]
        steps = matrix.split("\n      - ")[1:]
        cache, = [step for step in steps if "Swatinem/rust-cache@" in step]
        self.assertEqual(cache.strip(), (
            "uses: Swatinem/rust-cache@v2\n"
            "        with:\n"
            "          save-if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}"
        ))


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

    def test_selector_outage_does_not_poison_later_attempts(self):
        outage = mac(2, name="Choose hosted macOS runner", labels=["ubuntu-latest"],
                     conclusion="failure", runner_id=3)
        self.assertEqual(replay(mac(), outage), f"label={INTEL}")
        self.assertEqual(replay(mac(1, conclusion="failure"), outage), f"label={ARM}")
        self.assertEqual(replay(outage | {"run_attempt": 1}), f"label={ARM}")
        self.assertEqual(replay(mac(), mac(2, INTEL), outage | {"run_attempt": 3}), f"label={INTEL}")
        for bad in [dict(conclusion="success"), dict(head_sha="wrong"), dict(status="queued"),
                    dict(run_id=0), dict(labels=[ARM]), dict(name="unknown")]:
            with self.assertRaises((ValueError, SystemExit)):
                replay(mac(), outage | bad)

    def test_each_cancellation_has_its_own_annotation(self):
        for first, second in [(NO_RUNNER, "manual"), ("manual", NO_RUNNER)]:
            seen = []
            label = replay(mac(), mac(2), reason={1001: first, 1002: second}, seen=seen)
            self.assertEqual(seen, [1001, 1002])
            self.assertEqual(label, f"label={ARM}")

    def test_aggregate_rejects_skips_and_failures(self):
        gate = WORKFLOW.split("\n  verify:\n")[1]
        self.assertIn("    if: always()", gate)
        self.assertIn("    needs: [mac, verify-os]", gate)
        self.assertIn("SELECTOR: ${{ needs.mac.result }}", gate)
        self.assertIn("MATRIX: ${{ needs.verify-os.result }}", gate)
        script = textwrap.dedent(gate.split("        run: |\n")[1])
        for selector in ("success", "failure", "cancelled", "skipped"):
            for matrix in ("success", "failure", "cancelled", "skipped"):
                check = subprocess.run(
                    ["bash", "-e", "-c", script], capture_output=True,
                    env={"SELECTOR": selector, "MATRIX": matrix},
                )
                self.assertEqual(check.returncode == 0, selector == matrix == "success")

    def test_two_independent_roots_must_both_run_again(self):
        flow = WORKFLOW.split("\n  mac:\n")[0]
        self.assertNotIn("needs:", flow)
        self.assertIn("needs: [attempt, peer]", WORKFLOW)
        self.assertIn("FULL_ATTEMPT: ${{ needs.attempt.outputs.number }}", WORKFLOW)
        self.assertIn("PEER_ATTEMPT: ${{ needs.peer.outputs.number }}", WORKFLOW)
        for a, b in [(1, 2), (2, 1), (1, 1)]:
            with self.assertRaises(SystemExit):
                replay(mac(), marker=a, peer=b)

    def test_unrelated_retries_carry_no_mac_evidence(self):
        for name, os_label in [("verify", "ubuntu-latest"), ("verify (ubuntu-latest)", "ubuntu-latest"),
                               ("verify (windows-latest)", "windows-latest")]:
            other = mac(2, name=name, labels=[os_label], conclusion="success")
            seen = []
            self.assertEqual(replay(mac(), other, seen=seen), f"label={INTEL}")
            self.assertEqual(seen, [1001])
            self.assertEqual(replay(mac(conclusion="failure"), other), f"label={ARM}")
            self.assertEqual(replay(mac(), mac(2, INTEL), other | {"run_attempt": 3}), f"label={INTEL}")
            for bad in [dict(run_id=0), dict(head_sha="wrong"), dict(status="queued"), dict(labels=[ARM]),
                        dict(name="unrecognized")]:
                with self.assertRaises((SystemExit, ValueError)):
                    replay(mac(), other | bad)
            with self.assertRaises((SystemExit, ValueError)):
                replay(other | {"run_attempt": 1})
        self.assertEqual(replay(mac(), other, other | {"name": "verify", "labels": ["ubuntu-latest"]},
                                attempt=3), f"label={INTEL}")

    def test_gate_still_depends_on_every_platform(self):
        selector, matrix = WORKFLOW.split("\n  verify-os:")
        self.assertNotIn("uses:", selector)
        self.assertNotIn("write", selector)
        for rule in [
            "needs: mac", "os: [ubuntu-latest, '${{ needs.mac.outputs.label }}', windows-latest]",
            "runs-on: ${{ matrix.os }}", "run: ./check.sh", "cargo build --release --bin lss",
            "cargo check --locked --workspace --all-targets --target aarch64-apple-darwin",

        ]:
            self.assertIn(rule, matrix)
        self.assertNotIn("continue-on-error", matrix)


if __name__ == "__main__":
    unittest.main()
