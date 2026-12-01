# Device verification

This checkout cannot open a window, so rendering and driver behaviour are
verified on the Android device. This page is the procedure for a build that
changes presentation: which log line proves what, and which frames to compare.

## Install

Use a new version and a new file name. Reusing an APK file name has silently
installed a stale build before.

```sh
DEST=/storage/emulated/0/Download/cosmic_systems_v<version>_<label>.apk
cp android/app/build/outputs/apk/debug/app-debug.apk "$DEST"
termux-media-scan "$DEST"
termux-open "$DEST"
```

## Launch and read the log

```sh
# Solar (default)
am start -n com.rendivs925.cosmicsystems/.MainActivity

# Rocket
am start -n com.rendivs925.cosmicsystems/.MainActivity --es mode rocket

# Craft
am start -n com.rendivs925.cosmicsystems/.MainActivity --es mode craft

cat /sdcard/Android/media/com.rendivs925.cosmicsystems/cosmic_startup.log
```

Line 1 is `entry: android_main (version …, git …)`. Confirm the version before
reading anything else; the git hash is baked at build time and may lag the
version.

## Log lines that prove a path

| Line | Proves |
| --- | --- |
| `render: adapter='…' backend=… driver='…'` | Which GPU backend is running. |
| `render: cameras=N msaa_off=N shadow_casters=N cascades=N` | MSAA state and the shadow path. Rocket mode on this device should report `shadow_casters=1 cascades=2`. `cascades=0` means the shadow pipeline was rejected. |
| `perf: fps=… avg_ms=… max_ms=… stalls=… mem_mb=… window=…` | First six samples: frame cost and memory. |
| `perf: alive fps=… mem_mb=…` | 30 s heartbeat. If the log stops before this, the process crashed. |
| `panel: selector=… n=… at=… card=… n=… at=…` | Overlay entity count and drawn rect. `n=0` means the entity is gone. |

## Frames to compare

There is no log line for these; they are visual checks.

| Check | Scene | Pass condition | Fallback |
| --- | --- | --- | --- |
| Shadow parity | Rocket mode, pad in daylight | Tower and vehicle cast sun shadows; `shadow_casters=1 cascades=2` | 0.3.14 (no shadows) |
| Storm | Rocket mode, any altitude with convective cells | Dark base, grey shaft below the deck, a flash lighting deck and ground on a 2.5 s bucket | 0.3.17 |
| Contact occlusion | Rocket mode, within metres of terrain | Decimetre contact darkening where objects meet the ground, no broad AO wash | 0.3.19 |
| Prepass cost | Same scene, `perf: fps` | Frame cost acceptable against 0.3.19 | 0.3.19 |

If rocket-mode terrain is missing or black, the prepass pipeline failed. The log
will carry a shader or pipeline error; revert to the fallback build.

## Recording the result

Update the task in `openspec/changes/planetary-realism-next/tasks.md` and add
the frame to `docs/progress/VISUAL_EVIDENCE.md` with the commit it was taken at.
A visual claim without a frame or log line stays IMPLEMENTED, not VERIFIED.

## Deterministic capture

The offscreen capture path runs on a desktop host, not on the device:

```sh
COSMIC_SYSTEMS_OFFSCREEN_CAPTURE=/tmp/frame.png \
COSMIC_SYSTEMS_CAPTURE_POSE="<lat>,<lon>,<alt_m>" \
COSMIC_SYSTEMS_CAPTURE_TIME=<seconds> \
  ./target/debug/cosmic_systems rocket --site papua
```

See [offscreen_capture.md](offscreen_capture.md) and
[terrain_diagnostics.md](terrain_diagnostics.md).
