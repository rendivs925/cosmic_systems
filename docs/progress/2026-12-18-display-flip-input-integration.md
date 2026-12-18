# 2026-12-18 — Display-flip input consistency and rocket attitude-control axes

Scope: after the Core3d display-boundary reflection landed, make screen-space
selection and horizontal interactive controls match the displayed physical
image, and correct the rocket direct-attitude control axes to the documented
body frame.

## Input/display consistency

The display node reflects the Core3d image horizontally, while Bevy camera
projection and `viewport_to_world` still operate in the unreflected image.

- `handle_mouse_planet_selection` now converts the displayed cursor/tap
  position through
  `display_flip::unmirrored_camera_viewport_position` before calling
  `viewport_to_world`. The helper reflects `x` about the logical camera
  viewport (`min.x + max.x - x`, preserving `y`), so desktop clicks and touch
  taps select the body the user sees. Unit test
  `viewport_mirror_reflects_about_the_viewport_center` checks full-viewport,
  centred and offset-viewport cases.
- Horizontal camera/control inputs that were tuned in the reflected image are
  now defined in the displayed frame:
  - solar free-flight mouse/keyboard yaw and A/D strafe;
  - solar touch free-flight yaw and orbit drag;
  - craft chase/orbit/first-person/free orbit-yaw drag, A/D strafe, H/L yaw
    and Q/E roll;
  - rocket free-camera mouse/touch orbit yaw.
  Vertical pitch, throttle, zoom, and depth motion are unchanged.
- Regression test `horizontal_look_and_strafe_follow_the_displayed_frame`
  drives the solar free-flight camera with a rightward mouse delta and asserts
  positive yaw about Y, then presses D and asserts the velocity is opposite the
  unreflected camera right vector, pinning both displayed-frame signs.

## Rocket manual attitude axes

`desktop_flight_input_system` applied manual `yaw` to body +Y and manual `roll`
to body +Z. The documented rocket body is right-handed with +Y as the
longitudinal thrust/roll axis, so +Y is roll and lateral Z is yaw. The input
quaternion now uses pitch about X, yaw about Z, and roll about Y:
`q_target · R_x(pitch) · R_z(yaw) · R_y(roll)`.

Regression test
`manual_attitude_controls_rotate_about_the_named_body_axes` presses ArrowUp,
ArrowLeft and Q in direct mode and checks the local attitude delta is about X,
Z and Y respectively at `ATTITUDE_RATE_RADPS · dt`.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
cargo_android.sh check --tests --features dem          clean
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
display_flip filter                                    2 passed
manual_attitude_controls filter                        1 passed
horizontal_look_and_strafe filter                      1 passed
full --lib suite                                       1506 passed, 7 failed, 1 ignored
scripts/validate_ephemeris.sh                          15 passed, 0 failed, 0 unverified
```

The 7 failures are still exactly the known missing terrain-payload tests.
Device visual and interaction verification remains blocked because this host
has no display and no adb.

## Changed files

- `src/infrastructure/bevy_adapters/rendering/display_flip.rs` — viewport
  mirror helper and test.
- `src/infrastructure/bevy_adapters/input_systems.rs` — selection raycast
  uses the displayed cursor mapping.
- `src/infrastructure/bevy_adapters/camera_systems.rs`,
  `src/android/presentation.rs`,
  `src/infrastructure/bevy_adapters/craft/systems.rs`,
  `src/infrastructure/bevy_adapters/rocket/camera.rs` — displayed-frame
  horizontal camera/strafe signs.
- `src/infrastructure/bevy_adapters/rocket/input.rs` — manual attitude axes
  and regression test.
- `src/infrastructure/bevy_adapters/camera_systems.rs` — displayed-frame
  camera signs and regression test.
- `src/infrastructure/bevy_adapters/input_systems.rs` — selection raycast
  uses the displayed cursor mapping.
- `src/infrastructure/bevy_adapters/rendering/display_flip.rs` — viewport
  mirror helper and test.
- `src/android/presentation.rs`,
  `src/infrastructure/bevy_adapters/craft/systems.rs`,
  `src/infrastructure/bevy_adapters/rocket/camera.rs` — displayed-frame
  horizontal touch/camera/strafe signs.
- `.opencode/skills/reference-frames-and-precision/SKILL.md` — input/display
  consistency rule.
