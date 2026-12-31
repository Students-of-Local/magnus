# Contributing

## Start from a clean checkout

Use stable Rust with rustfmt and Clippy, Node.js 20 or later with npm, and Python 3.11 or later for the offline tools. Run the commands from the repository root in a Bash shell. On Windows use Git Bash.

```sh
(cd packages/mcp && npm ci)
cargo build --locked --bin lss
./target/debug/lss files ./docs events --limit 3 --json
```

The last command searches local filenames. Expect `local-events.md`. Use `lss.exe` on Windows. No provider credentials, private library or model download are needed for this example.

## Choose a focused check

| Change | Command |
| --- | --- |
| Source handling or ranking | `cargo test -p lss-core search::` |
| Local HTTP fixtures | `cargo test -p lss-core --test integration` |
| SDK or tools | `(cd packages/mcp && npm run typecheck && npm test)` |
| Record lookup or forecast comparison | `python3 -I scripts/test_records.py` and `python3 -I scripts/test_forecasts.py` |

Rebuild after a Rust edit. If you have multiple builds, point `LSS_BIN` at the intended executable using an absolute path. Optional media tests can skip without local fixtures. Report skips separately from passes.

## Before opening a pull request

1. Keep pull requests focused on one concern and under roughly 400 changed lines.
2. Add or update deterministic tests for every behavioral change (use local mock HTTP servers in `crates/lss-core/tests/` or `packages/mcp/test/` rather than relying on flaky live endpoints).
3. Run `./check.sh` locally and confirm every Rust and TypeScript check passes with zero warnings before opening a pull request.

Describe the user-visible change, the test that would catch a regression, the command you ran and any untested platforms. Keep private paths, queries, credentials and personal data out of reports. Follow [private disclosure instructions](SECURITY.md) for security issues.

## When a hosted Mac never starts

If GitHub reports that no hosted runner acquired the macOS job, select **Re-run all jobs**. A job-only retry can reuse the previous choice. Both independent scope checks must run again before switching hosts. A retry of only Windows, Linux or the aggregate supplies no new Mac evidence. Every run starts on `macos-latest`. A full retry can use `macos-26-intel` after one confirmed capacity cancellation with no assigned runner or steps. That runner checks Apple Silicon compilation and runs all native tests and the release build on Intel. The job name shows the actual platform. A test or build failure stays on its original architecture. If the selector itself fails, retry all jobs. A failed selection supplies no capacity evidence. Missing or contradictory job records can block selection. The aggregate check rejects a failed selector or a skipped platform matrix.

Run `python3 -I scripts/test-ci-mac.py` to replay the decision offline. Revert the workflow change to restore the fixed macOS runner.

## Rust build caches

Every platform tries to restore compatible Rust dependencies. Only pushes to `main` save them. A cache saved on a PR merge ref can only help reruns of that PR. Multiple copies can evict the caches shared by all PRs.

A cold PR build can recompile on each retry until a matching job succeeds on `main`. If GitHub confirms a hosted runner capacity cancellation on `main` as described above, use **Re-run all jobs** to warm the Intel fallback cache. Manual cancellation does not trigger the switch. Check the Rust cache step on the next matching build for a restore. Every platform still runs the full checks and release build on a cache hit.

## When cutting a release

Match workspace, CLI, SDK, lockfile and regular MCP versions. Check `npm pack --dry-run` from `packages/mcp` after building. Confirm the package contains its README and compiled entry points. Test the extracted CLI and generated configuration from a different directory with an empty home. Verify checksums before extraction and compare the public downloads with the artifacts from the merged commit.
