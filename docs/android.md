# Android builds from Termux

The simulator builds and runs on Android from the phone itself. There is no
second implementation: the same `build_app()` composition used by `cargo run`
is entered through Bevy's `#[bevy_main]` on Android.

## Backend: GameActivity

The Android package uses **GameActivity** (`android-game-activity`), Bevy's
default and tested Android backend, rather than the legacy `NativeActivity`.

| Backend | Java shell | Input methods | Status |
| --- | --- | --- | --- |
| `NativeActivity` | none | no IME / soft keyboard | legacy |
| **GameActivity** | small `MainActivity` + Gradle | GameTextInput / IME | **used here** |

GameActivity is based on `AppCompatActivity`, so it integrates with modern
Android lifecycle and input handling. The Rust side still enters through
`#[bevy_main]`; only the Cargo feature and the packaging path differ.

`android-activity` 0.6.1 compiles its GameActivity glue against
`androidx.games:games-activity:4.4.0`. That exact version is required: a
different AAR makes the Java class and native glue disagree at launch.

## Build

```sh
# From the repository root:
bash scripts/build_android_apk.sh            # debug APK, signed, installable
bash scripts/build_android_apk.sh release    # unsigned release APK
```

The script:

1. regenerates `assets-android/` when it is missing or older than `assets/`;
2. builds `libcosmic_systems_wasm.so` with Cargo and the NDK toolchain;
3. strips the cdylib and copies it plus `libc++_shared.so` into
   `android/app/src/main/jniLibs/arm64-v8a/`;
4. runs Gradle `assembleDebug` / `assembleRelease`.

The debug APK lands at
`android/app/build/outputs/apk/debug/app-debug.apk`. It is signed with
`~/.android/debug.keystore`, the same key the previous `cargo-apk2` pipeline
used, so an existing installation updates in place. If the key changed,
uninstall the old app first.

All helpers source `scripts/android_env.sh`, which exports the NDK linker,
`CC`, `AR`, `CARGO_ENCODED_RUSTFLAGS` and the SDK/NDK roots. Use
`scripts/android_env.sh` for any manual Cargo invocation so the dependency
graph is not invalidated:

```sh
. scripts/android_env.sh
android_cargo check --target aarch64-linux-android --lib
```

Always go through `android_cargo`, never a bare `cargo check`. Cargo hashes the
effective rustflags into every unit, including the build-script and proc-macro
units that both `check` and `build` share; a single plain `cargo check` on this
target re-fingerprints the graph and turns the next APK build into a full
~30 minute rebuild of all 124 crates.

## Termux toolchain

```sh
pkg install rust openjdk-17 aapt2 apksigner d8 android-tools 7zip unzip
```

Use **JDK 17**, not 21: AGP 8.1 targets 17, and JDK 21's `jlink` rejects the
`ModuleTarget` attribute Android's `core-for-system-modules.jar` produces
(`ModuleTarget is malformed: platformString missing delimiter: android`). The
build script selects `java-17-openjdk` automatically when it is installed.

Gradle is not packaged for Termux; unpack it under `~/tools/` and either put
`gradle` on `PATH` or set `GRADLE`:

```sh
mkdir -p ~/tools && cd ~/tools
curl -LO https://services.gradle.org/distributions/gradle-8.5-bin.zip
unzip -q gradle-8.5-bin.zip
export PATH="$HOME/tools/gradle-8.5/bin:$PATH"
```

The SDK and NDK are the aarch64 repacks:

```sh
mkdir -p ~/android && cd ~/android
curl -LO https://github.com/lzhiyong/termux-ndk/releases/download/android-ndk/android-ndk-r29-aarch64.tar.xz
tar -xf android-ndk-r29-aarch64.tar.xz
curl -LO https://github.com/lzhiyong/termux-ndk/releases/download/android-sdk/android-sdk-aarch64.tar.xz
tar -xf android-sdk-aarch64.tar.xz
```

Environment:

```sh
export ANDROID_NDK_HOME="$HOME/android/android-ndk-r29"
export ANDROID_SDK_ROOT="$HOME/android/android-sdk"
export ANDROID_SDK_HOME="$HOME"
# The NDK repack names its host toolchain directory `linux-x86_64` even though
# the binaries are aarch64. "linux" selects it.
export HOST=linux
export PATH="$HOME/.cargo/bin:$PATH"
```

Termux itself pre-exports `ANDROID_SDK_ROOT`/`ANDROID_HOME` for the platform's
read-only `/opt/android-sdk`, which has no `build-tools` and no NDK. Rather than
trusting whatever a shell inherits, `scripts/android_env.sh` validates both
roots (a `build-tools` + `platforms` directory for the SDK, a host `clang` for
the NDK) and falls back to the repacked on-device toolchains when the inherited
value is unusable.

### SDK packages

The repack ships `platforms/android-35`, `platforms/android-36` and
`build-tools/37.0.0` (aarch64). Gradle targets API 34, so install its platform
resources; they are architecture-independent:

```sh
SDK="$HOME/android/android-sdk"
"$SDK/cmdline-tools/bin/sdkmanager" --sdk_root="$SDK" \
    "platforms;android-34" "build-tools;34.0.0"
```

**Do not use `build-tools/34.0.0`.** Google's copy is an x86_64 Linux binary
and cannot execute on Termux. `android/app/build.gradle` therefore pins
`buildToolsVersion '37.0.0'`, the repack's aarch64 build. The build script also
passes

```sh
-Pandroid.aapt2FromMavenOverride="$ANDROID_SDK_ROOT/build-tools/37.0.0/aapt2"
```

because AGP otherwise downloads its own x86_64 `aapt2` from Google Maven and
every resource task fails with a daemon startup error.

Accept the licenses once if Gradle reports they are missing:

```sh
yes | "$SDK/cmdline-tools/bin/sdkmanager" --sdk_root="$SDK" --licenses
```

### Kotlin stdlib alignment

`games-activity:4.4.0` depends on `kotlin-stdlib:1.8.22`, while
`kotlinx-coroutines-core-jvm:1.6.4` (pulled in by AppCompat) depends on
`kotlin-stdlib-jdk8:1.6.21`, which in turn depends on
`kotlin-stdlib-jdk7:1.6.21`. Since Kotlin 1.8 the `-jdk7`/`-jdk8` artifacts are
empty shims merged into `kotlin-stdlib`, but the 1.6.21 jars still contain the
same classes, so `d8` fails with *Duplicate class
kotlin.internal.jdk7.JDK7PlatformImplementations*. `android/app/build.gradle`
therefore imports `org.jetbrains.kotlin:kotlin-bom:1.8.22`, which aligns every
Kotlin stdlib artifact to the version `games-activity` already needs.

### NDK shell wrappers

The repacked NDK ships shell wrappers with a `/usr/bin/env bash` shebang, which
does not exist on Termux. Fix them once after extracting:

```sh
cd ~/android/android-ndk-r29
termux-fix-shebang toolchains/llvm/prebuilt/linux-x86_64/bin/*
printf 'Pkg.Desc = Android NDK\nPkg.Revision = 29.0.14206865\n' > source.properties
```

The NDK's `clang`/`clang++` symlinks do not inject an API level. `android_env.sh`
passes `--target=aarch64-linux-android24` explicitly, so the wrappers do not
need to be replaced.

## Gradle project layout

```
android/
  settings.gradle
  build.gradle                  AGP 8.1.4
  gradle.properties
  app/build.gradle              GameActivity + AppCompat, assets, jniLibs
  app/src/main/AndroidManifest.xml
  app/src/main/java/.../MainActivity.java
  app/src/main/res/values/styles.xml
```

Gradle owns the manifest now; the `[package.metadata.android]` block that
`cargo-apk2` used has been removed. `local.properties` (written by the build
script) points Gradle at the SDK and is gitignored, as are the generated
`jniLibs/` and `build/` trees.

The manifest keeps:

- `android.app.lib_name = cosmic_systems_wasm`, which GameActivity reads to load
  the cdylib;
- `sensorLandscape` plus a full `configChanges` list, so rotation reflows the UI
  instead of recreating the activity and restarting the simulation;
- an AppCompat-derived fullscreen theme (`Theme.CosmicSystems`).

`libc++_shared.so` must be packaged: `bevy_audio`/`oboe` link the shared C++
runtime. The build script copies it from the NDK next to the cdylib.

## Mobile asset set

`assets/textures/planets` contains five 8192×4096 albedos (Earth, Moon, Mercury,
Mars, Venus). Together they decode to ~670 MB of RGBA and dominate APK size,
upload time and GPU memory on a phone.

`scripts/prepare_android_assets.sh` builds `assets-android/` as a copy of
`assets/` where only those five are replaced by 4096×2048 copies (ImageMagick).
The originals stay untouched for desktop builds. `android/app/build.gradle`
references that directory directly as the APK asset root, so no second copy is
made.

Re-run the script (or `FORCE_ASSETS=1 bash scripts/build_android_apk.sh`) after
adding or removing assets. The directory is gitignored.

## Diagnosing startup on the device

Android restricts `logcat` to the calling application's UID, so Termux cannot
read the simulator's log buffer. The Android entry point therefore appends to the
app's own media directory, which is writable without a runtime permission and
readable from Termux:

```sh
cat /sdcard/Android/media/com.rendivs925.cosmicsystems/cosmic_startup.log
```

If that directory is unavailable, the same lines are written to
`Download/cosmic_startup_<epoch>.log` through MediaStore. A panic hook records
the panic message before the process aborts.

The first line identifies the build; `staging:` lines report how many files came
out of the APK and how long it took (this runs before the window exists, so a
slow first launch would otherwise look like a hang); `entry: app built, entering
event loop` marks the hand-off to Bevy. If the log is missing entirely, the
library never reached `android_main` (dlopen/linker failure) rather than a Rust
panic.

The file handle stays open for the process lifetime and the log is capped at
128 KiB. Every tap and UI press appends a line, and reopening the path per line
cost a FUSE round-trip on the render thread — precisely where a tap has to stay
responsive.

UI lines are one per event, never per frame: `ui: explore open=…`,
`ui: orbits on=…`, `ui: nav select=…`, `ui: info open=…`,
`ui: scene tap closed info`, `select: tap <body>`. They prove that a press
reached the handler and what the state became. `panel:` lines are the other half
of the answer: they log the drawn `Display`, pixel size and **entity count** of
the list and the info card whenever any of them changes. So "the panel will not
close" splits into "the state never flipped" (`ui:` line missing), "layout never
followed it" (`panel:` still reports `Flex` with a non-zero size) and "there is
more than one root" (`n=` other than 1 — the old `single_mut()` write would then
have failed silently).

A `perf: alive` heartbeat is written every 30 s after the first 30 s. If the log
stops right after a `ui:` line with no heartbeat following, the process hung; if
the heartbeat continues, the app is running and the problem is input or
visibility. That distinction is otherwise impossible without adb.

`build.rs` reads the package id from `ANDROID_PACKAGE_NAME` (set by the build
script); `CARGO_APK2_PACKAGE` remains as a fallback for the legacy pipeline.

### Missing log after a reinstall

`Android/media/<package>` is owned by the installing UID. If the app is
uninstalled and reinstalled, Android can leave the old directory behind owned by
the previous UID; the new process then cannot write there and startup logging
silently falls back to MediaStore. Remove it once from Termux:

```sh
rm -rf /sdcard/Android/media/com.rendivs925.cosmicsystems
```

The next launch recreates it under the current UID.

## Shipped data on Android

APK assets are reachable only through Android's `AssetManager`, while the
runtime data loaders (`RocketCatalog`, part catalog, SPICE kernels, DEM and
terrain packages, climate/soil/surface fields) use synchronous `std::fs` paths.
`src/android/mod.rs` stages `assets/configs` and `assets/large_files` into the
app's internal storage once per build and installs that directory as the asset
root through `domain::services::shipped_paths`. An APK entry `assets/configs/...`
is addressed through `AssetManager` as `configs/...`, so the staging code strips
that one prefix and reconstructs it under internal storage.

Android's `AAssetDir` enumerates **files, not subdirectories**, so walking the
packaged tree cannot discover `configs/rockets/...`. `build.rs` therefore emits
an explicit `SHIPPED_FILES` list of the files present under those two trees at
build time, and the entry point copies each by exact path. A marker records the
build and staging schema; it is written only after a complete copy, so a partial
or failed copy is retried on the next launch. Textures, models and sounds are
**not** staged: `AssetServer` reads them straight from the APK through Bevy's
`AndroidAssetReader`, whose asset paths are relative to the APK's `assets/`
directory.

Data that is gitignored (`assets/large_files/*`) is only packaged when present
in the working tree at build time. Provision it first:

```sh
sh scripts/provision_de440_kernels.sh
```

Without the measured DEM the Earth falls back to procedural terrain on Android
instead of panicking; without DE440 kernels the ephemeris still fails fast,
because scientific time has no procedural substitute.

## Presentation defaults

Android applies, only for that target:

- `WindowMode::BorderlessFullscreen`
- `WinitSettings::mobile()` (the event loop waits for input instead of spinning)
- `Msaa::Off` and `shadows_enabled = false` for every camera/light, avoiding
  driver paths known to panic or crash (bevy#8229, bevy#8214)
- an 80 MB terrain budget instead of the desktop 160 MB

## Mobile controls

Android has no keyboard or mouse. The on-screen panel synthesises the same
`ButtonInput<KeyCode>` presses the desktop bindings already consume, so no mode
needs a second control implementation:

- **Solar**: one-finger drag rotates, pinch dollies, a short tap above the panel
  selects the body under the finger (reusing the desktop raycast). Buttons:
  `W/A/S/D`, `Up/Down`, `Next` (Tab), `Clear` (Esc), `Time-`/`Time+`.
- **Craft**: movement, yaw/pitch/roll, boost/brake, camera, reset, time warp.
- **Rocket**: `Stage` (Space), `Restart` (R), camera, HUD/log toggles, camera
  presets, time warp.

Touches that start inside the measured panel area are ignored by the camera
handler, so pressing a button never rotates the view.

UI hit-testing and touch input are entirely Bevy's built-in systems. Application
code only **reads** `Interaction`; it never writes it. The camera's UI hit test
reuses Bevy's `ComputedNode::contains_point` with the same logical-to-physical
coordinate conversion as `ui_focus_system`, so a button press is never mistaken
for a camera drag on a high-DPI screen.

The launch mode defaults to solar and is selectable with an intent extra:

```sh
am start -n com.rendivs925.cosmicsystems/.MainActivity --es mode rocket
am start -n com.rendivs925.cosmicsystems/.MainActivity --es mode craft
```

### Overlay stacking

Every top-level panel (`navbar`, body list, info card, info toggle,
notifications) is its own UI **root**, and `ZIndex` only orders *siblings* inside
one hierarchy. Cross-root ordering therefore needs `GlobalZIndex`:

| Root | `GlobalZIndex` |
| --- | --- |
| navigation bar | 11 |
| body list | 12 |
| info card | 15 |
| info toggle | 20 |
| notifications | 30 |

There is no backdrop. It used to be a full-screen root at z=10 that sat above
the navigation bar in the wrong order and absorbed taps, which is what made the
panel look stuck. The body list is now a compact strip anchored
`NAVBAR_RESERVE_PX` above the bar, and it does not cover the scene.

### Overlay lifetime

`reconcile_panel_lifecycle` (registered after `handle_nav_interactions`) spawns
the body list when `selector_open` becomes true and despawns it when it becomes
false; the same for the info card and `info_card_open`. Nothing is created at
startup, so there is no hidden entity to come back.

`Display` and `Visibility` are still applied by `sync_panel_visibility` for Zen
mode, but they are not what makes a closed panel disappear — despawning is.

### Texture availability

`asset_exists` cannot stat the APK, so on Android it consults `PRELOAD_TEXTURES`
(the list `build.rs` generates from `assets/textures`). Optional layers whose
image is not shipped — Titan has no `clouds.png` — are skipped exactly as on
desktop instead of binding a handle that will never load.

## Mobile UI system

`src/android/theme.rs` is the single source for the mobile interface:

- **Spacing**: 4 dp base scale (`SPACE_1..8`) used for panel padding, gaps,
  overlay padding and loading layout.
- **Type**: display 36, title 22, body 16, caption 13, using bundled
  `assets/fonts/Roboto-Regular.ttf` instead of Bevy's monospace `default_font`.
- **Touch**: 64×52 dp buttons (above the 48 dp minimum), 8 dp gaps, 12 dp panel
  padding plus a bottom safe-area allowance. Primary actions (Stage) are
  120×64 dp.
- **Colour**: space-themed palette with translucent surfaces (`SURFACE_PANEL`
  0.72 alpha), accent blue (`ACCENT`), warm accent (`ACCENT_WARM`), and layered
  text hierarchy.
- **Safe areas**: the activity is fullscreen, so the UI adds conservative
  top/bottom padding.

The activity declares `sensorLandscape` and a full `configChanges` list, so
rotation reflows the UI instead of recreating (and restarting) the simulation.

### Camera and overlays on touch

`auto_inspect_selected_planet` re-frames the selected body every frame and
overwrites the camera transform. Any input path that moves the camera must
therefore claim it by setting `CameraInputState::suppress_auto_inspect_for`,
which is what mouse and keyboard input already did. `touch_camera_controls` does
the same on the first drag or pinch; without it the next inspection pass undoes
the gesture.

The body list and the info card are separate UI roots, so `GlobalZIndex` orders
them (navbar 11 < body list 12 < info card 15 < info toggle 20 < toasts 30).
The layout is identical to desktop — there is no `cfg` branch — so button
positions, sizes and ordering match; only the window size differs.

**One camera per window.** `setup_ui` no longer spawns a `Camera2d`.
`ComputedUiTargetCamera` picks the highest-`order` camera as the default UI
target, so a separate UI camera became the target and rendered in a second pass
with `clear_color: None`, i.e. `LoadOp::Load`. On the target GPU (Samsung
Xclipse 550, Vulkan) that second pass did not reliably preserve the first pass's
image: a closed panel kept its pixels while its entity no longer existed
(`panel: … n=0`). With one camera the UI renders in the scene camera's pass,
which clears the target every frame, so nothing stale can survive.

**Closed overlays are destroyed, not hidden.** `reconcile_panel_lifecycle`
spawns a panel when its toggle opens and despawns it (children included) when it
closes. `Display::None` and `Visibility::Hidden` were both measured correctly at
`Vec2(0,0)` and still left pixels on screen; an entity that does not exist has
no geometry.

**Three ways out of every overlay**, because a 44 px corner target is missed
constantly on a phone (the log showed closing taps landing 11–196 px away):

- the toggle itself — Explore and Orbits in the navbar, the info icon top-right,
  exactly as on desktop;
- a tap on the panel body anywhere that is not one of its buttons;
- a tap in the 3D scene.

**The card is visible whenever `info_card_open` is set.** With no selection it
shows a placeholder ("Body Info" / "Tap a body in the scene…") instead of being
silently hidden while its toggle claimed to be open.

**The idle auto-hide is disabled on Android.** `ui_focus_system` runs in
`PreUpdate`, and a `Display::None` button has zero size, so the tap that wakes an
auto-hidden bar is consumed restoring it and never reaches Explore or Orbits. On
desktop the cursor keeps resetting the timer, so the bar rarely hides; on a phone
the screen sits untouched and the first tap on a toggle is swallowed. Desktop
behaviour is unchanged.

The card must never reach the navbar. Anchoring it with `top: 72px` and
`max_height: 70vh` alone was not enough: on an 832x384 logical landscape screen
70 vh ended at y=341 while the navbar starts at y=302, so the card — which is
above the navbar in z-order — covered the upper half of Explore/Orbits and
swallowed the taps aimed at them. `update_info_card` replaces the cap with
`min(70% of the window height, window height - 160px)`, i.e. the space between
the info toggle and the navbar (the 160 px are the 72 px top offset and the
88 px the bar occupies at the bottom).

Only the card's body scrolls. Bevy 0.17 clips `overflow: Scroll` but never moves
the offset itself, so the body wrapper owns a `ScrollPosition` and
`scroll_info_card` accumulates touch drags and desktop wheel notches into it,
clamping to `content_size - size` (converted to logical pixels). It runs before
`update_camera_controller`, which clears wheel messages while the pointer is
over UI. The header stays outside the scrolling node so the title cannot be
scrolled away.

Opening one overlay closes the other: two stacked panels on a phone leave no
area to tap through. A tap in the scene also closes the card, via
`dismiss_card_on_scene_tap`, which reacts to the `TapSelectionRequest` the touch
layer already publishes.

Picking a body from the list always closes the list. It used to close only when
the selection changed, so tapping the body that was already selected left the
panel covering the screen with no visible effect — the panel looked stuck open.

### Selecting a body by tapping it

`handle_mouse_planet_selection` reads `Window`'s cursor, which winit's Android
backend never sets, so a tap on a planet used to do nothing. `publish_tap_selection`
in `src/android/presentation.rs` turns a short touch (under 20 logical px of
travel) that does not land on a widget into a `TapSelectionRequest`, which the
existing raycast already consumes. The request is a message rather than a cursor
write because `ui_focus_system` gives the cursor priority over `Touches`
(bevyengine/bevy#2333), which would disable every button.

Both the start and the end of the touch are checked against the UI, not just the
release point: a body button closes the Explore panel on touch-down, so at
release that widget is gone and the same finger would otherwise be re-read as a
scene tap, re-selecting whatever body happened to sit behind the panel.

A tap also never *deselects*. Desktop keeps the click-to-toggle behaviour, but a
finger tap has no hover cue to show that the body is already selected, and a
stray tap in space would clear the selection and hide the info card.

The loading screen has a branded wordmark, animated pulse indicator, and
cycling contextual tips. On completion it fades out smoothly (0.45 s) into the
scene.

### Per-frame UI cost

The presentation UI runs every frame on a device with far less CPU headroom than
a desktop, so each update system only writes what actually changed:

- `update_navbar` compares before assigning. Assigning through `Mut` marks the
  component changed, which re-runs taffy layout and text shaping for that node;
  rewriting ~40 body buttons every frame re-laid out the whole bar for nothing.
- `update_info_card` rebuilds its three `Text` nodes only when the visible
  selection changes, instead of re-shaping the full body text sixty times a
  second.
- `update_notifications_ui` rebuilds the toast entities only when the visible
  set changes (compared by spawn time, message length and kind) rather than
  despawning and respawning every toast each frame.
- `update_ui_hover_state` writes `UiPointerState` only on a transition, so a
  stationary pointer does not wake every reader.

Both simulation modes register the same UI update set. `update_notifications_ui`
in particular is not solar-only: the shared screenshot and performance systems
queue toasts in every mode, so rocket mode must drain them too.

## Current status

- Build/entry/assets plumbing: implemented.
- **GameActivity**: native cdylib builds with the NDK linker and packages with
  Gradle; `libc++_shared.so` is shipped.
- **Touch (Android)**: one-finger drag orbits and zooms the solar camera,
  two-finger pinch zooms, through the same `CameraController` state the desktop
  keyboard path uses.
- **Per-mode panel (Android)**: solar, craft and rocket bindings are synthesised
  into `ButtonInput<KeyCode>`, so flight logic is unchanged.
- **Perf telemetry (Android)**: every 5 s the startup log records `fps`,
  `avg_ms`, `max_ms`, stall count (>33 ms), RSS (`mem_mb`), window size and the
  measured control-panel height.
- **Desktop validation (`cargo run`, `craft`, `rocket`) must run on a desktop or
  CI**: Termux's host target *is* Android, so it cannot exercise the desktop cfg.
