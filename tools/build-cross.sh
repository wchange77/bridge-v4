#!/usr/bin/env bash
# v4 Phase 0 跨端构建与编译冒烟脚本（Linux / Windows mingw-w64 / macOS）
# 用法：
#   bash tools/build-cross.sh --linux [--release] [--test]
#   bash tools/build-cross.sh --windows [--release] [--check-only]
#   bash tools/build-cross.sh --macos [--release]
#   bash tools/build-cross.sh --all [--release]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CARGO="${CARGO:-$(command -v cargo || echo "$HOME/.cargo/bin/cargo")}"
MANIFEST="$ROOT/rust/Cargo.toml"

DO_LINUX=0
DO_WIN=0
DO_MAC=0
RELEASE=0
RUN_TEST=0
CHECK_ONLY=0
OFFLINE_FLAG=(--offline --locked)

while [[ $# -gt 0 ]]; do
  case "$1" in
    --linux) DO_LINUX=1 ;;
    --windows) DO_WIN=1 ;;
    --macos) DO_MAC=1 ;;
    --all)
      DO_LINUX=1
      DO_WIN=1
      [[ "$(uname -s)" == "Darwin" ]] && DO_MAC=1
      ;;
    --release) RELEASE=1 ;;
    --test) RUN_TEST=1 ;;
    --check-only) CHECK_ONLY=1 ;;
    --online) OFFLINE_FLAG=(--locked) ;;
    -h|--help)
      sed -n '2,8p' "$0"
      exit 0
      ;;
    *) echo "未知参数：$1" >&2; exit 2 ;;
  esac
  shift
done

if [[ $DO_LINUX -eq 0 && $DO_WIN -eq 0 && $DO_MAC -eq 0 ]]; then
  case "$(uname -s)" in
    Darwin) DO_MAC=1 ;;
    *) DO_LINUX=1 ;;
  esac
fi

PROFILE_FLAG=()
[[ $RELEASE -eq 1 ]] && PROFILE_FLAG=(--release)
SUBCMD="build"
[[ $CHECK_ONLY -eq 1 ]] && SUBCMD="check"

if [[ -z "${CARGO_TARGET_DIR:-}" ]]; then
  if [[ -n "${BRIDGE_CARGO_TARGET_ROOT:-}" && -d "$BRIDGE_CARGO_TARGET_ROOT" ]]; then
    export CARGO_TARGET_DIR="$BRIDGE_CARGO_TARGET_ROOT/bridge-cross"
  else
    export CARGO_TARGET_DIR="$ROOT/rust/target"
  fi
fi

run_linux() {
  echo "==> [Linux] cargo $SUBCMD ${PROFILE_FLAG[*]} ${OFFLINE_FLAG[*]}"
  "$CARGO" "$SUBCMD" "${PROFILE_FLAG[@]}" "${OFFLINE_FLAG[@]}" --manifest-path "$MANIFEST"
  if [[ $RUN_TEST -eq 1 ]]; then
    echo "==> [Linux] cargo test ${PROFILE_FLAG[*]} (TZ=America/New_York, clean HOME/TMPDIR)"
    env -u HOME -u TMPDIR TZ=America/New_York CARGO_TARGET_DIR="$CARGO_TARGET_DIR"       "$CARGO" test "${PROFILE_FLAG[@]}" "${OFFLINE_FLAG[@]}" --manifest-path "$MANIFEST"
  fi
}

run_windows() {
  echo "==> [Windows x86_64-pc-windows-gnu] cargo $SUBCMD ${PROFILE_FLAG[*]} ${OFFLINE_FLAG[*]}"
  local tmpwrap=""
  if command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
    env -u HOME -u TMPDIR CARGO_TARGET_DIR="$CARGO_TARGET_DIR"       "$CARGO" "$SUBCMD" --target x86_64-pc-windows-gnu "${PROFILE_FLAG[@]}" "${OFFLINE_FLAG[@]}" --manifest-path "$MANIFEST"
    return
  fi
  local mw="${BRIDGE_MINGW_ROOT:-/usr/local/mingw-w64}"
  if [[ ! -x "$mw/bin/x86_64-w64-mingw32-gcc-posix" ]]; then
    echo "缺少 x86_64-w64-mingw32-gcc（也未在 $mw 找到 mingw-w64 工具链）" >&2
    return 1
  fi
  local tmpwrap="$CARGO_TARGET_DIR/.mingw-wrap"
  mkdir -p "$tmpwrap"
  cat > "$tmpwrap/mw-cc" <<EOF
#!/usr/bin/env bash
export PATH="$mw/bin:\$PATH"
export LD_LIBRARY_PATH="$mw/lib/x86_64-linux-gnu:$mw/x86_64-w64-mingw32/lib:\${LD_LIBRARY_PATH:-}"
exec "$mw/bin/x86_64-w64-mingw32-gcc-posix" \
  --sysroot="$mw/x86_64-w64-mingw32" \
  -B"$mw/lib/gcc/x86_64-w64-mingw32/13-posix" \
  -B"$mw/x86_64-w64-mingw32/bin" \
  -isystem "$mw/x86_64-w64-mingw32/include" \
  -L"$mw/x86_64-w64-mingw32/lib" \
  -L"$mw/lib/gcc/x86_64-w64-mingw32/13-posix" "\$@"
EOF
  cat > "$tmpwrap/mw-ar" <<EOF
#!/usr/bin/env bash
export LD_LIBRARY_PATH="$mw/lib/x86_64-linux-gnu:\${LD_LIBRARY_PATH:-}"
exec "$mw/bin/x86_64-w64-mingw32-ar" "\$@"
EOF
  chmod +x "$tmpwrap/mw-cc" "$tmpwrap/mw-ar"
  env -u HOME -u TMPDIR     PATH="$mw/bin:$PATH"     LD_LIBRARY_PATH="$mw/lib/x86_64-linux-gnu:$mw/x86_64-w64-mingw32/lib:${LD_LIBRARY_PATH:-}"     CARGO_TARGET_DIR="$CARGO_TARGET_DIR"     CC_x86_64_pc_windows_gnu="$tmpwrap/mw-cc"     AR_x86_64_pc_windows_gnu="$tmpwrap/mw-ar"     CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$tmpwrap/mw-cc"     "$CARGO" "$SUBCMD" --target x86_64-pc-windows-gnu "${PROFILE_FLAG[@]}" "${OFFLINE_FLAG[@]}" --manifest-path "$MANIFEST"
}

run_macos() {
  if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "跳过 --macos：当前主机为 $(uname -s)，请在 macOS 本机执行本脚本 --macos" >&2
    return 1
  fi
  echo "==> [macOS] cargo $SUBCMD ${PROFILE_FLAG[*]} ${OFFLINE_FLAG[*]}"
  "$CARGO" "$SUBCMD" "${PROFILE_FLAG[@]}" "${OFFLINE_FLAG[@]}" --manifest-path "$MANIFEST"
  if [[ $RUN_TEST -eq 1 ]]; then
    env -u HOME -u TMPDIR TZ=America/New_York CARGO_TARGET_DIR="$CARGO_TARGET_DIR"       "$CARGO" test "${PROFILE_FLAG[@]}" "${OFFLINE_FLAG[@]}" --manifest-path "$MANIFEST"
  fi
}

[[ $DO_LINUX -eq 1 ]] && run_linux
[[ $DO_WIN -eq 1 ]] && run_windows
[[ $DO_MAC -eq 1 ]] && run_macos
echo "跨端构建检查完成。"
