#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT_DIR"

# Skip debug symbols on hosted runners. Keep dev assertions and the release profile.
if [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]]; then
  export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
fi

echo "==> Rust format check"
cargo fmt --all -- --check

echo "==> Rust clippy (-D warnings)"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> Rust unit & integration tests"
cargo test --workspace

echo "==> Build lss binary"
cargo build --bin lss

LSS_BIN_PATH="$ROOT_DIR/target/debug/lss"
if [ -f "$ROOT_DIR/target/debug/lss.exe" ]; then
  LSS_BIN_PATH="$ROOT_DIR/target/debug/lss.exe"
fi

# Both suites read the finished CLI and use separate temporary fixtures.
evidence_pid=""
if [[ "$OSTYPE" != msys* && "$OSTYPE" != cygwin* && "$OSTYPE" != win32* ]]; then
  echo "==> Offline evidence imports and search"
  (
    python3 -I scripts/check-evidence.py || {
      status=$?
      echo "Offline evidence failed (exit $status)" >&2
      exit "$status"
    }
  ) &
  evidence_pid=$!
  # On an early SDK failure, reap the other suite and preserve the SDK exit code.
  trap 'wait "$evidence_pid" || :' EXIT
fi

echo "==> TypeScript MCP typecheck, build & integration tests"
(cd packages/mcp && LSS_BIN="$LSS_BIN_PATH" npm run typecheck && LSS_BIN="$LSS_BIN_PATH" npm test)

if command -v python3 >/dev/null && python3 -c 'import os, sqlite3, sys
assert os.name == "posix" and sys.version_info >= (3, 11)
sqlite3.connect(":memory:").execute("CREATE VIRTUAL TABLE test USING fts5(body)")' 2>/dev/null; then
  echo "==> Offline personal search"
  python3 -B scripts/check-local.py
fi

echo "==> Agent quickstart examples"
LSS_BIN="$LSS_BIN_PATH" node --test packages/mcp/test/agent-docs.test.mjs

if [[ -n "$evidence_pid" ]]; then
  trap - EXIT
  wait "$evidence_pid"
fi

echo "All Local Studio Search checks passed."
