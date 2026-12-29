#!/usr/bin/env bash
set -euo pipefail

SCRIPT_PATH="$(readlink -f -- "${BASH_SOURCE[0]}" 2>/dev/null || printf '%s' "${BASH_SOURCE[0]}")"
ROOT="$(cd -- "$(dirname -- "$SCRIPT_PATH")" && pwd)"
export PATH="$HOME/.cargo/bin:$HOME/.npm-global/bin:$HOME/.local/bin:$PATH"

BUILD_ONLY=0
FORCE_BUILD=0
BUILD_WEBVIEW=0
MODE_COUNT=0
CLI_LANG=""
APP_ARGS=()

normalize_lang() {
  local raw="${1:-}"
  raw="${raw%%:*}"
  raw="${raw%%@*}"
  raw="${raw%%.*}"
  raw="$(printf '%s' "$raw" | tr '[:upper:]_' '[:lower:]-')"
  case "$raw" in
    ""|auto) printf '' ;;
    zh-tw|zh-tw-*|zh-hk|zh-hk-*|zh-mo|zh-mo-*|zh-hant|zh-hant-*|tw|hk|cht|tc) printf 'zh-TW' ;;
    zh|zh-*|cn|chs|sc) printf 'zh-CN' ;;
    *) printf 'en' ;;
  esac
}

detect_ui_lang() {
  local cand=""
  if [[ -n "$CLI_LANG" ]]; then
    cand="$(normalize_lang "$CLI_LANG")"
    if [[ -n "$cand" ]]; then printf '%s' "$cand"; return; fi
  fi
  if [[ -n "${DSHM_LANG:-}" ]]; then
    cand="$(normalize_lang "${DSHM_LANG}")"
    if [[ -n "$cand" ]]; then printf '%s' "$cand"; return; fi
  fi
  local env_val=""
  for var in LC_ALL LC_MESSAGES LANGUAGE; do
    env_val="${!var:-}"
    if [[ -n "$env_val" ]]; then
      cand="$(normalize_lang "$env_val")"
      if [[ -n "$cand" ]]; then printf '%s' "$cand"; return; fi
    fi
  done
  if [[ -n "${LANG:-}" ]]; then
    local lang_lower
    lang_lower="$(printf '%s' "${LANG}" | tr '[:upper:]' '[:lower:]')"
    if [[ "$lang_lower" == "c.utf-8" || "$lang_lower" == "c.utf8" ]]; then
      if [[ -n "${DSHM_HOST_LANG:-}" ]]; then
        cand="$(normalize_lang "${DSHM_HOST_LANG}")"
        if [[ -n "$cand" ]]; then printf '%s' "$cand"; return; fi
      fi
      printf 'en'; return
    fi
    cand="$(normalize_lang "${LANG}")"
    if [[ -n "$cand" ]]; then printf '%s' "$cand"; return; fi
  fi
  if [[ -n "${DSHM_HOST_LANG:-}" ]]; then
    cand="$(normalize_lang "${DSHM_HOST_LANG}")"
    if [[ -n "$cand" ]]; then printf '%s' "$cand"; return; fi
  fi
  printf 'en'
}

msg() {
  local zh_cn="$1" zh_tw="$2" en="$3"
  case "$(detect_ui_lang)" in
    zh-CN) printf '%s\n' "$zh_cn" ;;
    zh-TW) printf '%s\n' "$zh_tw" ;;
    *) printf '%s\n' "$en" ;;
  esac
}

# Pre-scan --lang so parse errors also use the requested language.
for ((i = 1; i <= $#; i++)); do
  arg="${!i}"
  if [[ "$arg" == "--lang" && $((i + 1)) -le $# ]]; then
    next_idx=$((i + 1))
    CLI_LANG="${!next_idx}"
  elif [[ "$arg" == --lang=* ]]; then
    CLI_LANG="${arg#--lang=}"
  fi
done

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
    --open-mode|--config|--webview-exe|--lang)
      if [[ $# -lt 2 ]]; then
        msg \
          "错误：选项 $1 需要参数值。" \
          "錯誤：選項 $1 需要參數值。" \
          "Error: option $1 requires a value." >&2
        exit 2
      fi
      APP_ARGS+=("$1" "$2")
      shift 2
      ;;
    --lang=*)
      APP_ARGS+=("$1")
      shift
      ;;
    -h|--help|-V|--version)
      APP_ARGS+=("$1")
      shift
      ;;
    *)
      msg \
        "未知参数：$1" \
        "未知參數：$1" \
        "Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

if [[ $MODE_COUNT -gt 1 ]]; then
  msg \
    "错误：--manage、--normal、--web、--tui、--safe、--safe-tui 只能选择一种启动模式（--open-mode 可与启动模式组合）。" \
    "錯誤：--manage、--normal、--web、--tui、--safe、--safe-tui 只能選擇一種啟動模式（--open-mode 可與啟動模式組合）。" \
    "Error: only one startup mode (--manage, --normal, --web, --tui, --safe, --safe-tui) may be selected (--open-mode is orthogonal)." >&2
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
  msg "正在构建 dsh-webview…" "正在建置 dsh-webview…" "Building dsh-webview…"
  (cd "$ROOT" && cargo build -p dsh-webview --release --locked)
fi

BINARY="$ROOT/target/release/dshm"
if needs_build "$BINARY" "$ROOT/crates" "$ROOT/Cargo.toml" "$ROOT/Cargo.lock"; then
  msg "正在构建 dshm…" "正在建置 dshm…" "Building dshm…"
  (cd "$ROOT" && cargo build -p dsh-manager --release --locked)
fi

if [[ $BUILD_ONLY -eq 1 ]]; then
  msg \
    "dshm 构建完成：$BINARY" \
    "dshm 建置完成：$BINARY" \
    "dshm build complete: $BINARY"
  if [[ $BUILD_WEBVIEW -eq 1 ]]; then
    msg \
      "dsh-webview 构建完成：$ROOT/target/release/dsh-webview" \
      "dsh-webview 建置完成：$ROOT/target/release/dsh-webview" \
      "dsh-webview build complete: $ROOT/target/release/dsh-webview"
  fi
  exit 0
fi

export DSH_TAURI_ROOT="$ROOT"
exec "$BINARY" "${APP_ARGS[@]}"
