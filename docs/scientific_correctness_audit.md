# Scientific Correctness Audit

A separate track from the planetary-realism programme. That programme is closed
at 45/45 verified tasks; this document records questions about **physics,
frames, and data provenance** rather than visual quality. Nothing here reopens
a roadmap task.

**Method.** Each item is answered by reading the authoritative implementation
and its tests, then naming what is proven and what is not. A change is made only
when the defect is concrete. A fix may not silently move a committed flight
baseline: either it leaves all three fixtures unchanged, or the affected fixture
is re-recorded through the documented reviewed workflow and the reason is
recorded here. Status follows the project rule: `IMPLEMENTED` means code plus at
least one test, not runtime-verified flight.

| ID | Question | Verdict |
| --- | --- | --- |
| SC-01 | Retro-propulsion effectiveness is applied during a powered ascent | **DEFECT — fixed, IMPLEMENTED** |
| SC-02 | Frame handedness across the ICRF / solar / IAU / terrain boundaries | **AUDITED — no defect; residual risk recorded** |
| SC-03 | Aerodynamic axes, angle-of-attack sign, and center of pressure | **FIXED — body axes defined; coefficients named by axis; lateral slopes equalised; retrograde 180° normal-force fold; CP comment corrected** |
| SC-04 | Per-thruster RCS allocation | **VERIFIED for nominal ascent/insertion — representative thruster set, allocation, failure, minimum impulse, propellant draw; recovery coast RCS-only, saturation-aware coast law draws ~360 kg on the current profile, atmospheric attitude grid-fin controlled; landing verified separately** |
| SC-05 | Closed-loop orbit insertion | **FIXED — apoapsis-targeted cutoff, one circularization burn, verified in flight; nominal plane error 0.0014°; square-law ascent plane steering closes full 28.5° and 60° off-nominal launches at 0.0013° / 0.0286° error with no plane burn; insertion plane trim pre-slew/hold/latch remains the fallback; 100 m deadband latch measured** |
| SC-06 | Falcon 9 data coherence and provenance | **FIXED — public Block 5 masses; dated Falcon User's Guide (v8, March 2025) source byte pinned by SHA-256; stage mass splits/engine stations/reserve remain explicitly Representative** |
| SC-07 | WGS-84 geodetic vs geocentric latitude | **FIXED — insertion targeting; recorded ENU residual refuted (ellipsoid-normal local tangent verified)** |
| SC-08 | Orbital inclination measured from the geometric pole instead of the rotation axis | **DEFECT — fixed; one baseline regenerated** |
| SC-79 | Entry/recovery guidance alignment, corridor wiring, terminal alignment, splashdown semantics, insertion deadband/plane change, ascent plane steering, datum-consistent payload tiles, fixtures and provenance | **IMPLEMENTED — 1625 passed, 0 failed, 3 ignored; current sweep 7/25 Landed with 505.2 kg centre reserve, peaks 10.07 g / 251.2 kPa; full off-nominal launches-to-orbit flown (28.498681° and 59.971447° with ascent steering, no plane burns); datasets complete; source/architectural limits recorded** |

---

## SC-01 — Retro-propulsion during ascent

**Defect.** `compute_retro_propulsion` set the thrust multiplier from two
conditions only: Mach ≥ `retro_propulsion_mach_threshold` and a running core
stage. The multiplier is consumed by `propulsion_thrust`, which scales both core
and booster thrust. A vehicle climbing through Mach with its engines running
therefore lost thrust to a base-pressure correlation that only exists when the
exhaust faces the oncoming flow.

With the Earth defaults (threshold 1.2, coefficient 0.1) the loss grows with
Mach: 0.92 at Mach 2, 0.82 at Mach 3, 0.62 at Mach 5, bottoming at 0.50 once the
Mach-excess cap is reached. Every Falcon 9 ascent passes Mach 1.2 with the first
stage still burning, so the committed ascent trajectory was flying with reduced
thrust.

**Fix.** `retro_propulsion_plume_faces_freestream(thrust, relative_velocity)` is
a new pure-domain predicate in `src/domain/services/entry_physics.rs`. The
adapter now builds the thrust in the inertial frame
(`orientation * stage_thrust_body(..)`) and applies the correlation only when
`thrust · v_air_relative < 0`. An ascending burn, a thrusting dive, and a plume
perpendicular to the flow all keep multiplier 1.0; a retro or landing burn
applies the correlation as before.

**Tests.**
- Domain: five cases on the predicate (ascent, retro burn, perpendicular,
  zero thrust, zero velocity).
- ECS: three tests in `rocket/entry.rs` that run the real system — supersonic
  ascent keeps 1.0, a supersonic retro burn gets exactly
  `retro_propulsion_effectiveness`, subsonic flight keeps 1.0.

**Baselines unchanged.** The three committed flight-parameter baselines run a
minimal harness that never inserts `EntryPhysicsConfig` or
`RetroPropulsionEffect`, so neither the old nor the new multiplier was part of
those recordings. Those regression tests still pass without regenerating a
baseline.

**Runtime A/B (headless).** `headless_scenario --vehicle falcon9 --site
starbase --steps 7680` flies the real fixed pipeline for 120 s. The fixed build
reaches 4.817 km/s at 187.4 km; a temporary build with the pre-fix gate reaches
2.807 km/s at 190.7 km. Thrust at Mach 3 is 8,097 kN fixed versus 6,658 kN
pre-fix — exactly the 0.82 correlation factor — and the lost acceleration also
delays Mach growth and staging, so the gap compounds. Restoring the gate
reproduced the fixed artifact bit for bit.

**Residuals.**
- No runtime flight measurement is possible in this session (rocket mode leaves
  the pad only on a Space press and there is no input injection), so this is
  `IMPLEMENTED`, not `VERIFIED`. The unit and system tests are the evidence.
- `MIN_RETRO_EFFECTIVENESS = 0.1` is unreachable with the default
  `base_pressure_coefficient = 0.1` and `MAX_RETRO_MACH_EXCESS = 5.0`; the
  lowest value is 0.5. The clamp comment ("never loses more than 90 %") only
  holds for a coefficient of at least 0.18. Left as is: recalibration is a
  data/config decision, not a code change.

## SC-02 — Frame handedness

**Design as found.** Three improper maps are deliberate and tested:
`icrf_j2000_to_solar_inertial` has determinant −1 and maps `x × y = −z`
(`icrf_to_solar_inertial_is_an_improper_transform`); the terrain↔IAU axis swap
`(x, z, y)` is an odd permutation, hence also improper (its round trip is
tested); the IAU orientation between them is proper. The composition is
therefore a proper rotation, which the comment on
`body_fixed_to_planet_inertial_rotation` states explicitly.

Pseudovectors that cross a reflection are negated at the crossing:
`surface_velocity_in_planet_inertial` negates the ICRF angular velocity before
the solar mapping. A consequence of the reflected IAU boundary is that the
terrain-frame angular velocity points along **−north**; `planet_inertial_spin_axis`
returns the *geometric* pole instead, which is why
`planet_inertial_enu_basis` builds east as `up × spin` and says so in its doc
comment. Orbital elements are evaluated in the composed planet-inertial frame,
where cross products and the standard right-hand rule apply.

**Verdict.** No defect found. Every consumer of angular velocity in the solar
frame goes through the negating helper.

**Residual risk.** The simulated universe is a mirror image of the physical
one. All internal physics is consistent, but any future import of a signed
pseudovector (a magnetic-field vector, a published angular-momentum direction, a
mirrored texture) must cross the same reflection or it will have the wrong sign.
No test asserts `det(body_fixed → planet_inertial) = +1`, and the only external
azimuth check is the pinned SPICE launch-site case.

**The risk materialized.** Orbital inclination was measured about the geometric
pole, which is antiparallel to the rotation axis in this frame. See SC-08.

**Display-boundary correction (2026-12-18).** The presentation now reflects
each Core3d view horizontally once after tonemapping and before UI
compositing/upscaling (`rendering::display_flip`). Physics, mesh winding,
culling, lighting and Core2d UI remain unmodified. This fixes the mirrored
display mathematically; on-device visual verification is still required because
the hosts used here have no display or adb.

## SC-03 — Aerodynamic axes and center of pressure

**Model as found.** Body `+Y` is longitudinal. The X-plane flow angle is
`atan2(−v_x, v_y)`, the Z-plane flow angle is `asin(v_z / |v|)`, drag opposes the
velocity with one constant `Cd = 0.3` for either end of the airframe, the normal
force is the component of body `+X` perpendicular to the flow scaled by
`1.5·α_x`, and the side force is `lift_dir × v̂` scaled by `−0.8·β_z`. Each force
therefore opposes the lateral flow component in its own plane, which the
mirrored-force test pins.

**Defect 1 — the lateral axes were undefined.** The module comment said the side
force "completes that basis toward body `+Z`" while the sideslip function called
`+Z` "right". Neither `+X` nor `+Z` had a stated relationship to the vehicle or
to the frame built at spawn, so "lift" and "side force" were labels that could
not be checked against the body frame; only the restoring direction was proven.

**Fix 1.** The authoritative body basis now lives in
`rocket_dynamics::orientation_from_up_and_heading` and its module conventions:
`+Y` longitudinal (tail-to-nose, thrust and roll), `+X`/`+Z` the two lateral
axes with `X × Y = Z`; at spawn `+Y` is the pad normal and `+Z` the heading hint.
The airframe is axisymmetric and roll is unanchored in coast, so neither lateral
axis is a physical landmark. The aerodynamic model now names its quantities by
axis: the X-plane flow angle `α_x` drives the `+X` normal force `Cn_x`, and the
Z-plane flow angle `β_z` drives the `+Z` side force `Cn_z`. `angle_of_sideslip`
no longer claims `+Z` is "right". The module comment states the per-axis
convention explicitly.

**Defect 2 — the static-margin comment had the wrong sign.**
`center_of_pressure_m` returns `+0.25·height` along the longitudinal axis —
nose-ward of the geometric centre — while the modelled center of mass is
fuel-weighted aft. That is a **destabilizing** static margin, which is realistic
for a launch vehicle, but the comment claimed it "leaves static margin for the
controller". The comment now says the torque destabilizes the pitch/yaw axes and
the controller must actively stabilize them; a new test pins
`cop.y > com.y` for a fueled vehicle.

**Resolved — equal lateral slopes.** The coefficients used to apply `1.5·α_x` to
the X plane and `−0.8·β_z` to the Z plane. For an axisymmetric body with no fins
that anisotropy was arbitrary: roll about `+Y` is not anchored during coast, so
the same world-relative flow could rotate between the two planes and the model
was not roll-invariant. Both planes now use the common
`LATERAL_NORMAL_FORCE_SLOPE_PER_RAD = 1.5` (only the sign convention differs),
retaining the validated pitch-plane magnitude. A domain test pins equal
coefficient and force magnitudes for the same flow angle rotated 90° about the
longitudinal axis. The three committed baselines are unchanged: the gravity-turn
harness is pitch-plane only, so the yaw slope was unexercised there. The real 3D
Falcon 9 flight is also essentially unchanged (accepted orbit
201.1745 → 201.1783 × 199.9722 → 199.9759 km, final mass 23,858.333 →
23,858.331 kg), which confirms the nominal ascent is pitch-plane dominated; the
value of the change is roll invariance for off-nominal/3D flow, not a
trajectory improvement. No fixture was re-recorded.

**Residual — telemetry labels.** The presentation layer already names
`roll_rate = ω_y`, `pitch_rate = ω_x`, `yaw_rate = ω_z`, so the pitch-plane flow
is the Y-Z (Z) component. `telemetry.rs` nevertheless fills
`angle_of_attack_deg` from the X-plane function and `sideslip_angle_deg` from the
Z-plane function. That changes only the reported channels, not the force model,
but `simulation_analysis` consumes `angle_of_attack_rad` for its maximum-AoA
summary; correcting the mapping needs a deliberate review rather than a silent
swap.

**Not changed.** The center-of-pressure position itself is unchanged: moving it
would change the aerodynamic torque and the three committed baselines.

**Defect 3 — the small-angle normal-force law was applied at 180° (fixed
2026-11-12).** `angle_of_attack` reports the signed angle from body `+Y`, so an
engines-first booster — the recovery stage's `EntryDescent` attitude — has
`α ≈ ±π`. The coefficient `Cn_x = 1.5·α_x` then commanded a lateral force about
`π` times the small-angle value on a perfectly axial flow, along the arbitrary
body `+X` direction. The Z side force used `lift_dir × v̂`, whose sign also
reverses for retrograde flow. In other words, the recovery entry was not the
zero-lift body the guidance assumed.

The fix folds the X-plane angle to the windward body end
(`folded_normal_flow_angle`): it is identical for `|α| ≤ 90°` and continuous at
±90°, so prograde flight is bit-for-bit unchanged, while a 180° axial flow maps
to zero. `side_force_body` now uses the nose-ward axial unit for its cross
product, so retrograde sideslip is restored instead of augmented. New domain
tests pin zero lateral force at retrograde axial flow, restoring force in both
lateral planes, and the unchanged prograde slope. The three committed baselines
pass unchanged because the gravity-turn ascent never enters the folded branch.

Measured on the committed 5,400 s Starbase profile: the recovery stage now holds
`α ≈ 179.7°` (0.3° from axial) with body rate `≈ 0` through the dynamic-pressure
rise that peaks at 870 kPa, and publishes one crash at T+501.078 s (652.94 m/s
vertical, 379.59 m/s lateral, 26.82° tilt, 710.88 km short, 0 kg propellant).
The previously recorded T+597.062 s crash (325.82 m/s, 745.71 km short) was
cushioned by the spurious `π·slope` lateral force; the corrected model is
steeper and faster. The remaining recovery failure is propellant/entry energy,
not a tumble.

**Defect 4 — the axial drag coefficient ignored the windward end (fixed
2026-11-12).** `drag_force_body` used one constant `Cd = 0.3` regardless of which
end of the airframe faced the flow. A booster entering engines-first does not
present its pointed nose; it presents the blunt base — engine section and, on a
recoverable stage, the entry heat shield. A flat-faced blunt body in the
supersonic regime carries `Cd ≈ 1.0–1.2` on its frontal area (Hoerner-style
flat-face cylinder data), while a streamlined nose is near `0.3`. The model also
made the recovery stage *less* draggy than the generic spent-stage debris path,
which already used `SPENT_STAGE_DRAG_COEFFICIENT = 0.9`.

The fix keeps the nose-first value and blends toward a blunt-base value by the
base-facing axial flow fraction,
`w = max(0, −v_y/|v|)`:
`Cd = Cd_nose·(1 − w) + 1.1·w`. Nose-first and transverse flow return the
original coefficient exactly (`w = 0`), so the ascent, gravity-turn, and vacuum
insertion paths are bit-for-bit unchanged; axial base-first flow returns `1.1`
exactly, and the blend is continuous across ±90°. Nose-bluntness growth applies
only to the nose-first term because a base-first entry presents the heat shield,
not the nose. Four domain tests pin the flow weight, the exact prograde value,
the blunt-base value, and the transverse/continuity behavior.

Measured on the committed 15 t return-to-launch profile (same separation,
insertion, and guidance; base drag is the only change): the crash moves from
652.94 m/s vertical / 379.59 m/s lateral / 26.82° tilt to **186.15 m/s vertical
/ 31.82 m/s lateral / 8.73° tilt** at T+501.078 s, with 0 kg propellant and the
pad still 706.19 km away. The stage now decelerates through the dense
atmosphere instead of arriving at 650 m/s; the residual failure is the RTLS
energy budget, not the entry deceleration. A 25 t downrange variant re-flown with
the same term reaches powered descent at 4.86 km with 3,989 kg and 282 m/s
(versus a 596.83 m/s impact without it), which is the first measured recovery
state with enough altitude for a terminal burn.

**Residual — large-angle crossflow.** The fold fixes the 180° axial case, and the
blunt-base blend fixes the axial coefficient, but the underlying lateral law and
the `lift_direction` basis are calibrated for small angles; near 90° they remain
an analytic approximation, not tabulated crossflow data. The base drag is a
representative flat-face value, not a wind-tunnel measurement of this airframe,
and the model still omits the base-pressure rise a retro plume produces (the
SC-01 thrust side of that interaction is applied separately).

## SC-04 — Per-thruster RCS allocation

**Gap as found.** Actuation clamped a commanded body torque to a scalar
`max_rcs_torque_nm` per axis (`clamp_rcs_torque`). There were no RCS thruster
entities, no torque-to-thruster allocation, no propellant draw, and no
minimum-impulse quantization. The controller gave gimbals the pitch/yaw command
and RCS the remainder including roll. Grid fins were a domain-only mixer at the
time; they are now a separate atmospheric actuator on the recovering stage (see
the grid-fin residual below).

**Root cause of the former authority demand (2026-11-09/10).** Lowering
`max_rcs_torque_nm` on the old code made the ascent fail: 2.0e4 lost control at
~T+145 s, 1.0e5 cut at 100 km and only 1,873 m/s, and 5.0e5 was the first stable
case. Instrumenting the fixed tick showed a 4.07 rad attitude error at t=0 with
the engine still off and a 38 MN·m torque command. Ascent guidance used
`attitude_from_direction`, a shortest-arc rotation from body +Y to the target
direction that leaves **roll arbitrary**. The pad attitude has a specific roll,
so guidance commanded a ~233° roll slew at liftoff. The huge RCS clamp existed
to execute that slew. `roll_preserving_attitude_from_direction` removed it: the
initial attitude error is now ~1e-16 rad and the default authority is 5.0e3 N·m,
a representative cluster scale.

**Implemented model (2026-11-11).** `domain::services::rcs` owns a representative
six-thruster pure-couple cluster, one thruster for each sign of each body torque
axis at a fixed 2 m arm. The catalogue has no public RCS stations or tank
geometry, so this is deliberately a representative set, not a hardware model.
`RcsCluster::allocate(torque_cmd, dt, available_propellant_kg)` is the single
owner of:

- **authority** — each thruster's full-duty torque equals the validated per-axis
  authority; `saturated` reports a command that could not be met because the
  axis is out of authority, a thruster failed, the minimum impulse dropped the
  pulse, or the tank could not supply the mass;
- **failure** — `set_failed` removes that sign's authority only (the opposite
  thruster and the other axes remain usable);
- **minimum impulse** — a pulse below 0.1 N·s is dropped and reported as not
  exact;
- **propellant draw** — mass flow from the allocated duties at the final stage's
  vacuum Isp, scaled down when the tank is the binding constraint.

`RocketRcs` is an optional component. Minimal harnesses without it keep the
validated per-axis clamp path; spawned vehicles get the cluster. `actuation_system`
does not pre-clamp the hardware path, so the authority rule exists in exactly one
place.

**Gimbal/RCS split.** Gimbals receive the primary pitch/yaw command in every
phase; RCS supplies the residual `τ_cmd − τ_gimbal`, which includes roll because
the gimbal allocator solves only the pitch (X) and yaw (Z) equations. This does
not reintroduce double authority: physics sums the gimbal torque produced by the
deflected thrust and the allocated RCS torque, and the two are constructed to add
up to the PID command once. The old ascent path sent the full command to both,
which doubled pitch/yaw authority and, with a real propellant draw, would have
burned RCS mass for torque the gimbals were already producing.

**Propellant accounting.** A single RCS tick draws far below the f32 resolution
of a ~100 t stage tank. `RocketRcs` accumulates the exact f64 draw and drains the
f32 inventory in 0.05 kg chunks; `propellant_used_kg` remains the exact total.
The drain is clamped by the tank, so the inventory can never go negative.

**Measured headless Falcon 9 (Starbase, 5,400 s, 5.0e3 N·m, deterministic).**

| quantity | pre-per-thruster (976f998) | post (this change) |
| --- | --- | --- |
| stage separation | T+144.219 s | T+144.219 s |
| ascent cut | T+448.219 s, 137.0897 km, 7,824.610 m/s | T+448.203 s, 137.0761 km, 7,824.236 m/s |
| circularization | T+1,727.672–1,728.875 s | T+1,719.453–1,720.672 s |
| accepted orbit | 200.847 × 199.238 km | 201.175 × 199.972 km |
| RCS propellant | not modelled | 42.488 kg |
| final mass at T+5,400 s | 23,901.016 kg | 23,858.333 kg |

The ±0.7 km apsis shift and the 8.2 s earlier circularization follow from an
ascent cut one tick earlier and 0.37 m/s lower, which is the expected effect of
carrying 42.5 kg less mass and splitting the pitch/yaw torque instead of doubling
it. The 42.683 kg final-mass difference is 42.488 kg of RCS propellant plus
0.195 kg more main-engine propellant in the slightly different trim burn. The
orbit remains inside every acceptance condition; this is attribution, not drift
that was rounded away.

**Tests.** Six domain tests pin the pure-couple geometry, allocation, saturation,
failure, minimum impulse, and tank-limited scaling. Two ECS tests run the real
`actuation_system`: a commanded X torque appears in `TorqueAccumulator` and
decreases the final-stage tank, and a failed +X thruster leaves no +X authority.
SC-04 adds those eight tests; the recovery hardening adds two more (a
landing-gear vehicle must not deploy chutes, and a crashed wreck must publish one
terminal event), the contact-impulse fix adds three domain tests (central,
offset-spin, and separating contact), the pad-target wiring adds one ECS test
(the target follows one hour of Earth rotation and a moving deck is not
overwritten), and the grid-fin/entry work adds nine (six domain allocation
tests, two ECS force/torque tests, one guidance handoff test) while replacing
the three old normalized-mixer tests with one effectiveness test, a net gain of
seven. At the grid-fin commit the tree measured 1,240 passed with `dem` and
1,188 without; the center-engine commit adds two affine-trim tests and raises the
floor to 1,242 and 1,190.

**Baselines.** `ascent-gravity-turn` was re-recorded through
`scripts/regression/save_baseline.sh` because the gimbal/RCS split changes the
pitch/yaw torque allocation in the recorded window: the old path applied the
full command to both actuators, so the earlier fixture contains small RCS-driven
rates that no longer exist. `ascent` (first 4 s) and `leo-insertion-safe` (a
vacuum insertion state) are unchanged. The baseline README records the reason.

**Residuals — implemented scope, not hardware or fully flown scope.**

1. The cluster is a representative pure-couple six-thruster set at a fixed 2 m
   arm. It is not a catalogued station layout, and the arm does not move with the
   center of mass.
2. There are no catalogued RCS tanks. Propellant is drawn from the final serial
   stage's main tank at that stage's vacuum Isp, which is a documented
   simplification of a separate RCS propellant system.
3. Thruster failure is representable in the model and tested, but no flight
   scenario exercises a failed thruster.
4. The recovery flight is now flown (2026-11-11) with a controlled entry, but it
   does not verify a landing. The stage inherits the launch site and guidance
   re-derives the rotating pad target every tick (tested: one hour of Earth
   rotation moves the target by more than 100 km). It also inherits a
   representative `RocketRcs` cluster, and it carries four grid fins that take
   the atmospheric attitude command ahead of RCS. In vacuum those fins have no
   authority, and the post-separation flip limit-cycles: the deck flight spends
   504.8 kg of main-tank propellant in the saturated loop before aerodynamic
   damping ends it (see **Coast attitude limit cycle**). With the 15 t reserve the
   flight enters engines-first, holds under 0.5 rad/s through the dynamic-
   pressure rise, and crashes at T+594.828 s (342.66 m/s descent, 31.13° tilt,
   744.67 km short of the pad, 0 kg propellant). Raising the reserve to 25 t
   preserves insertion and improves the crash to T+553.813 s, 305.62 m/s,
   37.65° tilt, 549.01 km short — still not a landing. 40 t breaks the ascent
   (stage separation at T+135.1 s, Ascent→Reentry at 116.7 km). The committed
   15 t reserve keeps the ascent and baselines unchanged; the remaining blocker
   is recovery energy and burn sequencing, not attitude authority.
5. The contact authority now applies a linear-plus-angular contact impulse at a
   crash: `RocketDynamicsState::contact_normal_impulse` and
   `apply_contact_impulse` use the contact-point effective mass, so the same
   impulse changes translation and rotation. Before the fix a 185.25 rad/s wreck
   spin was corrected only at the center of mass and launched the wreck onto a
   739 km arc; after it the wreck stays on the surface. Three domain tests pin
   the central, offset-spin, and separating cases.
6. **Grid-fin fidelity.** The four-fin X installation is now a real force and
   torque actuator: the static geometry comes from the catalog, the normal-force
   slope is tapered by the existing hypersonic effectiveness curve, and control
   gives the fins the gimbal residual before RCS. The area, radial arm, axial
   station, and normal-force slope are representative rather than wind-tunnel
   values; the model omits induced axial drag and has an ideal hinge (no rate
   limit or actuator lag). These are recorded limitations, not hidden physics.
7. A crash over water is treated as a crash on the sea-floor terrain height, not
   at the sea surface. The measured recovery impacts in the Gulf of Mexico and
   finishes on the sea floor at roughly −3.4 km terrain height; there is no
   water-impact, splashdown-at-surface, or buoyancy model.

**Recovery flight measured after the 2026-11-11 grid-fin fixes.** The same
5,400 s Starbase flight spawns the recovery entity at T+144.219 s, gives it the
launch site and a representative RCS cluster, and inserts four grid fins. The
15,000 kg representative reserve is consumed by boostback by T+180 s (40.6 t to
25.6 t) and the stage reaches a 171.7 km ballistic apex. Boostback hands off to
the new engines-first `EntryDescent` mode when the reserve is exhausted; through
the dynamic-pressure rise (T+435 to T+500) the measured body rate stays below
0.5 rad/s and the airframe holds the retrograde axial attitude (α ≈ 179.7°,
0.3° from axial, after the 2026-11-12 fold fix). The wreck publishes one
terminal crash at T+501.078 s: 652.94 m/s descent, 379.59 m/s lateral, 26.82°
tilt, 0.897 rad/s angular rate, 710.88 km short of the pad. Before the fins the
same flight crashed at T+510.234 s with 1,040.52 m/s descent and 208.68 rad/s.
At T+5,400 s it is `Crashed` with 0 kg propellant, ~0 m radar altitude and
409.78 m/s, which is the Earth-rotation surface speed at the crash latitude; the
position is the Gulf sea floor, not the sea surface (residual 7). Before the
aero fold, the 25 t variant crashed at T+553.813 s with 305.62 m/s descent and
549.01 km still to go, so additional propellant alone does not close the return:
the profile needs an entry burn and a landing-burn allocation, or a downrange
recovery zone. The 2026-11-12 aero fold removes the spurious lateral force; the
impact is steeper and faster than the pre-fold 325.82 m/s measurement, and the
stage still has no propellant for a terminal burn.

**2026-11-12 update.** The center-engine commit re-flies the committed profile:
separation and insertion are unchanged, while the crash moves to T+597.062 s
(325.82 m/s vertical, 245.98 m/s lateral, 34.26° tilt, 745.71 km short). The
subsequent aero fold fix (SC-03 defect 3) removes the spurious retrograde
lateral force and re-flies the same profile to a T+501.078 s crash (652.94 m/s
vertical, 379.59 m/s lateral, 710.88 km short) with the stage holding
engines-first at `α ≈ 179.7°` and body rate `≈ 0` through the dynamic-pressure
rise. The pre-fold 25 t and downrange-deck experiments below are therefore
superseded as evidence about *attitude authority*: their tumbles and skips
included the `π·slope` artifact. They still fail after the fold, but the
remaining blocker is entry energy and trajectory shaping, not a fin/torque
authority shortfall.

**Recovery-burn experiment (2026-11-11, not committed).** Before changing the
committed recovery profile, the next options were measured in isolated flights.
None produced a landing, and two exposed hardware/control preconditions. These
flights predate the SC-03 retrograde-fold fix, so their attitude/tumble numbers
are not clean evidence about actuator authority; the hardware findings (no
center engine, single-engine gimbal offset) stand, while the entry-attitude
conclusions must be re-flown before they are re-used:

- A landing burn that lights all nine engines is uncontrollable. The stage burned
  9.2 t while its speed *rose* from 597 to 774 m/s; the thrust direction
  oscillated with a velocity dot product between −0.99 and +0.99 and the stage
  crashed at 1,236 m/s. The terminal controller cannot hold a nine-engine stage
  through a hover-slam.
- A single ring engine cannot trim its own thrust offset. At the 1.2 m ring
  radius, the static torque is about 1.0 MN·m and needs roughly 14° of gimbal to
  cancel; the Merlin installation is limited to 5°. An affine gimbal allocator
  (correctly inverting the nonzero zero-deflection torque) was written and
  tested, but the hardware itself cannot do it. The catalog also had no center
  engine; correcting it to one center plus eight ring engines is a prerequisite
  for a one-engine landing, not a solution by itself.
- Reallocating propellant from boostback to a landing reserve raises the entry
  speed. With a 10 t boostback (2,759 m/s entry) the stage tumbled at 38 rad/s
  despite the grid fins; the committed full 15 t boostback enters at 2,476 m/s
  and stays below 0.5 rad/s. The attitude margin between those two cases is the
  binding constraint.
- A three-engine entry burn from 70 km to 35 km consumed the entry reserve but
  did not stabilise the higher-speed entry. A pre-landing 180° flip with a rate
  limit and a 15° ignition interlock still left the stage tumbling and the
  landing engine unlit.
- After the fold, a three-engine burn from the descent interface (170 km to
  40 km) lights and removes 846 m/s for 16 t, but the stage still re-accelerates
  to 2.18 km/s and peaks near 950 kPa; the 25 t budget cannot both slow the
  stage and leave a terminal reserve. A bare vertical-speed threshold chattered
  at apogee and spent four ignitions in 0.3 s, so the burn needs a latch; the
  latched experiment is recorded but not committed.

The pre-fold lesson was that recovery energy could not be fixed by propellant
allocation alone because the higher entry speed exceeded the entry-attitude
authority. The 2026-11-12 fold fix changes half of that: the booster can now
hold retrograde axial flight at 2,300+ m/s with almost no body rate, so the
attitude authority is no longer the first-order limit. What remains is an energy
and trajectory-shaping problem: the stage still reaches the dense atmosphere at
2,200-2,400 m/s on a −30° to −40° flight path and peaks near 870 kPa dynamic
pressure, leaving either no propellant or no altitude for the terminal burn.
The committed 15 t profile is retained until an entry-burn/lift-management law is
implemented and flown. The experiment is not a committed code path.

**Recovery engine lifecycle at the reserve floor (fixed 2026-11-12).** During
ascent the active core stage deliberately withholds
`recovery_propellant_reserve_kg` from the burnable inventory.
`command_engine_lifecycle` tested only `has_burnable_propellant()` and therefore
called `engine.deplete()` when the burnable tank reached zero, even though the
stage still held its recovery reserve. The separated stage inherits that clone,
so a 25 t recovery profile could not light its boostback or entry burn: the
measured flight showed all nine engines `Depleted` with 24 t still in the tank.
A recoverable stage now shuts its engines down (`Off`, restartable) at the
reserve floor and depletes only when the tank is truly empty; an expendable
stage is unchanged. Two tests pin the recoverable shutdown/restart and the
expendable depletion. The committed 15 t profile is unchanged because its
engines were already `Off` at separation; the 25 t profile can now ignite.

**Downrange entry-burn measurement and target-authority fix (2026-11-12,
experiment not committed).** With the lifecycle fix in place, a post-fold
downrange profile was re-flown: a 25 t reserve, no boostback (recovery starts
in `EntryDescent`), and a three-engine entry burn gated on the descending leg
(70 km to 38 km). The burn lights, consumes 20.0 t in 22 s, and removes about
640 m/s (2,525 to 1,881 m/s) while the SC-01 base-pressure correlation applies
its 0.50 thrust floor at Mach 7–8. The stage still crosses 6.7 km at 1.18 km/s
and 612 kPa, and the 4 t terminal reserve cannot remove the remaining vertical
speed: the measured impact is 596.83 m/s vertical, 357.01 m/s lateral, 22.74°
tilt. Leaving a larger terminal reserve does not close the budget either: a
shorter entry burn arrives faster through the same 6 km of atmosphere. A
landing needs an entry-lift/flight-path law or the missing large-angle
crossflow/base drag (SC-03 residual), not a different propellant split.

The experiment also exposed a target-authority defect. The recovery autopilot
is cloned from the ascent autopilot, so it inherited the pad target even when
no launch site was attached. In the downrange flight that target stayed about
935 km away and terminal guidance spent its reserve steering toward it. The
recovery stage now clears `target_landing_position_m` at separation and takes
its target from the authoritative recovery input: the launch site re-derived
each tick for a return-to-launch flight, or a moving deck. The separation test
inserts a non-zero ascent target and asserts the recovering stage starts at
zero. The committed 15 t return-to-launch flight is unchanged because guidance
re-derives the same pad position on the first tick; the re-flight reproduces
the T+501.078 s crash.

**Terminal divert law (implemented 2026-11-12).** The vertical terminal law's
non-braking branch held a 3–45 m/s descent-rate target, so a stage arriving
at 5 km with a large horizontal component had no way to null it: the law
commanded almost no horizontal acceleration above the braking window.
`terminal_landing_guidance` now has a three-dimensional retrograde divert above
25 m/s. It coasts until a maximum-thrust retro burn can null the velocity within
the remaining distance to the target (`v² / 2(a_max − g·v̂)`), then points the
engine opposite the velocity vector; below 25 m/s the existing tilt-limited
terminal law settles the vehicle. This is the only phase that can remove a large
horizontal component without tilting the main engine far from the deck normal.
It requires a target on the natural ground track — a downrange deck placed where
the stage would otherwise impact — not a pad the stage has already overflown.
Four domain cases pin the prograde/transverse coefficient behavior and the
divert: brake inside the stopping distance, coast beyond it, retrograde attitude,
and the unchanged sub-25 m/s settle. The adapter now builds the terminal target
with `roll_preserving_attitude_from_direction`, so the divert does not command a
roll slew. No baseline changes; the committed RTLS flight still crashes at
T+501.078 s (186.15 m/s vertical, 31.82 m/s lateral, 8.73° tilt, 706.19 km short,
0 kg propellant) because its pad is 706 km away and the stage is out of
propellant.

A downrange attempt with a body-fixed sea-floor site reached the terminal phase
but did not land: the stage crosses a continental-shelf cell whose terrain is
3.3 km above the trench-floor target, so ground contact happens before the
target. That is the missing water-surface/flat-deck input (residual 7), not the
divert law. A deck at a fixed deck plane is the correct next mission input; the
model already has `DroneShipLandingTarget` and deck-relative contact.

**Verdict.** VERIFIED for nominal ascent and insertion: the allocation, failure,
minimum-impulse, and propellant paths are unit- and system-tested and are
exercised by the 5,400 s headless flight. The retrograde aero fold and the
blunt-base drag term are domain-tested and re-flown: the booster now enters
engines-first at `α ≈ 179.7°` with body rate `≈ 0` through the high-dynamic-
pressure rise, and base-first drag cuts the committed RTLS impact from 652.94 to
186.15 m/s. A landing is still not verified; the committed return-to-launch
profile is 706 km short with no propellant. The residuals above bound the claim:
recovery energy sequencing, downrange terminal guidance, entry trajectory
shaping, and station/tank fidelity remain outside it.

## SC-05 — Closed-loop orbit insertion

**As found.** Ascent is an open-loop schedule: full throttle plus an
altitude/time gravity-turn ramp gated on clearing the tower. Insertion is a
bang-bang state machine: raise apoapsis with a prograde burn, coast, then
circularize when within 25 km and |ṙ| ≤ 25 m/s of the target apoapsis. The
completion test is `LowEarthOrbitTarget::matches_state_in_reference_frame`
(±25 km on both apsides, eccentricity ≤ 0.02, inclination within ±2°).

**Verdict.** FIXED. The ascent cuts on the target apoapsis, one circularization
burn at that apsis raises the periapsis to the same radius, and the accepted
state lies inside every acceptance condition.

**Defect 1 — the cutoff targeted the wrong quantity.** The first fix cut the
ascent when the osculating semi-major axis reached the target orbital radius.
Energy is reached before the vehicle is high enough: the burn ended at 137.8 km
with the apoapsis already at 292 km, so the insertion phase inherited altitude
it had to remove, and a retro trim fired away from periapsis deorbited the
vehicle. The cut now targets the osculating **apoapsis** — the classical
profile. The ascent only has to raise one apsis, the coast reaches it, and the
circularization burn is a small prograde burn at that point.

**Defect 2 — the upper stage never relit for the trim.** `command_engine_lifecycle`
was not at fault: the engine was `Off` with a full ignition budget. The trim
law was. The first version started the circularization burn within 5 km of
apoapsis, one tick of thrust pushed the apsis outside that band, the next tick
commanded zero throttle and shut the engine down, and the following tick
re-ignited it. Four ticks consumed all three ignitions and left the engine
`Depleted`. Two changes close this:

- The burn latches on the authoritative running-engine state, so it continues
  until the periapsis reaches its own 1 km deadband instead of stopping on a
  band test.
- Acceptance no longer ends a trim burn that is in progress; the ±25 km
  predicate would otherwise cut the circularization burn at its lower edge
  (175.7 km periapsis in the measured run).

**Defect 3 — the burn started before the apsis.** A distance band at apoapsis
fires while the vehicle is still climbing, and a prograde burn then makes the
apoapsis recede; the periapsis can only chase the current radius and the burn
never terminates. A 200 m band still drifted the final apoapsis to 223 km. The
start is now the **radial-velocity crossing** (|ṙ| ≤ 0.5 m/s within 1 km of the
apsis), which places the ignition within a few metres of the true apsis. The
same test guards the retro overshoot at periapsis.

**Measured** (headless Starbase, 5,400 s of simulated time, deterministic; state
after the per-thruster RCS and equal-slope aero changes at `70bfef5`):

| event | t | state |
| --- | --- | --- |
| stage 1 separation | 144.2 s | 40,600 kg shed, 112,898 kg upper stage |
| ascent cut | 448.203 s | 137.076 km, 7,824.236 m/s, apo 200.164 km, peri 67.966 km |
| circularization burn | 1,719.5–1,720.72 s | 280.6 kg consumed, one ignition |
| insertion accepted | after the trim cutoff | **201.1783 × 199.9759 km, e ≈ 9.1e-5** |
| end of run | 5,400 s | 201.1783 × 199.9759 km, 23,858.331 kg, 34,860.5 kg propellant |

The accepted state satisfies the full predicate: both apsides within ±25 km,
eccentricity ≤ 0.02, and the plane within ±2° of the Starbase geocentric
inclination (about the physical rotation axis, SC-08). The 2026-11-11 diagnostic
measures that plane directly: achieved inclination **25.84445°** against the
**25.84579°** geocentric target, an error of **0.00135° (2.4e-5 rad)**. The ±2°
band is a tolerance, not a consumed error. The apoapsis sits 1.18 km above the
200 km target and the periapsis 0.02 km below it, which is the trim deadband
rather than a plane or energy failure.

**Tests.** Four ECS guidance tests pin the law: a prograde burn at the apsis, the
running-burn latch away from the apsis, no burn before the apsis, and no burn on
a circular orbit. The ascent-predicate test was updated for the new handoff: an
unsafe periapsis now cuts the ascent one tick earlier and is handed to the trim
law, which keeps it under thrust.

**Residual.** The ascent pitch program is still open-loop (schedule plus the
radial-velocity-nulling trim above 80 km). The insertion law trims the apsides
and not the orbital plane, but the measured plane error is 0.00135°, so the
missing plane burn is a capability gap for off-nominal insertion, not a consumed
error on this trajectory. The remaining insertion offset is the altitude
deadband recorded above.

## SC-06 — Falcon 9 data

**Defect.** The shipped Falcon 9 combined the Block 5 *thrust* (7,607 kN) with
the legacy fixture's masses (22.2 t dry, 120 t propellant). Liftoff mass was
143,950 kg — **5.4 g** — while the attitude PID gains are documented as
normalized to a ~549 t reference. At 5.4 g the 160 s gravity-turn program cannot
turn the vehicle horizontal: it reached 7.4 km/s on an e = 0.31 arc with a
negative periapsis, then burned to depletion.

**Fix.** Public Block 5 figures, applied to the catalog and the hardcoded fixture
together (the equivalence test enforces this, and the aggregate pins in the
tests follow): stage 1 25.6 t dry + 411 t propellant, stage 2 4.0 t dry + 107 t
propellant, fairing 1.9 t, 549.5 t liftoff; Merlin Vacuum 981 kN at 348 s. The
upper stage ignition budget is 3 so an insertion relight is at least nominally
possible. The entry remains `Representative`: public figures, no pinned source
byte.

**Engine layout correction (2026-11-12).** The nine first-stage engines were all
on the 1.2 m ring, so there was no center engine for a one-engine landing. The
catalog and the fixture now carry one center Merlin plus eight ring engines in
opposite pairs, and the first-stage ignition budget is five (ascent, boostback,
entry, landing, margin). The layout is symmetric, so the all-engine ascent force
and torque are unchanged; the catalog/fixture equivalence test pins it. The
three deterministic baselines use the Electron-like fixture and the full-stage
gimbal allocation is preserved bit-for-bit, so **no baseline was re-recorded**.
A recovery stage now carries an `EngineSelection` component; the committed
profile still selects all nine engines, so this is plumbing for a future
one-engine landing, not a recovery-profile change.

**Measured.** Headless Starbase ascent: 549,500 kg at liftoff, T/W 1.41, stage
separation at T+144.2 s shedding 40,600 kg and leaving 112,898 kg of upper
stage. Insertion still closes at 201.1783 × 199.9759 km. The three committed
flight baselines use the Electron-like fixture, not the catalog, so they are
unchanged. The center-engine layout changes the recovery stage's gimbal
allocation slightly; the committed recovery flight now crashes at T+597.062 s
(325.82 m/s, 34.26° tilt, 745.71 km short) instead of T+594.828 s (342.66 m/s,
31.13° tilt, 744.67 km short). That is a comparable controlled entry, not a
landing. The later 2026-11-12 retrograde aero fold (SC-03 defect 3) re-flies the
same profile to a T+501.078 s crash (652.94 m/s, 26.82° tilt, 710.88 km short);
insertion and separation remain unchanged.

**Source identity — dated guide pinned (2026-12-28).** The previous record
correctly refused to hash SpaceX's mutable HTML vehicle page. A dated, immutable
guide asset is now available at
`https://assets.spacex.com/falcon-users-guide-2025-05-09.pdf` (Falcon User's
Guide, Version 8, March 2025; 8,692,278 bytes; SHA-256
`5fdc438528365ccebb7910171f7a8a368a162bdf8a7c1e086be382d3fd7cdb48`).
`falcon9.ron` pins that URL, date, version and checksum and the test
`falcon9_pins_dated_guide_and_records_representative_limits` asserts them. The
guide publishes geometry, nine engine layout, Merlin 1D 845 kN sea-level thrust
(7,605 kN first-stage total) and Merlin Vacuum 981 kN/348 s, but does not
publish the stage dry/propellant split, engine station coordinates, ignition
budgets, 15 t recovery reserve or landing-leg mass limit used here. Those remain
explicitly `Representative`, so the vehicle entry does not claim
`SourceVerified`; `provenance.representative_rationale` states the boundary.
Configuration reproducibility remains pinned by `configuration_sha256` (updated
because provenance text changed; physics numbers are unchanged).

Reproducibility is pinned at a different layer: the loader hashes the
configuration file into `configuration_sha256`, and every simulation run identity
records it. That pins the *vehicle definition bytes* the trajectory was flown
with; it does not make the external source `SourceVerified`.

**Remaining limitation.** The representative trajectory means every number above
is conditional on the assumptions listed in the file header. A future dated,
immutable source artifact could promote the entry, but that requires a real
archived document, not a new hash over the same mutable page.

## SC-07 — WGS-84 datum audit

**Site conversion is correct.** Every site-anchoring path converts WGS-84
geodetic latitude to the terrain (geocentric/radial) latitude through the single
`geodetic_to_terrain_lat_lon` function: spawn, contact resolution, terrain layer
sampling and the regional DEM bake. Starbase converts 25.9971° → 25.8458°.

**Defect found — insertion targeting.** `RocketAutopilot::for_launch_site` was
fed the raw WGS-84 geodetic latitude, and its comment justified the result with
the spherical relation "a due-east launch reaches inclination |φ|". On an
ellipsoid the orbit plane contains the radial position vector, so the
inclination a due-east ascent can reach is the **geocentric** latitude. At
Starbase the target was 25.9971° for a plane the ascent can reach only at
25.8458°: a 0.151° error, about 17 km of ground track, hidden by the ±2°
acceptance tolerance.

**Fix.** `LaunchSetup` now carries the autopilot, built by
`autopilot_for_site(site, planet)`, which converts through
`geodetic_to_terrain_lat_lon` and then sets the inclination. A regression test
asserts the autopilot targets exactly the geocentric latitude, that Starbase's
two latitudes differ by more than 0.1°, and that the geocentric value is the
poleward one. `for_launch_site` keeps its arithmetic and its tests; only its
contract is now stated as geocentric input.

**Residual refuted — ENU "up".** An earlier record claimed `enu_basis` built
`up` from the radial direction at the geodetic latitude rather than the WGS-84
ellipsoid normal. That conflated the spherical coordinate formula with the
radial direction of an ellipsoid point. In the terrain body-fixed axes, the
vector `(cos φ cos λ, sin φ, cos φ sin λ)` evaluated at geodetic latitude φ is
exactly the ellipsoid normal, and its latitude/longitude derivatives are the
geodetic north/east tangents. `body_fixed_to_local_tangent` evaluates
`geodetic_to_body_fixed` and `enu_basis(origin.latitude_deg, ...)`, so an
altitude change along the same geodetic normal maps to pure local up; the
geocentric radial direction of that surface point is the direction that
differs by ~0.19° at 45°. The helper is therefore the reference-ellipsoid
geodetic ENU frame, and no conversion change is needed. `enu_basis` remains one
formula whose interpretation follows the latitude convention: terrain-radial
latitude gives the radial terrain frame (used for pad headings), while
geodetic latitude gives the ellipsoid-normal geodetic ENU frame. Test
`geodetic_local_tangent_up_is_the_reference_ellipsoid_normal` pins both.

**Runtime evidence.** The same headless ascent that measured SC-01 was analyzed
independently: the ascent plane converges to 25.81° inclination relative to the
rotation axis by t=120 s (geocentric Starbase 25.8458°, geodetic 25.9971°), with
a launch azimuth of 89.8° east of north. The target the autopilot now stores is
therefore the plane the vehicle actually flies.

## SC-08 — Orbital inclination reference axis

**Defect.** Inclination was computed as `acos(h · k / |h|)` with `k` =
`planet_inertial_spin_axis`, the **geometric north pole**. In the reflected solar
frame the body's rotation axis is `−k` (that is why
`surface_velocity_in_planet_inertial` negates the ICRF angular velocity, and why
the local eastward direction is `up × k`). A physically correct eastward ascent
therefore has `h` antiparallel to `k` and the sim reported **180° − i**.

Measured on a real headless ascent (Falcon 9, Starbase, 900 s): azimuth 89.8°
east of north, inclination 154.19° about the geometric pole, 25.81° about the
rotation axis. Consequences:

1. `LowEarthOrbitTarget::matches_state_in_reference_frame` compared 154.19° with
   a 25.85° ± 2° target, so the plane condition could never be satisfied and the
   mission could not reach `Orbit` through insertion.
2. Orbital telemetry reported the supplement of the true inclination.
3. The safe-LEO regression fixture was itself built about the geometric pole, so
   its recorded "validated inclined circular orbit" was physically retrograde
   relative to the planet's rotation. It could never have caught this.

**Fix.** `planet_inertial_rotation_axis(orientation)` returns
`−normalize(icrf_j2000_to_solar_inertial(ω))` — the physical rotation axis — and
falls back to the geometric pole when a body has no usable angular velocity. It
is now the reference for `orbital_elements_from_state_in_reference_frame`
(telemetry, guidance and insertion checks). The geometric pole stays the
reference for `planet_inertial_enu_basis` and the launch-heading formula. That
combination is not a convention accident: the new test
`launch_heading_achieves_the_target_inclination_about_the_rotation_axis` proves
that a horizontal launch along the returned heading produces an orbit whose
angular momentum is the requested angle from the **rotation** axis, for targets
from the site latitude through polar and retrograde, even though the local frame
is built from the geometric pole.

**Tests.**
- `rotation_axis_matches_the_surface_velocity_sense`: the axis is exactly
  antiparallel to the pole and reproduces `surface_velocity = |ω|·(axis × r)`.
- `inclination_is_measured_about_the_rotation_axis`: a circular equatorial
  prograde state reads 0° about the axis and 180° about the pole.
- `launch_heading_achieves_the_target_inclination_about_the_rotation_axis`:
  targets 28.5°, 45°, 97° and 135° from a 28.5° site all reach the requested
  rotation-axis inclination.
- The two ascent baselines are unchanged; the system-level insertion test still
  reaches `Orbit` and cuts thrust.

**Baseline change.** `tests/baselines/leo-insertion-safe.ron` was regenerated
with the documented `REGRESSION_RECORD=1` workflow. The initial position is
unchanged; the velocity flips to the prograde direction (the old recording flew
the mirror orbit) and the recording still ends in `Orbit` with thrust cut. Only
that fixture changed; `ascent` and `ascent-gravity-turn` match their committed
files.

**Follow-up.** With that fix the Falcon 9 ascent could reach `Orbit` for the
first time, but it over-burned to a 1,468 km, e=0.31 arc because the ascent had
no cutoff law. That was SC-05, now closed; the final orbit is 200.7 × 200.0 km.

---

## Pole convention checklist

Every consumer of a planet pole must state which one it needs. The authorities
are in `reference_frames`; this table is the review checklist for new code.

| consumer | reference | reason |
| --- | --- | --- |
| `planet_inertial_enu_basis`, `prograde_ascending_node_launch_heading` | geometric pole (`planet_inertial_spin_axis`) | defines east `= up × pole` and north toward the pole; the returned azimuth still reaches the requested inclination about the rotation axis (tested) |
| `surface_velocity_in_planet_inertial` | rotation sense from the negated transformed ICRF ω | eastward surface velocity |
| `orbital_elements_from_state_in_reflected_frame`, insertion acceptance, plane-change Δv | physical rotation axis (`planet_inertial_rotation_axis`) | inclination is defined about the angular-momentum axis by the right-hand rule; the reflected entry point also corrects the mirrored node |
| `planet_equatorial_reference_x_axis` | body-fixed +X transformed at the current orientation | rotating body-relative phase origin only; it is neither an inertial RAAN origin nor an inclination reference |
| `inertial_equatorial_reference_x_axis` | ICRF/J2000 +X projected onto the current equator | fixed inertial phase origin for RAAN and argument of periapsis |
| J2 acceleration, zonal harmonics | geometric pole | J2 is symmetric under axis reversal, so the sign is irrelevant; the full spherical-harmonic field is evaluated in the body-fixed frame, not from a pole |
| sky/planet presentation, surface maps | body-fixed rotation | visual state only; never feeds orbital elements or guidance |

The rule for new consumers: if the quantity is an orbital element or an
angular-momentum comparison, use the rotation axis; if it is a local
east/north/up frame or an axisymmetric gravity term, use the geometric pole.
Record the choice in the consumer's doc comment.

---

## Recorded residuals (deliberately not hidden)

These are known remaining gaps. None is called VERIFIED; each stays IMPLEMENTED
or GAP in the scope where it is untested or unflown.

1. **Off-nominal launch-to-orbit and ascent plane steering are flown and
   fixed.** The nominal flight measured 25.84445° against 25.84579° (0.00135°
   error), inside the 0.002 rad plane-trim tolerance, so nominal insertion needs
   no plane burn. A completion-predicate defect had skipped the trim for errors
   inside the ±2° acceptance band; completion now requires
   `plane_change_guidance(...).is_none()`. A real fixed-pipeline Starbase launch
   targeting **28.5°** previously entered insertion at 27.7914° (0.7086° low:
   the geometric heading did not cancel the rotating surface velocity's
   out-of-plane component, ~86 m/s) and completed at 28.385624° after a ~96 m/s
   insertion trim. Ascent plane steering now cancels that component during the
   ascent: the same launch enters insertion at **28.486919°** and completes at
   **28.486932°** (error **0.013068° = 0.000228 rad**, 9× inside tolerance),
   apsides **6,572.065 × 6,571.266 km**, e = 0.000060760, T+1,798.03 s, final
   mass 23,809.280 kg, with no plane-change burn. Raising the steering gain to 2
   (square-law out-of-plane decay) tightens 28.5° to **28.498681°** (error
   **0.001319° = 0.0000230 rad**, apsides 6,571.931 × 6,571.161 km, e =
   0.000058638, T+1,796.88 s, final mass 23,795.714 kg) and carries a 60°
   target to **59.971447°** (error **0.028553° = 0.000498 rad**, apsides
   6,572.098 × 6,571.339 km, T+1,846.33 s, final mass 22,377.428 kg), both with
   no plane-change burn; the unit-gain figures remain the initial baseline.
   Steering is gated to targets
   more than 0.25° above the site's geocentric latitude, so nominal due-east
   launches and the verified recovery deck track are unchanged. The earlier
   off-nominal flight exposed and fixed insertion pre-slew/alignment gating,
   apsis-trim sequencing, a J2 osculating-drift touch-up that consumed the final
   upper-stage ignition, and a plane-burn jitter cutoff; those remain the
   fallback. The existing synthetic 0.5° regression trims to 0.113697°
   (0.001984 rad), apsides 6,570.999 × 6,570.662 km. The 100 m apsides deadband
   was re-measured from a 200 × 160 km orbit: final 6,570.998 × 6,570.913 km,
   −2.175 m / −87.009 m.
2. **Solar captures.** Offscreen solar screenshots are black. Windowed F12 frames
   are the current evidence path; this is a presentation/capture limitation, not
   a simulation result. It must not be cited as visual verification of anything
   else.
3. **Recovery is verified only for a bounded, measured window.** After moving
   the entry-burn band to 45→30 km and re-placing the deck at
   `25.532071, -88.534745`, the centre lands with 1.312 m/s vertical,
   0.948 m/s lateral, 0.346° tilt and **505.243 kg** reserve. A fresh 5 × 5
   grid (25 m spacing, 25 flights) records **7/25 Landed, all seven with
   positive reserve and a soft touchdown** (18.0–631.5 kg reserve, 1.312–1.366
   m/s vertical, 0.478–0.948 m/s lateral). The landed nodes span cross-track
   −25..+25 m over along-track −25..0 m plus (−50,+25). Twenty nodes trigger the
   terminal alignment hold (3.17–20.50 s, 450–1,976 kg); two held nodes still
   land with 153.9 kg and 18.0 kg, while the other 18 exhaust propellant and end
   non-landed with 0 kg (16 deck crashes, two water crashes). The legacy 3/25
   and ~50 m three-deck records are superseded. The committed reserve stays
   15 t, no entry lift is commanded, and the peaks still exceed the declared
   corridor. See `docs/progress/2026-12-28-recovery-margin-and-datasets.md` and
   the follow-up under SC-79.

4. **Water is a surface, not a fluid.** A water contact now resolves at the
   sea-level geoid rather than the seabed, and is always a crash with a splashdown
   event — a booster cannot land on water. There is no splashdown hydrodynamics,
   buoyancy, or sinking model, so "splashdown" means a surface arrest. See
   **Water-surface impact — 2026-11-14**.

5. **The booster entry exceeds the corridor it declares.** `DescentGuidanceConfig`
   states 4 g and 50 kPa; the lower 45→30 km entry-burn band peaks at
   **10.07 g and 251.17 kPa** (266.8 kW/m² heat, inside 1 MW/m²), still above
   the declaration. The rises over the 70→55 km band are +0.2 % g, +3.9 % q and
   +5.7 % heat for +446.9 kg nominal landing reserve. The corridor bank law is
   wired into the downrange `EntryDescent` lane, but the ballistic 15 t
   trajectory still violates the borrowed limits; this is a modelling/energy
   gap, not a tuned number. See **Entry energy is the upstream limit —
   2026-11-14** and the follow-up under SC-79.

## Next steps, in order of physical impact

1. **Replace the SC-01 correlation with a real retro-propulsion model.** It is the
   upstream cause of the hot entry: the Earth configuration holds effectiveness at
   exactly 0.5 above Mach 6.2, so the 45→30 km burn recovers far less velocity than
   the real vehicle. Removing it would need a cited plume–freestream model, not a
   coefficient chosen to improve the landing, so it stays a documented limit.
2. **Entry lift / flight-path law.** Measured lateral authority at peak dynamic
   pressure is ~16 m/s², enough to displace the impact point by kilometres, so this
   is the only guidance-side way to widen the deck window. It cannot reduce peak
   dynamic pressure, and it is a new flight law: it would re-place every deck and
   require re-verification of the landings.
3. **A booster-specific entry corridor.** Replace the borrowed 4 g / 50 kPa limits
   with structural and thermal limits that describe this vehicle, so the corridor
   check is meaningful for the ballistic lane.
4. **RCS station/tank fidelity.** Replace the representative single-arm cluster and
   final-stage tank draw with a catalogued layout. Reporting is per vehicle; the
   current recovery profile draws 360.3 kg from the final-stage tank on the
   booster, separate from the primary vehicle.
5. **SC-06 source promotion.** Requires a dated, immutable Falcon 9 document or an
   archived snapshot with a checksum; the current mutable vendor page cannot be
   pinned honestly.
6. **Off-nominal launch-to-orbit plane change — verified 2026-12-29.**
   Square-law ascent plane steering cancels the inherited out-of-plane rotation
   during ascent; real fixed-pipeline Starbase launches complete at
   **28.498681°** against 28.5° (0.001319° error) and **59.971447°** against
   60° (0.028553° error), both with no insertion plane burn. The insertion
   plane-trim path remains regression-tested as the fallback for residual errors
   above tolerance. The 100 m apsides deadband is measured at −2.2 m / −87.0 m
   in the regression fixture; earlier 28.385624° and unit-gain 28.486932°
   results are superseded.
7. **Full-resolution ETOPO 2022 fixture.** The provisioned global CSDEM is the
   documented ERDDAP 4-sample-stride reconstruction, not the 1.64 GB NCEI
   product; all DEM and imagery registry checks pass on the provisioned files.

## Recovery status — current

This is the current answer; dated sections below are detail. Where an older
section cites the 70→55 km band, the old `25.535328, -88.567121` deck, the 3/25
grid or the ~50 m capture window, the 2026-12-28 follow-up supersedes it.

**Verified:** the 15 t downrange profile with a **45→30 km** entry burn and deck
`25.532071, -88.534745` (terrain-radial) lands at T+532.922 s with **1.312 m/s
vertical, 0.948 m/s lateral, 0.346° tilt, 6.534 m target offset and 505.243 kg
reserve**. A 5 × 5, 25 m grid around it records **7/25 Landed**, all seven with
positive reserve and soft touchdown. Deck contact uses the local sea-level
tangent plane, not the geocentric radial plane. Primary ascent, insertion and
the RTLS crash reproduce on the committed configuration. A full fixed-pipeline
synthetic insertion regression trims a 0.5° plane error to 0.1137°, and a real
fixed-pipeline launches targeting 28.5° and 60° from Starbase complete with
**ascent plane steering** at **28.498681°** (0.001319° error) and
**59.971447°** (0.028553° error), apsides 6,571.931 × 6,571.161 km and
6,572.098 × 6,571.339 km, final masses 23,795.714 and 22,377.428 kg, with no
insertion plane burns. The 100 m apsides deadband measures −2.2 m / −87.0 m in
its fixture.

**Verification status:** nominal ascent/insertion, the synthetic insertion
regression, and the full-launch off-nominal ascent-steered insertion are
verified; the current deck landing is verified separately.

**Open, with measured mechanisms:**

| gap | mechanism | where |
| --- | --- | --- |
| Entry energy | current peak **251.17 kPa** at 16.622 km / Mach 4.845 and **10.071 g**; SC-01 holds thrust at 0.5 above Mach 6.2 | Follow-up sweep; Entry energy |
| Declared corridor | flown 10.07 g vs 4 g and 251.17 kPa vs 50 kPa; heat 266.8 kW/m² inside 1 MW/m² | Follow-up sweep |
| Capture window | 5 × 5 grid: 7/25 Landed, all positive-soft (18.0–631.5 kg); 20/25 trigger terminal alignment hold, 18 exhaust propellant | Follow-up sweep |
| Reserve | 45→30 km entry burn uses 10,149.99 kg (down 1.09 t) and leaves 505.243 kg nominal reserve; coast RCS draw is 360.333 kg | Follow-up sweep |
| Alignment vs fuel | terminal hold costs 450–1,976 kg; two held nodes land with 153.9 / 18.0 kg, 18 end with 0 kg | Follow-up sweep |
| Water model | event-level splashdown semantics only; no coupled post-impact buoyancy/sinking integration | `splashdown.rs`; Water-surface impact |
| RCS fidelity | representative cluster drawing from the final-stage tank | Recorded residuals |
| SC-06 source | dated Falcon User's Guide v8 pinned by SHA-256; stage mass splits, stations, reserve and gear limits remain Representative | SC-06 |
| Global DEM fixture | ETOPO 2022 CSDEM is the documented 4-sample reconstruction, not the full NCEI file | `docs/datasets/earth_etopo2022_30s_v1.md` |

## Recovery deck and downrange entry profile

**Status at the deck introduction; superseded by
[Recovery status — current](#recovery-status--current).** The
recovery target can now be a body-fixed sea-surface deck supplied with
`--recovery-deck <latitude>,<longitude>`. The deck is a simulation asset, not a
presentation prop:

- The input is **terrain-radial** latitude/longitude on the catalog mean radius,
  the same convention as the terrain source, capture poses and impact logs. It
  is deliberately not WGS-84 geodetic: at mid-latitudes the two differ by about
  0.15° (17 km), which is larger than the deck itself.
- The authoritative deck state is refreshed from the shared ephemeris every
  recovery tick, so the platform rotates with the Earth. It is anchored, not
  station-kept in an inertial frame; an inertial target would drift hundreds of
  kilometres over a return flight.
- Guidance measures deck altitude against the deck, not the terrain radar
  altitude. Over the ocean the terrain datum is the sea floor about 3.2 km
  below, which previously delayed the terminal ignition.
- Deck contact resolves the touchdown verdict in the deck frame. A deck crash
  now records the scorecard and emits one terminal crash event, like a ground
  crash.
- The downrange profile suppresses boostback, starts in `EntryDescent`, lights
  a latched three-engine entry burn from 70 km to 55 km, then keeps three
  engines for the high-speed landing burn and drops to the center engine only
  when both speed and altitude are low. Available thrust is evaluated for the
  selected engine subset; the return-to-launch profile still selects the full
  stage, so its measured crash is unchanged.

**Measured flight (25 t experimental reserve, Starbase, deck at
25.57427, −89.31169).** Separation and insertion are unchanged. The entry burn
lights at 70.0 km at 2,496 m/s with 24,521 kg aboard and cuts off at 55.0 km at
2,273 m/s with 14,008 kg. Powered descent begins at 4.994 km and 1,065 m/s; the
deck contact occurs at **242.35 m/s descent, 25.13 m/s lateral and 134.1° tilt**
with 14,008 kg still aboard. This is a deck crash, not a landing. The remaining
blocker is entry energy and flight-path shaping: the stage crosses the terminal
gate at about 1.0 km/s, and a three-engine retro burn from 5 km cannot remove
that energy. This is the same lift/crossflow gap recorded in residual 7 and the
SC-03 residuals, not a tuning problem. The committed vehicle configuration stays
at the 15 t reserve; 25 t is an experiment and is not committed.

## RCS telemetry attribution — 2026-11-14

**DEFECT — fixed, VERIFIED.** The headless summary reported one
`propellant_used_kg` from whichever `RocketRcs` entity the query returned first.
The recovering booster stays in the normal rocket pipeline and carries its own
RCS cluster, so the printed value could silently be either vehicle. It was the
booster's: 15.887217 kg.

Reporting is now per vehicle, labelled by role and entity:

| vehicle | entity | RCS propellant used |
| --- | --- | ---: |
| primary (Falcon 9 upper stage) | `1v0` | 42.482986 kg |
| recovering booster | `2v0` | 15.887217 kg |

The primary value reproduces the 42.483 kg recorded for the per-thruster split
work, which the single-number summary had made unverifiable. The two figures are
different vehicles drawing from different tanks; neither is a correction of the
other. A unit test spawns one primary and one recovering vehicle and asserts both
rows carry the right role and their own draw.

This is a reporting change only. No allocation, torque, mass flow or propellant
accounting changed, and the flight's final state is identical.

## Touchdown acceptance rejects tumbling bodies and water landings — 2026-11-14

**DEFECT — fixed, IMPLEMENTED.** Two acceptance holes surfaced while measuring the
capture envelope:

1. **A tumbling body could be "landed".** `evaluate_touchdown` judged only the
   sampled contact-point speeds, slope and tilt. A wreck rotating at ~5 rad/s can
   present a point that is momentarily moving at 0.15 m/s while its centre falls
   at ~19 m/s, which passed every limit and recorded a *Landed* splashdown after
   the propellant had already run out. `TouchdownCriteria` now carries
   `max_angular_rate_radps` (default 0.5 rad/s): a controlled touchdown is not
   rotating, so a high body rate is a crash whatever the sampled point says.
2. **Water arrival could be a landing.** A booster cannot land on water. A
   water contact is now always a crash, and the splashdown event is emitted from
   the crash path. The verdict and the scorecard stop calling a lost stage
   "Landed (water)".

Both call sites pass the authoritative body angular rate. Deck landings are
unaffected because a settled deck contact is already below 0.5 rad/s; the three
verified decks below are unchanged to every printed digit.

A 5 × 5 deck grid then measured the capture envelope: roughly 50 m up-track and
50 m cross-track, with 127–670 kg of margin depending on direction, and every
out-of-envelope case exhausting propellant. The table is in **Deck touchdown
verification — 2026-11-14**. This is the concrete form of the reserve limit: it
is a placement tolerance, not a landing failure.

Tests: a domain test asserts a 5 rad/s contact crashes while the same speeds at
0 rad/s land, and a `dem`-gated pipeline test places the recovery stage just
above open Gulf water and asserts the verdict is `Crash` with
`over_water = true`, never `Landed`.

## Terminal descent ignores lateral alignment — 2026-11-14

**DEFECT — identified, not yet fixed.** Tracing the 25 t case explained its
8.67 m/s lateral arrival, and the cause is a guidance limitation rather than fuel:
the terminal law commands a descent-rate profile **without checking lateral
alignment**. It therefore crosses the deck plane even when it is tens of metres
away, ends up below deck height, and spends the remaining seconds trying to
converge sideways.

Measured from the `rocket_landing` trace, 25 t stage on its own track:

| t (s) | deck-relative altitude | vertical | lateral | lateral error |
| ---: | ---: | ---: | ---: | ---: |
| 533 | positive | −1.5 m/s | 2.8 m/s | 78.1 m |
| 534 | 0 (crossed the plane) | −1.7 m/s | 2.8 m/s | 78.1 m |
| 541 | 0 | −1.7 m/s | 1.1 m/s | 51.0 m |
| 548 | 0 | −1.8 m/s | 1.2 m/s | 29.7 m |
| contact | 0 | −1.63 m/s | **8.67 m/s** | ~25 m |

The stage flew under the deck plane for roughly 14 s. It was not under water:
the deck is spawned on the catalog mean-radius sphere, while the local EGM2008
sea surface there is 27.2 m lower, so that gap is real air in the model. The
landing law used it as extra working room, converged late, and the lateral speed
at contact exceeded the 3 m/s limit.

Why the three committed landings are unaffected: their arrival lateral error is
inside what the remaining descent can null, so the same law converges before
contact. The defect only shows when arrival error is large — exactly the 25 t
case, and any future mass or trajectory change.

The obvious correction is to gate the descent on lateral alignment: hold above
the deck until the error is within reach of the remaining propellant and rate
authority. That costs fuel, which is the currency this stage does not have much
of, so it is a design decision rather than a free fix. It is recorded as an open
GAP with a measured mechanism instead of being silently absorbed by tuning.

## Entry energy is the upstream limit — 2026-11-14

**Measured; no law changed.** Every remaining landing limit traces back to how
fast the stage arrives, and that had never been sampled. An opt-in
`rocket_entry` DEBUG trace now reports the shared atmosphere sample and the aero
force already computed by physics, once per simulation second during
`EntryDescent`/`Reentry`. Enable with `RUST_LOG=info,rocket_entry=debug`.

Traced deck flight (committed 15 t, deck 25.53904, −88.40209):

| altitude | Mach | dynamic pressure | aero deceleration | alpha | airspeed |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 60.5 km | 8.16 | 1.0 kPa | 0.3 m/s² | 173.6° | 2,563 m/s |
| 40.1 km | 7.66 | 11.7 kPa | 4.6 m/s² | 176.1° | 2,430 m/s |
| 29.4 km | 7.91 | 57.5 kPa | 22.7 m/s² | 177.5° | 2,382 m/s |
| 20.3 km | 7.13 | 188.3 kPa | 74.5 m/s² | 178.7° | 2,105 m/s |
| **13.75 km** | **5.26** | **284.9 kPa** | **112.9 m/s²** | 179.1° | **1,551 m/s** |
| 9.8 km | 3.49 | 232.2 kPa | 92.2 m/s² | 179.0° | 1,048 m/s |
| 5.1 km | 1.58 | 94.3 kPa | 37.5 m/s² | 178.7° | 508 m/s |

Peak dynamic pressure is **284.9 kPa at 13.75 km and Mach 5.26**, with an 11.51 g
deceleration. A returning Falcon 9 first stage is subsonic by roughly 10 km; this
one is still at Mach 3.5 there and does not reach Mach 1 until about 6 km. The
stage also coasts to a 169.27 km apogee before the burn, then lights 3 engines at
70.0 km on the descending leg (t≈448 s) and cuts at 55.4 km (t≈460 s), removing
287 m/s of airspeed for 10.25 t of propellant. That net figure hides a misaligned
ignition: at 70 km the stage is 135° off retrograde, so the first ~2.5 s of the
burn add 49 m/s before the aligned remainder removes 334 m/s (see **Coast attitude
limit cycle**). The deficit therefore has two measured components, not one.

### The flight is outside its own declared corridor

`DescentGuidanceConfig` declares a reentry corridor for Earth: 4 g, 50 kPa and
1 MW/m². The measured booster entry against it:

| quantity | declared limit | measured peak | where |
| --- | ---: | ---: | --- |
| dynamic pressure | 50 kPa | **284.9 kPa** (5.7×) | 13.75 km |
| load factor | 4.0 g | **11.51 g** (2.9×) | 13.75 km |
| heat flux | 1,000 kW/m² | 314.8 kW/m² (inside) | 20.3 km |

This is a reporting gap as much as a trajectory one. The corridor is enforced by
`AutopilotMode::Reentry`, which the downrange profile never enters: it flies
`EntryDescent` and holds exactly retrograde. Even if it did enter, the existing
law's response to a violation is a 90° bank to "increase drag", which on a
cylinder in engines-first flow means presenting the side of the vehicle to a
Mach 5 stream — not a credible manoeuvre.

So the declared limits describe a lifting orbital reentry, not this ballistic
booster lane, and nothing checks that lane against them. The flight exceeds two of
the three limits and runs silently. Recording it is the honest outcome: enforcing
them would require either a lift-modulated entry (which does not exist here) or a
separate booster corridor that states what this vehicle can actually take — and
that needs a real structural/thermal reference, not a number chosen to make the
trace green.

Two things follow, and they are different in kind:

1. **Attitude is not the problem.** Alpha holds 173–179° through the whole entry:
   the stage stays engines-first, which is what the retrograde hold asks for. The
   attitude loop is doing its job.
2. **Energy is the problem, and it is a documented model limit.** The 70→55 km
   burn is representative of the real profile, but the SC-01 retro-propulsion
   correlation supplies roughly half nominal thrust at Mach 9, so the stage
   removes far less velocity than a real entry burn would. Nothing in guidance can
   recover that; it is the same correlation already recorded for SC-01 and
   deliberately not tuned.

   Checked against the configuration rather than restated: Earth uses
   `retro_propulsion_mach_threshold = 1.2` and `base_pressure_coefficient = 0.1`,
   and `retro_propulsion_effectiveness` clamps the Mach *excess* at 5. The binding
   clamp is therefore the excess, not the 0.1 effectiveness floor: everything
   above Mach 6.2 sits at exactly **0.5**, which is why a Mach 8–9 entry burn
   keeps half its thrust. At Mach 3 it is 0.82 and at a Mach 1.5 terminal burn
   0.97, so the penalty is confined to the high-Mach entry burn. A domain test now
   pins those values.

It also shows the *shaping* gap in its real form: the vehicle holds exactly
retrograde, so it flies the ballistic track with zero commanded lift. There is no
cross-range control during entry — the deck must sit on that track, which is
exactly the ~50 m window measured above. Using the existing lateral
normal-force model to trim a few degrees of alpha is the only guidance-side way
to widen it, and that is a new flight law rather than a defect fix, so it is not
added here.

## Entry lift trim: attempted, not adopted — 2026-11-14

**Experiment.** With ~16 m/s² of normal-force authority available at peak dynamic
pressure, a bounded entry trim should be able to steer the ground track. One was
implemented by inverting the existing normal-force model: command a cross-range
acceleration (bounded at 0.5 g, 100 s time constant), divide by
`q · C_n · A / m` to get a trim angle, cap it at 10°, and tilt the retrograde
attitude along the cross-range axis by that angle.

Two variants were flown, both at the committed 15 t configuration:

| variant | outcome |
| --- | --- |
| cross-range axis from air-relative velocity | crash 2,128 m from the deck, 4,260 kg unused |
| axis from inertial ground track (≥50 m/s heading) | crash 2,565 m from the deck, 4,161 kg unused |

Both moved the stage **kilometres** off the ballistic track instead of a few
hundred metres. The terminal law then never ignites — its stopping-distance gate
sees a target beyond reach — so the stage crashes with propellant still aboard.
Deck placement barely changed the result (four placements within 120 m of each
other all crashed at 215.5 m/s), which shows the miss was created during entry,
not at the deck.

**Decision: not adopted, reverted.** The committed entry law is unchanged and the
verified deck landing reproduces exactly (1.338214 m/s vertical, 625.55279 kg
left).

Why this stops here rather than being tuned: the trim is a genuine feedback law
whose authority grows with `q²`-like scaling, and the observed excursion is
consistent with a systematic bias rather than a mis-set gain — the commanded
acceleration integrates over more than a minute of entry. Refining it would mean
iterating gains and schedules until decks land, which is exactly the "tune until
the demo works" pattern this project forbids. A sound version needs a properly
conditioned steering frame, a trim schedule tied to dynamic pressure and an
independent validation case (a known entry range from a reference trajectory),
none of which exists here.

Recording it is still useful: it quantifies the trap. Lift authority at peak `q`
is real, but using it without a reference turns a 50 m placement tolerance into a
kilometre-scale error.

## Alignment-gated descent: measured, not adopted — 2026-11-14

**Experiment.** The obvious correction to the alignment defect above was
implemented and flown: cap the descent rate by the time the lateral loop needs,
so the vehicle hangs rather than gliding under its own deck. The cap uses only
existing quantities — the 12° tilt envelope gives lateral authority
`g·tan(12°) ≈ 2.08 m/s²`, then `time = |v_lat|/a + √(2·|error|/a)` and
`rate ≤ altitude/time`.

It works, and it costs too much:

| measured | current law | alignment-gated |
| --- | ---: | ---: |
| 15 t grid landings (25 placements) | 9 | 7 |
| 15 t landing margins | 127–670 kg | 58–342 kg |
| 15 t placements lost | — | (0, −50) and (−50, −50) |
| 25 t on its own track | crash, 8.67 m/s lateral | **landed**, 1.216 m/s vertical, 1.207 m/s lateral, 0.445° tilt, 2,420.22 kg left |

The gate turns the heavy-vehicle lateral failure into a clean landing, but at the
committed 15 t configuration it spends 200–400 kg of the margin that makes the
current window work, and two previously successful placements now run dry. Hanging
is expensive: at ~28 t a hover burn costs on the order of 100 kg/s.

**Decision: not adopted.** The committed law is unchanged and the three verified
landings reproduce exactly (625.552795, 267.464508, 455.929352 kg). Recording the
measurement keeps the trade explicit and reversible: if the reserve or entry
trajectory ever change so that arrival error grows, this is the mechanism to
revisit first, and the numbers above say what it will cost.

This is a control-design trade, not a bug fix: the current law converts the deck's
27 m freeboard above the local sea geoid into lateral working room, and the gate
refuses to use it.

## Reserve trade measured — 2026-11-14

**Experiment; the committed configuration is unchanged.** The open reserve
question was whether 25 t simply widens the 15 t capture window. It does not.
Both variants were flown through the same 25-point deck grid, with the only
difference a temporary local edit to `falcon9.ron`
(`recovery_propellant_reserve_kg: 25_000.0`). That edit was reverted; the
committed asset and its configuration hash are verified below.

| measured | 15 t (committed) | 25 t (experiment) |
| --- | --- | --- |
| vehicle configuration SHA-256 | `c245abf9…a596` | `79f7a6a8…b651` |
| 5 × 5 grid around 25.53904, −88.40209 | 9 landings, 127–670 kg left | 0 landings, all crash |
| contact at the best grid cell | 1.34 m/s vertical, 2.03 m/s lateral, 626 kg left | grid never reached the deck |
| where the stage actually comes down | at the deck | 25.57579, −89.33067 |
| a deck placed on that track | — | 1.63 m/s vertical, **8.67 m/s lateral**, 2,779.65 kg left → crash |

Three results matter:

1. **Reserve changes the trajectory, not just the margin.** With 25 t the stage
   enters heavier and its ballistic track moves about 92 km downrange. At the
   committed deck the ignition gate is never satisfied: the stage passes
   overhead and crashes at 271.8 m/s with 14,008 kg still aboard — the same
   post-entry-burn mass the older experiment reported.
2. **On its own track, 25 t fails on lateral speed, not fuel.** It reaches the
   deck plane at 1.63 m/s vertical, comfortably inside the 5 m/s limit, while
   still drifting 8.67 m/s sideways against a 3 m/s limit, with 2.78 t of
   propellant unused. Extra propellant cannot buy that back with the current
   terminal gains: the heavier vehicle responds more slowly to the same
   attitude commands.
3. **So "more reserve" is a mission-design change, not a free widening.** A
   reserve change invalidates the deck placement, the entry track and the
   terminal tuning together.

The committed 15 t configuration stays. Restoring the asset reproduces the
committed hash `c245abf9615e…a596` and the deck at 25.53904, −88.40209 lands
again with 625.552795 kg left, identical to the verified run.

This is also why the reserve is recorded as a **GAP with a measured shape**
rather than a defect: the 15 t envelope is ~50 m of placement tolerance, and the
25 t alternative trades that for a shifted track and a lateral-speed failure
that the current fixed terminal gains cannot absorb.

## Water-surface impact — 2026-11-14

**DEFECT — fixed, IMPLEMENTED.** Collision used `TerrainSource::height_m` directly.
That field is signed bathymetry over an ocean, so a stage that missed its deck
fell **through** the rendered sea surface and was stopped at the sea floor
3.3–3.4 km below. Radar altitude, impact speed and the crash location were all
measured against the seabed.

### What changed

- `terrain_collision::contact_surface_height_m` returns the source's sea-level
  datum where the surface is open water, and the terrain height otherwise.
- The datum is `TerrainSource::sea_level_height_m`, **not zero**: on Earth it is
  the local EGM2008 undulation. Comparing against zero is wrong by tens of metres
  at the sites this simulator launches from.
- Water is decided by the source's own `SurfaceClass`, not a height comparison.
  A graded coastal pad can sit within a metre of the datum and is still a built
  platform; a height test would have moved the launch pad by that margin.
- Over water the contact normal is the sea-level radial direction and the slope
  is zero, because a sea surface is a geoid, not the sloped seabed.
- `contact_altitude_m` applies the same rule to spent-stage debris despawn, so
  debris stops at the surface rather than 3.3 km below it.

Bathymetry is untouched: it remains terrain data for depth, materials and
rendering. It is simply not the surface a vehicle can strike.

### Measured effect

Both recovered vehicles are over the Gulf. The deck landings below are unchanged
to every printed digit, because they contact the deck, not the sea.

| flight | before (sea floor) | after (sea surface) |
| --- | --- | --- |
| RTLS stage, no deck | 186.155 m/s vertical, 31.822 m/s lateral, 8.726° tilt, 706,186.117 m miss | 205.075 m/s vertical, 77.242 m/s lateral, 16.407° tilt, 705,303.064 m miss |
| deck 25.53897, −88.40277 (out of fuel) | 168.434 m/s vertical, 34.346 m/s lateral | 22.670 m/s vertical, 3.555 m/s lateral, 1.316° tilt |

The RTLS impact is now faster and more tilted because it is arrested 3.4 km
higher, earlier in the same fall. That is the honest measurement; the previous
figures described a seabed impact. The primary vehicle is unaffected: mass
23,858.331 kg, the same final position and velocity, 201.178314 × 199.975904 km.
The RTLS recovery remains a crash and is still not a landing.

### A test artifact this exposed

`safe_leo_insertion_app` constructs a 200 km orbital state on top of the ascent
fixture, which leaves `GroundRest` latched. The contact system therefore damped
this orbiting vehicle's velocity along the local surface normal every tick, and
the committed baseline encoded that damping — including the old seabed normal.
The fixture now clears `GroundRest`, and `leo-insertion-safe` was **deliberately
re-recorded** with an `intended_baseline_divergence: Expected` audit entry naming
the artifact. Tick 2 now records the undamped 7788.52 m/s circular state instead
of a 0.829× damped value. No physics, tolerance or guidance changed to make the
test pass, and the other two baselines remain bit-identical.

The pad-holding and recovery fixtures now pin their launch pad through the
existing `PadPinnedTerrain`, declaring it land. Without the `dem` payload pyramid
the procedural fallback puts Kennedy Space Center ~991 m below sea level, which
is a data-availability artifact, not a pad; the fixtures previously inherited it.
That keeps both feature configurations testing the same geometry.

### Validation

- `cargo fmt --check`, both checks, `cargo clippy --all-targets --features dem --
  -D warnings`: PASS.
- `cargo test --features dem`: **1,276 library tests passed**, two ignored.
- `cargo test --no-default-features`: **1,222 library tests passed**, two ignored.
- `openspec validate --all --strict`: 43 items pass.
- `cargo build --release --features dem`: PASS.
- Three-mode release smoke, 15 s each: exit 124, no ERROR/panic matches.
- Headless: three deck landings (all `Landed`, identical to the pre-change
  figures), one out-of-fuel deck crash, and the RTLS re-flight above.

### Measured capture envelope

The three verified decks are not an isolated coincidence: a 5 × 5 grid of
placements around 25.53904, −88.40209 (25 m spacing, 25 flights) gives a coherent
envelope. `Δalong` is positive down-track; `Δcross` positive to the east.

| Δalong (m) | Δcross −50 | −25 | 0 | +25 | +50 |
| ---: | --- | --- | --- | --- | --- |
| −50 | 262 kg | 568 kg | 670 kg | crash | crash |
| −25 | 130 kg | 459 kg | 629 kg | crash | crash |
| 0 | 127 kg | 455 kg | 626 kg | crash | crash |
| +25 | crash | crash | crash | crash | crash |
| +50 | crash | crash | crash | crash | crash |

Reading it honestly:

- The capture window is roughly **50 m up-track and 50 m cross-track**, not a
  radius around a point, and it is strongly asymmetric. Every landing is at
  Δalong ≤ 0 and Δcross ≤ 0.
- The margin depends on direction, not just distance: 670 kg when the deck sits
  50 m up-track, but only 127 kg when it sits 50 m to one side at the same
  distance.
- Every failure at +25 m or beyond is propellant exhaustion (0 kg left), not a
  control limit. The stage reaches the deck plane with nothing left to arrest the
  last metres and falls into the sea, which is now correctly a crash. Part of that
  reserve never reaches the terminal burn: the coast attitude limit cycle spends
  504.8 kg of it in RCS (see **Coast attitude limit cycle**), 44.6 % of the
  625.553 kg a landed stage has left.
- One earlier placement, 25.53897, −88.40277, is outside this grid and crashes
  the same way.

That makes the remaining limit concrete: with the committed 15 t reserve the
stage can absorb about a 50 m deck-placement error in one favourable direction,
and essentially none in the other. Widening it needs either more entry-burn
reserve or less entry Δv loss (SC-01 / lift), not more terminal gain.

The grid is a coarse sample: the true boundary lies between nodes, so these are
bracketing measurements, not a fitted contour.

Water is still not modelled as a fluid: there is no splashdown, buoyancy, or
wetting. A water contact is a surface arrest and a crash verdict, which is the
honest limit of this change.

## Deck touchdown verification — 2026-11-14

**VERIFIED for three specified headless deck placements, not the general
recovery envelope.** Each placement was flown twice, with independent processes
and one run of each pair using the debug trace; every repeated recovery summary
matches its pair to all printed digits and remains `Landed` through T+656.25 s.

### Defects corrected

1. Terminal gimbal allocation used requested throttle while actuation applied
   slew-limited throttle. During the retrograde-to-terminal handover the request
   was ~0.10 while physical throttle was ~0.34. Allocation now shares the exact
   upcoming throttle calculation with actuation, including the selected engine
   envelope. A fixed-system test without RCS verifies delivered gimbal torque
   against requested torque in both increasing and decreasing throttle slews.
   Other phases retain their existing allocation policy; actuation itself is
   unchanged. The flight still missed with this fix alone.
2. Deck guidance used cylinder-center altitude, but contact uses the rotated
   lower extent. A nearby deck-placement trial crossed the real deck at
   10.42 m/s before the 15 m flare had begun, with 937 kg still aboard. Guidance
   now projects the **same lower-extent point onto the same deck normal** as the
   contact solver. A regression compares pad and deck flare commands at equal
   clearance, including a tilted vehicle. This fixes the geometric delay rather
   than retuning a flare constant or moving the contact plane.
3. The terminal lateral loop ran at ~0.35 rad/s while the booster needs roughly
   1 s to slew 10° of thrust vector. It therefore reversed its command faster
   than the airframe could follow: the measured failure held a 12° target with a
   24° attitude error and reached 17.1° tilt at contact. The position/velocity
   gain pair is now a second-order loop at 0.15 rad/s with damping ratio 1.5
   (0.0225 /s² and 0.45 /s), deliberately overdamped for the inner-loop lag.
   Two pure tests guard this: one rejects an outer loop closer than 3× to the
   observed ~0.5 rad/s attitude rate, and one integrates the loop with a 0.35 s
   attitude lag and requires it to stay inside the 12° envelope. The first test
   fails for the previous 0.12 / 0.9 pair, so it guards the actual regression.

These are representative control settings, not validated Falcon 9 flight
software. No thrust, drag, lift, mass, engine-limit or touchdown criterion was
changed.

An opt-in `rocket_landing` DEBUG trace samples authoritative clearance, lateral
error/speed, actual/commanded tilt, attitude error, throttle and fuel once per
simulation second with an entity identifier. Enable with
`RUST_LOG=info,rocket_landing=debug`. It adds no force or guidance state.

### Flight evidence and limits

```sh
cargo build --release --features dem
RUST_LOG=info target/release/headless_scenario --site starbase \
  --recovery-deck <lat>,<lon> --steps 42000 --scenario <id>
```

All three placements below are `Landed` in two independent runs each, with
recovery summaries identical to every printed digit. Nothing differs between
the repeats, so the landing is deterministic for a fixed mission input.

| deck (terrain-radial) | vertical | lateral | tilt | fuel left | centre offset |
| --- | ---: | ---: | ---: | ---: | ---: |
| 25.53904, −88.40209 | 1.338214 m/s | 2.029191 m/s | 0.863950° | 625.553 kg | 20.711 m |
| 25.538992, −88.402547 | 1.329556 m/s | 0.633947 m/s | 0.371857° | 267.465 kg | 13.036 m |
| 25.53902, −88.40232 | 1.328258 m/s | 1.276469 m/s | 0.577652° | 455.929 kg | 12.234 m |

The third column of placements is the range over which this guidance converges
without retuning. The middle placement is the one that crashed at 17.1° tilt
before the bandwidth change; it now lands at 0.37° tilt with 267 kg left, which
is the smallest measured margin and the closest to the fuel limit.

All three placements were re-flown on 2026-11-16 after contact logging gained
six-decimal coordinates (the previous two decimals quantised the reported point
to about a kilometre). Every summary reproduces the table above to the printed
digit, so the finer logging changed the record, not the flight.

The landing is now also a regression test,
`committed_deck_landing_reproduces_its_verified_touchdown`, which flies the first
placement for 42,000 fixed steps and requires one touchdown, no crash or
splashdown, a recovery-phase contact time, and the recorded approach band
(0.5–2.5 m/s vertical, lateral ≤ 2.5 m/s) parsed from the typed event. It returns
early when the Earth DEM payload is absent, so CI without the dataset skips it
instead of asserting a landing on the procedural fallback. The suite count rises
to **1,276 with `dem`**; the no-default count is unchanged at 1,222.

`centre offset` is the scorecard distance from the deck centre to the vehicle
**centre**, not the footprint test. Contact latches on the rotated lower extent,
so a tilted vehicle can show a larger centre offset than its contact point; all
three passed the unchanged 25 m bounded deck check.

The existing deck extent, touchdown criteria and landing-gear energy-capacity
check accept these contacts. No thresholds were relaxed. The final inertial speed
is ~419.19 m/s because the landed vehicle co-rotates with Earth; it is not a
deck-relative landing speed. Guidance and contact continue to use physical state.

Deck position is a mission input, not a fitted physics coefficient. A fourth
placement, 25.53897, −88.40277, still **crashes**: it exhausts propellant before
the deck and falls to the sea floor at 168.43 m/s vertical, 34.35 m/s lateral and
11.49° tilt with 0 kg left. That is a fuel-margin limit rather than a control
limit — the stage was inside the footprint laterally but had nothing left to
arrest the fall. The verified envelope is therefore bounded: convergence works
for a deck near the natural track, and the committed 15 t reserve leaves little
margin when the required diversion grows. No universal landing capability is
claimed.

The committed reserve remains 15 t. SC-01 retro-thrust, drag, lift, engine limits,
landing criteria and vehicle configuration are unchanged. Measured margins of
626 kg / 267 kg / 456 kg are for these scenarios, not a certified operational
reserve, and the 267 kg case shows how thin the margin can get.
Water-surface impact modelling, entry-lift/flight-path fidelity, RCS station/tank
fidelity (the cluster remains representative) and SC-06 immutable-source
promotion remain open. RCS *reporting* attribution is fixed.

RTLS was deliberately re-flown for 345,600 ticks with no deck. Its impact figures
changed once water became the collidable surface, and are recorded under
**Water-surface impact — 2026-11-14**. The primary vehicle is unchanged:
23,858.331 kg, the same final state, 201.178314 × 199.975904 km. Vehicle, terrain
and kernel hashes are the same, and the committed regression artifacts pass.

### Validation for the touchdown correction

- `cargo fmt --check`, both checks (all-targets with `dem`, no-default-features),
  and `cargo clippy --all-targets --features dem -- -D warnings`: PASS.
- `cargo test --features dem`: **1,270 library tests passed**, two ignored.
- `cargo test --no-default-features`: **1,218 library tests passed**, two ignored.
- `openspec validate --all --strict`: 43 items pass.
- `cargo build --release --features dem`: PASS.
- Release solar/craft/rocket smoke, 15 s each: exit 124, no ERROR/panic matches.
- Debug `cargo run`, `cargo run -- craft`, `cargo run -- rocket`, 15 s each:
  each creates its mode window, exits 124 and has no ERROR/panic matches.
- Headless: three verified deck landings, each run twice; one fuel-limited deck
  crash; RTLS re-flight. Measurements above distinguish a landing from completed
  execution.

## Coast attitude limit cycle spends the landing reserve — 2026-11-14

**Measured, not new physics. No control law changed.** The separated booster is
commanded to flip engines-first right after staging, and with the representative
thruster cluster that flip never converges in vacuum. The attitude loop
limit-cycles for about five minutes and draws **504.803 kg** from the final-stage
main tank, of which **501.3 kg** is spent after separation:

| T+ s | cumulative RCS draw | phase |
| ---: | ---: | --- |
| 145 | 1.306 kg | just after separation, flip begins |
| 244 | 163.609 kg | first overshoot |
| 344 | 327.550 kg | second |
| 444 | 491.479 kg | fourth |
| 464 | 502.641 kg | aerodynamic damping takes over |
| 656 | 504.803 kg | touchdown |

Reproduce with `RUST_LOG=info,rocket_rcs=debug` (added by this record; it samples
the allocation once per simulated second and computes nothing).

**Mechanism.** The PID commands a body angular acceleration and scales it by the
current inertia, `I·(kp·e + ki·∫e − kd·ω)`, clamped at `output_clamp = 1.0e8 N·m`.
With `kp = 10` and `I ≈ 5.2e6 kg·m²` the loop asks for `5.2e7 N·m` per radian of
error, so the command reaches the 1.0e8 clamp at about 110° and exceeds the
cluster's authority at any error above about 0.006°. The cluster's per-axis
authority is **5.0e3 N·m** (a 2,500 N thruster on the fixed 2 m arm), so at the
150–163° peaks the delivered torque is four orders of magnitude smaller than the
command, and it is saturated for the whole manoeuvre.

The stage's transverse inertia at separation is about **5.2e6 kg·m²** (40.6 t,
41.2 m, 1.85 m radius), so the available angular acceleration is only
**≈1e-3 rad/s²**. That gives a peak rate of 0.05–0.09 rad/s for a 163° flip, and
the stopping distance at that rate is `ω²/2α ≈ 1.3–4 rad` — as large as the
manoeuvre itself. The PD law has no braking curve, so it keeps commanding torque
in the direction of the error until the error changes sign, then overshoots by
roughly the full braking distance. The measured error starts at 163°, returns to
13–22°, and swings back out to about 150° four times, at a rate peaking at
**0.090 rad/s**, with the cluster saturated at 7,071 N·m (two axes at full
authority) throughout. It only settles once dynamic pressure arrives at about
T+464 s and the atmosphere damps the rate.

**Why it matters.** The cluster draws from the final-stage tank (the documented
SC-04 simplification), so this is propellant the landing burn cannot use. It is
**44.6 %** of the propellant that would otherwise be touchdown margin
(504.803 kg spent versus 625.553 kg left). Of the 15 t reserve, the entry burn
uses 10.255 t (14,502 → 4,247 kg), the landing burns about 3.62 t, the coast
limit cycle 0.505 t, and 0.626 t remains. The entry burn is still the dominant
consumer, so this does not overturn the entry-energy conclusion — but the
"propellant exhaustion" failures in the capture grid are not purely a landing-burn
shortfall.

The RTLS profile spends only **15.887 kg** on the same booster (recorded under
**RCS telemetry attribution**). Its boostback burn lights immediately after
separation, so the gimbal can flip the stage; the downrange profile has no burn
until 70 km and leaves the whole flip to the cluster. That contrast is consistent
with the mechanism above and is a measured difference between the two profiles,
not a proven decomposition.

### The entry burn lights while the stage is still 135° off retrograde

The burn gate is altitude/velocity only; the attitude law is the only alignment
mechanism, and the limit cycle means it has not converged at 70 km. The same
flight, `RUST_LOG=info,rocket_entry=debug`:

| T+ s | throttle | alpha | airspeed |
| ---: | ---: | ---: | ---: |
| 447 | 0.000 | 40.6° | 2,675.9 m/s |
| 448 | 0.156 | 45.3° | 2,680.8 m/s |
| 449 | 1.000 | 67.7° | 2,723.5 m/s |
| 450 | 1.000 | **135.7°** | **2,729.6 m/s** |
| 451 | 1.000 | 172.7° | 2,699.3 m/s |
| 460 | 0.000 | 174.5° | 2,395.5 m/s |

The first ~2.5 s of thrust point mostly prograde: airspeed **rises 49 m/s** to a
2,729.6 m/s peak before the gimbal slews the stage to 173° at up to 1.33 rad/s.
Gravity along the ~31° flight path accounts for only about 10 m/s of that rise, so
the rest is thrust. The aligned part of the burn then removes 334 m/s. The recorded net is the familiar
287 m/s, but it understates the burn: the stage pays for a prograde impulse and
then buys it back. This is a second cost of the coast limit cycle, and it means
the "entry energy" deficit has two measured components — the SC-01 high-Mach
thrust correlation and a misaligned ignition.

The code comment that claimed the attitude law had already pointed the engines
into the flow was wrong and now records the measurement instead. No gate changed:
an attitude interlock would delay the burn and move the track, which re-places the
verified decks.

**Not fixed here, deliberately.** The sound remedies are an authority-aware
attitude command — a rate-limited reference or a time-optimal braking curve built
from the delivered torque and the current inertia — or a representative cluster
with realistic authority. Both are control-design changes, not gain tweaks:
either one changes the attitude timeline through entry, which moves the ballistic
track and therefore re-places every deck and re-opens the three verified
landings. Iterating `kp`/`kd` until the oscillation disappears is exactly the
gain-tuning this project forbids. The first attempt at the first remedy is
recorded next; it did not pay for itself.

## Saturation-aware braking and an RCS deadband: attempted, not adopted — 2026-11-14, re-flown 2026-11-16

**Experiment.** Two pieces were added, both gated on "engine off and dynamic
pressure below 100 Pa", so ascent and every powered phase kept the existing law:

1. `saturated_braking_torque`: the braking half of a time-optimal
   double-integrator slew. When the remaining angle is smaller than
   `ω²/(2α)`, command the available deceleration along the error axis instead of
   the PID's over-large acceleration. `α` is the cluster authority over the
   largest inertia component, so the torque is bounded per axis by construction.
2. A limit-cycle deadband of 0.5° and 0.01 rad/s, so an on/off cluster shuts down
   inside a band it cannot null, instead of firing at every small error.

Three domain tests were written for the braking function (engagement condition,
per-axis bound, and a closed-loop double integrator that stops within 1 % of the
theoretical `2·sqrt(θ/α)` without the limit cycle) and passed.

**Measured, deck flight 25.53904, −88.40209:**

| quantity | committed | brake + deadband |
| --- | ---: | ---: |
| coast attitude error | 0–163°, four excursions | settles to ~10° by T+215 s, then 10–43° |
| RCS draw, recovering stage | 504.803 kg | **461.530 kg** |
| entry-burn ignition / cutoff | 2,680 → 2,393 m/s | 2,680 → **2,246 m/s** |
| entry-burn propellant | 10.255 t | **11.010 t** |
| propellant at burn cutoff | 4,247 kg | **3,528 kg** |
| outcome | deck landing, 625.553 kg left | water impact 1.9 km off, 213.3 m/s, 3,528 kg aboard |

**Re-flown on its own track.** The 1.9 km miss was a deck-placement artifact, not
a guidance failure. The splash point measured with six-decimal contact logging is
25.521658, −88.402271 (the track moved almost purely in latitude; longitude is
unchanged to 2e-4°). With a deck there, the same build reaches the terminal gate,
lights, and touches the deck plane at **21.456 m/s vertical, 2.080 m/s lateral,
0.629° tilt, 21.2 m from the centre, with 0 kg**. The numbers repeat bit-for-bit
in a second process. Guidance and contact are therefore fine; the whole deficit
is the **719 kg** the aligned burn spends, worth about 0.6 t of terminal
propellant.

**The misalignment is the larger term.** Comparing the two flown burns at the
same interface speed is what makes the cost visible. The committed burn removes
287 m/s for 10.255 t (0.0280 (m/s)/kg) because part of its impulse is lateral.
The aligned burn removes 434 m/s for 11.010 t (0.0394 (m/s)/kg). To remove the
committed 287 m/s at the aligned efficiency needs about **7.3 t**, so the
misalignment costs roughly **2.9 t** for the same entry state. That is an
interpolation between two measured burns, not a third flight, and it is an order
of magnitude larger than the 0.5 t RCS overhead. Realizing it requires a Δv or
entry-state burn gate instead of the fixed 70→55 km band; choosing that target is
the same uncited entry-requirement problem as the corridor, so it is recorded
rather than adopted.

**Why the deadband did not rescue it.** Two bands were flown:

| RCS control | attitude / rate band | RCS draw | outcome |
| --- | --- | ---: | --- |
| braking only | — | 462.094 kg | 21.456 m/s, 0 kg |
| braking + fixed band | 0.5° / 0.01 rad/s | 461.530 kg | same trajectory; band never reached |
| braking + derived band | 2.9° / 0.01 rad/s | 450.929 kg | 37.665 m/s, 20.746° tilt, 163 m off, **1,358.741 kg unused** |

The derived band is the distance needed to stop from the rate band at the
available acceleration, `ω_db²/(2α)`, so it cannot be overshot by its own pulse.
It still saves only 11 kg. The loop asks for more acceleration than the cluster
can deliver at *any* error above about 0.006°, so the thrusters run at high duty
almost continuously; the deadband changes when they shut off, not how hard they
work. Widening the band also degrades the terminal attitude enough that the
lateral loop cannot reach the deck (163 m off with 1.36 t still aboard), so it is
not free.

**Decision: reverted.** Both files were restored; the verified landing reproduces
exactly (1.338214 m/s vertical, 625.553 kg). The experiment did not address the
dominant term and made the propellant budget worse. The two facts it establishes
are worth keeping: the aligned burn is 41 % more efficient per kilogram but costs
719 kg because the altitude gate keeps the slower stage in the 70→55 km band
longer, and the RCS overhead is continuous saturated firing, not a deadband
width.

The next sound attempt is not another bolt-on. It needs both a **cascaded
attitude→rate loop** whose rate command and torque are independently bounded by
the delivered acceleration (a rate loop can hold a small duty instead of
bang-banging), and a **burn schedule that is not purely altitude-gated** — a Δv or
projected-entry-state target, which is a guidance requirement rather than a
tuning constant. Each is a design decision with its own validation, and either
moves the track, so it stays recorded rather than adopted autonomously.

## Earlier terminal recovery revalidation — 2026-11-14

**Superseded by [Deck touchdown verification — 2026-11-14](#deck-touchdown-verification--2026-11-14);
kept because it is the record of the contact-gate and ignition-latch fixes.**
At that point successful full-flight recovery was still a GAP. This section supersedes the earlier deck-contact interpretation
and records a deliberate re-flight of the RTLS reference, rather than assuming
the changed terminal law preserves it.

- One terminal law serves both pad and deck recovery: 25% ignition margin,
  10 m/s minimum descent before the 15 m flare. The lateral gains recorded here
  (0.12 /s² and 0.9 /s) were later superseded by the 0.15 rad/s overdamped loop;
  see **Deck touchdown verification — 2026-11-14**.
- `LandingBurnSequence` is retained in `RocketAutopilot`, which replay already
  captures. Coast → retrograde → terminal is one-way. The previous boolean
  reset at 25 m/s: the first re-flight shut down again at ~65 m when speed rose
  above that threshold and crashed with 1,064.40 kg still aboard. The sequence
  now holds ignition and prevents terminal descent from returning to coast.
  It applies to pad recovery too, without requiring `EntryBurnState` or RCS.
- Three landing engines remain selected until both speed ≤50 m/s and altitude
  ≤100 m; the center engine then owns the low, slow settle.
- Deck contact requires lateral distance within 25 m and contact-point altitude
  in the fixed-step closing band below the plane. Previously a missed deck
  could capture a sea-floor impact ~3.35 km below it. The earlier 25 t “deck
  crash” is therefore historical output from an invalid contact gate, not
  evidence that the stage crossed the deck. The radial lateral check uses a
  circular footprint inscribed in the deck, conservatively excluding corners.
- Temporary recovery, entry, landing and plane-crossing diagnostics and their
  plugin registration have been removed.

### Reproducible final flights

Built with `cargo build --release --features dem`; both commands exited 0:

```sh
RUST_LOG=info target/release/headless_scenario --site starbase --recovery-deck 25.538992,-88.402547 --steps 42000 --scenario recovery-deck-final
RUST_LOG=info target/release/headless_scenario --site starbase --steps 345600 --scenario recovery-rtls-final
```

| measured output | deck, 656.25 s | RTLS, 5,400 s |
| --- | ---: | ---: |
| outcome | sea-floor crash; deck missed | crash |
| contact vertical speed | 166.696370 m/s | 186.154696 m/s |
| contact lateral speed | 41.601202 m/s | 31.822342 m/s |
| contact tilt | 15.450160° | 8.726413° |
| scorecard distance to target | 86.511053 m | 706,186.117161 m |
| final recovery propellant | 0 kg | 0 kg |

The scorecard distance is recorded at terrain contact; it is **not** deck-plane
crossing error. The final deck output exactly matches the diagnostic sequence
flight's recovery summary after diagnostic removal. No deck location sweep or
physics coefficient tuning was used to manufacture a successful contact.

Both columns record a **seabed** contact, which the later water-surface fix
replaced; the RTLS column is superseded by **Water-surface impact — 2026-11-14**.
The deck column is also superseded: that placement now lands (see the deck
touchdown table below).

RTLS revalidation confirms the previous rounded impact figures and the primary
vehicle's accepted 201.178314 × 199.975904 km orbit and final mass 23,858.331 kg.
The anticipated RTLS change did not appear in these measured outcomes: the
reserve is already exhausted. All committed regression artifacts and tolerances
remain unchanged and pass. The `rcs_summary` line originally printed a single
number from the first `RocketRcs` entity it found, without saying which vehicle
that was; see **RCS telemetry attribution — 2026-11-14**.

Run provenance printed by the final RTLS flight:

- vehicle SHA-256: `c245abf9615edf07948e82f9b464b15a4400f9399f20a7da88b367f2acb5a596`
- terrain: `earth-csdem-sha256:2e30bb5498ce9ec8a12020cefde669208f0dba09d5a6b66861fa6e9ee11d33b6`
- ephemeris: `naif-de440-egm2008-primary-v1:b3916ccb53d43a1b55a9ef8d50959ec65d696abfa2935f97973759031a0ea960`

**Reserve decision:** retain the committed 15 t. The measured entry burn consumes
about 10.25 t (14,502 → 4,247 kg, 70 →55 km). SC-01 supplies roughly half nominal
retro-thrust at Mach ~9; this correlation was not tuned. The remaining landing
reserve does not achieve recovery in this flight. Lateral convergence, entry
energy/flight-path shaping and fuel margin remain GAPs; 25 t remains experimental.
Water-surface impact, RCS station/tank fidelity and SC-06 immutable source
promotion remain the previously recorded limitations.

### Current validation

Four additional library regressions cover ignition margin, persistent ignition
and terminal handover, terminal speed excursions, and rejection of deep/outside
deck contacts. Existing tests were retained; counts rise from 1,262/1,210 to
**1,266/1,214**, with two ignored in each configuration.

| check | result |
| --- | --- |
| `cargo fmt --check` | PASS |
| `cargo check --all-targets --features dem` | PASS |
| `cargo check --no-default-features` | PASS; existing feature-disabled warnings |
| `cargo clippy --all-targets --features dem -- -D warnings` | PASS |
| `cargo test --features dem` | PASS; library 1,266 passed, 2 ignored |
| `cargo test --no-default-features` | PASS; library 1,214 passed, 2 ignored |
| `openspec validate --all --strict` | PASS, 43 items |
| `cargo build --release --features dem` | PASS |
| release binary smoke, solar/craft/rocket, 15 s each | all exit 124; no ERROR/panic matches; startup evidence only |
| `cargo run`, `cargo run -- craft`, `cargo run -- rocket`, 15 s each after debug build | all exit 124; each creates its mode window; no ERROR/panic matches |
| headless deck and RTLS flights | completed; crashes recorded above, landing GAP |

Tests emit logger-already-installed and missing-image-loader messages in minimal
Bevy fixtures despite passing assertions. The three release smoke logs do not.

## Historical validation — recovery-deck commit

The gate for this track is the project gate, run on the recovery-deck commit. It
adds eight tests (three entry-burn sequencing, two body-fixed deck, one deck
input parse, two deck-coordinate validation) and one landing-engine-subset test,
so the floor rises to 1,262 with `dem` and 1,210 without; the previous floor was
1,253 and 1,201.

| check | result |
| --- | --- |
| `cargo fmt --check` | PASS |
| `cargo check --all-targets --features dem` | PASS |
| `cargo check --no-default-features` | PASS (5 pre-existing unused-import/dead-code warnings) |
| `cargo clippy --all-targets --features dem -- -D warnings` | PASS |
| `cargo test --features dem --lib` | 1,262 passed, 0 failed, 2 ignored |
| `cargo test --no-default-features --lib` | 1,210 passed, 0 failed, 2 ignored |
| `openspec validate --all --strict` | 43 passed, 0 failed |
| `cargo build --release --features dem` | PASS |
| three-mode 15 s smoke after the change | `solar`, `craft`, `rocket` all exit 124, zero `ERROR` or panic matches |
| headless Falcon 9 flight (Starbase, 345,600 ticks = 5,400 s) | ascent cut at T+448.203 s (137.076 km, 7,824.236 m/s); one circularization burn T+1719.5–1720.72 s; accepted 201.1783 x 199.9759 km (e ≈ 9.1e-5 from the apsides); 42.483 kg RCS propellant; 23,858.331 kg at T+5,400 s |
| recovery stage in the same flight | unchanged by the deck work: boostback → engines-first `EntryDescent`; holds α ≈ 179.7° with body rate below 0.5 rad/s through the T+435–500 dynamic-pressure rise; one crash at T+501.078 s (186.15 m/s vertical, 31.82 m/s lateral, 8.73° tilt, 706.19 km short); 0 kg propellant, `Crashed` at T+5,400 s |
| downrange deck flight (25 t experiment, 42,000 ticks) | entry burn 70→55 km (24,521→14,008 kg, 2,496→2,273 m/s); powered descent at 4.994 km / 1,065 m/s; deck contact 242.35 m/s vertical, 25.13 m/s lateral, 134.1° tilt, 14,008 kg remaining; deck crash, not a landing |
| reserve trade-off with grid fins (pre-center-engine) | 25 t preserves insertion (200.526 × 199.353 km) and improves the crash to T+553.813 s, 305.62 m/s, 37.65° tilt, 549.01 km short — still a crash; 40 t breaks the ascent (separation T+135.1 s, Ascent→Reentry at 116.7 km); the committed config stays at 15 t |
| 25 t + center engine + one-engine subset (experiment, not committed) | insertion 200.526 × 199.353 km; RTLS reaches powered descent with 4.186 t left but crashes with 195.85 m/s vertical, 222.57 m/s lateral, 39.05° tilt, 520.54 km short. A downrange deck profile with a three-engine entry burn (25.4 → 5.07 t, 2537 → 1890 m/s) crashes 158–622 km from the deck; re-flown after the fold it holds retrograde but still reaches 2.2 km/s at 15 km and peaks near 900 kPa |
| RCS authority A/B | roll-slew fix (`0e333b0`): 5.0e7 / 5.0e6 / 1.0e6 / 5.0e5 N·m all hand off near 137.7 km, 1.0e5 cuts at 100 km/1,873 m/s, 2.0e4 loses control at ~T+145 s; after it, 5.0e3 and 2.0e4 circularize and 100 N·m still reaches the ascent cut. Per-thruster split (`70bfef5` vs `976f998`): accepted 201.1783 x 199.9759 vs 200.847 x 199.238 km, RCS 42.483 vs 0 kg, final mass 23,858.331 vs 23,901.016 kg |

---

## SC-09 — Pad and contact specific force

**Defect.** G-load read approximately 0 g at rest on the pad. Contact was a
post-integration velocity constraint, not a force in `ForceAccumulator`, while
telemetry consumed the pre-contact specific-force sample.

**Fix.** `integrate_6dof` records `PreContactVelocity`; after `GroundContact`,
`apply_contact_specific_force` adds `(v_after − v_before)/dt` to
`SpecificForceAcceleration`. A stationary pad now reads 1 g, free fall 0 g, and
touchdown contact loads are visible.

**Tests.** `pad_rest_reads_one_g_specific_force` and the existing ground-contact
suite (11 passed). Ascent and determinism baselines are unchanged.

## SC-10 — Speed frames

**Defect.** `velocity_total_mps` was the air/ground-relative speed, not the
inertial speed, and no channel distinguished the three frames. In a 400 km
prograde equatorial orbit the display understated inertial speed by the
~494 m/s surface rotation.

**Fix.** Explicit `inertial_speed_mps`, `ground_speed_mps` and `airspeed_mps`.
The atmosphere is assumed co-rotating, so air and ground speed coincide until a
wind model exists. HUD `ORB` shows inertial speed; `SPD` remains ground/air.

## SC-11 — Staged delta-v

**Defect.** The HUD used one Tsiolkovsky term and the active stage's Isp for all
remaining propellant. The catalog Falcon 9 read ~8.7 km/s instead of its ~14.3
km/s staged budget.

**Fix.** `StagedDeltaVInput::calculate()` sums one term per stage, treats
parallel boosters as a concurrent phase with a thrust/mass-flow weighted Isp,
and sheds dry structure when a tank empties. It is an ideal vacuum budget.

**Tests.** Three domain tests, including the committed two-stage closed form
and the after-separation case; one telemetry wiring test. The existing
`falcon9_two_stage_delta_v_budget_matches_closed_form` still passes.

## SC-12 — Open-orbit periapsis

**Defect.** `orbital_elements_from_state_in_reference_frame` returned the
current radius as the periapsis whenever the semi-major axis was not positive,
so escape trajectories reported a false, moving periapsis.

**Fix.** For every conic, `p = h²/μ` and `r_p = p/(1+e)`. Apoapsis remains
infinite for `e ≥ 1`. Tests cover elliptical, parabolic and hyperbolic states
away from the apsis.

## SC-13 — MSL datum and AGL/radar duplication

**Defect.** MSL was `|r| − R_mean`, ignoring the local EGM2008 undulation that
the terrain source already provides. At the Papua pad (N ≈ 71.4 m) it read about
74 m instead of the ~3 m pad elevation. `altitude_agl_m` and
`radar_altitude_m` were the same field, and MSL used the center while AGL used
the bottom point.

**Fix.** `TerrainCollisionState` now stores COM AGL and the surface orthometric
elevation. MSL = COM AGL + surface elevation; radar remains bottom-point AGL.
The HUD labels `ALT`, `MSL`, `PAD`, `RADAR` explicitly. A synthetic test pins
MSL = AGL + 3 m and keeps the inertial/ground frame split.

**Fixed follow-up.** `refresh_flight_conditions` now samples the ISA above the
same local sea-level datum (radius + EGM2008 undulation), so atmospheric density
and the HUD MSL use one datum.

**Residual.** The world still uses a spherical reference radius; absolute WGS-84
ellipsoidal radius is a documented model choice, not a full geoid render.

## SC-14 — Flow angles

**Defect.** Telemetry reused the force model's per-axis angles: AoA was
`atan2(−v_x, v_y)` and sideslip `asin(v_z/|v|)`, not the total angle between the
longitudinal axis and the air-relative velocity. Zero airspeed returned 0.

**Fix.** `total_angle_of_attack = acos(v_y/|v|)` and documented
`total_sideslip = atan2(v_x, v_y)`; both return `None` at zero airspeed and the
HUD shows `N/A`. The force model's per-axis coefficients are unchanged.

## SC-15 — Plasma blackout threshold

**Defect.** `comms_frequency_hz` was stored but never read; three configs
hardcoded `6.6e16 m⁻³`.

**Fix.** `critical_electron_density_m3(f) = ε₀ m_e (2πf)²/e²`; the duplicated
config field was removed. The 2.3 GHz test reproduces the historical constant
within 2%.

## SC-16 — Propellant precision

**Defect.** The live propellant inventory was `Vec<f32>`. At 400 t the f32 ulp
is ~0.048 kg, so a low-flow engine consuming less than half an ulp per tick
could round to no change; repeated subtraction also accumulated rounding.

**Fix.** Propellant inventory, consumption, mass properties, staging and the
staged-Δv input are `f64`. Catalog masses are converted once at the boundary.
The test `small_mass_flow_drains_a_large_tank_without_f32_rounding` drains
0.01 kg/tick from a 400 t tank for 1000 ticks and asserts 10 kg removed.

**Baselines.** The committed ascent and gravity-turn baselines are unchanged;
the catalog integer masses are exactly representable in f32 and therefore
convert to the same f64 values.

## SC-17 — Fast-segment terrain contact

**Defect.** Contact was evaluated only at the post-integration point. At 7 km/s
and the 64 Hz fixed step the contact point moves ~109 m, so a thin ridge could
be crossed between samples and missed.

**Fix.** `first_contact_crossing_m` sweeps the previous/current body-fixed chord
at 25 m steps (capped at 80 samples and 2 km), using the shared
`contact_altitude_m` law. `resolve_ground_contact` uses the previous
`RocketRenderState` snapshot and moves the contact point to the first crossing,
so the existing touchdown/crash logic resolves the impact. Tests cover a ridge
between two airborne endpoints, a clear path, and a teleport-length segment.

**Residual.** The sweep is a chord approximation between fixed ticks, not a
continuous surface intersection against the rendered mesh.

## SC-18 — Earth J2 default

**Defect.** Rocket mode defaulted to `PlanetSun`, so the degree-two Earth
oblateness term was present in the code but inactive unless the operator passed
`earth-j2` explicitly. J2 is the dominant perturbation for LEO node precession
and is part of the physical force model, not an optional experiment.

**Fix.** `rocket_force_model_tier(None)` returns `ForceModelTier::EarthJ2`; an
explicit CLI tier still overrides it. The J2 term is applied only to Earth, so
a future non-Earth site is unaffected. A unit test pins the default and the
override.

**Residual.** The committed baseline harness constructs a snapshot without the
J2 model, so it does not exercise the production J2 path; the dedicated
`earth_j2_tier_uses_the_snapshot_orientation_and_model` test does.

## SC-19 — Mars orientation was frozen

**Defect.** `assets/large_files/kernels/de440/mars_iau2000_v1.tpc` declares the
Martian prime meridian with two coefficients:

```
BODY499_PM = ( 176.630 350.89198226 )
```

ANISE 0.10.6 `PhaseAngle::maybe_new` returns `None` for any phase-angle polynomial
with fewer than three coefficients, and `convert_tpc_items`
(`src/naif/kpl/parser.rs`) stores whatever it returns. With no prime meridian,
`PlanetaryData::dcm_to_parent` evaluates `twist_rad` as `0.0`: Mars was left
frozen at W = 0, neither rotating nor at its published 176.63° phase, while its
pole still tracked RA/DEC correctly.

**How to recognise this class of bug.** Measured angular velocity was
`6.764e-13 rad/s` against the published `7.088e-5 rad/s`. The residue is the
0.1°/century pole-precession term, which is the signature of a missing `Ẇ`: a
units or scale error would be off by a factor, not by ten orders of magnitude.
A pole assertion cannot see it either, because a prime-meridian rotation is about
body Z and does not move Z.

**Fix.** `sanitize_mars_iau2000_override`
(`src/domain/services/ephemeris/authority.rs`) pads `PoleRa`, `PoleDec` and
`PrimeMeridian` to three coefficients with zeroes, which is NAIF's own definition
of an omitted higher-order coefficient. Both the filesystem and the embedded WASM
loaders call this sanitizer, so both paths are repaired.

**Why it was invisible before.** The only Mars orientation test asserted
finiteness and a provenance string, and every pseudovector test in
`reference_frames` used an identity body-fixed rotation, where inertial and
body-fixed components coincide. The new
`inclined_pck_pole_keeps_angular_velocity_in_inertial_axes` asserts the pole
mapping, the rate magnitude and direction, a one-day prime-meridian sweep, and
the reflected rotation axis.

**Scope.** An audit of all 75 orientation bodies in `pck00011.tpc` found one other
two-coefficient case, `BODY616` (Hyperion), which is not in the body catalog and
is never requested. Every catalog body has three coefficients, so Mars was the
only affected body.

**Effect.** Mars now rotates at its published rate and phase, which is what
`surface_velocity_in_planet_inertial` and every consumer of the shared orientation
snapshot depend on. Before the fix its surface was static and mis-phased by
176.63°.

## SC-20 — Open-conic surface classification

**Defect.** `trajectory_reaches_surface` asked `apsis_endpoints_from_state`, which
returns `None` for `specific_energy >= 0`. Every hyperbolic or parabolic state
was therefore classified as not reaching the surface, even with a sub-surface
periapsis. A 12 km/s, −60° state at 6,778 km has `e = 1.129` and
`r_p = 1,949 km < 6,378 km`, yet the classifier said "no impact". The
`predicted_two_body_long_arc` path was then selected and drew the conic through
the planet without chord clipping.

**Fix.** `conic_periapsis_radius_m` in `physics_orbital` owns `r_p = h²/(μ(1+e))`
for every conic. The classifier uses it, plus the direction rule: a bound conic
always returns to periapsis, an open conic only while still before periapsis
(`r·v < 0`). The apsis endpoint API reuses the same periapsis formula, removing
the `a(1−e)` cancellation near `e = 1`.

**Tests.** `open_conic_surface_classification_uses_the_conic_periapsis`
(inbound hyperbolic, outbound hyperbolic escape, parabolic, bound impact,
bound clear), `radial_surface_classification_distinguishes_inbound_escape`,
`hyperbolic_impact_prediction_is_not_a_through_planet_long_arc`, and
`conic_periapsis_radius_is_defined_for_every_conic`.

## SC-21 — Equatorial orbital-element singularity

**Defect.** At i = 0° or 180° the node is `k × h = 0`, so the extractor returned
RAAN = 0 and argument of periapsis = 0 while still measuring true anomaly from
the true periapsis. For an exact equatorial state (`e = 0.3`, Ω = 40°, ω = 70°,
ν = 20°) the three angles reconstructed a point 11,083 km from the authoritative
position, and the HUD/CSV RAAN and argument of periapsis were meaningless.

**Fix.** The node is compared to `|h|` (`n_mag ≤ 1e-10·|h|`). At the singularity
RAAN is zero and the argument of periapsis is the longitude of periapsis
measured about `h` from the fixed reference x-axis; a circular equatorial orbit
reports its argument of latitude as the true anomaly. The pair reconstructs the
state for prograde and retrograde equatorial planes in both the right-handed and
reflected entry points. Inclination now uses `atan2(|h×k|, h·k)`; `acos` loses
about half the mantissa at 0° and 180°, which the retrograde round-trip test
exposed.

**Tests.** The round-trip cases now include i = 0° and 180°;
`reflected_equatorial_elements_reconstruct_the_state` rebuilds the reflected
state through the debug sampler basis.

## SC-22 — Ground track used the catalog rotation

**Defect.** The terrain-map history and predicted tracks converted inertial
positions through `catalog_body_fixed_to_inertial_rotation(planet,
mission_elapsed_days)`. That legacy rotation is `Rz(axial_tilt)·Ry(spin)` with
zero phase at mission start; at J2000 its pole is 32.7° from the kernel pole and
its prime-meridian phase is unrelated to the IAU `W`. The current marker, launch
site and impact point already used the kernel orientation, so the track was tens
of degrees away from the elements it was drawn between.

**Fix.** `terrain_map_point` carries the authoritative snapshot orientation to
each sample time with `body_fixed_to_planet_inertial_rotation_at`, then applies
the shared inverse body-fixed conversion. History uses each record time;
prediction and the impact marker use their absolute sample times. The catalog
rotation remains only for bodies with no kernel orientation.

**Test.** `ground_track_conversion_uses_the_orientation_at_the_sample_time`
maps the same surface point one hour apart and requires the same pixel.

## SC-23 — Near-parabolic display horizon

**Defect.** A bound state within 1 % of escape has an orbital period of months or
years. `predicted_orbit` and `predicted_two_body_long_arc` used that period as
the display horizon with 512 samples: 0.1 % below escape produced 0.5-day RK4
steps, 0.01 % produced 15.7-day steps, and the long-arc path first exceeded its
one-million-step bound and then fell back to the coarse patched path.

**Fix.** `near_parabolic_horizon_cap_s` bounds an `e > 0.99` display arc to ten
local circular periods at the current radius; ordinary LEO, GTO and lunar
transfer arcs are unchanged. The parabolic semi-major axis is classified against
`ε` relative to `μ/r` rather than an absolute 1e-12 J/kg, so it reports infinity
instead of a roundoff-sized finite axis.

**Test.** `near_escape_prediction_horizon_is_bounded` and the parabolic
semi-major-axis/period assertions.

## SC-24 — Long-arc frame provenance

**Defect.** `LongArcReferenceFrame::PlanetCenteredInertial` was one variant for
two different axis sets: the flight prediction supplies a reflected
solar-inertial state, while the external validation runner supplies an ICRF
state. The two-body model is invariant under the orthogonal map, so no residual
was wrong, but the acceleration-model trait had no way to know which axes a J2
pole or a perturbing-body position would use.

**Fix.** The enum distinguishes `PlanetCenteredIcrfJ2000` and
`PlanetCenteredSolarInertialReflected`. The request records the frame, provenance
reports it with a stable key, and `LongArcAccelerationModel::acceleration_mps2`
receives it. Flight prediction requests the reflected frame; the validation
runner requests ICRF. The two-body model documents that it accepts either.

**Tests.** The provenance/key test, plus a same-state propagation through both
frame labels that asserts identical coordinates and different provenance.

## SC-25 — Harmonic interior evaluation

**Defect.** `spherical_harmonic_acceleration` guarded only `r² < 1 m²`.
The EGM2008 field is an exterior `(a/r)^n` expansion; below the body it diverges
and can produce enormous finite acceleration.

**Fix.** A documented `0.9·reference_radius` floor rejects a state clearly inside
the body while still evaluating the legitimate near-surface polar state (whose
radius is below the equatorial reference radius). Contact normally prevents
penetration; this fails closed if it happens.

**Test.** A half-radius evaluation returns zero; a 0.997-radius polar evaluation
is nonzero.

## SC-26 — Latent orbital API traps

**Fixes.**
- Removed `PredictionPoint::lat_deg/lon_deg`. They were the inertial direction
  interpreted with the terrain pole convention, not geographic, and no consumer
  read them; the ground track has its own body-fixed mapper.
- `circularize_burn_dv` now returns the signed tangential speed change
  `√(μ/r) − |h|/r`; the old total-speed `max(0, …)` hid a retrograde trim and a
  tangential deficit behind a large radial component.
- Documented that `LongArcIntegrationSettings::minimum_step_s` is the error
  controller's retry floor; a clipped final segment may be shorter.
- Documented the elapsed SI→TDB conversion. **Corrected 2026-12-14:** the
  TDB−TT offset is a bounded periodic term (~3 ms); `1.55e-8` is its rate, not
  a cumulative drift. `SimulationTime` now derives TDB from TT with the LSK
  model instead of relabeling the elapsed seconds as TDB.
- `deorbit_burn_dv` reuses `circular_speed_mps`/`vis_viva_speed_mps` instead of
  inlining the same formula.
- Added a one-day production-cadence pin: 1/64 s semi-implicit Euler keeps
  relative energy drift < 1e-5 and angular-momentum drift < 1e-4.

## SC-27 — Info-panel gravity used catalog mass

The panel's surface gravity and escape velocity came from `G × catalog_mass`
while flight integrates the DE440 GM (about 3.4e-5 relative for Earth).
`update_info_card` now passes the snapshot's validated DE440 parameter to
`build_info_body`; `body_physics` exposes GM-based functions and the mass
variants delegate to them. The panel header records which source was used.

**Test.** DE440 Earth GM at the catalog radius gives 9.8202503 m/s² and
11 186.1356 m/s; non-finite and zero GM are rejected.

## SC-28 — Patched-conic selection could not express the Laplace SOI

`GravityBody` carried no parent, so `dominant_body` always used acceleration
dominance even though the Laplace boundary differs by 3.57× for Earth–Sun
(2.588e8 m versus 9.246e8 m). A body may now declare
`with_parent(parent_index, orbital_semi_major_m)`: the predictor chooses the
smallest declared SOI containing the point and falls back to the most massive
root. Lists without declared parents keep acceleration dominance, so the
single-body flight prediction is unchanged.
`sphere_of_influence_radius_from_mu` reuses the same boundary from validated GM.

**Test.** A point between the two Earth–Sun boundaries stays Earth-centred
under SOI selection while acceleration dominance already picks the Sun; a
nested Earth/Moon list picks the Moon inside its SOI and Earth between the
Moon and Earth SOIs.

## SC-29 — Attitude error assumed a quaternion sign

`attitude_error_body` and `attitude_error_angle` used
`2·atan2(|xyz|, w)` directly on `target * current.conjugate()` without resolving
the quaternion double cover. For a 190° stored rotation about +Y the old code
returned a −190° vector about +Y; the physical shortest correction is +170°.
The error magnitude exceeded 180° and the PID commanded the opposite torque
direction. Negating either target or current also changed the commanded torque
even though the physical attitude was unchanged.

Both functions now canonicalize `w < 0` through
`shortest_target_error_rotation`, so the error is the shortest rotation in
`[0, π]` and is invariant under quaternion negation. Regression test
`error_uses_the_shortest_rotation_and_ignores_quaternion_sign` checks the 190°
case, all four sign combinations, and the PID torque direction and equality.
The three committed flight baselines are unchanged by the canonicalization.
No device or visual verification applies to this pure domain fix.

## SC-30 — Catalog fallback spin froze retrograde bodies

`catalog_body_fixed_to_inertial_rotation_from_parameters` guarded the spin
angle with `rotation_period_hours > 0.0`. The catalog encodes retrograde rotation
with a negative period (Venus −5832.6 h, Uranus −17.24 h), so a presentation
proxy using this fallback received `spin_rad = 0` and stayed fixed instead of
rotating retrograde. A zero period still means no spin for fixed test bodies.

The guard now accepts any finite non-zero period, letting the sign reverse the
spin direction as the catalog intends. Regression test
`catalog_fallback_spin_honours_a_retrograde_negative_period` checks quarter-turn
prograde versus retrograde rotations and the zero-period identity. The committed
flight baselines are unaffected because their paths consume kernel-backed
orientations, not this fallback.

## SC-31 — Tip-over used the foot circle instead of the support polygon

`topple_critical_angle_rad` compared `tan(tilt)` with
`base_radius_m / com_height_m`, treating evenly spaced legs as a continuous
support circle. The leg feet are vertices of a regular polygon whose nearest
support edge is the apothem (inradius)
`base_radius_m · cos(π / leg_count)`, which is smaller than the foot radius for
every finite leg count. For the four-leg Falcon 9 geometry (`base_radius = 4.5 m`,
`com_height = 35 m`) the old boundary was 7.33° instead of 5.19°, so a vehicle
leaning toward an edge midpoint could be called stable after its center of mass
had left the support polygon. The comment also called the foot-radius value a
conservative bound, which it was not.

`topple_critical_angle_for_legs` now uses the polygon inradius, returns zero for
fewer than three legs or non-finite inputs, and is used by
`LandingGearSpec::tips_over` and both ground-contact topple entry points. The
existing circular helper remains for the bare-hull fallback and degenerate-input
checks are finite. Regression tests pin the 3-, 4- and 6-leg inradius angles,
the stricter-than-circle boundary, the exclusive boundary, and the degenerate
cases. The committed flight baselines and the measured deck landings (tilt
under 1°) are unchanged.

## SC-32 — New start epoch retained old warp backlog

`SimulationTime::set_scientific_epoch_from_utc` reset `sim_time_s` to zero but
did not clear `pending_simulation_s`. Queued warp accrued against the previous
start epoch therefore executed immediately after selecting a new epoch, before
any fixed tick had been accrued for the new start, advancing the clock on the
first render pass. The method now also zeroes the pending backlog; the new
epoch advances only through fixed ticks accrued after the selection.
Regression test `selected_utc_start_discards_unexecuted_warp_backlog` accrues
5 s of backlog, selects a new UTC epoch, and asserts both `sim_time_s` and
pending time are zero and `take_pending_fixed_steps` returns zero.

## SC-33 — Main parachute replaced the drogue's drag

`ParachuteDeploymentState::advance` stored one `current_cd` and one
`current_reference_area_m2`, overwriting both whenever a canopy changed phase.
When the main deployed, its reefed drag replaced the already-inflated drogue's
drag, and main inflation dropped the drogue contribution entirely, even though
the drogue state remained deployed and comments described the fields as
combined. The state now exposes one authoritative summed drag area
`current_drag_area_m2 = Σ(Cd_i · A_i)` refreshed from the deployed canopy
phases, and `drag_force_n` uses `0.5 · ρ · v² · current_drag_area_m2`.
Regression test `deployed_drogue_and_main_canopies_sum_their_drag` checks the
reefed and fully inflated main contributions add to the drogue instead of
replacing it. The committed flight baselines contain no parachute flight and
are unchanged.

## SC-34 — Landing-gear energy check ignored gravitational work

`LandingGear::absorbs_touchdown_energy` compared only `½·m·v²` against the
full-stroke spring work `½·k·x²`, and `LandingGear::new` sized `k` as
`max(m·g/(f·x), m·v²/x²)`. Compression from full extension to the stroke also
releases gravitational potential `m·g·x`, so the spring must store
`½·m·v² + m·g·x`. With the previous static-dominated stiffness
`k = 2·m·g/x`, full-stroke spring work equalled `m·g·x` exactly, leaving zero
spring-only capacity for kinetic energy at the design mass while the check
still reported acceptance. The sizing now uses
`max(k_static, m·v²/x² + 2·m·g/x)`, and the capacity check compares
`½·m·v² + m·g·x` with full-stroke spring work plus a numerical tolerance.
Damping remains uncounted margin. Regression tests pin the gravity-adjusted
stiffness, the exact design-speed boundary, rejection just above it, and the
fact that the old raw-capacity speed is rejected.

## SC-35 — Gimbal allocator included non-running engines

`allocate_gimbal_deflections_at_stage_origin` inverted the commanded torque
using `engine_thrust_n` for every engine in the supplied slice, regardless of
`EngineState`. The physical torque and thrust consumers
(`stage_gimbal_torque_body`, `stage_gimbaled_thrust_body`, `stage_thrust_body`)
include only `EngineState::Running` engines. When a selected engine set
contained an off or depleted engine, the allocator diluted the apparent thrust
and lever arm with phantom thrust, so the delivered gimbal torque did not match
the command; with no running engine it could still return a nonzero static trim
that had no physical effect.

The allocator now filters to `EngineState::Running` before evaluating the
zero-deflection and test-deflection torques, matching the consumers exactly.
Regression test `gimbal_allocation_uses_only_running_engines` verifies that an
off engine at the same station does not dilute the inversion, that the
delivered torque from `stage_gimbal_torque_body` matches the command, and that
depleted/off-only sets return `(0, 0)`. Committed flight baselines run their
burns with all stage engines running and are unchanged.

## SC-36 — Recovery deck floated on the unsourced mean-radius sphere

`spawn_recovery_decks` placed a body-fixed drone-ship deck at
`planet.radius_km · 1000` above the body center. Terrain heights are radial
offsets above the catalog mean radius, and Earth's measured terrain carries
the EGM2008 geoid undulation plus the WGS-84 mean-sphere offset through
`TerrainSource::sea_level_height_m`. Collision, radar altitude, and launch-site
placement already consume that source-specific datum; the deck did not. When
the measured ETOPO2022+geoid package is present the sea surface at the deck
coordinates is displaced from the bare mean-radius sphere (roughly 27 m in the
documented case), so the deck plane could sit below or above the ocean surface
that touchdown logic and visuals display.

`anchor_recovery_decks` now resolves the planet's authoritative terrain source
each fixed tick and sets `anchor.position_body_fixed_m` to
`coordinates.position_body_fixed(catalog_radius_m + source.sea_level_height_m(lat, lon))`,
falling back to the catalog radius and zero datum only when no terrain-bearing
planet entity exists (unit-only). `RecoveryDeckAnchor` carries the deck
coordinates so the datum can be re-evaluated. Regression test
`deck_anchor_uses_terrain_sea_level_datum` attaches a terrain source with a
27.2 m datum and pins both the body-fixed radius and the inertial deck state.
The local checkout resolves Earth to ETOPO1 with zero datum, so the committed
flight baselines and existing deck tests are unchanged.

## SC-37 — Non-finite gravity inputs propagated NaN

The gravity authority failed closed for an invalid `mu` or a singular/finite
radius, but did not validate non-finite vectors. `gravitational_acceleration_from_mu`
with a `NaN` position computed `r_sq = NaN`, skipped the `< 1.0` singularity
branch, and returned a `NaN` vector. `earth_j2_acceleration` similarly
accepted a non-finite position or pole axis, and the spherical-harmonic helper
relied only on its final output check while still entering the expansion.
`differential_gravitational_acceleration_from_mu` could also return a partial
nonzero difference when one endpoint was non-finite because one term collapsed
to zero and the other did not.

The helpers now validate `is_finite` for positions, the J2 pole axis, and the
differential endpoints (as well as bounded `r_sq`/`spin_axis_sq`) before
evaluating; the J2 result is additionally guarded to finite output. Regression
tests cover `NaN` and infinities for point-mass, J2, differential, and
degree-two spherical-harmonic accelerations and verify valid inputs still
produce finite nonzero acceleration. Committed flight baselines are unchanged.

## SC-38 — Contact impulse helpers propagated non-finite state

`RocketDynamicsState::contact_normal_impulse` computed `J = −v_n / K` after a
finite check only on `inverse_effective_mass`. A `NaN` contact velocity or
normal produced `closing_speed = NaN`, skipped the `>= 0` branch, kept a
finite `K = 1/m`, and returned `NaN`; a non-finite orientation could also
silently drop the rotational term. `apply_contact_impulse` added
`impulse / mass` to `velocity_mps` before any finiteness check, so a
non-finite impulse or invalid state could poison the authoritative velocity
even though the angular delta was guarded.

Both helpers now validate the state (`mass`, orientation, inertia, centre of
mass, and velocities as applicable) and all incoming vectors up front.
`contact_normal_impulse` returns zero for non-finite/unusable inputs and only
returns a finite impulse; `apply_contact_impulse` is a no-op for non-finite
inputs or state. Regression test `non_finite_contact_inputs_fail_closed`
covers `NaN`/infinite offsets, normals, velocities, orientation, and inertia
for both helpers, while existing finite contact tests verify normal behaviour
is unchanged. Committed flight baselines are unchanged.

## SC-39 — Non-finite time acceleration poisoned the warp backlog

`SimulationTime::set_time_acceleration` clamped the request with
`f64::clamp`, which returns `NaN` unchanged. The next `accrue_warp` then added
`real_dt_s * NaN` to `pending_simulation_s`, permanently poisoning the backlog:
`take_pending_fixed_steps` could no longer return steps, so the authoritative
clock stopped advancing. The existing `gated_time_acceleration` helper already
fell back to real time for non-finite requests, but the direct setter did not,
and `stepped_time_acceleration` also propagated a non-finite current value.

`set_time_acceleration` now stores real time (`1×`) for any non-finite request
before clamping finite values to `[0.1, 10000]`. `stepped_time_acceleration`
returns real time when the current acceleration is non-finite. Regression test
`non_finite_time_acceleration_falls_back_to_realtime` checks `NaN`, positive
infinity, and negative infinity through both APIs, accrues warp, and asserts
the pending backlog stays finite and fixed steps still execute. Committed
flight baselines are unchanged.

## SC-40 — Bulk body-property helpers accepted non-finite inputs

`surface_gravity_from_mu_mps2` documented `None` for a non-positive or
non-finite radius or parameter but checked only `radius_m <= 0.0` and finite
`mu`; a `NaN` radius returned `Some(NaN)` and an infinite radius returned
`Some(0)`. `mean_density_kgm3` and `mean_orbital_speed_mps` had the same
`<= 0`-only guards, and the catalog-mass wrappers did not reject non-finite
mass. This is the display/education path for surface gravity, escape speed,
density, and orbital speed.

The guards now reject non-finite mass/parameter/radius/period before computing,
and the regression test `non_finite_property_inputs_are_rejected` exercises
`NaN` and both infinities across all helpers while confirming finite physical
inputs still produce finite values. Committed flight baselines are unchanged.

## SC-41 — Touchdown verdict accepted non-finite measurements

`evaluate_touchdown` rejects a state only when a measured value is `>` its
criterion limit. A `NaN` descent speed, lateral speed, slope, tilt, angular
rate, or limit fails every comparison and returned `GroundContact::Landed`
instead of crashing; negative infinity was also accepted. On a safety verdict,
unknown state must fail closed.

The function now returns `GroundContact::Crash` unless all five measured
values and all five criterion limits are finite, then applies the existing
limit comparisons unchanged. Regression test `non_finite_touchdown_inputs_crash`
covers `NaN` and both infinities in every measurement and in each criterion
limit. Committed flight baselines are unchanged.

## SC-42 — Catch-tower verdict accepted non-finite state

`catch_verdict` decided capture with upper-bound `>` comparisons. A `NaN` stage
position, velocity, attitude error, or tower limit made every comparison false,
so the function returned `CatchVerdict::Captured`; infinities were also
uncapped where negative. A corrupt or undefined approach state could therefore
report a successful tower capture.

The function now checks finiteness in criterion order and returns the matching
miss: non-finite position/capture point/radius -> `CaptureMiss::Position`,
non-finite velocity/velocity limit -> `CaptureMiss::Velocity`, and non-finite
attitude error/limit -> `CaptureMiss::Attitude`. Regression test
`catch_verdict_fails_closed_on_non_finite_state` covers `NaN` and both
infinities in each stage input and each tower limit. Committed flight
baselines are unchanged.

## SC-43 — Tip-over test treated non-finite tilt as stable

`LandingGearSpec::tips_over` used only `tilt_deg.to_radians() > critical`.
For a `NaN` tilt the strict comparison is false, so an undefined attitude was
reported as stable, as was a non-finite CoM height at zero tilt (the critical
angle falls back to zero but the zero-tilt boundary is exclusive). The check
now returns `true` (tipped over) immediately for any non-finite tilt or CoM
height, preserving the finite exclusive boundary. The existing
`tip_over_boundary_is_exclusive` was extended with `NaN` and both infinities
for tilt and CoM height. Committed flight baselines are unchanged.

## SC-44 — Craft physics duplicated the vacuum-physics law without its clamps

`craft_physics::calculate_lift` and `craft_physics::calculate_zpe` re-derived
the lift and ZPE-power formulas already owned by `vacuum_physics`, omitting
the `[0, 1]` duty-cycle/pulse clamps. Craft flight and the education panel
could therefore disagree, and negative/out-of-range inputs could produce a
different or non-finite value. The craft helpers now delegate directly to
`vacuum_physics::lift_force` and `vacuum_physics::zpe_power`. Regression test
`craft_helpers_match_the_single_vacuum_physics_authority` compares the two
paths across in-range, out-of-range, and `NaN` inputs. Craft flight is not in
the headless baselines; committed flight baselines are unchanged.

## SC-45 — Topple rotation built a non-orthonormal body frame

`advance_topple` built the falling attitude by constructing
`x_old = (body_y × y_new) × body_y` and `z_new = x_new × y_new`. That
projection of `y_new` perpendicular to the **old** `body_y` is not perpendicular
to the new `y_new`: after one fixed step it is almost parallel to `y_new`, and
`z_new` collapses to magnitude `sin(Δφ)`. The columns passed to
`DQuat::from_mat3` were therefore not a rotation matrix, so an armed topple
corrupted the authoritative orientation instead of rotating the vehicle about
the horizontal pivot edge. The previous wiring test only asserted that the
mission eventually became `Crashed`.

The system now delegates to the shared
`roll_preserving_attitude_from_direction(y_new, current)`, which applies the
shortest-arc rotation from the current longitudinal axis to the new tilt axis
(horizontal pivot edge), preserves roll, and returns a unit quaternion whose
basis stays orthonormal. Regression test
`topple_rotation_stays_orthonormal_and_follows_the_new_axis` starts from a
rolled 0.35 rad lean with angular rate, advances one fixed tick, and pins the
unit quaternion norm, body `+Y` at the analytic new tilt, pairwise-orthogonal
unit axes, and zero added roll about the old longitudinal axis. Committed flight
baselines are unchanged.

## SC-46 — Soft landing-gear contact injected rotational velocity into translation

In `resolve_ground_contact`, the contact velocity is measured at the
lower-extent contact point:
`velocity = origin_v + ω × lower_offset − surface_velocity`. Both rigid
fallback branches convert the corrected contact velocity back to the body
origin by subtracting `ω × lower_offset` and adding `surface_velocity`. The
deployed-gear branch wrote only `outcome.velocity_mps + surface_velocity`,
omitting the rotational lever-arm subtraction. `resolve_contact_step` returns
the contact-point velocity with the strut normal impulse, so any nonzero
angular velocity (for example a toppling or aerodynamically torqued grounded
vehicle) added `ω × lower_offset` (2.5 m/s for a 5 m lever at 0.5 rad/s) to the
center-of-mass translation.

The gear branch now subtracts `ω × lower_offset` exactly like the rigid paths.
Regression test
`deployed_gear_contact_does_not_inject_rotational_velocity_into_translation`
deploys gear on the pinned pad fixture, applies a 0.5 rad/s body-X spin to the
upright 1 000 kg vehicle, runs one fixed tick, and asserts the tangential
origin speed stays below 0.05 m/s (the old path injected 2.5 m/s). Committed
flight baselines are unchanged.

## SC-47 — Non-finite heating inputs consumed the TPS and eroded mass

The entry-physics helpers guarded only non-positive values, so `NaN` bypassed
`convective_heat_flux_w_m2`, `radiative_heat_flux_w_m2`,
`tps_recession_rate_mps`, `capped_tps_recession_m`, `tps_mass_loss_kg`,
`electron_density_m3`, and deployed parachute `drag_force_n`. In
`capped_tps_recession_m`, `recession_rate_mps = NaN` reached
`(NaN * dt).min(thickness_remaining_m)`, and `f64::min` returns the non-NaN
operand: one tick with a NaN heat flux consumed the entire remaining TPS
thickness. `compute_heating` also left `stagnation_point_heat_flux_w_m2` stale
when skipping, and `compute_ablation` marked the layer exhausted whenever the
bounded recession was zero, even when the remaining thickness was still
positive.

The flux, recession, mass-loss, electron-density, blackout, and canopy-drag
helpers now reject non-finite inputs (and non-finite results) and return zero
or inactive as appropriate, including overflow of `v^3`/`v^8` to infinity. The
heating adapter clears all flux channels for non-finite density/airspeed, and
the ablation adapter ignores non-finite heat flux and only marks a positive
remaining thickness exhausted when it is actually depleted. Regression tests
`non_finite_heating_and_plasma_inputs_fail_closed`,
`non_finite_heating_clears_flux_and_preserves_tps`, and
`non_finite_thermal_flux_does_not_ablate_tps` cover `NaN`/infinities,
overflow, stale flux clearing, and unchanged TPS thickness/nose radius/mass.
Committed flight baselines are unchanged.

## SC-48 — Payload release restored previously ablated TPS mass

`apply_payload_deployments` removed the payload from the active stage dry mass
and called `rocket.refresh_attached_mass_properties(&propulsion, geometry,
0.0)` with an ablated mass loss of zero. The shared mass-property authority
computes total mass as the attached inventory minus `ablation_mass_loss_kg`, so
releasing a payload after any TPS recession restored the entire previously
ablated mass into `mass_kg`, `inertia_body`, and `center_of_mass_m`. The
adapter now reads the optional `AblationState` and passes
`state.mass_loss_kg` (zero only when the component is absent), matching
consumption, staging, fairing separation, and ablation refreshes. Regression
test `payload_release_preserves_ablated_mass_loss_in_vehicle_properties`
attaches a 50 kg ablation loss, computes the expected remaining stage mass
after 400 kg payload removal, runs the release system, and asserts the
recomputed vehicle mass retains the 50 kg loss (the old path was 50 kg heavy).
Committed flight baselines are unchanged.

## SC-49 — Deck touchdown converted spin into lateral drift

`resolve_drone_ship_deck_contact` measured contact velocity at the lower extent:
`relative_velocity = origin_v + ω × r_lower − ship_v`, then zeroed angular
velocity on a landed deck contact. Both the persistent deck-contact branch and
the first landing branch wrote the contact-point velocity into the body origin
without subtracting `ω × r_lower`, so a stage touching down with an accepted
angular rate transferred its rotational contact velocity into translation. For
the test geometry (5 m lower extent, 0.4 rad/s spin) the stage was launched
sideways at 2 m/s on an otherwise stationary landing.

Both branches now subtract the rotational lever-arm velocity when converting
the contact result to the body origin, matching the terrain-contact paths.
Regression test `deck_touchdown_removes_rotational_lever_velocity` places the
lower extent exactly on a stationary deck with a 2 m/s descent and 0.4 rad/s
body-X spin, runs the real contact system, and asserts deck contact latches,
mission is Landed, rotation is zeroed, and body-origin velocity is zero (the
old path retained 2 m/s tangential velocity). The existing moving-deck recovery
pipeline test still passes. Committed flight baselines are unchanged.

## SC-50 — Detached fairing halves inherited the parent stage's inertia and COM

`check_fairing_separation` halved each fairing half's `mass_kg` by copying the
surviving vehicle's post-jettison `RocketDynamicsState`, but left the parent's
`inertia_body` and `center_of_mass_m` unchanged. A 25 kg detached half therefore
carried the surviving stage's full inertia tensor and nonzero center-of-mass
offset, so torque-free rotation and gyroscopic coupling acted about a center
several metres from the half's own geometry.

The separation system now builds each half's mass, inertia, and center of mass
from the shared `rocket_inertia_tensor` authority using the half fairing mass
and the half-shell cylinder geometry, then writes those three properties together
with the inherited attitude, angular velocity, and lateral separation velocity.
Regression test `fairing_halves_have_their_own_rigid_body_properties` runs the
real fairing-jettison system on a parent with a nonzero center-of-mass offset
and full-stage inertia, and asserts both spawned halves have 25 kg mass, zero
center-of-mass offset, and the 25 kg cylinder inertia tensor (the old path
retained the parent's full-stage inertia and offset). The existing
`final_stage_fairing_jettisons_mass_exactly_once` test still passes. Committed
flight baselines are unchanged.

## SC-51 — Non-finite atmosphere samples produced NaN aerodynamic forces

The aerodynamic force adapters skipped only `airspeed < 1.0` or `density <= 0`.
A `NaN` density, airspeed, dynamic pressure, or air-relative velocity made those
comparisons false, so the sample passed into the aerodynamic helpers, which
propagated `NaN` through flow angles, coefficients, force builders, and
`ForceAccumulator`. The stale cached `force_body` was also left in place for an
invalid sample, and spent-stage debris could feed the same non-finite sample into
its drag path.

The domain aerodynamic helpers now reject non-finite inputs and fail closed to
zero or `None` across dynamic pressure, Mach, flow angles, folded flow angle,
base-first weight, flow-blended drag coefficient, coefficient pair, force
builders, center of pressure, torque, and `update_max_q` (whose finite stored
peak survives an invalid sample). `aerodynamic_forces` validates the complete
sample (airspeed, density, dynamic pressure, velocity vector, and orientation)
and clears the cached force without touching Max Q; `aerodynamic_torque` ignores
non-finite cached force/application point; `spent_stage_aerodynamics` skips
non-finite samples. Finite formulas are unchanged. Regression tests
`non_finite_aerodynamic_inputs_fail_closed` and
`non_finite_flight_conditions_clear_aerodynamic_force_and_preserve_max_q` cover
`NaN`/infinities, overflow, stale-force clearing, preserved Max Q, zero added
force, and a valid nonzero drag case. Committed flight baselines are unchanged.

## SC-52 — Exhausted boostback commanded full throttle on its handoff tick

`boostback_guidance` computed `throttle = (accel_mag / (max_thrust_n / mass)).clamp(0.05, 1.0)`
without checking that any engine authority existed. When the recovery stage had
no burnable propellant (or an invalid mass/thrust), `max_thrust_n` was zero, so
the required acceleration divided by zero clamped to `1.0`. The adapter then
handed off to `EntryDescent`, but only after writing that `1.0` throttle command
for the tick, and non-finite inputs could propagate a NaN throttle/attitude
further into control. Structural engines were already unable to produce thrust,
so the old path hid a command bug in telemetry rather than moving the stage.

The boostback law now rejects non-finite position/velocity/site/mass, zero or
non-positive/non-finite mass or max thrust, non-finite horizontal state, and
non-finite normalized acceleration. In those cases it returns zero throttle
with a finite attitude (keeping `complete` only when it was actually evaluated
on finite state); valid finite inputs retain the existing PD law. Regression
tests `boostback_fails_closed_without_valid_thrust_or_state` (domain) and
`exhausted_boostback_first_tick_commands_zero_throttle` (real guidance system)
pin zero throttle on the exhaustion handoff tick where the old path wrote 1.0.
Committed flight baselines are unchanged.

## SC-53 — Fairing halves spawned at the stack center without rotational velocity

`check_fairing_separation` copied the parent dynamics into each half and set
only mass, inertia, center of mass, and a lateral separation velocity. The
halves therefore started at the surviving stage's geometric origin (the middle
of the cylinder) rather than at the nose fairing station used by the attached
payload mass model (`0.4 · height` along body `+Y`). Their inherited velocity
was the parent geometric-origin velocity, so for a rotating stage the missing
`ω × r` lever arm also left each detached half with the wrong inertial velocity
at its actual spawn point.

The attached-payload axial station now has one authority,
`rocket_dynamics::attached_payload_center_body_m`, shared by the inertia/COM
model and fairing separation. Each fairing half spawns at the parent position
plus that rotated nose offset with velocity equal to the parent origin velocity
plus `ω_world × r_nose` plus its ±X separation impulse, while continuing to
inherit orientation and body angular velocity. Regression test
`fairing_halves_spawn_at_the_nose_with_rotational_lever_velocity` runs the real
fairing-jettison system on a translating, rotating stage and pins both halves'
spawn positions, nose-plus-lever velocities, lateral symmetric impulse, and
finite half-shell properties. The existing mass-property and single-jettison
tests still pass. Committed flight baselines are unchanged.

## SC-54 — Three-stage vehicles discarded upper-stage mass and geometry at staging

`propulsion_staging` rebuilt the surviving vehicle after a serial separation
from only `stages[active_stage]`: geometry height/radius came from the newly
active stage, and `upper_properties` used `stage_mass_properties(active_stage, …)`.
For the shipped two-stage vehicles the remaining stack is one stage, so the
result coincided with the correct aggregate. For a three-stage stack (the
player-assembly limit is three), separating the first stage dropped the top
stage's dry/propellant mass from the upper rigid body and sized inertia,
aerodynamic center of pressure, bottom contact extent, and active-stage gimbal
origin to the middle stage alone. The next consumption refresh then restored
the top stage's mass, causing a discontinuous mass/inertia/COM jump after
separation, while the gimbal origin remained wrong.

The staging path now computes the attached serial envelope from all remaining
stages: height is their summed height, radius is half the widest remaining
diameter, bottom extent is minus half that height, and `upper_properties` is
built from the shared `propulsion.mass_properties` aggregate (same authority
as the following fixed tick). `active_stage_origin_in_stack_m` therefore places
the newly active stage at the bottom of the remaining stack. Two-stage behavior
is bit-for-bit unchanged (the remaining slice has one stage). Regression test
`three_stage_separation_keeps_the_remaining_stack_aggregate` runs the real
staging system on a three-stage stack with payload and remaining propellant and
pins the composite height/radius/extent, mass, inertia, COM, active-stage
origin, and the spent first stage's own 950 kg mass and 12.1 m geometry.
Committed flight baselines are unchanged.

## SC-55 — Arbitration forwarded non-finite attitude proposals to control

`command_arbitration_system` validated finite throttle proposals through
`finite_throttle` but copied target attitudes directly from the winning owner.
A `NaN`/infinite/zero-norm player, assist, or autopilot quaternion therefore
reached `RocketCommands::target_attitude` and then `control_torque_body`, where
the attitude error and inertia-weighted torque became `NaN` and propagated into
gimbal/RCS commands and the rigid-body accumulators.

Arbitration now passes every attitude proposal through `finite_attitude`
(finite and non-zero length), falling back to the last resolved target attitude
when the winner's proposal is invalid. Valid attitude values are forwarded
unchanged bit-for-bit. Regression test
`non_finite_or_degenerate_attitude_proposals_hold_the_last_resolved_target`
covers direct player, assisted, and autopilot proposals with `NaN`, infinity,
and a zero quaternion. Committed flight baselines are unchanged.

## SC-56 — Non-finite grid-fin inputs produced NaN forces and full subsonic authority

`grid_fin_effectiveness(NaN)` evaluated `mach.max(0.0)`, which returned zero
and then full subsonic effectiveness `1.0` for an undefined Mach number.
`GridFinSpec::normal_forces_n` multiplied `scale · sin(deflection)` without
rejecting non-finite deflections (and `0 · sin(∞)` yielded `NaN`), while
`grid_fin_aerodynamics` skipped only subsonic/non-positive density samples.
A corrupt atmosphere sample, orientation, or fin deflection could therefore
inject `NaN` force and torque into the rigid-body accumulators through the
second aerodynamic force writer.

`grid_fin_effectiveness` now returns zero for non-finite Mach;
`normal_forces_n` returns all zeros when the force scale is unusable and zero
per non-finite deflection; `torque_body_nm` rejects non-finite or non-positive
radial arms; and `grid_fin_aerodynamics` validates the complete atmosphere
sample, orientation, and center of mass before accumulating. Finite inputs keep
their existing values. Regression tests
`non_finite_grid_fin_inputs_fail_closed` (domain) and
`non_finite_grid_fin_inputs_add_no_force_or_torque` (adapter, NaN/infinite
conditions and corrupt deflections plus a valid nonzero case) cover both levels.
Committed flight baselines are unchanged.

## SC-57 — Non-finite control and actuation inputs could panic or inject NaN

The actuation limits (`limit_throttle_slew`, `clamp_deflection`,
`clamp_rcs_torque`, `clamp_gimbal`) used `f32/f64::clamp` directly. A `NaN`
range or negative authority limit made `clamp` panic, while a `NaN` command
returned `NaN`; a non-finite control input poisoned the PID integral and
produced `NaN` torque, which then flowed into gimbal/RCS commands. The engine
operating point and stage thrust helpers likewise propagated non-finite
throttle or ambient pressure into `NaN` thrust and mass flow instead of
failing closed.

The control and actuation domain now validate their inputs before applying
limits: non-finite attitude/rate/inertia/gain/timestep inputs return zero
torque without modifying a finite integral (a corrupt integral is reset);
non-finite throttle commands cut off, broken slew limits hold the last finite
throttle, and non-finite deflections, gimbal/RCS commands, or authority limits
become neutral/zero finite outputs. Gimbal direction, torque, allocation, and
staged thrust helpers reject non-finite geometry/throttle/pressure/angle
inputs, and engine thrust/ISP/clamping helpers return zero for invalid inputs.
Finite inputs keep their previous values bit-for-bit. Regression tests
`non_finite_or_invalid_actuation_inputs_fail_closed`,
`non_finite_control_inputs_fail_closed_and_preserve_integral`,
`non_finite_propulsion_inputs_fail_closed`,
`non_finite_gimbal_inputs_fail_closed`, and the adapter tests
`non_finite_flight_state_yields_zero_control_commands` and
`non_finite_actuation_commands_fail_closed` cover the domain and ECS layers.
Committed flight baselines are unchanged.

## SC-58 — Payload release spawned at a different station than its mass model

The attached nose payload/fairing mass is modeled at
`attached_payload_center_body_m = 0.4 · stack_height` along body `+Y`, shared
by the inertia/center-of-mass model and the fairing-half jettison handoff
(SC-53). `apply_payload_deployments` instead released the deployable payload at
`0.5 · stack_height + 0.5 · payload_height`, several metres above the top of
the stack. The deployed satellite therefore appeared to jump from its modeled
station on release, and a rotating parent inherited the wrong `ω × r` lever-arm
velocity because the release offset differed from the mass-model station.

Payload release now uses `attached_payload_center_body_m(stack_height)` for its
release offset, matching the fairing halves and the attached-payload mass
model; the separation impulse along body `+Y` and the parent rotational
velocity remain unchanged. Regression test
`payload_release_starts_at_the_shared_attached_payload_station_with_lever_velocity`
sets a translating, rotating parent, deploys its payload, and asserts the
spawned payload position and velocity match the shared-station handoff and are
not the old stack-top station. Committed flight baselines are unchanged.

## SC-59 — RCS allocation granted free torque on invalid timesteps and propellant accounting could create mass

`RcsCluster::allocate` clamped a non-finite or negative `dt_s` with
`dt_s.max(0.0)`, which returned zero for `NaN`/negative duration while still
allocating thruster duties. A single call with a zero or invalid tick therefore
produced commanded torque with zero propellant draw (`saturated = false`); a
corrupt cluster `isp_s` or thruster property could inject `NaN` into duty,
torque, or propellant accounting. Separately, `consume_propellant` accepted
negative mass flow or duration and returned a remaining inventory larger than
the starting propellant (negative consumed mass), while non-finite inputs
produced `NaN` consumption and `burn_duration_s` propagated `NaN` burn fraction.

RCS allocation now validates duration, tank inventory, torque command, cluster
`isp_s`/minimum impulse, and every thruster property before allocating; invalid
inputs return a zero-duty, zero-torque, zero-propellant allocation marked
`saturated`. `representative` rejects non-finite or non-positive authority,
`torque_per_duty_nm` fails closed on invalid thruster geometry, and the
thrust/ISP/mass-flow/consumption/burn-duration helpers reject non-finite or
negative inputs: invalid consumption holds the existing propellant inventory
and returns zero consumed mass, while negative flow/duration can no longer
create propellant. Finite valid inputs retain their previous values.
Regression tests `non_finite_or_invalid_rcs_inputs_fail_closed`,
`non_finite_or_negative_consumption_inputs_fail_closed`, and the adapter test
`corrupt_rcs_cluster_fails_closed_without_propellant_draw` cover the domain and
ECS allocation paths. Committed flight baselines are unchanged.

## SC-60 — Guidance could panic or inject NaN on non-finite state and limits

The landing and entry guidance functions assumed finite, physically valid
inputs. `powered_descent_guidance_convex` called `f64::clamp(min_thrust_n,
max_thrust_n)`, which panics when the minimum exceeds the maximum or either
limit is `NaN`; non-finite position, velocity, mass, gravity, bank angle, or
config limits propagated into `NaN` thrust, attitude, bank commands, or range
errors. `terminal_landing_guidance` could advance its burn-sequence latch from
invalid state. In `EntryBurnSequence::advance`, a corrupt plan or non-finite
altitude while already burning returned `Burn` indefinitely instead of cutting
off. The shared attitude helpers also propagated non-finite or zero direction
vectors and non-finite current attitudes into non-finite target quaternions.

Landing, entry, recovery-burn, and attitude guidance now validate state,
configuration limits, physical limits, and plan values before use. Invalid inputs
fail closed: zero thrust with a finite neutral/vertical attitude, preserved
burn latch for an invalid terminal state, zero bank angle and range errors, no
new entry-burn ignition with cutoff (`Complete`) for an already-started burn,
and identity/held finite quaternions for invalid attitude helpers. Finite valid
inputs retain their previous values. Regression tests
`landing_guidance_fails_closed_on_non_finite_or_invalid_inputs`,
`entry_guidance_fails_closed_on_non_finite_state_and_limits`,
`attitude_helpers_fail_closed_on_non_finite_or_zero_inputs`, and
`invalid_entry_state_or_plan_never_ignites_and_cuts_off_a_started_burn` cover
the domain paths. Committed flight baselines are unchanged.

## SC-61 — Ascent pitch and orbital transfer guidance could divide by zero or command a burn from corrupt state

The gravity-turn pitch schedules divided by the profile span without
validating the altitude/time input or profile fields: a `NaN` input propagated
into a `NaN` pitch angle, while a zero span produced `0/0`. Ascent direction
helpers and `advance_ascent_phase` accepted non-finite state, and the transfer
solvers (`deorbit_burn_dv`, `hohmann_transfer`, `bielliptic_transfer`,
`combined_maneuver_dv`) produced `NaN`/infinite delta-v or times on corrupt
radii, gravitational parameters, or angles. `transfer_burn_phase` classified
non-finite orbital state as `Departure`, and the ECS transfer branch would then
command full-throttle departure thrust toward an invalid target.

Ascent pitch schedules, gate checks, direction helpers, and phase advancement
now require finite inputs and valid profile spans; invalid pitch schedules stay
vertical and invalid directions become a finite unit fallback. Transfer solvers
return zero solutions for non-finite/non-positive parameters (and for a
bi-elliptic intermediate apoapsis inside either circular orbit), invalid
transfer state classifies as `Coast` rather than `Departure`, and deorbit
targeting fails closed to zero delta-v with identity attitude. The adapter's
transfer branch cuts throttle to zero and holds a finite prograde attitude when
target, state, orbital elements, or velocity are invalid. Finite valid inputs
retain their previous values. Regression tests
`ascent_guidance_fails_closed_on_non_finite_or_invalid_inputs`,
`transfer_guidance_fails_closed_on_non_finite_or_invalid_inputs`, and adapter
test `transfer_guidance_cuts_off_on_non_finite_state_or_target` cover the
domain and ECS paths. Committed flight baselines are unchanged.

## SC-62 — Remaining support helpers produced NaN or fail-open max outputs on invalid inputs

`vacuum_physics` clamped raw `f32` inputs before its final `min`/`max`
operations: with `NaN`, Rust's `f64`/`f32` `min`/`max` returned the finite bound,
so `lift_force(NaN)` fabricated the 65-unit maximum lift, `zpe_power(NaN, dc)`
fabricated the 1250 kW cap, and `vacuum_density(NaN, r)` fabricated the
maximum density. `DroneShip` prediction and `StationKeeper::thrust` propagated
non-finite state/horizon/gain/limit values, and the station-keeping adapter
integrated corrupt ship state directly. `ParachuteDeploymentState::advance`
accepted non-finite altitude/Mach/speed/timestep and could deploy on a negative
infinite descent, poison reef timers, or deploy a disabled canopy at zero
altitude; retro-propulsion effectiveness and plume gating lacked finite-input
validation. The trajectory sphere-of-influence helper propagated non-finite or
non-positive masses into `NaN`.

Vacuum-physics helpers now reject non-finite/invalid inputs: lift, ZPE, and
polarization return zero; parametric gain, duty synergy, and vacuum density
return their neutral 1.0 value. Drone-ship prediction holds a finite current
state on invalid horizon/state, station-keeping returns zero thrust on invalid
state/gain/limit, and the adapter skips corrupt ship state. Parachute deployment
requires finite state, positive timestep, and valid canopy configuration, never
advances timers on invalid input, and requires a deployable canopy (positive
drag area and full drag coefficient) before ignition. Retro-propulsion helpers
fail closed to zero effectiveness/false gate on invalid inputs. Sphere-of-
influence radius returns zero for invalid geometry/masses. Finite valid inputs
retain their previous values. Regression tests
`non_finite_vacuum_inputs_fail_closed`,
`non_finite_recovery_support_inputs_fail_closed`,
`station_keeping_skips_corrupt_state_without_poisoning_motion`,
`parachute_and_retro_helpers_fail_closed_on_invalid_inputs`, and
`sphere_of_influence_fails_closed_on_invalid_inputs` cover the changes.
Committed flight baselines are unchanged.

## SC-63 — 6-DOF integration and shared orbital rate helpers propagated invalid state

`RocketDynamicsState::integrate_translation`, `integrate_rotation`, and
`integrate_rigid_body` accepted non-finite/non-positive timesteps, non-finite
forces/torques, non-finite state, or non-positive mass and wrote `NaN` into the
authoritative state. The cylinder/rocket inertia helpers also produced `NaN`
for invalid masses or dimensions. Shared orbital helpers (`vis_viva_speed_mps`,
`circular_speed_mps`, `circularize_burn_dv`, `hohmann_transfer_dv`,
`plane_change_dv`) propagated invalid radii, gravitational parameters, states,
or angles into `NaN`.

Translational, rotational, and coupled integration now validate all state and
input values before committing a step; invalid inputs leave the state unchanged
and finite valid integration arithmetic is preserved. Inertia helpers return
zero inertia/center of mass for invalid masses or dimensions. Orbital rate and
transfer helpers return zero on invalid inputs or negative radicands, preserve a
finite radius in `circularize_burn_dv`, and keep valid finite results unchanged.
Regression tests `non_finite_dynamics_inputs_fail_closed` and
`orbital_rate_helpers_fail_closed_on_invalid_inputs` cover the paths. Committed
flight baselines are unchanged.

## SC-64 — Guidance adapter commanded throttle from corrupt state and orbital elements injected NaN

The guidance adapter's only state gate was `radius < 1.0`, which is false for
`NaN`; with a corrupt velocity, attitude, angular velocity, or mass the adapter
still defaulted to mission-state throttle (for example full throttle in
`Ascent`) before handing a malformed target downstream. Osculating orbital
element extraction also had no finite-state gate, so non-finite state or frame
axes, non-positive `mu`, or a zero radius returned elements containing `NaN`.

Guidance now checks position/radius, velocity, attitude, angular velocity, and
mass before any phase or target computation: corrupt state commands zero
throttle and holds a finite normalized valid attitude (or identity). Osculating
element extraction returns all-zero finite elements for invalid inputs while
finite valid state still extracts normally. Regression tests
`guidance_cuts_off_on_corrupt_dynamics_state` and
`orbital_elements_fail_closed_on_invalid_inputs` cover the ECS and domain paths.
Committed flight baselines are unchanged.

## SC-65 — Non-finite atmosphere altitude fabricated sea-level air and poisoned flight conditions

`geopotential_altitude_m` used `geometric_altitude_m.max(0.0)`, so a `NaN`
altitude became sea level and `EarthAtmosphere` returned standard sea-level
density/pressure (1.225 kg/m³, 101 kPa) instead of failing closed; `+∞`
altitude produced `NaN` properties through the geopotential division, and
extreme finite altitudes could also overflow to non-finite results.
`FlightConditions::from_atmosphere` accepted non-finite altitude, velocity, or
atmosphere properties and propagated them into Mach/dynamic-pressure state.

`EarthAtmosphere` now returns vacuum-zero properties for non-finite altitudes
or any non-finite computed field; `VacuumAtmosphere` shares the same zero
helper. `FlightConditions::from_atmosphere` fails closed to neutral zero
aerodynamic fields and zero air-relative velocity when any input property is
non-finite (preserving only a finite altitude); finite valid atmosphere samples
remain unchanged. Regression test
`non_finite_atmosphere_inputs_fail_closed` covers the domain paths. Committed
flight baselines are unchanged.

## SC-66 — Landing gear, topple, vehicle inventory, and engine-direction helpers propagated NaN or fabricated values

`LandingGear::new` clamped invalid design mass/stroke with `.max(1e-6)`;
because `f64::max` ignores `NaN`, a corrupt mass/stroke became a fabricated
micro-mass/micro-stroke gear or an infinite spring instead of failing closed.
`com_height_on_gear_m` and `touchdown_criteria` propagated non-finite hull
height or gear radius into `NaN`/bogus lateral limits; `axial_force_n` returned
`NaN`/infinite force for non-finite compression or rate; `resolve_contact_step`
stored `NaN` compression for a `NaN` penetration and injected `NaN` velocity
for non-finite/negative `dt` or velocity; `LegDeploymentState::update` deployed
on `-∞` altitude/speed or an infinite gate; an infinite `max_landing_mass_kg`
accepted every mass. `ToppleFall::from_tilt(NaN)` stored `NaN`, and `advance`
propagated non-finite gravity, CoM height, timestep, or state into tilt and
angular velocity. The contact topple monitor also armed a fall on a non-finite
tilt.

Landing gear now validates its sizing inputs (non-finite/non-positive mass or
stroke returns zero stiffness/damping), returns a zero CoM height for invalid
geometry and leaves touchdown criteria unwidened, returns zero axial force for
invalid compression/rate/spring values, returns a finite zero-force contact
outcome on invalid contact inputs, refuses to latch deployment for non-finite
inputs, and rejects non-finite/non-positive mass ratings. `ToppleFall` clamps
only finite tilts (non-finite starts upright) and leaves state unchanged for
non-finite/invalid gravity, CoM height, timestep, or state; degenerate zero CoM
height still completes immediately. The contact topple arm/monitor ignore
non-finite tilt and reset the sustained-lean timer.

Vehicle inventory and propulsion helpers had the same fail-open pattern:
`active_vehicle_mass*` and `active_vehicle_inertia` summed non-finite/negative
stage dry mass, propellant, payload, or booster inventory into `NaN` or
fabricated mass, while `ActiveVehicleMassPropertiesInput::calculate` clamped
invalid totals to a fabricated 1 kg. `stage_mass_properties` silently clamped
`NaN` values with `.max(0.0)` and could return infinite mass with zero inertia.
`StagedDeltaVInput::calculate` ignored `NaN`/negative payload or fuel and could
return a nonzero budget from corrupt inventory, and `stage_thrust_body` /
`stage_available_thrust_body` / `stage_gimbaled_thrust_body` consumed mass flow
for engines with a non-finite or zero thrust axis while adding zero force (and
`stage_gimbaled_thrust_body` did so even when the direction helper failed
closed).

Mass/inertia/stage-property helpers now validate active-stage index, stage dry
mass, propellant, payload, ablation, geometry, and booster inventory (including
supplied booster-entry count): invalid inputs return zero mass, zero inertia,
zero center of mass, and zero stage height as appropriate. `ActiveVehicleMassPropertiesInput`
validates serial and booster inventories and returns all-zero properties on
invalid inputs instead of a fabricated 1 kg vehicle. Staged ideal delta-v
validates the active stage, payload, every attached stage's dry/propellant
inventory, and booster inventory before computing, and returns zero for invalid
inputs or non-finite results. Stage thrust paths skip engines whose thrust axis
is non-finite or zero so they contribute neither thrust nor mass flow.
Regression tests `non_finite_landing_gear_inputs_fail_closed`,
`non_finite_tilt_does_not_arm_or_sustain_a_topple`,
`invalid_inventory_mass_and_delta_v_inputs_fail_closed`, and
`stage_thrust_skips_invalid_engine_directions` cover the domain and adapter
paths. Finite valid behavior is unchanged; committed baselines are unchanged.

## SC-67 — Staging impulses, separation dynamics, and ullage gate propagated corrupt state

`separation_impulse` normalized an invalid orientation/axis to zero but still
propagated non-finite shared velocity or delta-v, and accepted negative masses
into a bogus mass-weighted pusher impulse. `separate_stage_dynamics` divided
by a minimum-mass denominator even when stage properties were corrupt and
propagated non-finite geometry/impulse/clearance into both bodies.
`separate_parallel_boosters_dynamics` zipped a short booster propellant slice
(dropping boosters), accepted non-finite/zero radial attachment positions,
and emitted spent bodies with zero/invalid mass properties.
`shed_stage` returned `NaN` shed mass for corrupt dry/propellant inventory and
overflowed on `active_stage = usize::MAX`. The ullage gate allowed ignition on
an infinite separation time or a negative settle-time "disable".

Staging helpers now validate state, properties, direction axes, masses,
impulses, clearance, indices, and full booster inventory. Invalid impulses
leave the shared velocity unchanged (zero when it is non-finite); invalid
serial separation returns both states as the unchanged pre-separation state;
invalid booster jettison returns an empty vector and the staging adapter keeps
the boosters attached instead of detaching/spawning malformed bodies;
`shed_stage` returns `None` on invalid inventory/indices; the ullage gate
blocks non-finite/negative timing and only treats exactly zero settle time as
disabled. Regression test `invalid_staging_inputs_fail_closed` covers the
domain paths. Finite valid behavior is unchanged; committed baselines are
unchanged.

## SC-68 — Terrain contact and resting resolution propagated NaN or reported airborne corrupt state

Radial/surface sampling had no finite-coordinate guard: `radial_direction`
returned a `NaN` vector for non-finite lat/lon and `surface_normal` propagated
it through finite differences; `sample_surface` propagated non-finite source
height/slope and accepted non-positive planet radii. `radar_altitude_m` and
`contact_altitude_m` evaluated terrain queries at `NaN` coordinates and then
clamped the `NaN` altitude with `.max(0.0)` (which returns 0), hiding corrupt
state; `contact_surface_height_m` passed non-finite heights through.
`decompose_velocity` propagated non-finite velocity/normal into contact
verdicts, `resolve_resting_contact` returned `NaN`/infinite positions and
velocities for non-finite state, zero normals, non-positive radii, or
non-finite/negative timesteps, and `liftoff_from_rest` treated a negative
weight as breakable by non-negative thrust.

Terrain contact helpers now validate coordinates, geometry, source heights,
normals, and timesteps. Directions return zero vectors, samples return neutral
zero height/normal/slope, radar/contact altitude fails closed to zero (surface)
for invalid geometry/source values, velocity decomposition returns zero
components for corrupt vectors/normals, resting contact returns finite unchanged
state (zeroing only non-finite vectors) on invalid inputs, and liftoff requires
finite non-negative thrust and weight. Regression test
`non_finite_terrain_contact_inputs_fail_closed` covers the domain paths. Finite
valid behavior is unchanged; committed baselines are unchanged.

## SC-69 — Reference-frame conversions propagated NaN coordinates, orientations, and spin parameters

`geodetic_to_body_fixed_in_datum` accepted non-finite/out-of-range site
coordinates and invalid spherical radii into NaN positions; `terrain_site_to_body_fixed`
and `geodetic_to_terrain_lat_lon` constructed `LaunchSiteCoordinates::new`,
which panics on corrupt site fields. `terrain_lat_lon_to_body_fixed` had no
finite guard and `body_fixed_to_terrain_lat_lon` could hide non-finite input as
`(0, 0)`. `catalog_body_fixed_to_inertial_rotation_from_parameters` applied a
`NaN` axial tilt directly into a `NaN` quaternion and could overflow spin rad
to a non-finite rotation. `body_fixed_to_planet_inertial` and its inverse,
rotation, angular velocity, and surface-velocity helpers propagated non-finite
orientation matrices/positions/angular velocities, `enu_basis` and local-tangent
helpers propagated non-finite coordinates, and barycentric relative-state
subtraction propagated non-finite body states.

Frame conversions now validate finite/range coordinates, planet/site geometry,
datum parameters (invalid sphere falls back to a finite unit sphere like the
existing invalid-ellipsoid fallback), orientation matrices, angular velocities,
and barycentric states. Invalid vector conversions return zero vectors (or
neutral `(0, 0)` terrain lat/lon), invalid catalog spin returns a finite unit
quaternion (identity when invalid tilt/time at zero spin), and non-finite
barycentric states return `RelativeStateError::NonFiniteState`. Regression test
`non_finite_reference_frame_inputs_fail_closed` covers the domain paths. Finite
valid conversions are unchanged; committed baselines are unchanged.

## SC-70 — Raster/geoid sampling and appearance helpers propagated NaN or read truncated rasters

`GlobalRasterSpec::sample_m` clamped `NaN` latitude (which preserves `NaN`),
computed `NaN` longitude coordinates/interpolation, and indexed a caller-supplied
raster without checking its length; `GeoidModel::undulation_m` therefore
propagated `NaN`. `SoilTexture::from_percentages` ignored a single non-finite
channel via `.max(0.0)` and normalized the remaining channels instead of
falling back to neutral loam. `ClimateSample::wind_direction_xz` propagated
non-finite coordinates/wind values, and `calculate_planet_rotation_f64` /
`calculate_visual_radius` propagated non-finite or zero-period inputs into
`NaN`/infinite rotation or display radius.

Raster/geoid sampling now validates finite coordinates, layout, and raster
length, returning zero metres for invalid/truncated input. Soil texture rejects
non-finite percentages to neutral loam; climate wind returns the calm eastward
fallback for non-finite coordinates/wind; planet rotation and visual radius
return zero for invalid inputs/time/period. Regression tests
`non_finite_or_truncated_raster_inputs_fail_closed`,
`non_finite_coordinates_return_zero_undulation`,
`non_finite_texture_percentages_fall_back_to_loam`,
`wind_direction_projects_into_the_body_fixed_xz_plane` (extended), and
`non_finite_rotation_and_visual_inputs_fail_closed` cover the paths. Finite
valid values are unchanged; committed baselines are unchanged.

## SC-71 — Scalar gravity helpers propagated invalid mass/radius into NaN

`gravitational_parameter` propagated non-finite or negative mass into `NaN` or
negative μ, and `circular_orbit_speed_mps` divided by zero/negative/non-finite
radius into `inf`/`NaN`. Both helpers now fail closed to zero for invalid mass
or radius (and overflow), preserving finite positive results. Regression test
`non_finite_scalar_gravity_inputs_fail_closed` covers the paths. Committed
flight baselines are unchanged.

## SC-72 — Patched-conics prediction panicked or propagated invalid bodies/state

The infallible `predict_patched_conics` path asserted on empty bodies/zero step
and propagated non-finite horizon/state/body properties into prediction points;
`validate_patched_conics_inputs` checked only finiteness of the initial state,
not body positions/velocities/μ, parent indices, or parent orbit radii.
`dominant_body` debug-asserted on empty bodies.

Patched-conics validation now checks state, horizon, step, every body's finite
position/velocity/positive μ, and valid declared parent geometry. Invalid
infallible predictions return an empty trajectory without panicking; maneuver
entry points return `InvalidState`; public `dominant_body` returns index 0 for
empty/non-finite input. Regression test
`invalid_patched_conic_inputs_fail_closed_without_panicking` covers the paths.
Finite valid trajectories are unchanged; committed baselines are unchanged.

## SC-73 — Simplified descent helpers used planet radius as altitude and fixed Earth gravity

`powered_descent_guidance` estimated altitude from `|position|` (the
planet-centered radius) rather than the target-relative vertical clearance, so
a vehicle 1 km above a pad on a 6,371 km body produced a time-to-go of
hundreds of thousands of seconds. It also compensated gravity with a
hard-coded `9.81 m/s²`, making the generic helper Earth-only.
`suicide_burn_guidance` measured altitude as the straight-line distance to the
target, double-counting horizontal offset against the separately bounded
horizontal stopping distance.

The powered-descent helper now takes the caller's `gravity_accel_mps2`
(validated finite non-negative) and measures altitude as
`(position - target) · up`; the suicide-burn helper uses the same target-relative
vertical altitude. Regression tests
`simplified_powered_descent_uses_target_altitude_and_supplied_gravity` and
`suicide_burn_uses_target_relative_vertical_altitude` pin translation
invariance, non-Earth gravity, invalid-gravity fail-closed behaviour, and an
offset-target burn gate. These simplified helpers are not on the live recovery
path, so committed flight baselines are unchanged.

## SC-74 — Terrain/helper samplers, DEM patch lookup, shell bounds, and UTC years failed open

- `SurfaceFieldsPackage::from_samples` and `LandCoverPackage::from_samples`
  accepted infinite coverage bounds (`-inf < inf`), producing `NaN`
  interpolation indices; `SurfaceFieldsSample::new` also preserved `NaN`
  channels through `f32::clamp`. Both package constructors now require finite
  bounds, sampling rejects non-finite coordinates with `None`, and non-finite
  sample channels fail closed to zero.
- `build_rock_shell` accepted non-finite `cell_m`/bounds through `<= 0`
  guards, letting the grid collapse to two cells and reaching `VoxelGrid::new`'s
  `cell_m > 0` assertion. It now returns `None` for non-finite/invalid center,
  radius, bounds, cell size, or grid dimensions; `volumetric_bake_for` applies
  the same finite/overflow guards before issuing a request.
- `measure_terrain_metrics` computed `0/0` for `land_mean_m` on an all-ocean
  source; empty land now reports a finite zero mean and land fraction.
- `select_species` only validated elevation, so non-finite latitude/moisture/
  slope/density fell through to `Some(Shrub)`; all site inputs now reject to
  `None`.
- `canonical_lat_lon` asserted finite coordinates, panicking on any invalid
  eroded-terrain query; invalid coordinates now canonicalize to `(0, 0)` so
  calls remain finite and panic-free.
- `DemMetadataPyramid::metadata_for` indexed `face * width² + y * width + x`
  without checking tile coordinates against the level width, so an out-of-range
  patch panicked or read another face's metadata. Invalid tile sheets now fall
  back to the enclosing whole-face root metadata, and oversized level shifts
  use checked shifts.
- `UtcDateTime::julian_date` did not validate year bounds and evaluated
  `year + 4_716` in `i32`; extreme years overflowed/panicked. Years are now
  bounded to `[-9999, 9999]`, returning `InvalidUtcDateTime` (and
  `InvalidLskEntry` when parsed from an LSK date).
- Regression tests cover non-finite surface-field/land-cover bounds and
  coordinates, non-finite shell inputs and streaming requests, all-ocean
  hypsometry, non-finite vegetation inputs, non-finite eroded-terrain query
  coordinates, out-of-range DEM patch geometry, and extreme UTC years/LSK
  dates. Committed flight baselines are unchanged.

## SC-75 — Ignition-budget planning, retro gimbal scaling, and main-canopy gate

- `stage_available_thrust_body` skipped only `Depleted` engines, so an `Off`
  engine with `ignition_count >= max_ignitions` (or a zero ignition budget)
  still counted as available thrust and mass flow in guidance budgeting and
  staged delta-v, although `command_lifecycle` cannot start it. Available-thrust
  planning now requires `Running` or an `Off` engine with remaining ignition
  budget; a `Running` final-budget engine still contributes until shutdown.
  Regression tests cover the helper and `StagedDeltaVInput`.
- Retro-propulsion scaled translational thrust but not gimbal torque in
  `propulsion_gimbal`, nor the control allocator's gimbal torque and RCS
  residual, so supersonic retro/landing phases overstated torque authority by
  the inverse multiplier. Force, gimbal torque, allocation, and residual now use
  the same validated `effective_multiplier`; corrupt multipliers fail closed to
  zero. Adapter tests pin half-multiplier torque and doubled allocation with a
  near-zero residual.
- `ParachuteDeploymentState::advance` required descent for the drogue but not
  for the main canopy, allowing the main to open into an ascending airstream;
  it also ignored a positive `main.deploy_mach`. The main gate now requires
  descending motion and enforces positive Mach limits (zero keeps the existing
  runtime main configuration ungated by Mach). Regression test covers ascent
  rejection, descent deployment, and the positive Mach gate.

## SC-76 — ICRF ecliptic-of-date conversion omitted sourced frame bias, precession, and nutation

The project's fixed J2000 solar-inertial mapping
(`icrf_j2000_to_solar_inertial`) rotates ICRF equatorial axes by the fixed IAU
1976 mean obliquity and omits IAU 2006 frame bias (~0.02 arcsec), precession,
and nutation. That mapping is the internal flight convention and remains
unchanged: applying a date frame to it would rotate every flight vector and move
committed baselines. External validation had no shared converter to apply the
missing IAU 2006/2000A model before comparing states.

`reference_frames` now provides `icrf_to_mean_ecliptic_of_date` and
`mean_ecliptic_of_date_to_icrf` (SOFA `iauEcm06`: frame bias, IAU 2006
precession, mean obliquity) and `icrf_to_true_ecliptic_of_date` and
`true_ecliptic_of_date_to_icrf` (SOFA `iauPn06a` bias-precession-nutation matrix
composed with mean obliquity plus nutation in obliquity), in standard
right-handed ecliptic axes of date. Non-finite directions or dates and
non-finite results fail closed to zero. The direct `sofars` dependency (already
present transitively through `anise`) supplies the canonical SOFA IAU
algorithms.

Regression tests `ecliptic_of_date_conversions_match_sofars_iau2006_reference_values`
pin all three basis columns to SOFA `iauEcm06` and `iauPn06a` reference values
and check AU-scale round trips;
`ecliptic_of_date_conversions_fail_closed_on_invalid_inputs` covers non-finite
dates, non-finite directions, and polynomial overflow. The fixed flight mapping
is untouched, so committed flight baselines are unchanged.

## SC-77 — Reentry bank guidance inverted in-corridor steering and dropped zero-reference constraint corrections

`reentry_bank_angle` documented the left-negative convention (positive
crossrange means the target lies left, requiring negative bank) and used it in
the constraint-violation branch, but the within-corridor branch multiplied
positive crossrange by a positive bank. `reentry_bank_angle_enhanced` formed
signed bank corrections with `bank.signum()`; with a zero reference bank,
`signum()` is zero, so both the violation and approaching-constraint branches
discarded their magnitude corrections. Its final downrange magnitude adjustment
could also subtract below zero and flip the bank side.

Both laws now keep the left-negative crossrange sign consistently. The enhanced
law tracks bank magnitude separately from the crossrange sign so zero-reference
violations and approaches still add bank, and clamps the post-adjustment
magnitude to `[0°, 90°]` so a downrange adjustment cannot invert it. Regression
tests cover positive/negative crossrange signs in both corridor states,
zero-reference violation and approach corrections, negative reference magnitude,
and the zero clamp. The downrange recovery profile enters `EntryDescent`
directly and never uses these corridor laws, so committed flight baselines and
the verified deck-flight path are unchanged.

## SC-78 — Geodetic ENU residual refuted; local tangent uses the ellipsoid normal

The SC-07 residual claimed `enu_basis` built `up` from the radial direction at
the geodetic latitude rather than the reference-ellipsoid normal, so
`body_fixed_to_local_tangent` heights were tilted by up to ~0.19°. That claim
was a coordinate conflation, not a code defect. In the terrain body-fixed axes
the vector `(cos φ cos λ, sin φ, cos φ sin λ)` evaluated at geodetic latitude φ
is the ellipsoid's outward normal; its partial derivatives in latitude and
longitude are the geodetic north and east tangents. `enu_basis` implements
exactly that vector, and `body_fixed_to_local_tangent` combines
`geodetic_to_body_fixed` with `enu_basis(origin.latitude_deg, …)`. An altitude
change at fixed geodetic latitude/longitude is along the ellipsoid normal, so
it maps to pure local `up`. The geocentric radial direction of that ellipsoid
surface point, which differs from the normal by ~0.19° at 45°, is a different
direction (the terrain radial height datum), not the local tangent up.

No conversion behavior changed. `enu_basis` remains one spherical-coordinate
formula whose meaning follows the latitude convention: terrain-radial latitude
yields the radial terrain ENU frame used for pad headings, while geodetic
latitude yields the ellipsoid-normal geodetic ENU frame. Documentation in
`reference_frames.rs`, the reference-frames skill, and the dashboard now state
that distinction, and the recorded SC-07 residual was removed. The regression
test `geodetic_local_tangent_up_is_the_reference_ellipsoid_normal` pins the
analytic normal vector, orthogonality, the 45° normal-to-radial angle
(0.1924°), pure-up placement of a 1 km geodetic-normal altitude change,
tangent round trip, and the terrain-radial interpretation of the same helper.
All three committed flight baselines are unchanged.

## SC-79 — Scientific-correctness hardening sweep (2026-12-28)

**Entry and recovery guidance.**
- `EntryBurnSequence::advance` now takes the live thrust-axis-to-retrograde
  attitude error and refuses to ignite above the entry plan's 5° maximum
  (`EntryBurnPlan::max_ignition_attitude_error_rad`). The old 70 km flight lit
  135° off retrograde and added 49 m/s before removing 334 m/s; the gate waits
  for the attitude loop instead of moving the altitude band. New test
  `entry_burn_waits_for_retrograde_alignment_before_lighting` pins the
  135° refusal, aligned ignition, and non-finite fail-closed.
- `control::coast_attitude_torque` adds the saturation-aware time-optimal
  braking law for the representative 5 kN·m RCS cluster with the derived
  deadband `max(0.5°, ω_db²/(2α))`, `ω_db = 0.01 rad/s`, gated only to
  unpowered `EntryDescent` coast below 100 Pa. Tests pin closed-loop settling
  into the derived deadband, zero command inside it, full-authority braking,
  and non-finite fail-closed behavior. This replaces the unbounded PID limit
  cycle that spent 504.8 kg of landing reserve; the post-change sweep measures
  coast RCS draw at 352.089 kg and the full flight completes the deck
  regression after the changed track is re-placed.
- `reentry_corridor_exceeded` exposes the declared 4 g / 50 kPa / 1 MW/m²
  limits, and the downrange `EntryDescent` lane now calls the corridor bank law
  (`reentry_bank_angle_enhanced`) when a constraint is exceeded during coast,
  rolling about the retrograde air-relative axis (not the vertical) so the
  engines-first booster is not turned broadside. The corridor is wired into
  this lane, but the post-change ballistic 15 t flight still exceeds the
  borrowed 4 g / 50 kPa limits (measured 10.05 g / 241.75 kPa; the legacy
  11.51 g / 284.9 kPa entry-energy gap remains open); the corridor wiring is
  `IMPLEMENTED`, not corridor-compliant.
- `terminal_landing_guidance` now holds above the deck when lateral error
  exceeds the 25 m deck footprint (`TERMINAL_ALIGNMENT_LIMIT_M`) below 30 m
  altitude, arresting descent and climbing if below 20 m, so an off-nominal
  arrival cannot glide underneath the deck. A regression pins misaligned
  upward thrust versus aligned descent. At this step the deck regression had been re-placed at
  `25.535328, -88.567121` (the old `25.53904,
  -88.40209` deck is ~16.5 km off the changed entry track) and still lands
  inside the unchanged 0.5–2.5 m/s vertical and ≤2.5 m/s lateral bands. That earlier 5 × 5 sweep showed the hold triggering on 21/25 off-nominal
  nodes (4.20–10.59 s, 557–1,061 kg), all ending non-landed with 0 kg
  propellant; the follow-up below supersedes it.
- `splashdown::SplashdownImpact` adds deterministic water-entry semantics to
  the splashdown event: sealed-cylinder displaced volume, projected frontal
  area from axis/attitude, hydrostatic buoyancy, entry drag, positive
  buoyancy/equilibrium submerged fraction, and terminal sink speed for a
  negatively buoyant hull. Seawater density 1025 kg/m³ and bluff-cylinder
  Cd = 1.0 are documented representative constants. Contact records the
  record in the event and telemetry detail. This is post-impact event
  semantics, not a coupled post-impact 6-DOF fluid solver; no sinking
  trajectory is integrated.

**Orbital and insertion guidance.**
- `INSERTION_DEADBAND_M` tightened from 1,000 m to 100 m for both apsis trims,
  removing the measured +1.18 km apoapsis offset target without changing the
  25 km acceptance predicate or committed baselines.
- `guidance::plane_change_guidance` computes the classical node plane change
  (`Δv = 2 v sin(|Δi|/2)`) about the physical rotation axis preserving the
  current line of nodes, with a node window and fail-closed inputs. The
  `OrbitInsertion` adapter executes it only when plane error exceeds 0.002 rad
  (~0.115°); the nominal ascent error is 3.5e-5 rad, so nominal insertions are
  unchanged. Unit tests pin the burn magnitude, direction, achieved
  inclination, off-node waiting, tolerance skip and invalid inputs.

**Datum consistency uncovered by fixture provisioning.**
- Provisioning the regional Papua payload exposed a real datum defect:
  `TileElevationSource` returned WGS-84 ellipsoidal payload heights directly
  while the global ETOPO 2022 authority added the WGS-84
  ellipsoid-to-mean-sphere offset. Resident payloads were therefore ~6.8 km
  below the surrounding global terrain in the catalog mean-radius datum. The
  tile source now applies `base.radial_datum_offset_m(lat, lon)` to every
  resident sample and exposes `radial_datum_offset_m`; `ErodedTerrainSource`
  delegates the same offset. Tests were updated to separate ellipsoidal probes
  from the mean-radius runtime datum, and payload/graded/erosion/vegetation
  behavior is now consistent across providers.
- `erosion_bake` now constructs the same Wgs84 ellipsoidal datum as
  `EarthTerrainSource::new`. The shipped standard erosion pack was rebaked for
  the new `f4e24cf292dc8d87` signature (124 tiles, 8.3 MiB) so the runtime base
  probes match.
- `projected_errors_for_viewport` / `projected_errors_for_focus` now project
  camera altitude against the local terrain datum radius
  (`radius_m + radial_datum_offset_m`) rather than the mean sphere, restoring
  near-camera LOD selection after the WGS-84 datum shift. The scatter fixture
  uses a 512 MiB selection budget because the 80 MiB Android cache budget
  saturates at LOD 12 on the vegetated coastal patch; production streaming
  budgets are unchanged.

**Provenance and fixtures.**
- SC-06 pinned the dated Falcon User's Guide v8 (March 2025) URL and SHA-256;
  representative-only groups remain marked Representative.
- Pre-1972 UTC remains deliberately rejected instead of extrapolated: the NAIF
  LSK leap-second table starts 1972-01-01 and pre-1972 UTC used fractional
  frequency offsets, so `LeapSecondTable` documents and tests the fail-closed
  behavior (`pre_1972_utc_is_rejected_instead_of_extrapolating_a_modern_offset`);
  TDB/TT/TAI remain usable across earlier kernel coverage.
- Provisioned missing fixtures under gitignored `assets/large_files/terrain/`:
  ETOPO 2022 CSDEM + EGM2008 0.5° geoid + global Blue Marble overview + eight
  regional NASADEM pyramids (Papua, KSC, Starbase, Vandenberg, Wallops,
  Kourou, Baikonur, Mahia) + the new erosion pack. The ETOPO 2022 CSDEM in this
  checkout was reconstructed from the public ERDDAP 30 arc-second surface on a
  4-sample grid because the 1.64 GB NCEI NetCDF was not transferable here; its
  actual hashes (`df4b950f…` normalized raw, `74b84acc…` CSDEM) replace the
  published full-resolution fixture hashes in the terrain config. The coastal
  Papua probe is 78.67 m versus the 77.59 m full-resolution reference (within
  1.5 m, about 1.6 source cells). Follow-up provisioning completed the KSC 3DEP
  root (`earth_elevation_pyramid_ksc_3dep`, 162 tiles) and the Papua Sentinel-2
  hierarchy (5,009 tiles); all DEM and imagery registry entries verify fresh.
  See `docs/progress/2026-12-28-recovery-margin-and-datasets.md`.

**Post-change flight sweep — 2026-12-28 (measured; superseded by the follow-up
sweep below).** An ignored per-tick harness (`measure_recovery_capture_node` in
`src/application/headless_scenario.rs`) sampled the recovering stage itself
for 42,000 fixed steps per node. The 5 × 5 grid (25 m spacing) is centred on
`25.535328, -88.567121`, `+along` down-track from Starbase (bearing ≈ 94.16°),
`+cross` to the right of track. Full method, coordinates and landings are in
`docs/progress/2026-12-28-scientific-hardening.md`.

| Δalong \ Δcross | −50 | −25 | 0 | +25 | +50 |
| ---: | --- | --- | --- | --- | --- |
| −50 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |
| −25 | Crash 0.0 kg | Landed 0.0 kg | Landed 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |
| 0 | Crash 0.0 kg | Crash 53.7 kg | **Landed 58.4 kg** | Crash 0.0 kg | Crash 0.0 kg |
| +25 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |
| +50 | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg | Crash 0.0 kg |

- **Nominal centre:** `Landed`, 58.385 kg reserve, T+531.453 s contact,
  1.386946 m/s vertical / 0.676612 m/s lateral, 0.312172° tilt, 2.676944 m
  target offset. Independent processes reproduce it identically at the reported precision.
- **Other `Landed` nodes:** (−25, −25) and (−25, 0) land with **0 kg** at
  3.742 / 0.949 m/s and 3.430 / 0.195 m/s (vertical / lateral), outside the
  verified 0.5–2.5 m/s soft band but inside the unchanged 5 m/s criterion.
- **Failure split:** 21 of 22 non-landed nodes end with 0 kg after propellant
  exhaustion; the remaining node (0, −25) retains 53.7 kg at 13.211 m target
  offset with 1.389 m/s vertical and 0.075 rad/s body rate.
- **Entry peaks (nominal):** 241.75 kPa at T+485.781 s / 16.643 km / Mach
  4.761; 10.054 g at the same tick; 252.31 kW/m² at T+478.859 s / 23.540 km;
  apogee 165.869 km. Still outside the 4 g / 50 kPa corridor.
- **Entry-burn alignment (nominal):** gate eligible T+439.953 s, ignition
  T+439.969 s at 69.971 km / 2,679.29 m/s / 2.161° alignment; cutoff
  T+452.469 s at 54.968 km / 2,233.37 m/s / 0.205°; 12.50 s, 445.93 m/s Δv and
  11,239.02 kg propellant.
- **Coast RCS draw:** 352.089 kg from separation to entry ignition (353.073 kg
  total), down 152.7 kg from the legacy 504.803 kg. Landing burn from cutoff
  consumed 3,350.1 kg.
- **Terminal-alignment hold:** not triggered on nominal (8.103 m lateral error
  at 30 m, 911.075 kg aboard); triggered on 21/25 off-nominal nodes, lasting
  4.203–10.593 s and costing 557.1–1,061.2 kg. All 21 ended non-landed with
  0 kg. With 58.4 kg nominal reserve, any hold exhausts the landing budget.

**Follow-up hardening — recovery margin, deck datum plane, insertion completion,
datasets (2026-12-28).** Full method and tables are in
`docs/progress/2026-12-28-recovery-margin-and-datasets.md`.

- **Entry burn:** `FALCON9_DOWNRANGE` moved from 70→55 km to **45→30 km**
  (representative). Nominal reserve rises from 58.385 kg to **505.243 kg**;
  burn propellant falls from 11,239.02 kg to **10,149.99 kg** (11.313 s, net
  airspeed reduction 526.32 m/s, ignition 44.969 km at 0.118° alignment, cutoff
  29.981 km at 0.059°). Entry peaks change from 241.75 kPa / 10.054 g /
  252.31 kW/m² to **251.17 kPa / 10.071 g / 266.78 kW/m²** (+3.9 % / +0.2 % /
  +5.7 %) and still exceed 4 g / 50 kPa. Coast RCS draw is 360.333 kg through
  entry ignition (total 362.649 kg).
- **Deck plane datum defect:** the old radial deck plane put one edge of the
  25 m footprint below the latitude-varying WGS-84 sea surface by up to a few
  centimetres. `terrain_surface_normal_body_fixed` now derives the local
  sea-level normal from the radial height gradient; `RecoveryDeckAnchor` stores
  body-fixed/inertial normals and deck contact uses that plane (radial fallback
  for unanchored test decks). This fixes the measured `(0, −25)` failure where
  the ocean surface won by ~3 cm while 53.7 kg remained. Unit test:
  `terrain_surface_normal_tilts_with_the_radial_height_gradient`.
- **Insertion plane completion defect:** the ±2° acceptance predicate switched
  `OrbitInsertion` off before the 0.002 rad plane trim could run for off-nominal
  errors inside 2°. Completion now also requires
  `plane_change_guidance(...).is_none()`. New fixed-pipeline regression
  `off_nominal_insertion_plane_burn_reaches_target_inclination` trims 0.5° to
  0.106732° (0.001863 rad) with apsides 6,570.999 × 6,570.901 km and final mass
  538,065.414 kg. (Superseded 2026-12-29 by the alignment-gated plane burn:
  same regression now reports 0.113697° residual, apsides 6,570.999 ×
  6,570.662 km, mass 538,241.089 kg; see the 2026-12-29 section.) New
  `trimmed_insertion_apsides_preserve_the_100m_target_deadband` measures final
  apsides 6,570.998 × 6,570.913 km, i.e. −2.175 m / −87.009 m from the 200 km
  target radius.
- **Current 5 × 5 capture grid** around `25.532071, -88.534745`: **7/25
  Landed**, all positive-reserve soft touchdowns (18.0–631.5 kg); 20/25 trigger
  the terminal hold (3.17–20.50 s, 450–1,976 kg), of which two still land and
  18 exhaust propellant (16 deck crashes, 2 water crashes). Exact per-node table
  is in the progress note.
- **Datasets:** provisioned KSC 3DEP (162 tiles; source and normalized hashes
  pinned) and Papua Sentinel-2 (5,009 tiles; aggregate source/runtime hashes
  pinned). Verified all regional DEM payloads against manifests and refreshed
  seven stale aggregate registry hashes; `preprocess --layer dem --check` now
  passes 11/11 and imagery 2/2. KSC/Sentinel gaps are closed; the ETOPO 2022
  CSDEM remains the documented reconstructed fixture. Full `--check` also notes
  that presentation-only landcover/soil/surface-field/climate packages are
  absent from this checkout; they are not flight inputs and remain outside this
  scope.

**Off-nominal launch-to-orbit flight and insertion fixes — 2026-12-29.** Full
method, trace and measurements are in
`docs/progress/2026-12-29-off-nominal-launch-insertion.md`. The flight numbers
below are superseded by ascent plane steering later the same day
(28.486932° with no plane burn); the insertion pre-slew/hold/latch fixes remain
active as the fallback for residual plane error.

- **Ascent residual measured:** a Starbase launch targeting 28.5° enters
  insertion at T+448.281 s with inclination **27.791395°** and apoapsis
  6,572.125 km. The open-loop launch heading leaves 0.7086° due to the inherited
  Earth-rotation out-of-plane velocity component; insertion trim corrects it.
- **Plane-burn defects fixed:** `plane_change_guidance` now returns a defined
  burn direction off-node so guidance pre-slews with the engine off; ignition
  waits for a 2° thrust-axis gate at the node; a 10° hold gate keeps a running
  burn lit through brief attitude jitter; circularization runs before plane
  trim; a new `insertion_plane_burn_active` flag prevents a plane-burn tail
  from triggering a prograde apsis burn; a new `insertion_apsides_trimmed`
  latch suppresses J2 osculating touch-up ignitions that consumed the final
  upper-stage start. Node window widened to 0.05 rad for pre-slew time.
- **Full fixed-pipeline result:** `completed=true` at step 118,352
  (T+1,849.25 s), mode `Off`, mission `Orbit`, final inclination
  **28.385624°** (error **0.114376° = 0.001996 rad**, inside 0.002 rad trim
  tolerance and ±2° acceptance), apsides **6,579.398 × 6,567.267 km**,
  eccentricity **0.000923**, final mass **23,222.217 kg**, peak ascent
  q/g/heat 39.779 kPa / 13.326 g / 17.532 kW/m². The off-node trim leaves a
  small ±6 km apsis spread inside the ±25 km acceptance band; recorded, not
  tuned away.
- **Regression tests added:** `insertion_plane_burn_waits_for_thrust_axis_alignment`,
  `insertion_plane_burn_continues_through_attitude_jitter`,
  `insertion_circularizes_before_plane_trim`,
  `insertion_does_not_relight_apsis_trim_for_osculating_drift`, plus the
  updated `plane_change_guidance_matches_the_classical_normal_burn`. Existing
  synthetic `off_nominal_insertion_plane_burn_reaches_target_inclination` now
  reports 0.113697° residual and apsides 6,570.999 × 6,570.662 km;
  `trimmed_insertion_apsides_preserve_the_100m_target_deadband` is unchanged.

**Ascent plane steering (unit-gain initial result, superseded below) — 2026-12-29.**
Full method and measurements are in
`docs/progress/2026-12-29-ascent-plane-steering.md`.

- **Defect:** the 28.5° launch inherited ~86 m/s of rotating-surface velocity
  out of the target plane; thrusting in the target plane preserved that
  angular momentum and left the 27.7914° insertion / ~96 m/s trim.
- **Fix:** `ascent_plane_steering_heading` steers opposite the out-of-plane
  velocity (`-v_out/v_along` along the target-plane normal, capped at 10°, 1 m/s
  deadband, fail-closed invalid geometry). Guidance uses it during gravity-turn
  pitch and the ≥80 km radial-null phase only when the target inclination
  exceeds the site's geocentric latitude by >0.25°, leaving nominal due-east
  launches and the recovery baseline unchanged.
- **Measured:** full fixed-pipeline launch targeting 28.5° from Starbase enters
  insertion at **28.486919°** (T+448.39 s, step 28,697) and completes at
  **28.486932°** (error **0.013068° = 0.000228 rad**), apsides **6,572.065 ×
  6,571.266 km**, eccentricity 0.000060760, final mass **23,809.280 kg**, at
  T+1,798.03 s / step 115,074, mode `Off`, mission `Orbit`. No insertion plane
  burn is needed. This supersedes the 28.385624° insertion-trim result.
- **Tests added:** `nominal_due_east_heading_has_no_plane_steering_bias`,
  `off_nominal_target_steers_opposite_the_inherited_out_of_plane_velocity`,
  `plane_steering_fails_closed_on_invalid_geometry`, and
  `ascent_plane_steering_only_runs_for_off_nominal_targets`.

**Ascent plane steering gain and 60° flight — 2026-12-29.** Full method and
measurements are in
`docs/progress/2026-12-29-ascent-plane-steering-gain-and-60deg.md`.

- **Defect observed:** unit gain left residual plane errors of 0.101° at 45°
  and 0.171° at 60°, with 60° exceeding the 0.002 rad insertion tolerance.
- **Fix:** `ASCENT_PLANE_STEERING_GAIN = 2.0` changes the lateral bias to
  `-2·v_out/v_along`, so out-of-plane velocity decays as the inverse square of
  along-track speed, keeping the same 10° cap, 1 m/s deadband, and off-nominal
  gate. Nominal/recovery flight is unchanged.
- **Measured 28.5°:** insertion at T+448.44 s / step 28,700, 28.498667°;
  completion at T+1,796.88 s / step 115,000, mode `Off`, mission `Orbit`, final
  inclination **28.498681°** (error **0.001319° = 0.0000230 rad**), apsides
  **6,571.931 × 6,571.161 km**, e = 0.000058638, final mass **23,795.714 kg**,
  no plane burn.
- **Measured 60°:** insertion at T+453.41 s / step 29,018, 59.971439°;
  completion at T+1,846.33 s / step 118,165, final inclination **59.971447°**
  (error **0.028553° = 0.000498 rad**), apsides **6,572.098 × 6,571.339 km**,
  e = 0.000057770, final mass **22,377.428 kg**, no plane burn.

**Verification (2026-12-28, Android aarch64 Android profile).**
- `cargo fmt --check`: clean; `git diff --check`: clean.
- Full `--lib` suite: **1617 passed, 0 failed, 2 ignored** (the second ignored
  test is the manual capture-sweep harness; the first is the existing manual
  release benchmark). The 3 committed flight baselines are unchanged.
- `cargo_android.sh clippy --lib --tests --features dem`: 0 errors, same 5
  pre-existing lib-test warnings.
- Debug APK rebuilt: `android/app/build/outputs/apk/debug/app-debug.apk`
  (438 MB, SHA-256 `5c23f2fb...db7f4c7`), including the updated Rust cdylib and
  the provisioned KSC 3DEP / Sentinel-2 runtime tiles; offline raw downloads
  are excluded from `assets-android/` by `prepare_android_assets.sh`.

**Verification (2026-12-29, Android aarch64 Android profile).**
- `cargo fmt --check` / `git diff --check`: clean.
- Full `--lib` suite: **1621 passed, 0 failed, 3 ignored** (the third ignored
  test is the manual off-nominal launch-to-orbit harness; the first two are the
  existing manual benchmark and capture sweep). Committed flight baselines
  pass unchanged.
- `cargo_android.sh clippy --lib --tests --features dem`: 0 errors, 5
  pre-existing lib-test warnings after fixing the new guidance/test lints.
- Manual full fixed-pipeline off-nominal launch-to-orbit run passed:
  `completed=true` at T+1,849.25 s, final inclination 28.385624° against
  28.5°, apsides 6,579.398 × 6,567.267 km, e = 0.000923, final mass
  23,222.217 kg.
- Debug APK rebuilt: `android/app/build/outputs/apk/debug/app-debug.apk`
  (438 MB, SHA-256 `e88d613d0ba78389190386ae64ec41c65c03a411f5f589a0447116ef38b0017e`),
  copied/scanned to
  `/storage/emulated/0/Download/cosmic_systems_v0.3.42_off_nominal_insertion.apk`.
  Host has no adb/display, so install/run verification remains device-only.

**Verification (2026-12-29 ascent plane steering, Android aarch64 Android
profile).**
- `cargo fmt --check` / `git diff --check`: clean.
- Full `--lib` suite: **1625 passed, 0 failed, 3 ignored**; committed flight
  baselines pass unchanged, including `committed_deck_landing_reproduces_its_verified_touchdown`.
- `cargo_android.sh clippy --lib --tests --features dem`: 0 errors, 5
  pre-existing lib-test warnings.
- Manual full fixed-pipeline off-nominal launch-to-orbit run passed:
  `completed=true` at T+1,798.03 s, final inclination 28.486932° against 28.5°,
  error 0.013068° = 0.000228 rad, apsides 6,572.065 × 6,571.266 km, final mass
  23,809.280 kg; no insertion plane burn.
- Debug APK rebuilt: `android/app/build/outputs/apk/debug/app-debug.apk`
  (438 MB, SHA-256 `74afc53704d446308e93c59b38381ca9f9f468bb60df9173b88cd537257976c1`),
  copied/scanned to
  `/storage/emulated/0/Download/cosmic_systems_v0.3.42_ascent_plane.apk`.
- User installed and launched the APK (device log 2026-12-29 13:53 +0800):
  14,070 shipped assets staged, Samsung Xclipse 550 Vulkan backend selected,
  Rocket mode entered twice, no panic/fatal/error lines, app alive. Startup and
  mode-entry evidence only; no in-app flight or visual frame is claimed.

**Verification (2026-12-29 ascent plane steering gain / 60°, Android aarch64
Android profile).**
- `cargo fmt --check` / `git diff --check`: clean.
- Full `--lib` suite: **1625 passed, 0 failed, 3 ignored**; committed flight
  baselines pass unchanged, including the verified recovery deck landing.
- `cargo_android.sh clippy --lib --tests --features dem`: 0 errors, 5
  pre-existing lib-test warnings.
- Full fixed-pipeline off-nominal runs passed for 28.5° (final 28.498681°,
  error 0.001319°) and 60° (final 59.971447°, error 0.028553°), both `completed=true`,
  mode `Off`, mission `Orbit`, with no insertion plane burn.
- Debug APK rebuilt: `android/app/build/outputs/apk/debug/app-debug.apk` (438 MB,
  SHA-256 `b3872bea3e400e0755decf7ed6089e644d2bc87d477ae2a5ffa7941f59f5ae25`),
  copied/scanned to
  `/storage/emulated/0/Download/cosmic_systems_v0.3.42_ascent_plane_gain2.apk`.
  Host has no display/adb; device install/run verification remains device-only.

**Remaining source/scope limits (not silently closed).**
- SC-01 retro-propulsion effectiveness remains the documented DLR-style
  correlation saturated at 0.5 above Mach 6.2; no cited plume–freestream table
  is available to replace it.
- Aerodynamic coefficients remain Mach-independent; no sourced `Cd(M)`/`Cnα(M)`
  table is present. Stage mixture ratio/chamber pressure, wall-temperature
  material data, and real RCS station/tank layouts remain proprietary/source
  gaps. RCS remains the representative single-arm cluster drawing from the
  final-stage tank.
- Live high-order coast integration, closed-form ascent targeting, rendezvous
  guidance, and full post-impact buoyancy/sinking integration remain
  architectural/feature gaps; the offline `long_arc_propagation` DOP853 and the
  event-level splashdown semantics are not claimed as those implementations.
- The 15 t downrange entry still exceeds the declared 4 g / 50 kPa corridor
  (current 10.07 g / 251.17 kPa); its entry energy remains the upstream
  landing-window limit. The 45→30 km entry burn spends 10,149.99 kg and leaves
  505.243 kg nominal reserve; 18/25 grid nodes still fail after terminal-hold
  propellant exhaustion.


## Remaining after SC-28

- Aerodynamic coefficients remain Mach-independent; a sourced `Cd(M)`/`Cnα(M)`
  table is required before changing trajectories (still open).
- Time-warp backlog behavior was closed by SC-32/SC-39 (lossless bounded
  per-pass queue and epoch-change backlog discard); live high-order coast
  integration, closed-form ascent targeting, mixture ratio/chamber pressure,
  wall temperature, sensor noise, rendezvous, full post-impact water dynamics,
  and sourced retro/plume/RCS hardware models remain open as recorded in SC-79.
- The ephemeris UTC conversion floor is 1972 while the kernel covers 1900; epochs
  before the leap-second table are rejected rather than extrapolated. See
  `docs/progress/2026-12-10-ephemeris-validation.md`.
- The external suite validates J2 and Earth-Moon-Sun trajectories against
  independent fixed-step RK4 references (pinned EGM2008 J2; JPL Horizons DE441
  perturbers). See `docs/progress/2026-12-11-orbital-consumer-audit.md`.
