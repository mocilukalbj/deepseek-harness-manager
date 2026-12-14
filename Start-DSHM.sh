#!/usr/bin/env bash
set -euo pipefail

SCRIPT_PATH="$(readlink -f -- "${BASH_SOURCE[0]}" 2>/dev/null || printf '%s' "${BASH_SOURCE[0]}")"
ROOT="$(cd -- "$(dirname -- "$SCRIPT_PATH")" && pwd)"
export PATH="$HOME/.cargo/bin:$HOME/.npm-global/bin:$HOME/.local/bin:$PATH"

BUILD_ONLY=0
FORCE_BUILD=0
BUILD_WEBVIEW=0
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
    --build-webview)
      BUILD_WEBVIEW=1
      shift
      ;;
    --manage|--normal|--web|--tui|--safe|--safe-tui)
      MODE_COUNT=$((MODE_COUNT + 1))
      APP_ARGS+=("$1")
      shift
      ;;
    --open-mode|--config|--webview-exe)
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
  echo "错误：--manage、--normal、--web、--tui、--safe、--safe-tui 只能选择一种启动模式（--open-mode 可与启动模式组合）。" >&2
  exit 2
fi

needs_build() {
  local binary="$1"
  shift
  if [[ $FORCE_BUILD -eq 1 || ! -x "$binary" ]]; then
    return 0
  fi
  if [[ -n "$(find "$@" -type f -newer "$binary" -print -quit 2>/dev/null || true)" ]]; then
    return 0
  fi
  return 1
}

if [[ $BUILD_WEBVIEW -eq 1 ]] && needs_build "$ROOT/target/release/dsh-webview" "$ROOT/crates/dsh-webview" "$ROOT/Cargo.toml" "$ROOT/Cargo.lock"; then
  echo "正在构建 dsh-webview…"
  (cd "$ROOT" && cargo build -p dsh-webview --release --locked)
fi

BINARY="$ROOT/target/release/dshm"
if needs_build "$BINARY" "$ROOT/crates" "$ROOT/Cargo.toml" "$ROOT/Cargo.lock"; then
  echo "正在构建 dshm…"
  (cd "$ROOT" && cargo build -p dsh-manager --release --locked)
fi

if [[ $BUILD_ONLY -eq 1 ]]; then
  echo "dshm 构建完成：$BINARY"
  if [[ $BUILD_WEBVIEW -eq 1 ]]; then
    echo "dsh-webview 构建完成：$ROOT/target/release/dsh-webview"
  fi
  exit 0
fi

export DSH_TAURI_ROOT="$ROOT"
exec "$BINARY" "${APP_ARGS[@]}"
