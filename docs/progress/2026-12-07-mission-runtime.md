# Mission runtime and HUD objective (MVP task 5.3) — 2026-12-07

Scope: one active mission attempt, authoritative measurement intake, terminal
outcome, reward/unlock application, HUD objective row, event-feed feedback and
the debrief record. Mission selection/screens (3.1) and payload deployment (5.4)
remain separate tasks.

## Domain: one attempt

`src/domain/game/mission_run.rs`:

- `MissionRun::start(mission)` owns the definition, a `MissionSnapshot`, elapsed
  flight time and a `MissionRunStatus` (`Active`/`Completed`/`Failed`).
- Measurement methods: `record_altitude`, `record_orbit`,
  `record_payload_deployed`, `record_recovery`, `set_flight_time`. Invalid or
  non-finite inputs are ignored; recovery keeps the first contact.
- `evaluate()` runs the task 5.2 evaluator and transitions `Active → Completed`
  only when every objective passes. `fail()` handles crash/abort. Terminal runs
  are never reopened.
- `record()` builds the `MissionRecord` only after a terminal transition, with
  the mission reward score on success and `0` on failure.

Five tests cover completion + score, failure + zero score, terminal immutability,
invalid flight time/first recovery, and orbit/payload measurements.

## Adapter: runtime and intake

`src/infrastructure/bevy_adapters/rocket/mission.rs`:

- `RocketMissionRuntime` (resource) = catalog + `PlayerProfile` + active
  `MissionRun` + last `MissionEvaluation` + last `MissionRecord`. `with_catalog`
  starts the first unlocked, not-yet-completed mission.
- `init_mission_runtime` (Startup) loads `assets/configs/missions/` and logs a
  warning instead of aborting the mode if the catalog is unavailable.
- `update_mission_system` (FixedUpdate, `RocketSet::Telemetry`, after telemetry)
  feeds:
  - `RocketTelemetry::altitude_msl_m` (ratcheted maximum);
  - `OrbitalElements` while the phase is `Orbit`;
  - the touchdown scorecard (`touchdown_vertical_speed_mps`,
    `touchdown_tilt_deg`, `over_water`);
  - `RocketMissionState::Crashed` → `fail()`.
- On the transition to terminal it builds the record once, pushes completed
  records into the profile, adds the reward parts to `unlocked_parts`, and
  emits one `MissionOutcomeEvent` from the vehicle entity.
- When a terminal run sees `PreLaunch` again (the existing R relaunch path) it
  restarts: the next mission after a completion, the same mission after a
  failure.

`record_payload_deployed` is public but not called: no payload component or
deployment action exists until task 5.4. This is deliberate, not a stubbed
success path.

## Feedback

- `MissionOutcomeEvent { rocket, mission, completed, score }` is registered in
  the fixed composition and consumed by `mission_outcome_feed_system`
  (separate from the main feed to stay inside Bevy's system arity).
- Feed labels: `MISSION COMPLETE: ACHIEVE_ORBIT (+250)` and
  `MISSION FAILED: RECOVER_CAPSULE`; entries also go to the flight recorder.
- HUD `MISSION` section gained an `OBJECTIVE` row:
  `0/1 REACH_SPACE` while active, `COMPLETE +100` on success (success color),
  `FAILED` on failure (danger color), `NONE` without a runtime.

## Tests

Nine new tests: five domain `MissionRun` tests, three adapter tests
(completion/reward/outcome message, crash/failure/no unlock, relaunch restart)
and one HUD formatting test plus one feed-label test.

## Remaining

- Task 5.4: payload component, deployment action, independent satellite orbit,
  then call `record_payload_deployed`.
- Task 3.1: actual briefing/failure/debrief screens; the runtime already exposes
  `last_record` and objective remaining list for them.
- Task 7.1: persist the `PlayerProfile` this runtime currently holds in memory.
