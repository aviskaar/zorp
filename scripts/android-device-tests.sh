#!/bin/bash
# Build the on-device platform tests for Android arm64 and run them on a connected device or
# emulator (adb). Needs: Android SDK + NDK, `cargo install cargo-ndk`, the Rust Android targets.
#
#   ANDROID_NDK_HOME=... scripts/android-device-tests.sh /path/to/built/package
#
# The package is the 85 MB output of `python -m zorp_arch.package`; without it only the
# verification, tokenizer and registry tests run. Set ZORP_ORT_DISABLE_KLEIDIAI=1 on an emulator
# hosted on Apple silicon: it reports SME but traps it, which kills ONNX Runtime with SIGILL.
set -euo pipefail
PKG="${1:-}"
: "${ANDROID_NDK_HOME:?set ANDROID_NDK_HOME}"
D=/data/local/tmp/zorp
cd "$(dirname "$0")/.."
# -P 28: ONNX Runtime's static libs reference libc symbols that only exist from API 28.
cargo ndk -t arm64-v8a -P 28 test --release --no-run -p zorp-model-pkg -p zorp-runtime -p zorp-core >/dev/null
adb shell "rm -rf $D; mkdir -p $D/fixtures $D/tmp"
adb push -q "$ANDROID_NDK_HOME"/toolchains/llvm/prebuilt/*/sysroot/usr/lib/aarch64-linux-android/libc++_shared.so $D/
adb push -q zorp-runtime/tests/fixtures/. $D/fixtures/
[ -n "$PKG" ] && adb push -q "$PKG" $D/pkg
for t in lifecycle parity facade registry; do
  f=$(ls -t target/aarch64-linux-android/release/deps/$t-* | grep -vE '\.(d|rlib|rmeta|o)$' | head -1)
  adb push -q "$f" $D/$t
  echo "== $t"
  adb shell "cd $D && ${ZORP_ORT_DISABLE_KLEIDIAI:+ZORP_ORT_DISABLE_KLEIDIAI=1} LD_LIBRARY_PATH=$D TMPDIR=$D/tmp ZORP_FIXTURES=$D/fixtures ${PKG:+ZORP_TEST_PACKAGE=$D/pkg} ./$t 2>&1 | grep -E 'test result|FAILED|panicked|Illegal'"
done
