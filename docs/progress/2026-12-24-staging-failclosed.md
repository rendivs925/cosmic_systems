# 2026-12-24 — Staging impulses, separation dynamics, and ullage gate fail closed

Scope: `rocket_propulsion::staging` separation helpers, `shed_stage`, ullage
gate, and the parallel-booster detachment adapter.

## Defect

- `separation_impulse` propagated non-finite shared velocity/orientation/axis/
  delta-v and accepted negative masses into a bogus mass-weighted impulse.
- `separate_stage_dynamics` divided by a minimum-mass denominator for corrupt
  stage properties and propagated non-finite state, direction, impulse, or
  clearance into both separated bodies.
- `separate_parallel_boosters_dynamics` silently zipped a short booster
  propellant inventory (dropping boosters), accepted non-finite or axis-zero
  attachment positions, and emitted states with invalid mass properties.
- `shed_stage` returned `NaN` shed mass for corrupt dry/propellant inventory and
  overflowed on `active_stage = usize::MAX`.
- The ullage gate allowed ignition for an infinite separation time or treated
  negative settle time as a disabled gate.

## Fix

- Separation impulse validates shared velocity, orientation, axis, masses, and
  delta-v; invalid inputs return unchanged shared velocity (zero when shared
  velocity is non-finite).
- Serial stage separation validates pre-state, both stage property sets, axis,
  impulses, and clearance; invalid inputs return the unchanged pre-separation
  state for both bodies.
- Parallel booster jettison validates pre-state, separation dv, full booster
  inventory, stage properties, and finite off-axis attachment positions;
  invalid inputs return an empty vector and the staging adapter keeps the
  boosters attached instead of detaching/spawning malformed bodies.
- `shed_stage` returns `None` on invalid inventory or out-of-range indices.
- The ullage gate rejects non-finite/negative timing and disabled only for
  exactly zero settle time.

## Regression coverage

- `invalid_staging_inputs_fail_closed`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
rocket_propulsion domain tests                         41 passed
full --lib suite                                       1570 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/rocket_propulsion/staging.rs`
- `src/domain/services/rocket_propulsion/mod.rs`
- `src/infrastructure/bevy_adapters/rocket/propulsion.rs`
- `openspec/specs/rocket-propulsion/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-24-staging-failclosed.md`
