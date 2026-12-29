# 2026-12-29 — Android shipped-asset manifest follows the packaged tree

## Defect

The device startup log for `cosmic_systems_v0.3.42_ascent_plane.apk` reported:

```text
staging: copying 14070 shipped files into ...
staging: incomplete: 14064 copied, 6 missing (first: Some("large_files/terrain/USGS_1M_17_x53y317_FL_Peninsular_FDEM_2018_D19_DRRA.tif"))
```

`build.rs` emitted `SHIPPED_FILES` from the source `assets/` tree. The Android
build packages `assets-android/`, where `prepare_android_assets.sh` removes the
offline raw DEM/imagery sources (the KSC 3DEP TIFF and five files under
`large_files/terrain/raw/`). Staging therefore always reported those six
excluded files missing, never wrote the completion marker, and recopied the
whole tree on every launch.

## Fix

`build.rs` now reads the shipped-file manifest from `assets-android/` for
Android targets when that prepared tree exists, falling back to `assets/` for
non-Android builds or checkouts without prepared Android assets. This matches
the exact APK payload (`14,064` shipped files + `37` preloaded textures, zero
missing) so staging completes and writes its per-build marker.

## Verification

```text
generated SHIPPED_FILES / PRELOAD_TEXTURES     14,064 / 37; 0 missing vs assets-android
cargo fmt --check                              clean
git diff --check                               clean
full --lib suite                               1625 passed, 0 failed, 3 ignored
cargo_android.sh clippy --lib --tests --features dem   0 errors; 5 pre-existing test warnings
debug APK rebuilt                              438 MB, SHA-256 6a3e47cf...b95871453
APK copied/scanned                             /storage/emulated/0/Download/cosmic_systems_v0.3.42_staging_manifest.apk
```

Changed files: `build.rs`, `src/generated_assets.rs`, `docs/android.md`.
