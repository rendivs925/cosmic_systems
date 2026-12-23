# 2026-12-23 — Atmosphere inputs fail closed on non-finite values

Scope: `src/domain/services/atmosphere.rs` (Earth/vacuum atmosphere sampling and
shared `FlightConditions::from_atmosphere`).

## Defect

`geopotential_altitude_m` clamped with `.max(0.0)`, so a `NaN` altitude became
sea level and `EarthAtmosphere` returned standard sea-level density/pressure.
`+∞` altitude produced non-finite intermediate properties. `FlightConditions`
accepted non-finite altitude, velocity, or atmosphere properties and propagated
them into Mach/dynamic-pressure state.

## Fix

- `EarthAtmosphere::properties` returns vacuum-zero properties for non-finite
  altitude or any non-finite computed field.
- `VacuumAtmosphere::properties` shares the same zero helper.
- `FlightConditions::from_atmosphere` fails closed to zero aerodynamic fields
  and zero air-relative velocity when any input property is non-finite
  (preserving only a finite altitude). Finite valid samples are unchanged.

## Regression coverage

- `non_finite_atmosphere_inputs_fail_closed`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
atmosphere domain tests                                9 passed
full --lib suite                                       1565 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/atmosphere.rs`
- `openspec/specs/atmosphere/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-23-atmosphere-failclosed.md`
