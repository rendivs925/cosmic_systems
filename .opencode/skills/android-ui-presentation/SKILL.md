---
name: android-ui-presentation
description: Use when changing the Android build's UI, overlays, panels, touch handling, startup log diagnostics, GameActivity lifecycle, or the APK build and install pipeline in Cosmic Systems.
---

# Android UI and Presentation

Everything here is Android-specific. The UI *content* (navbar, panels, info card)
is shared with desktop and lives in `src/presentation/`; this skill covers what
differs on a phone and the failures that only appear there.

## Hard-won rules

1. **One camera per window.** Do not spawn a `Camera2d` for the UI.
   `ComputedUiTargetCamera` picks the highest-`order` camera as the default UI
   target, so a separate UI camera renders in a second pass with
   `LoadOp::Load`. On the target hardware (Samsung Xclipse 550, Vulkan) that
   pass does not reliably preserve the previous pass's image, and closed panels
   stayed on screen while their entities were gone (`panel: ... n=0` in the
   log). With one camera the target is cleared every frame, so nothing that
   stops existing can leave pixels behind.
   **Exception:** rocket mode's HUD spawns its own `Camera2d` with
   `CameraOutputMode::Write` and alpha blending (Bevy #18901/#18903/#23844). It
   is the highest-order camera and the UI target there; do not remove it without
   re-testing the HUD.
2. **Destroy closed overlays; do not hide them.** `Display::None` and
   `Visibility::Hidden` can be measured correctly (`Vec2(0,0)`) and still not
   remove pixels, and they leave the entity in the tree to be re-shown by any
   later writer. `reconcile_panel_lifecycle` spawns a panel when its toggle
   opens and despawns it when it closes.
3. **Never write `Interaction`.** `ui_focus_system` owns it. Read it, and note
   that it prefers `Window`'s cursor over `Touches`
   (bevyengine/bevy#2333), so a touch path must publish a message
   (`TapSelectionRequest`) instead of writing the cursor.
4. **Do not auto-hide the UI on Android.** `ui_focus_system` runs in
   `PreUpdate`; a `Display::None` button has zero size, so the tap that would
   wake an auto-hidden bar is consumed restoring it and never reaches the
   button. The idle timer hides the bar on desktop only
   (`idle_hide_enabled = !cfg!(target_os = "android")`).
5. **Physical vs logical pixels.** `ComputedNode.size`/`content_size` are
   physical; `Touch::position` and `ScrollPosition` are logical. Multiply touch
   positions by `window.scale_factor()` before `contains_point`.
6. **Small corner targets get missed.** Device logs showed closing taps landing
   11-196 px from a 44 px top-right button. Every overlay needs a second,
   larger exit: tapping the panel body (outside its buttons) and tapping the
   scene both close it.
7. **Log to a file, not logcat.** There is no adb. `diagnostics::log` appends to
   `/sdcard/Android/media/<package>/cosmic_startup.log` through a long-lived
   handle capped at 128 KiB.

## Diagnostic lines

- `panel: selector=… n=… at=… card=… n=… at=…` — drawn `Display`, physical
  size, **entity count** and translation of both overlay roots. `n=0` means the
  entity is gone; if the panel is still visible at `n=0`, the frame is not being
  repainted, not the UI.
- `ui: explore open=…`, `ui: orbits on=…`, `ui: info open=…`, `ui: nav select=…`,
  `ui: panel tap closed selector`, `ui: card tap closed info`,
  `ui: scene tap closed explore|info` — one line per event, never per frame.
- `render: adapter=…`, `render: cameras=… msaa_off=… shadow_casters=… cascades=…`
  — the presentation path actually taken. Shadows are **not** blanket-disabled:
  Android gets a two-cascade configuration and the desktop four-cascade path is
  unchanged, so in rocket mode expect `shadow_casters=1 cascades=2` on device.
- `touch: down=… up=… first=… hits=… interactive=… pressed=…` — `hits` counts
  every UI node containing the point, so `hits=0` proves the tap missed the UI.
- `perf: alive fps=… mem_mb=…` every 30 s — separates a hung process from an
  unresponsive UI.
- `entry: android_main (version …, git …)` — first line, identifies the build.

## Build and install (Termux only, no Android Studio)

```sh
. scripts/android_env.sh          # exports SDK/NDK and android_cargo
bash scripts/build_android_apk.sh # canonical build; ~2 min warm, ~25 min after `cargo check`
~/android/android-sdk/build-tools/37.0.0/apksigner verify android/app/build/outputs/apk/debug/app-debug.apk
cp android/app/build/outputs/apk/debug/app-debug.apk /storage/emulated/0/Download/<name>.apk
termux-media-scan /storage/emulated/0/Download/<name>.apk   # otherwise file managers do not list it
termux-open /storage/emulated/0/Download/<name>.apk
```

A bare `cargo check`/`cargo clippy` re-fingerprints the graph and makes the next
build recompile Bevy (~25 min). Run them only when the extra minute is worth it,
or accept it once per change batch.

## Verification loop without adb

Per-lane presentation checks, the log line that proves each path, and the frame
comparisons are in `docs/measurement/device_verification.md`. The short version:

1. Install an APK with a **new version and a new file name** (reusing a name has
   silently installed a stale build).
2. Confirm line 1 of the log reports the expected `version`.
3. Reproduce, then read the log. `ui:` proves the state transition, `panel:`
   proves the entity and its drawn rect, `perf: alive` proves the process lives.
4. A screenshot cannot show state; the log cannot show composition. Use both.
