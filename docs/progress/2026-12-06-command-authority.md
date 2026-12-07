# Player command authority (MVP task 2.1) — 2026-12-06

Scope: pure game-domain command ownership. No Bevy system, input binding or
actuator behaviour is wired yet; those are tasks 2.2–2.5.

## Why this exists

`RocketCommands` is currently written by guidance and read by control and
actuation. Direct control, partial assists and autopilot cannot all write it
without depending on ECS schedule order, and a UI or assist must never mutate
`RocketPhysicsState`. The design already requires one arbitration step upstream
of the command buffer (`openspec/changes/spaceflight-game-mvp/design.md`,
"Explicit Command Arbitration").

## What was added

`src/domain/game/command_authority.rs`:

- `CommandAxis` — throttle, pitch, yaw, roll, and body-frame RCS X/Y/Z, with a
  stable index and normalized range (throttle `0..=1`, the rest `-1..=1`).
- `CommandSource` — player, assist, autopilot.
- `FlightControlMode` — the three documented authority modes.
- `CommandProposal` — one source's optional value per axis. An unset axis means
  "hold", not zero.
- `CommandAuthority` — mode, one owner per axis, `set_axis_owner` for partial
  assists, and `arbitrate`.
- `ResolvedCommands` — the winning value and owner per axis.
- `CommandProposalError` — duplicate source, non-finite owner value, owner value
  outside the axis range.

## Ownership policy

| Mode | Player | Assist | Autopilot |
| --- | --- | --- | --- |
| Direct | all axes | ignored | ignored |
| Assisted | throttle, RCS X/Y/Z | pitch, yaw, roll | ignored |
| Autopilot | ignored | ignored | all axes |

`set_axis_owner` can return a single axis (for example roll) to the player
without introducing a fourth mode. Switching mode restores that mode's default
owners, so an override cannot leak across a mode change.

Proposals from non-owners are ignored, not rejected: guidance and assists keep
computing in direct flight, but cannot move the vehicle. Owner values are
validated before they reach control or actuation; actuator deflection, slew,
gimbal and RCS torque limits stay authoritative in `services::actuation`.
An owner that omits an axis leaves it unset, so the consumer holds it instead of
silently mixing in another source.

## Tests

Nine unit tests in the module:

- direct mode ignores assist/autopilot while resolving player commands;
- assisted mode keeps player throttle and RCS translation and takes attitude
  from the assist;
- autopilot owns every axis;
- an owner without a request holds rather than falling back;
- a single axis can be returned to the player;
- mode switches restore default owners;
- duplicate source proposals are rejected;
- an invalid non-owner proposal cannot affect direct flight;
- owner values are range and NaN validated.

`cargo clippy --features dem --all-targets -- -D warnings` passes.

## Next

Task 2.2 adds the per-rocket component and one FixedUpdate arbitration systemahead of `control_system`, converting `ResolvedCommands` into the existing
`RocketCommands` fields. No physical quantity changes here.

## Task 2.2 — FixedUpdate arbitration (same day)

`RocketSet::Arbitration` now sits between `Guidance` and `Control`, and
`command_arbitration_system` is registered there in the fixed chain.

New adapter components (`rocket/components/mod.rs`):

- `RocketCommandAuthority` wraps the domain `CommandAuthority`. It defaults to
  `Autopilot`, so every existing autonomous ascent, entry and landing path is
  bit-identical until the game flow exposes mode selection.
- `FlightCommandInput` carries optional player and assist throttle and target
  attitude. Input wiring is task 2.3; assists are task 2.4.
- `ResolvedFlightCommands` stores the last arbitrated throttle and attitude.

`command_arbitration_system` (`rocket/control.rs`) runs after guidance and
before control. Guidance's `RocketCommands` values are the autopilot proposal;
the system resolves throttle per axis and the target attitude as a group, writes
the winners back to `RocketCommands`, and records them in
`ResolvedFlightCommands`. An owner with no request holds the last resolved value
rather than borrowing guidance's request. Non-finite or out-of-range inputs are
discarded/handled before arbitration. Gimbal and RCS torque commands are still
produced only by `control_system` and clamped by `services::actuation`.

Pitch, yaw and roll share one target attitude, so attitude uses the pitch owner.
All three axes have the same owner in the three default modes; per-axis mixing
belongs to the assist work in task 2.4.

Relaunch resets the authority to autopilot and clears proposals and resolved
values with the rest of the flight state.

Five tests in `rocket/control.rs` cover: autopilot commands unchanged
(throttle bits and quaternion), direct-mode player override, hold-on-no-input,
assisted attitude + player throttle, and a non-finite player throttle discarded
in favour of the held value. The full library suite still passes every existing
ascent, entry, landing and determinism regression; only the seven known
dataset/budget failures remain.

## Task 2.3 — desktop input bindings (partial, same day)

Added `domain/game/flight_bindings.rs`:

- `FlightAction` for the actions that have an authoritative consumer today:
  throttle up/down, pitch up/down, yaw left/right, roll left/right, and the
  flight-mode cycle. Each has a stable id and a player-facing label.

Added `infrastructure/bevy_adapters/rocket/input.rs`:

- `FlightBindings` resource: default keys (`W`/`S` throttle, arrows attitude,
  `Q`/`E` roll, `M` mode), `rebind` that rejects a key already used by another
  action, `key`, and `reset_defaults`.
- `desktop_flight_input_system`: held throttle keys change the player's stored
  throttle at 0.45/s; held attitude keys rotate the player target attitude at
  1.2 rad/s in body axes; `M` cycles direct → assisted → autopilot. It publishes
  player proposals only for axes the authority assigns to the player. It runs in
  `Update` and never writes `RocketCommands` or physics.
- Per-rocket `PlayerFlightState` (throttle, target attitude, initialized flag).
  It seeds from the last resolved command when control changes hands, so direct
  flight does not snap to an identity attitude. Relaunch resets it.

Key choices: `W`/`S` and arrows are free in rocket mode (the rocket camera only
uses digits and `C`), and `M` has no existing binding. The Android panel is
unchanged; direct flight is a desktop path for now.

Six tests cover distinct defaults, duplicate-key rejection and reset, direct
proposals from held keys, autopilot ignoring keys, assisted throttle-only
ownership, and the mode cycle reseeding from the resolved command. A seventh
test covers pause toggling and time-warp up/reset through the binding map.

Pause (`Escape`), camera cycle (`C`) and time-warp up/down/reset (`.`/`,`/`0`)
also go through `FlightBindings`; rocket mode no longer registers the shared
hardcoded time-warp handler. Camera slot keys `1`-`5` stay direct.

Remaining in task 2.3: RCS translation still has no physical consumer; manual
staging, fairing, gear and parachute actions do not exist; the rebinding UI and
persistence belong to task 7.3.

## Task 2.4 — assist proposals (partial, same day)

`rocket/assist.rs` adds `FlightAssistConfig` (stability, ascent, landing; all
on by default) and `flight_assist_system`. The system runs in the Arbitration
set before arbitration and publishes only `FlightCommandInput.assist_target_attitude`:

- Launch/Ascent with the ascent assist on → the current guidance attitude.
- PoweredDescent/UnpoweredDescent/Landing with the landing assist on → the
  current terminal guidance attitude.
- Otherwise with stability on → the current body attitude, which damps rates.
- Direct and autopilot modes clear the proposal; a disabled phase assist falls
  back to stability.

Because it is a proposal, assisted mode keeps the player's throttle and RCS
translation (the 2.1 policy) and every actuator limit still runs in
`services::actuation`. The maneuver assist is not implemented: there is no
maneuver-node guidance law until task 6.

Five tests cover ascent, landing, stability, direct/autopilot clearing, and the
disabled-assist fallback. Relaunch resets the assist configuration.

## Task 2.5 — command-boundary tests (same day)

- `direct_commands_survive_a_prior_guidance_writer` (`rocket/control.rs`) runs a
  guidance-style command writer and arbitration in one chained schedule, then
  asserts the direct player throttle and attitude are the ones control would
  consume.
- The assisted arbitration and assist tests prove attitude comes from the assist
  while throttle and RCS translation stay player-owned.
- `autopilot_reports_an_unavailable_player_input` (`rocket/input.rs`) proves a
  bound control the current authority cannot execute emits
  `FlightControlRejected { reason: NotPlayerOwned { owner } }` instead of being
  silently ignored. Rocket mode registers the message for the HUD to render.
- Actuator limits keep their existing proof in
  `terminal_gimbal_torque_uses_slewed_throttle_without_rcs` and the actuation
  suite; arbitration never bypasses control/actuation.

Capability gating for deployable actions is deferred because those actions do
not exist yet; the rejection type is ready for the reason variants they add.

## Task 3.2 — HUD command owner (partial, same day)

The rocket HUD left panel gained a `CONTROL` row (`HudField::CommandOwner`).
`update_rocket_hud_system` reads the per-rocket `RocketCommandAuthority` and
renders `MODE · OWNER` (`DIRECT · PLAYER`, `ASSISTED · ASSIST`,
`AUTOPILOT · AUTOPILOT`).

`collect_flight_control_feedback_system` latches the newest
`FlightControlRejected` before the HUD writer. For 2.5 s the row becomes
`MODE · ACTION BLOCKED (owner)` in the warning color, so pressing a control the
current authority cannot execute produces a visible reason instead of a silent
no-op. A stale rejection clears back to the owner text.

Vehicle, warning and event rows already existed. The objective field is not
fabricated: it needs the mission definitions from task 5.

## Task 3.3 — rebindable camera selection (same day)

Chase, cockpit, orbital, surface and free cameras were already implemented with
frame-rate-independent transitions and ground-clearance handling
(`update_rocket_camera_keeps_clearance_through_mode_transitions`). The five slot
keys were the only hardcoded camera controls left.

They are now `FlightAction::CameraChase`…`CameraFree` with defaults `1`–`5`,
alongside the bindable `CycleCamera` (`C`) cycle. `handle_rocket_camera_input`
resolves a direct mode first, then the cycle, so rebinding a slot changes what
the player presses. `camera_slot_bindings_select_each_mode` covers all five.
Touch drag/pinch camera input is unchanged.

## Task 3.4 — deployment and recovery feedback (same day)

The HUD event feed already covered staging, fairing jettison, touchdown/crash,
splashdown, blackout edges, ignition/cutoff and phase changes. Two deployment
transitions were only in `info!` logs:

- `ParachuteDeployedEvent { rocket, canopy }` is emitted when the drogue or main
  canopy reaches its deployed state and the feed prints `DROGUE DEPLOYED` /
  `MAIN PARACHUTE DEPLOYED`.
- `LandingGearDeployedEvent { rocket }` is emitted when the legs reach their
  extended state and the feed prints `LANDING GEAR DEPLOYED`.

Both are registered in the fixed and interactive plugin compositions, recorded
in the per-vehicle flight recorder, and covered by
`deployment_events_reach_the_hud_feed`. Invalid-action feedback is the 3.2
control-row `BLOCKED` line; the fast retry path is the existing `R` relaunch
transaction (`relaunch_restores_fresh_rotating_pad_state`).
