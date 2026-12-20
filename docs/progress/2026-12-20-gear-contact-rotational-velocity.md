# 2026-12-20 — Soft gear contact preserves body-origin velocity

Scope: audit the deployed-landing-gear branch of `resolve_ground_contact` in
`src/infrastructure/bevy_adapters/rocket/contact/mod.rs`.

## Defect

Terrain contact measures velocity at the lower-extent contact point:

```text
velocity = origin_v + ω × lower_offset − surface_velocity
```

The rigid fallback branches (bottomed-out gear and gear-less contact) convert
the constraint result back to the body geometric origin with
`res.velocity_mps + surface_velocity − ω × lower_offset`. The deployed soft-gear
branch instead assigned `outcome.velocity_mps + surface_velocity`, dropping the
lever-arm term. `resolve_contact_step` returns the contact-point velocity
(including the strut normal impulse), so any nonzero body angular velocity
injected `ω × lower_offset` into center-of-mass translation. For the test
fixture (5 m lower extent, 0.5 rad/s spin) that is a spurious 2.5 m/s sideways
velocity.

## Fix

The deployed-gear branch now computes:

```text
rocket.dynamics.velocity_mps =
    outcome.velocity_mps + surface_velocity − ω × lower_offset_world
```

matching the rigid-contact branches.

## Regression coverage

`deployed_gear_contact_does_not_inject_rotational_velocity_into_translation`
uses the pinned-pad `pad_app` fixture, inserts deployed legs, sets a 0.5 rad/s
body-X angular velocity on the upright 1 000 kg / 10 m test vehicle, runs one
fixed tick, and asserts the tangential velocity of the body origin stays below
0.05 m/s. The old code produced 2.5 m/s.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
deployed_gear_contact filter                           1 passed
full --lib suite (SC-45 + SC-46 both applied)          1523 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests; all
three committed flight baselines pass unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/contact/mod.rs` — subtract rotational
  lever-arm velocity in the soft-gear branch.
- `src/infrastructure/bevy_adapters/rocket/tests.rs` — regression test.
- `openspec/specs/staging-recovery/spec.md` — soft-gear velocity scenario.
- `docs/scientific_correctness_audit.md` — SC-46 record.
- `docs/progress/2026-12-20-gear-contact-rotational-velocity.md` — this record.
