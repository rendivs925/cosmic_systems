# 2026-12-19 — Main parachute combines with the deployed drogue drag

Scope: audit `ParachuteDeploymentState` against the entry-physics requirement
that drogue and main canopies contribute drag to the force accumulator.

## Defect

The state machine stored a single `current_cd` and `current_reference_area_m2`.
Every drogue or main transition overwrote both fields. When the main deployed,
its reefed drag replaced the fully inflated drogue's drag; when the main
inflated, the drogue contribution disappeared entirely, even though
`drogue_deployed` stayed true and the field comments called the values
"combined".

## Fix

Replaced the pair with one summed drag area `current_drag_area_m2 = Σ(Cdᵢ·Aᵢ)`
[m²], refreshed from the deployed canopy phases after each transition.
`drag_force_n` computes `0.5 · ρ · v² · current_drag_area_m2`. A deployed drogue
continues to contribute while the main reefs and inflates.

Regression test `deployed_drogue_and_main_canopies_sum_their_drag` checks both
the reefed-main and fully-inflated-main drag magnitudes include the drogue's
`full_cd · area`, alongside the updated reefing sequence assertions.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
entry_physics filter                                   19 passed
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
determinism_regression_tests                           8 passed; all three baselines unchanged
full --lib suite                                       1511 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests.

## Changed files

- `src/domain/services/entry_physics.rs` — summed drag area authority and tests.
- `src/infrastructure/bevy_adapters/rocket/replay.rs` — replay fixture field.
- `openspec/specs/entry-physics/spec.md` — combined canopy drag scenario.
- `docs/scientific_correctness_audit.md` — SC-33 record.
