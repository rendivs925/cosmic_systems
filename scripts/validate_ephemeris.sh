#!/usr/bin/env bash
# Release gate for ephemeris accuracy.
#
# `cargo test` proves provenance, coverage, determinism and integration. Only
# this suite compares evaluated states against independently generated JPL
# Horizons and CSPICE values, so a time-scale or frame regression that still
# produces plausible numbers is caught here and nowhere else.
#
# Requires the provisioned kernels in assets/large_files/kernels/de440/ (run
# scripts/provision_de440_kernels.sh first). The reference case set is
# assets/configs/scientific_validation/reference_cases_v1.ron.
#
# Exit codes: 0 every case passed, 1 a case is outside budget, 2 a case could not
# be evaluated or the case contract is invalid. Treat anything but 0 as a failed
# gate.
#
# Usage:
#   scripts/validate_ephemeris.sh
#   scripts/validate_ephemeris.sh assets/configs/ephemeris/de440.ron
set -euo pipefail

cd "$(dirname "$0")/.."
# shellcheck source=scripts/android_env.sh
. scripts/android_env.sh

# Build the exact target/profile named by the executed path below. A bare
# `android_cargo build` writes target/debug/scientific_validation and leaves the
# Android-profile binary stale, which previously made the gate parse an old case
# set.
android_cargo build --bin scientific_validation --target aarch64-linux-android --profile android

# The binary is aarch64-linux-android and needs libc++_shared.so, which is not on
# Termux's default loader path.
SYSROOT_LIB="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android"

exec env LD_LIBRARY_PATH="$SYSROOT_LIB:${LD_LIBRARY_PATH:-}" \
    target/aarch64-linux-android/android/scientific_validation "$@"
