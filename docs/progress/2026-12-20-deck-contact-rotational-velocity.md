# 2026-12-20 — Deck touchdown removes rotational lever velocity

Scope: audit `resolve_drone_ship_deck_contact` in
`src/infrastructure/bevy_adapters/rocket/recovery.rs` against the authoritative
body-origin velocity convention.

## Defect

Deck contact measures velocity at the lower-extent contact point:

```text
relative_velocity = origin_v + ω × lower_offset − ship_v
```

On a landed deck contact the adapter zeroes the stage's angular velocity. Both
the persistent `deck_contact` branch and the first-landing branch wrote the
contact-point result directly into `rocket.dynamics.velocity_mps` without
removing the `ω × lower_offset` lever arm. A stage touching down with an
accepted angular rate (up to the 0.5 rad/s touchdown criterion) therefore
turned spin into lateral translational drift: 0.4 rad/s × 5 m = 2 m/s in the
regression geometry.

## Fix

The contact system computes `rotational_velocity_mps = ω_world × lower_offset`
once and subtracts it when converting both deck-contact results back to the
body-origin velocity, matching the terrain-contact paths fixed in SC-46.

## Regression coverage

`deck_touchdown_removes_rotational_lever_velocity` spawns a stationary drone
ship and a 1 000 kg stage whose lower extent sits exactly on the deck plane,
descending at 2 m/s with 0.4 rad/s body-X spin. It runs the real
`resolve_drone_ship_deck_contact` system and asserts deck contact latches,
mission becomes Landed, angular velocity is zero, and body-origin velocity is
zero. The old code retained 2 m/s tangential velocity. The existing
`moving_droneship_recovery_is_deck_relative_and_deterministic` pipeline test
still passes.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
deck_touchdown_removes filter                          1 passed
droneship filter                                       1 passed
full --lib suite                                       1528 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests; all
three committed flight baselines pass unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/recovery.rs` — subtract rotational
  lever velocity in both deck-contact branches and add regression test.
- `openspec/specs/staging-recovery/spec.md` — deck-contact scenario.
- `docs/scientific_correctness_audit.md` — SC-49 record.
- `docs/progress/2026-12-20-deck-contact-rotational-velocity.md` — this record.
