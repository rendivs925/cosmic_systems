# 2026-12-21 — Payload release uses the shared attached-payload station

Scope: payload release handoff in
`src/infrastructure/bevy_adapters/rocket/payload.rs`.

## Defect

The attached nose payload/fairing mass is modeled at
`rocket_dynamics::attached_payload_center_body_m = 0.4 · stack_height` along
body `+Y`, shared by the inertia/center-of-mass model and the fairing-half
jettison handoff (SC-53). `apply_payload_deployments` instead used
`0.5 · stack_height + 0.5 · payload_height` as the release offset, placing the
deployed payload several metres above the top of the stack. The payload
therefore jumped from its modeled attached station on release, and a rotating
parent imparted the wrong `ω × r` lever-arm velocity.

## Fix

- Payload release now uses `attached_payload_center_body_m(stack_height_m)`
  for its release offset, matching the attached-payload inertia/COM model and
  the fairing-half jettison station.
- The separation impulse along body `+Y` and inherited parent rotational
  velocity are unchanged.
- Finite inputs produce the shared-station handoff; no flight baseline changed.

## Regression coverage

`payload_release_starts_at_the_shared_attached_payload_station_with_lever_velocity`
sets a translating, rotating parent, deploys its payload, and asserts the
spawned payload position and velocity match `released_payload_state` at the
shared `0.4 · stack_height` station (including a nonzero `ω × r` component) and
do not match the old stack-top release station.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
targeted payload station test                          1 passed
payload-filtered tests                                 15 passed, 1 known terrain-payload failure
full --lib suite                                       1545 passed, 7 failed, 1 ignored
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. All
three committed flight baselines passed unchanged. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/payload.rs` — shared release station
  and regression test.
- `openspec/specs/rocket-dynamics/spec.md` — payload release station scenario.
- `docs/scientific_correctness_audit.md` — SC-58 record.
- `docs/progress/2026-12-21-payload-release-station.md` — this record.
