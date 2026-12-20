# 2026-12-20 — Non-finite entry heating fails closed instead of consuming TPS

Scope: audit `src/domain/services/entry_physics.rs` and the heating/ablation
adapters in `src/infrastructure/bevy_adapters/rocket/entry.rs`.

## Defect

The entry-physics helpers rejected only non-positive values. A `NaN` bypassed
every `<= 0` guard, so:

- `convective_heat_flux_w_m2` and `radiative_heat_flux_w_m2` returned `NaN`
  for `NaN` density/airspeed, and `radiative_heat_flux_w_m2` returned `+∞`
  when a large finite velocity overflowed `v^8`.
- `capped_tps_recession_m(NaN, dt, thickness)` fell through to
  `(NaN * dt).min(thickness)`. Rust's `f64::min` returns the non-NaN operand,
  so a single non-finite heating tick returned the full remaining TPS
  thickness as recession. `compute_ablation` then grew the nose radius by the
  full thickness, recorded mass loss, and marked the TPS exhausted.
- `compute_heating` skipped non-positive/NaN conditions but did not clear
  `stagnation_point_heat_flux_w_m2`, leaving a stale reading.
- `compute_ablation` marked `tps_exhausted = true` whenever bounded recession
  was zero, even when the remaining thickness was positive and the zero came
  from a non-finite/invalid recession rate.
- `electron_density_m3`, `comms_blackout_active`, and deployed parachute
  `drag_force_n` also propagated non-finite values or could assert blackout
  from an infinite density.

## Fix

- `convective_heat_flux_w_m2`, `radiative_heat_flux_w_m2`,
  `tps_recession_rate_mps`, `capped_tps_recession_m`, `tps_mass_loss_kg`,
  `electron_density_m3`, and `ParachuteDeploymentState::drag_force_n` now
  require finite inputs (and positive physical inputs where applicable) and
  return zero for non-finite inputs or non-finite results. `capped` treats an
  overflowed rate×dt as the remaining thickness cap.
- `comms_blackout_active` requires finite electron and critical densities
  before comparing.
- `compute_heating` clears all four flux channels (including stagnation) for
  non-finite density or airspeed as well as the existing non-positive/subsonic
  gate.
- `compute_ablation` ignores non-finite/zero heat flux and only marks
  `tps_exhausted` when `tps_thickness_remaining_m <= 0`; a zero recession with
  positive thickness leaves the layer intact.

## Regression coverage

- Domain `non_finite_heating_and_plasma_inputs_fail_closed`: injects `NaN`,
  `+∞`, and `−∞` into every heating/recession/mass-loss/electron-density
  helper, overflow finite velocities to infinite flux, checks blackout stays
  inactive for non-finite densities, and checks deployed canopy drag is zero
  for non-finite density/speed while valid finite inputs remain nonzero.
- Adapter `non_finite_heating_clears_flux_and_preserves_tps`: runs
  `compute_heating` then `compute_ablation` with `NaN` density/airspeed and
  pre-populated stale flux fields; asserts every flux channel becomes zero and
  TPS thickness, nose radius, mass loss, cumulative heat load, and exhausted
  flag remain unchanged.
- Adapter `non_finite_thermal_flux_does_not_ablate_tps`: runs
  `compute_ablation` with a NaN total heat flux and asserts the TPS state is
  untouched.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
entry_physics filter                                   20 passed
non_finite_heating_clears_flux filter                  1 passed
non_finite_thermal_flux filter                         1 passed
full --lib suite                                       1526 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests; all
three committed flight baselines pass unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/entry_physics.rs` — finite/overflow guards and domain
  regression test.
- `src/infrastructure/bevy_adapters/rocket/entry.rs` — flux clearing, ablation
  guard, and two adapter regression tests.
- `openspec/specs/entry-physics/spec.md` — fail-closed scenarios.
- `docs/scientific_correctness_audit.md` — SC-47 record.
- `docs/progress/2026-12-20-entry-thermal-fail-closed.md` — this record.
