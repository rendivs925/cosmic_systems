# 2026-12-19 — Bulk body-property helpers reject non-finite inputs

Scope: audit the pure bulk-property helpers in
`src/domain/services/body_physics.rs`.

## Defect

`surface_gravity_from_mu_mps2` documented returning `None` for non-positive or
non-finite radius/parameter but only checked `radius_m <= 0.0` and
`mu_m3_s2.is_finite()`. With a finite positive `mu`, a `NaN` radius returned
`Some(NaN)` and an infinite radius returned `Some(0)`. `mean_density_kgm3` and
`mean_orbital_speed_mps` likewise used `<= 0` comparisons only, so `NaN`
produced `Some(NaN)` and infinity produced a finite or infinite `Some`
instead of rejection. `surface_gravity_mps2` and `escape_velocity_mps` also
did not reject non-finite catalog mass before taking `G·M`.

## Fix

- `surface_gravity_from_mu_mps2` requires finite positive `mu_m3_s2` and
  finite positive `radius_m`.
- `surface_gravity_mps2`, `escape_velocity_mps`, and `mean_density_kgm3`
  reject non-finite or non-positive mass (plus finite positive radius for
  density).
- `mean_orbital_speed_mps` requires finite positive distance and period.

Regression coverage: `non_finite_property_inputs_are_rejected` tests `NaN`
and ±infinity across all five helpers and confirms finite physical inputs
still produce finite values.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
body_physics filter                                    7 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1518 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/body_physics.rs` — finite-input guards and regression
  test.
- `openspec/specs/gravity/spec.md` — bulk-property input scenario.
- `docs/scientific_correctness_audit.md` — SC-40 record.
