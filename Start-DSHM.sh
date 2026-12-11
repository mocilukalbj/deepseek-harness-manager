#!/usr/bin/env bash
set -euo pipefail

SCRIPT_PATH="$(readlink -f -- "${BASH_SOURCE[0]}" 2>/dev/null || printf '%s' "${BASH_SOURCE[0]}")"
ROOT="$(cd -- "$(dirname -- "$SCRIPT_PATH")" && pwd)"
export PATH="$HOME/.cargo/bin:$HOME/.npm-global/bin:$HOME/.local/bin:$PATH"

BUILD_ONLY=0
FORCE_BUILD=0
MODE_COUNT=0
APP_ARGS=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build-only)
      BUILD_ONLY=1
      shift
      ;;
    --force-build)
      FORCE_BUILD=1
      shift
      ;;
    --normal|--safe|--manage)
      MODE_COUNT=$((MODE_COUNT + 1))
      APP_ARGS+=("$1")
      shift
      ;;
    --config|--webview-exe)
      if [[ $# -lt 2 ]]; then
        echo "错误：选项 $1 需要参数值。" >&2
        exit 2
      fi
      APP_ARGS+=("$1" "$2")
      shift 2
      ;;
    -h|--help|-V|--version)
      APP_ARGS+=("$1")
      shift
      ;;
    *)
      echo "未知参数：$1" >&2
      exit 2
      ;;
  esac
done

if [[ $MODE_COUNT -gt 1 ]]; then
  echo "错误：--normal、--safe、--manage 只能选择一种。" >&2
  exit 2
fi

BINARY="$ROOT/target/release/dshm"
NEEDS_BUILD=0
if [[ $FORCE_BUILD -eq 1 || ! -x "$BINARY" ]]; then
  NEEDS_BUILD=1
elif [[ -n "$(find "$ROOT/crates" "$ROOT/Cargo.toml" "$ROOT/Cargo.lock" -type f -newer "$BINARY" -print -quit 2>/dev/null || true)" ]]; then
  NEEDS_BUILD=1
fi

if [[ $NEEDS_BUILD -eq 1 ]]; then
  echo "正在构建 dshm…"
  (cd "$ROOT" && cargo build -p dsh-manager --release --locked)
fi

if [[ $BUILD_ONLY -eq 1 ]]; then
  echo "dshm 构建完成：$BINARY"
  exit 0
fi

export DSH_TAURI_ROOT="$ROOT"
exec "$BINARY" "${APP_ARGS[@]}"
