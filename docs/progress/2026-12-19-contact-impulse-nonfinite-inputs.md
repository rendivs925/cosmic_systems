# 2026-12-19 — Contact impulse helpers fail closed on non-finite state

Scope: audit `RocketDynamicsState::contact_normal_impulse` and
`apply_contact_impulse` in `src/domain/services/rocket_dynamics.rs`.

## Defect

`contact_normal_impulse` guarded `inverse_effective_mass` but not its vectors.
A non-finite contact velocity or normal made `closing_speed` `NaN`, bypassed
`closing_speed >= 0.0`, and returned `NaN` from the final division. A
non-finite orientation or offset could also make the angular term non-finite,
be skipped, and leave a purely linear impulse for an invalid state.

`apply_contact_impulse` mutated `velocity_mps` by `impulse / mass` before any
finiteness check; a non-finite impulse or invalid state could poison the
authoritative velocity while the guarded angular update was skipped.

## Fix

- `contact_normal_impulse` validates `mass_kg` (finite, positive), orientation,
  inertia, centre of mass, and all three vector inputs, requires a finite
  negative closing speed, and returns zero unless the resulting impulse is
  finite.
- `apply_contact_impulse` validates velocity, orientation, angular velocity,
  mass, inertia, centre of mass, impulse, and offset up front and leaves the
  state unchanged when any is non-finite.

Regression coverage:

- `non_finite_contact_inputs_fail_closed` tests `NaN`/infinite offset, normal,
  and contact velocity for both helpers, plus non-finite orientation and
  inertia, and asserts the state is unchanged after rejected applications.
- Existing central/offset/lever-arm contact tests continue to pass unchanged.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
rocket_dynamics filter                                 22 passed
committed flight baselines                             included in full suite; all three unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1516 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. No
device frame is claimed.

## Changed files

- `src/domain/services/rocket_dynamics.rs` — finite-input guards and regression
  test.
- `openspec/specs/rocket-dynamics/spec.md` — contact-helper fail-closed scenario.
- `docs/scientific_correctness_audit.md` — SC-38 record.
