## 1. MVP Foundations

- [x] 1.1 Complete and validate the separate precision Earth-orbit insertion change before building map-dependent gameplay.

  `precision-earth-orbit-mission` is archived (2026-08-27) with all 9 tasks
  complete and its `precision-orbit-insertion` and `analytic-orbit-markers`
  capabilities synced into the main specs. No dependent work remains.
- [x] 1.2 Define pure, serializable MVP part, vehicle-draft, player-profile, mission, objective, and reward value objects with explicit units and validation errors.

  New pure `domain/game` module: `parts.rs` (`PartId`, `PartCategory`,
  `PartDef`, `EnginePartSpec`, `PartCatalog`, validation errors),
  `vehicle_draft.rs` (`VehicleDraft`, stage grouping, collected
  `DraftValidationError` diagnostics), `mission.rs` (`MissionId`, `Objective`,
  `Reward`, `MissionDef`, `MissionRecord`, debrief summaries), and `profile.rs`
  (`GameSettings`, versioned `PlayerProfile`). All derive serde and carry
  explicit SI units and typed errors. 18 deterministic unit tests pass.
- [x] 1.3 Extend the existing RON-backed catalog with a bounded unlocked part catalog and compile valid player drafts into the authoritative `VehicleDef`.

  Added `assets/configs/parts/mvp_parts.ron` (engine, tank, capsule, payload,
  separator, fairing, landing legs), `application/part_catalog.rs`
  (`load_default_part_catalog`, fail-fast RON loading), and
  `application/vehicle_assembly.rs` (`compile_draft`). Compilation groups the
  draft into stages, derives per-stage dry/propellant mass, dimensions, engine
  stations, landing gear, and fairing, marks the result `Representative`, and
  runs `VehicleDef::validate` before returning. `VehicleDef` remains the sole
  flight-configuration authority.
- [x] 1.4 Add deterministic unit tests for draft validation, stack compatibility, mass/stage derivation, and invalid-build diagnostics.

  `vehicle_assembly` tests cover single-stage mass/geometry derivation,
  two-stage bottom-to-top ordering with gear, `to_domain` parity against
  `Rocket::total_mass_kg`, invalid-draft rejection, and locked-part rejection.
  `part_catalog` tests assert the shipped catalog loads and validates; the
  earlier `domain/game` tests cover stack compatibility and diagnostics.
- [x] 1.5 Add rocket-mode game-flow state composition for title, profile, assembly, briefing, flight, pause, and debrief without registering it in normal or craft modes.

  Added `rocket/game_flow.rs` with the `RocketGameFlow` Bevy state (Title,
  Profile, Assembly, Briefing, Flight, Pause, Debrief; default Title) and
  `RocketGameFlowPlugin`, registered only by `RocketModePlugin`. Tests cover
  default initialization and transitions; normal and craft modes are unchanged
  (all three bounded startup smoke runs exit 0, and the shared-epoch mode test
  still passes).

## 2. Player Command Authority

- [x] 2.1 Define direct, assisted, and autopilot command-ownership state and per-axis input/assist/autopilot proposals.

  Added `domain/game/command_authority.rs`: `FlightControlMode` (`Direct`,
  `Assisted`, `Autopilot`), seven `CommandAxis` values, `CommandSource`
  (`Player`, `Assist`, `Autopilot`), per-source `CommandProposal` values, and
  `CommandAuthority::arbitrate`, which resolves exactly one owner per axis. The
  mode policies are: direct = player owns all; assisted = player keeps throttle
  and RCS translation while the assist owns pitch/yaw/roll, with
  `set_axis_owner` for partial assists; autopilot = guidance owns all. Proposals
  from non-owners are ignored, owner values are range/NaN validated, and an
  owner that omits an axis holds it rather than falling back to another source.
  Nine unit tests cover the policies, overrides, mode switching, duplicate
  sources, and invalid values. Actuator limits remain in `services::actuation`;
  the FixedUpdate arbitration system is task 2.2.
- [x] 2.2 Add explicit FixedUpdate command arbitration ahead of the existing control and actuation systems.

  Added `RocketSet::Arbitration` between `Guidance` and `Control` and registered
  `command_arbitration_system` in the fixed chain. Each rocket now carries
  `RocketCommandAuthority` (defaults to autopilot, so autonomous ascent, entry
  and landing are bit-identical), `FlightCommandInput` (player/assist throttle
  and target-attitude proposals), and `ResolvedFlightCommands` (the last
  arbitrated value, so a player/assist-owned axis with no request holds instead
  of borrowing guidance). Guidance still writes `RocketCommands`; arbitration
  treats that as the autopilot proposal, resolves throttle and the target
  attitude through the 2.1 authority, and leaves gimbal/RCS torque to
  `control_system` and `services::actuation`. Relaunch resets the authority,
  proposals and resolved values. Five control-system tests cover unchanged
  autopilot commands, direct override, hold-on-no-input, assisted split, and a
  discarded non-finite throttle; the full suite's ascent/entry/determinism
  regressions still pass.
- [ ] 2.3 Implement desktop input bindings and rebinding/settings for throttle, attitude, RCS, staging, deployables, pause, cameras, and safe time warp.

  Partial: added `domain/game/flight_bindings.rs` (`FlightAction` vocabulary and
  stable ids) and `rocket/input.rs` (`FlightBindings` resource with default
  keys, duplicate-key-rejecting `rebind`, and `reset_defaults`;
  `desktop_flight_input_system` turns held keys into player throttle and
  target-attitude proposals and cycles direct/assisted/autopilot with `M`).
  Per-rocket `PlayerFlightState` seeds from the resolved command when control
  changes hands, so direct flight does not snap to a stale identity target.
  Six input tests cover defaults, rebinding conflicts/reset, direct proposals,
  autopilot ignoring keys, assisted throttle-only ownership, and the mode cycle.
  Pause (`Escape`), camera cycle (`C`) and time-warp up/down/reset
  (`.`/`,`/`0`) now also go through the same rebindable map; camera slot keys
  `1`-`5` were later moved into that map with task 3.3. Still open: RCS
  translation has no physical consumer
  yet; manual staging, fairing, gear and parachute actions do not exist; the
  rebinding UI and persistence belong to task 7.3.
- [ ] 2.4 Add stability, maneuver, ascent, and landing assists that use the command-arbitration boundary rather than writing physical state.

  Partial: added `rocket/assist.rs` with per-rocket `FlightAssistConfig`
  (stability/ascent/landing flags, all on by default) and
  `flight_assist_system`, which runs in the Arbitration set before the
  arbitration system. In assisted flight it publishes an assist target
  attitude: the current ascent target during Launch/Ascent, the active terminal
  target during PoweredDescent/UnpoweredDescent/Landing, and the current body
  attitude for stability elsewhere. Direct and autopilot clear the proposal; a
  disabled phase assist falls back to stability. It writes only a proposal, so
  throttle/RCS remain player-owned and actuator limits stay authoritative. Five
  tests cover the ascent, landing and stability targets plus direct/autopilot
  clearing and the disabled-assist fallback. The maneuver assist remains blocked
  on maneuver nodes (task 6); no separate maneuver guidance law exists yet.
- [x] 2.5 Add focused tests proving direct commands survive guidance, assists preserve player-owned axes, unavailable actions are rejected, and actuator limits still apply.

  Covered by focused tests: `direct_commands_survive_a_prior_guidance_writer`
  runs a guidance-style writer and arbitration in one chain and proves the
  player's direct throttle/attitude win; the assisted arbitration and assist
  tests prove the assist takes attitude while throttle and RCS stay
  player-owned; `autopilot_reports_an_unavailable_player_input` proves a bound
  control the active authority cannot execute emits a typed
  `FlightControlRejected { NotPlayerOwned }` instead of being silently ignored
  (`terminal_gimbal_torque_uses_slewed_throttle_without_rcs` and the actuation
  suite keep proving deflection/slew limits). Capability gating for deployable
  actions has no action to gate yet; it arrives with those gameplay systems.

## 3. Flight Presentation And Game Flow

- [ ] 3.1 Build title/profile, vehicle-selection, mission-briefing, pause, failure, and debrief screens within rocket mode.
- [x] 3.2 Consolidate existing authoritative telemetry into a responsive flight HUD showing vehicle, objective, command-owner, warning, and event state.

  The left panel has a `CONTROL` row that reads the per-rocket
  `RocketCommandAuthority` and shows the mode and owner (`DIRECT · PLAYER`,
  `ASSISTED · ASSIST`, `AUTOPILOT · AUTOPILOT`). A fresh
  `FlightControlRejected` replaces it for 2.5 s with
  `MODE · ACTION BLOCKED (owner)` in the warning color. Vehicle, warning and
  event rows already existed. The `MISSION` section now has an `OBJECTIVE` row
  fed by `RocketMissionRuntime` (`0/1 REACH_SPACE`, `COMPLETE +100`, `FAILED`),
  so the objective state is authoritative instead of a placeholder.
- [x] 3.3 Integrate existing chase, cockpit, orbital, and free-look cameras into player-selectable game controls and camera transitions.

  The existing chase, cockpit, orbital, surface and free modes already had
  frame-rate-independent transitions and clearance handling
  (`update_rocket_camera_keeps_clearance_through_mode_transitions`). Every mode
  is now a `FlightAction` (`CameraChase`…`CameraFree`, defaults `1`–`5`) plus
  `CycleCamera` on `C`, so the slots are rebindable like the rest of the flight
  controls. New `camera_slot_bindings_select_each_mode` proves each binding
  requests its mode; touch drag/pinch camera input is unchanged.
- [x] 3.4 Add clear staging, deployment, impact, recovery, and invalid-action feedback with a fast mission retry path.

  The HUD event feed now covers every flight transition: staging
  (`STAGE SEPARATED`, ignition/cutoff), deployment (`FAIRING JETTISONED`, plus
  new `DROGUE DEPLOYED`, `MAIN PARACHUTE DEPLOYED`, `LANDING GEAR DEPLOYED`
  messages emitted by the entry/contact systems), impact (`TOUCHDOWN`,
  `CRASH`), recovery (`SPLASHDOWN`), blackout edges and mission-phase changes.
  Invalid actions show the control-row `BLOCKED` reason from task 3.2. `R`
  queues the existing relaunch transaction, which refuels, resets state and
  restores the rotating pad (`relaunch_restores_fresh_rotating_pad_state`).
  New `deployment_events_reach_the_hud_feed` covers the added messages.
- [ ] 3.5 Add desktop UI/input smoke coverage for each game-flow transition and verify default/craft modes do not compose game UI.

## 4. Vehicle Assembly Vertical Slice

- [ ] 4.1 Implement the assembly screen with a small unlocked stack-part palette, selection, placement, removal, naming, duplication, and deletion.
- [ ] 4.2 Implement configuration-driven 3D preview mesh generation so MVP builds are not rendered as a Falcon-9-only layout.
- [ ] 4.3 Display derived mass, thrust-to-weight, staged delta-v, validation diagnostics, and staging order from the authoritative vehicle definition.
- [ ] 4.4 Launch the selected validated build through the existing spawn/physics path and confirm spawned properties match its preview.
- [ ] 4.5 Add domain and Bevy integration tests for assemble-preview-launch parity.

## 5. Mission And Progression Loop

- [x] 5.1 Define data-driven Earth MVP missions and progression prerequisites: reach space, safe low Earth orbit, satellite deployment, and capsule recovery.

  Added `assets/configs/missions/mvp_missions.ron` with the four-mission linear
  chain (`reach_space` → `achieve_orbit` → `deploy_satellite` →
  `recover_capsule`), progressive `allowed_parts`, scores and next-mission part
  unlocks. `domain/game/mission_catalog.rs` validates uniqueness, definitions
  and earlier-only prerequisites and exposes `is_unlocked`/`available`.
  `application/mission_catalog.rs` loads the RON through the shipped-asset
  policy with fail-fast errors. Six tests cover the order/unlocks, invalid
  catalogs, part consistency and the four objective shapes. Evaluation is task
  5.2; runtime wiring is 5.3.
- [x] 5.2 Implement pure objective evaluators from authoritative rocket, orbital, payload, terrain-contact, and recovery events.

  `domain/game/mission_evaluation.rs` adds `MissionSnapshot` (highest finite
  altitude, optional authoritative orbit, payload-deployed flag, first recovery
  outcome), `evaluate_objective`, and `evaluate_mission`. Every objective is
  evaluated from measurements the adapters own; the module has no Bevy state or
  IO. Non-finite altitude, orbit or touchdown values never satisfy an objective.
  `MissionEvaluation::complete` requires every objective and `remaining` lists
  the outstanding ones. Six tests cover altitude ratcheting and NaN rejection,
  inclusive orbit bands and period, payload-with-orbit, signed touchdown speed
  and tilt limits, and multi-objective completion. ECS/event wiring is task 5.3.
- [x] 5.3 Wire mission events to objective updates, rewards, unlocks, HUD state, failure conclusion, and debrief metrics.

  `domain/game/mission_run.rs` owns one attempt: measurements, terminal
  `Completed`/`Failed` status, reward score and the `MissionRecord`.
  `infrastructure/.../rocket/mission.rs` adds the `RocketMissionRuntime`
  resource (catalog + `PlayerProfile` + active run + last evaluation/record).
  `update_mission_system` runs in `RocketSet::Telemetry` after
  telemetry/orbital/contact writes: it feeds altitude, orbit while `Orbit`,
  touchdown speed/tilt and crash state, applies the reward to the profile only
  on completion, emits one `MissionOutcomeEvent`, and restarts the attempt when
  the vehicle returns to `PreLaunch` after R. Completed missions are the only
  records pushed to the profile, so a failed attempt cannot unlock the next
  prerequisite. The HUD `MISSION/OBJECTIVE` row and event feed
  (`MISSION COMPLETE`/`MISSION FAILED`) read that runtime; the terminal record
  is the debrief data source. Payload deployment is not wired yet because the
  payload component/action is task 5.4; the runtime exposes
  `record_payload_deployed` for it. Three adapter tests plus the domain run
  tests cover completion, reward, failure, restart and the outcome message.
- [ ] 5.4 Add a payload component, deployment action, independent orbital-state handoff, and accepted-orbit evaluation for the satellite mission.

  Partial: `rocket_dynamics::released_payload_state` computes the independent
  handoff state, and the adapter now carries the compiled payload mass
  (`VehicleDef::payload_mass_kg`) into an `AttachedPayload` component. The
  `DeployPayload` action queues a request; the fixed-step system spawns an
  independent payload entity with the same gravity/integration components as
  debris, subtracts the payload from the active stage dry mass, marks the
  parent `PayloadDeployed`, records the mission objective, and a relaunch
  restores the mass and despawns released payloads. The objective's accepted
  orbit band is the existing domain evaluation. Implementation is static-only:
  no scenario has been flown, so the spawn/mass/relaunch behavior is unverified.
- [ ] 5.5 Add deterministic success/failure tests for all four missions and an end-to-end headless Earth vertical-slice harness.

## 6. Orbital Planning And Execution

- [ ] 6.1 Complete a dedicated orbital-map presentation using the existing f64 predictor, analytic apsis markers, impact display, and authoritative telemetry.
- [x] 6.2 Define one maneuver-node value object and a pure patched-conic post-burn prediction calculation with validation for unavailable trajectories.

  `trajectory::ManeuverNode` carries the execution time, one of the six
  directions, and the magnitude. `resolve_delta_v_mps` builds the body-relative
  prograde, retrograde, normal, anti-normal, radial-in, and radial-out axes and
  returns `None` when the normal frame is undefined.
  `predict_patched_conics_with_node` resolves at the exact burn state and reuses
  the impulse loop; an unavailable direction is
  `ManeuverPredictionError::UnavailableDirection`. `GravityBody` can now carry a
  frame velocity, so body-relative directions stay correct in a heliocentric
  prediction. Five tests cover the six directions, a moving body, the
  radial-state rejection, the post-burn velocity, and invalid/horizon inputs.
- [ ] 6.3 Add map interactions to place, edit, delete, and inspect one prograde, retrograde, normal, anti-normal, radial-in, or radial-out maneuver.

  Partial: `trajectory::ManeuverPlan` stores the MVP's single node, rejects an
  invalid node at construction, serializes through RON for the profile, and
  predicts through `predict_patched_conics_with_node`. The map interactions and
  marker inspection remain.
- [ ] 6.4 Add burn-window cueing and maneuver assistance that produces physical commands through the command-arbitration pipeline.

  Partial: `ManeuverNode::window(now_s, lead_s)` classifies the current time as
  waiting, open, or overdue with a caller-supplied ignition lead and returns
  `None` for invalid times. Physical execution through propulsion and the
  assistance controller remain.
- [ ] 6.5 Gate time warp by command ownership, atmospheric/terrain risk, and active maneuver execution; explain enforced limits in the HUD.

  Partial: `simulation_time` now carries `TimeWarpHazards` (piloting,
  atmosphere, terrain proximity, maneuver execution) and
  `gated_time_acceleration`, which caps every active hazard at real time and
  reports the first constraint through `TimeWarpConstraint::key`. The input
  binding and HUD explanation remain, and the maneuver flag needs 6.4's
  execution state.
- [ ] 6.6 Add f64 domain regressions for maneuver predictions, marker geometry, unsafe impact handling, and physical maneuver execution.

## 7. Persistence, Accessibility, And Release Quality

- [ ] 7.1 Implement versioned local RON profile persistence for settings, unlocked parts, mission history, and vehicle drafts with atomic writes and backup recovery.

  Partial: `application/profile_store.rs` encodes/decodes the validated
  `PlayerProfile` and writes it through a temporary file plus rename, keeping
  the previous file as `profile.ron.bak`. `load_or_default` falls back to the
  backup and reports `recovered_from_backup`; a missing profile yields the
  domain default. The per-platform directory choice and runtime load/save
  wiring remain.
- [ ] 7.2 Add profile migration/default initialization and corrupt-save recovery tests.

  Partial: missing-profile default initialization and corrupt-main/backup
  recovery are implemented and have tests. `GameSettings` and `PlayerProfile`
  decode missing fields from their defaults, so adding a setting later does not
  break saves written within the same schema version. Migration is a rejection
  today because only one version exists; a real migration path still needs a
  second version.
- [ ] 7.3 Add control sensitivity, rebinding, pause, UI-scale, and motion-reduction settings; persist and validate them.

  Partial: `GameSettings` now carries `control_sensitivity` (validated
  `0.25..=2.0`) and `pause_on_focus_loss` with defaults, serde-default decoding,
  and validation. Rebinding persistence, the settings UI, and consuming the
  values in input and window handling remain.
- [ ] 7.4 Add the MVP's minimal visual/audio feedback assets for engines, staging, warnings, deployment, impact, and mission results without affecting simulation authority.
- [ ] 7.5 Add user-facing onboarding that teaches assembly, direct/assisted flight, staging, map use, recovery, and restart behavior across the four missions.
- [ ] 7.6 Run `cargo fmt --check`, `cargo check`, `cargo clippy`, `cargo test`, release build, and automated rocket/default/craft-mode smoke runs; document known MVP physics and gameplay limitations.
