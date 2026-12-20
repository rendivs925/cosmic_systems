# 2026-12-20 — Fairing halves carry their own rigid-body properties

Scope: audit `check_fairing_separation` in
`src/infrastructure/bevy_adapters/rocket/separation.rs` against the
detached-hardware rigid-body contract in `openspec/specs/rocket-dynamics/spec.md`.

## Defect

`check_fairing_separation` built each detached half by copying the surviving
vehicle's `RocketDynamicsState` after refreshing its mass. It halved `mass_kg`
but left the parent's `inertia_body` and `center_of_mass_m` in place. A 25 kg
fairing half therefore carried the surviving stage's full inertia tensor and
nonzero center-of-mass offset, so its torque-free rotation about the wrong
center and with the wrong gyroscopic dynamics did not represent the detached
half-shell. The stale parent center-of-mass offset could also sit metres away
from the half's own geometry origin.

## Fix

`check_fairing_separation` computes the half's mass, inertia tensor, and center
of mass from the shared geometric rigid-body authority
`rocket_dynamics::rocket_inertia_tensor` using the half fairing mass
(`fairing.dry_mass_kg / 2`) and the existing half-shell geometry constants
(`radius 2 m`, `height 4 m`), then writes all three into each spawned half's
dynamics alongside the inherited attitude/angular velocity and lateral
separation velocity. The surviving parent state is unchanged.

## Regression coverage

`fairing_halves_have_their_own_rigid_body_properties` builds a two-stage vehicle
with a 50 kg final-stage fairing and a parent state carrying a nonzero
center-of-mass offset and full-stage inertia, runs the real
`check_fairing_separation` fixed system, and asserts both detached halves have
25 kg mass, zero center-of-mass offset, and the exact cylinder inertia tensor for
a 25 kg, radius-2 m, height-4 m half-shell. The old path inherited the parent's
full-stage inertia and nonzero center-of-mass offset. The existing
`final_stage_fairing_jettisons_mass_exactly_once` test still passes.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
fairing_halves_have_their_own_rigid_body_properties    1 passed
full --lib suite                                       1529 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines
(`ascent_matches_committed_baseline_within_tolerances`,
`safe_leo_insertion_matches_committed_baseline_within_tolerances`,
`ascent_gravity_turn_matches_committed_baseline_within_tolerances`) passed
unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/separation.rs` — initialize each
  fairing half's own mass, inertia, and center of mass, plus regression test.
- `openspec/specs/rocket-dynamics/spec.md` — detached fairing-half rigid-body
  scenario.
- `docs/scientific_correctness_audit.md` — SC-50 record.
- `docs/progress/2026-12-20-fairing-half-mass-properties.md` — this record.
