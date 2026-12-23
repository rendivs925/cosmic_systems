# 2026-12-23 — Guidance adapter and orbital elements fail closed on corrupt state

Scope: top-level guidance adapter state gate and osculating orbital-element
extraction.

## Defect

The guidance adapter's only state gate was `radius < 1.0`, which is false for
`NaN`; a corrupt velocity, attitude, angular velocity, or mass still fell
through to mission-state throttle defaults (full throttle in `Ascent`).
Osculating orbital-element extraction had no finite-state gate and returned
elements containing `NaN` for non-finite state/frame axes, non-positive `mu`,
or zero radius.

## Fix

- Guidance validates position/radius, velocity, attitude, angular velocity, and
  mass before phase/target computation. Corrupt state commands zero throttle
  and holds a finite normalized valid attitude (or identity).
- Osculating orbital-element extraction returns all-zero finite elements for
  invalid inputs; finite valid state extracts normally.

## Regression coverage

- `guidance_cuts_off_on_corrupt_dynamics_state` (ECSs guidance adapter,
  including a valid finite ascent sanity case)
- `orbital_elements_fail_closed_on_invalid_inputs`

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted SC-64 tests + physics_orbital tests           35 passed
full --lib suite                                       1564 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/domain/services/physics_orbital/state_orbits.rs`
- `src/infrastructure/bevy_adapters/rocket/guidance.rs`
- `openspec/specs/rocket-guidance-control/spec.md`
- `openspec/specs/precision-orbit-insertion/spec.md`
- `docs/scientific_correctness_audit.md`
- `docs/progress/2026-12-23-guidance-adapter-orbital-elements-failclosed.md`
