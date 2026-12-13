# 2026-12-12 — Maneuver-node value object (MVP task 6.2)

Scope: `src/domain/services/trajectory.rs` and the `spaceflight-game-mvp`
change. Pure domain; no ECS, input, or rendering.

## What changed

- `ManeuverDirection` covers the six directions the orbital-mission-planning
  spec requires: prograde, retrograde, normal, anti-normal, radial-in and
  radial-out.
- `ManeuverNode` carries the execution time, direction and delta-v magnitude.
  `resolve_delta_v_mps` builds the local frame from the vehicle state relative
  to the central body and returns `None` when the normal frame is undefined
  (a radial state has no orbit plane).
- `GravityBody` gained `velocity_mps` and `with_velocity`, so prograde and
  radial directions are body-relative when the prediction frame is not
  body-centred. Existing constructors keep a zero body velocity.
- `predict_patched_conics_with_node` resolves the direction at the exact burn
  state and reuses the existing impulse loop. A node whose direction has no
  frame returns `ManeuverPredictionError::UnavailableDirection`.

## Evidence

Measured on this host (aarch64 Android target, version 0.3.42):

| Check | Result |
| --- | --- |
| `trajectory` | **18 passed** (5 new maneuver-node tests) |
| Full `--lib` suite | **1456 passed, 7 failed, 1 ignored** |
| `cargo fmt --check` | clean |

The 7 failures are the absent `earth_etopo2022_30s_ice_surface_cs2048_v3.csdem`
payload, unchanged from the previous tree. The five new tests cover the six
directions, a moving central body, the radial-state normal rejection, the
post-burn velocity, and invalid/out-of-horizon nodes.

## Payload release handoff (partial MVP 5.4)

`rocket_dynamics::released_payload_state` computes the independent state of a
payload released from the parent: the body-frame offset is rotated into the
world, the parent's angular velocity adds the tangential speed, and the
separation velocity is applied in the parent body frame. It returns `None` for
non-finite input or a non-positive payload mass.

Compiled drafts now report the deployable payload mass separately:
`VehicleDef::payload_mass_kg` sums the Payload-category part mass and validation
requires it within the total dry mass. It stays inside the stage dry mass until
deployment, and the fixed vehicle RONs default it to zero, so no existing flight
changes.

The adapter wiring is now present: `AttachedPayload` carries the mass on the
vehicle, the new `DeployPayload` action (`P` by default) queues a request, and
the fixed-step system spawns an independent payload entity with the same
gravity/integration components as debris, subtracts the mass from the active
stage dry mass, marks the parent `PayloadDeployed`, records the mission
objective, and a relaunch restores the mass and despawns released payloads. The
released payload has no drag, contact or despawn system, so it coasts forever;
that is the documented MVP limit. Accepted-orbit evaluation is the existing
domain `DeployPayload` objective.

Static verification only for this slice: `cargo fmt --check` clean,
`check --tests` clean, and `clippy --lib` unchanged at zero crate warnings. No
scenario has been flown, so the spawn, mass change, relaunch restore and action
plumbing are **unverified**. Three app-level tests now pin the release (mass drop,
independent entity, inherited velocity), the input queue (one request,
already-deployed skipped) and the relaunch restore (stage mass, reattachment,
payload despawn); they compile but were not executed.

## Burn-window cue (partial MVP 6.4)

`ManeuverNode::window(now_s, lead_s)` classifies the prediction-relative time as
`Waiting`, `Open`, or `Overdue`, with a caller-supplied ignition lead. A lead
longer than the node time opens the window at the prediction start, and
non-finite or negative inputs return `None`. This is the cue only; physical
execution through propulsion and the assistance controller remain.

Static verification only for this slice: `cargo fmt --check` clean,
`check --tests` clean, and `clippy --lib` unchanged at zero crate warnings.
The three new unit tests compile but were **not executed**.

## Time-warp safety gate (partial MVP 6.5)

`simulation_time` now carries `TimeWarpHazards` (piloting, atmosphere, terrain
proximity, maneuver execution) and `gated_time_acceleration`. Every active
hazard caps the simulation at real time, the first constraint is available for
the HUD through `TimeWarpConstraint::key`, and a non-finite request falls back
to real time instead of entering the clock. The input binding and HUD
explanation remain, and the maneuver flag needs 6.4's execution state.

Static verification only for this slice: `cargo fmt --check` clean,
`check --tests` clean, and `clippy --lib` unchanged at zero crate warnings.
The three new unit tests compile but were **not executed**.

## Maneuver plan value object (partial MVP 6.3)

`trajectory::ManeuverPlan` stores the MVP's single node. Construction rejects a
non-positive or non-finite execution time and a non-finite or negative
magnitude, `node()` exposes it, `predict()` delegates to the patched-conic node
prediction, and the type (with `ManeuverNode` and `ManeuverDirection`) derives
serde for the profile. Map placement, editing, deletion and marker inspection
remain.

Static verification only for this slice: `cargo fmt --check` clean,
`check --tests` clean, and `clippy --lib` unchanged at zero crate warnings.
The three new unit tests compile but were **not executed**.

## Profile persistence (partial MVP 7.1/7.2)

`application/profile_store.rs` encodes and decodes the validated `PlayerProfile`
as RON. Saving writes `profile.ron.tmp`, copies an existing `profile.ron` to
`profile.ron.bak`, then renames the temporary file into place, so a crash leaves
either the old profile or the new one. `load_or_default` uses the backup when
the main file is missing or cannot be decoded and reports
`recovered_from_backup`; a completely absent profile yields the domain default.
A read never deletes or rewrites the corrupt file. Migration is a rejection
today because only one schema version exists; the per-platform directory and
runtime load/save wiring remain. `GameSettings` and `PlayerProfile` also use
`#[serde(default)]`, so a save from the same schema version still loads after a
new field is added; the explicit version check still rejects another schema.

Static verification only for this slice: `cargo fmt --check` clean,
`check --tests` clean, and `clippy --lib` unchanged at zero crate warnings. The
five profile-store tests and the two forward-compatible profile tests compile
but were **not executed**, so the file behavior and decode fallback are
unverified.

## Settings fields (partial MVP 7.3)

`GameSettings` now carries `control_sensitivity` (validated `0.25..=2.0`) and
`pause_on_focus_loss`, both with defaults and serde-default decoding so an older
save still loads. Rebinding persistence, the settings UI, and consuming the
values in input and window handling remain.

Static verification only for this slice: `cargo fmt --check` clean,
`check --tests` clean, and `clippy --lib` unchanged at zero crate warnings. The
new settings tests compile but were **not executed**.

## Remaining

- Task 6.3: map interactions to place, edit and delete a node.
- Task 6.4: burn-window cueing and execution through the command-arbitration
  boundary.
- Task 6.6 still needs marker-geometry and physical-execution regressions; the
  maneuver-prediction regressions now exist.
- No device or visual verification; this change has no presentation surface.
