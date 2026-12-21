# 2026-12-21 — Fairing halves spawn at the nose with rotational velocity

Scope: audit fairing jettison in
`src/infrastructure/bevy_adapters/rocket/separation.rs` and the attached-payload
mass geometry in `src/domain/services/rocket_dynamics.rs`.

## Defect

`check_fairing_separation` copied the surviving stage's `RocketDynamicsState`
into each detached half and changed only mass, inertia, center of mass, and a
lateral separation velocity. Both halves therefore started at the stage's
geometric origin (its cylinder center) instead of the nose fairing station used
by the attached-payload mass model (`0.4 · stack_height` along body `+Y`).
Because the copied velocity was the parent geometric-origin velocity, a
rotating stage also gave each half the wrong inertial velocity at its actual
mount position: the `ω × r` lever-arm term was missing.

## Fix

- Added one domain authority,
  `rocket_dynamics::attached_payload_center_body_m`, backed by the shared
  `ATTACHED_PAYLOAD_CENTER_HEIGHT_FRACTION = 0.4`; the inertia/COM model and
  fairing separation now consume the same axial station.
- Each fairing half spawns at `parent_position + orientation * nose_offset`
  with velocity `parent_velocity + ω_world × nose_offset ± lateral_impulse`,
  while preserving orientation, body angular velocity, half mass, half-shell
  inertia, and zero half center-of-mass offset.

## Regression coverage

`fairing_halves_spawn_at_the_nose_with_rotational_lever_velocity` runs the real
`check_fairing_separation` system on a translating and rotating final stage.
It asserts both halves spawn at the rotated nose station, carry the parent
velocity plus the rotational lever-arm velocity and `±2 m/s` body-X impulse,
and separate symmetrically. The existing fairing mass-property and
single-jettison tests still pass.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted fairing tests                                 5 passed
full --lib suite                                       1534 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/rocket_dynamics.rs` — shared attached-payload nose
  station helper and constant, used by the inertia model.
- `src/infrastructure/bevy_adapters/rocket/separation.rs` — fairing half nose
  position and rotational lever velocity, plus regression test.
- `openspec/specs/rocket-dynamics/spec.md` — fairing spawn-station scenario.
- `docs/scientific_correctness_audit.md` — SC-53 record.
- `docs/progress/2026-12-21-fairing-nose-spawn-velocity.md` — this record.
