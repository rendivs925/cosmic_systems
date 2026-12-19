# 2026-12-19 — Craft physics delegates to the vacuum-physics authority

Scope: audit `src/domain/services/craft_physics.rs` against the single-source
vacuum-physics functions consumed by the education panel.

## Defect

`craft_physics` defined its own `calculate_lift` and `calculate_zpe` formulas
instead of calling `vacuum_physics::lift_force` and
`vacuum_physics::zpe_power`. The copies omitted the canonical input clamps:
craft mode and the education panel could display/consume different values for
the same duty cycle or pulse inputs, and negative duty cycle made the craft
lift `powf` non-finite.

## Fix

- `craft_physics::calculate_lift` calls `vacuum_physics::lift_force`.
- `craft_physics::calculate_zpe` calls `vacuum_physics::zpe_power`.
- `compute_physics` keeps its vertical integration and parameter-flag logic
  unchanged.

Regression coverage: `craft_helpers_match_the_single_vacuum_physics_authority`
compares both helper paths over in-range, out-of-range, and `NaN` inputs; lift
is checked non-`NaN` and ZPE output must match the canonical function
bit-for-bit.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
craft_physics filter                                   1 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1521 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed; craft mode is not part of the headless baseline
suite.

## Changed files

- `src/domain/services/craft_physics.rs` — delegate to canonical formulas and
  add equivalence test.
- `openspec/specs/rocket-mode/spec.md` — craft vacuum-physics authority
  scenario.
- `docs/scientific_correctness_audit.md` — SC-44 record.
