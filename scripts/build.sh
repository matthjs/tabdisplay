#!/bin/bash
# Builds the tablet app and TabDisplay.app for macOS into dist/.
# Usage: scripts/build.sh [mac|android]   (default: both)
# Releases set TABDISPLAY_VERSION (like 0.1.7) and TABDISPLAY_BUILD (like 7).
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:$HOME/.cargo/bin:$PATH"
what="${1:-all}"
export TABDISPLAY_VERSION="${TABDISPLAY_VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
export TABDISPLAY_BUILD="${TABDISPLAY_BUILD:-1}"
mkdir -p dist

if [ "$what" != mac ]; then
  export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
  : "${JAVA_HOME:=/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home}"
  export JAVA_HOME
  ndk="${ANDROID_NDK_HOME:-$(ls -d "$ANDROID_HOME"/ndk/* | sort -V | tail -1)}"
  bin="$(echo "$ndk"/toolchains/llvm/prebuilt/*/bin)"
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$bin/aarch64-linux-android30-clang"
  # 16 KB pages, which newer Android devices need.
  export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
  cargo build --release -p tabdisplay-android --target aarch64-linux-android
  jni=android/app/src/main/jniLibs/arm64-v8a
  mkdir -p "$jni"
  cp target/aarch64-linux-android/release/libtabdisplay.so "$jni/"
  (cd android && ./gradlew -q assembleRelease)
  cp android/app/build/outputs/apk/release/app-release.apk dist/TabDisplay.apk
  echo "built dist/TabDisplay.apk"
fi

if [ "$what" != android ]; then
  MACOSX_DEPLOYMENT_TARGET=14.0 cargo build --release -p tabdisplay
  app=dist/TabDisplay.app
  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  cp target/release/tabdisplay "$app/Contents/MacOS/TabDisplay"
  cp native/macos/Info.plist "$app/Contents/"
  plutil -replace CFBundleShortVersionString -string "$TABDISPLAY_VERSION" "$app/Contents/Info.plist"
  plutil -replace CFBundleVersion -string "$TABDISPLAY_BUILD" "$app/Contents/Info.plist"
  if [ -f dist/TabDisplay.apk ]; then cp dist/TabDisplay.apk "$app/Contents/Resources/"; fi
  # Without a Developer ID, sign locally. The explicit requirement lets macOS
  # keep the Screen Recording permission when the app is rebuilt.
  id="${CODESIGN_IDENTITY:--}"
  if [ "$id" = - ]; then
    codesign --force --sign - -r='designated => identifier "io.github.matthjs.tabdisplay"' "$app"
  else
    codesign --force --options runtime --timestamp --sign "$id" "$app"
  fi
  echo "built $app"
fi
