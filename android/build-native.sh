#!/bin/sh
# Build libpairova.so for every phone CPU type. Needs cargo-ndk and ANDROID_NDK_HOME.
set -eu
cd "$(dirname "$0")/.."
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -P 26 -o android/app/src/main/jniLibs build --release -p pairova-android
