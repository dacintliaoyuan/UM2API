#!/usr/bin/env bash
# Root guardrail for the desktop app and the local loopback gateway.
#
#   bash scripts/check.sh          fast checks (compile, retired features, whitespace)
#   bash scripts/check.sh --quick  fast checks + the contract fixture tests
#   bash scripts/check.sh --full   fast checks + the whole Python suite
#
# 云端门禁（分享链、云端控制台、云端部署）已随云端功能迁往 UM2API-Cloud。
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT" || exit 1

FAIL=0
run() {
  echo "== $*"
  if ! "$@"; then
    FAIL=1
    echo "FAILED: $*" >&2
  fi
}

run python -m compileall -q . -x '(^|[/\\])(node_modules|\.git|\.worktrees)([/\\]|$)'
run python -m ruff check .
run python scripts/check_retired_features.py
run python scripts/check_line_endings.py
run python scripts/check_process_kills.py
run python scripts/check_desktop_ui.py
run python scripts/check_rustfmt.py
run python scripts/check_desktop_clipboard.py
run python scripts/check_process_test_isolation.py
run python scripts/check_docs_references.py
# Vendored third-party skill content keeps its upstream whitespace; the gate
# covers our own files only.
run git -c core.whitespace=cr-at-eol diff --cached --check -- . ':(exclude).agents/skills'
run git -c core.whitespace=cr-at-eol diff --check -- . ':(exclude).agents/skills'

case "${1:-}" in
  --quick)
    run python -m unittest \
      tests.test_check_gate \
      tests.test_rust_contract_fixture
    ;;
  --desktop)
    run bash scripts/check-desktop.sh
    ;;
  --full)
    run python -m unittest discover -s tests -p "test_*.py"
    run python scripts/check_release_tests.py
    run bash scripts/check-desktop.sh --no-fail-fast
    ;;
esac

exit "$FAIL"
