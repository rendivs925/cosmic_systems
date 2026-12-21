# 2026-12-21 — Grid-fin non-finite inputs fail closed

Scope: grid-fin effectiveness in `src/domain/services/actuation.rs`, grid-fin
force/torque domain math in `src/domain/services/grid_fin.rs`, and the adapter
in `src/infrastructure/bevy_adapters/rocket/grid_fin.rs`.

## Defect

`grid_fin_effectiveness(NaN)` evaluated `mach.max(0.0)` as zero, yielding full
subsonic effectiveness `1.0` for undefined Mach. `normal_forces_n` multiplied
`scale · sin(deflection)` without guarding non-finite deflections, where
`0 × sin(∞)` also became `NaN`. `grid_fin_aerodynamics` skipped only subsonic
or non-positive-density samples, so corrupt atmosphere values, orientation, or
deflections could add `NaN` force and torque to the rigid-body accumulators
through the second aerodynamic force writer.

## Fix

- `grid_fin_effectiveness` returns zero for non-finite Mach.
- `normal_forces_n` returns zero force for unusable scales and for each
  non-finite deflection.
- `torque_body_nm` rejects non-finite or non-positive radial arms.
- `grid_fin_aerodynamics` validates airspeed, density, dynamic pressure, Mach,
  atmosphere-relative velocity, orientation, and center of mass before
  accumulating force and torque.
- Finite inputs retain their existing values.

## Regression coverage

- Domain `non_finite_grid_fin_inputs_fail_closed` covers `NaN`/infinities in
  Mach, pressure, torque, arm height, and mixed valid/invalid deflections.
- Adapter `non_finite_grid_fin_inputs_add_no_force_or_torque` covers invalid
  flight samples, corrupt deflections, and a valid nonzero-force case.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted grid-fin tests                                2 passed
full --lib suite                                       1538 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/actuation.rs` — non-finite Mach guard.
- `src/domain/services/grid_fin.rs` — force/torque guards and domain test.
- `src/infrastructure/bevy_adapters/rocket/grid_fin.rs` — sample validation and
  adapter test.
- `openspec/specs/staging-recovery/spec.md` — non-finite grid-fin scenario.
- `docs/scientific_correctness_audit.md` — SC-56 record.
- `docs/progress/2026-12-21-grid-fin-nonfinite-failclosed.md` — this record.
