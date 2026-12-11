# 2026-12-11 — Orbital consumer audit: conic singularity, open-conic impacts, ground track

Scope: `src/domain/services/physics_orbital/`, the rocket orbit-prediction
adapter, the terrain-map overlay, the reference-frame skill, and the telemetry /
analytic-marker specs.

This pass audited the complete path from ephemeris states through gravity,
flight integration and the trajectory consumers. The authoritative force model
and the fixed-step integrator were found sound; the confirmed defects were in
consumer geometry and singular configurations.

## Confirmed defects fixed

1. **The equatorial element set did not describe its state.**
   At i = 0° or 180° the node `k × h` is zero, so the extractor returned
   RAAN = 0 and argument of periapsis = 0 while still measuring true anomaly
   from the true periapsis. For `e = 0.3`, i = 0°, Ω = 40°, ω = 70°, ν = 20° the
   three angles reconstructed a point **11,083,375 m** from the authoritative
   position. The node is now compared to `|h|` (`n_mag ≤ 1e-10·|h|`); at the
   singularity RAAN is zero and the argument of periapsis is the longitude of
   periapsis about `h` from the fixed reference x-axis. A circular equatorial
   orbit reports its argument of latitude as the true anomaly.

2. **Open conics never reached the surface classifier.**
   `trajectory_reaches_surface` asked `apsis_endpoints_from_state`, which is
   bound-only. A 12 km/s, −60° state at 6,778 km has `e = 1.129` and
   `r_p = 1,949 km < 6,378 km`, but the classifier returned false. The
   long-arc prediction was then selected and drew the conic through the planet.
   `conic_periapsis_radius_m` is now the single `r_p = h²/(μ(1+e))` authority;
   an open conic impacts only while it is still before periapsis (`r·v < 0`),
   because a bound conic always returns.

3. **The terrain-map ground track used the catalog rotation.**
   History and predicted samples were converted with
   `catalog_body_fixed_to_inertial_rotation(planet, mission_elapsed_days)`.
   That rotation has zero phase at mission start, and at J2000 its pole is
   **32.7°** from the kernel pole. The current marker, launch site and impact
   point already used the kernel orientation, so the track was tens of degrees
   away from the elements it was drawn between. Every sample now uses
   `body_fixed_to_planet_inertial_rotation_at` with the authoritative snapshot
   orientation carried to the sample time.

4. **A parabolic state reported a finite garbage semi-major axis.**
   The parabolic class was chosen with an absolute `1e-12 J/kg` threshold. The
   repo's own parabolic test state has `ε = +7.45e-9 J/kg`, so it reported
   `a = −2.675e22 m` instead of infinity. The test is now relative to `μ/r`.

5. **A near-parabolic bound state used a multi-day display step.**
   `0.9999·v_esc` at 400 km has a 8,035-day period; the 512-sample fixed RK4
   then used **15.7-day** chords (0.1 % below escape: 0.5-day chords). An
   `e > 0.99` display arc is now capped to ten local circular periods; ordinary
   LEO, GTO and lunar-transfer arcs are unchanged.

## Definition of Done evidence

- Shared conic periapsis used by elements, apsis markers and surface impact.
- Equatorial elements reconstruct prograde and retrograde states in both the
  right-handed and reflected entries.
- Ground track, current marker, launch site and impact point use one body-fixed
  authority.
- Regression tests added for every corrected behavior (listed in the audit
  entry SC-20 … SC-23 and in the test names below).

## Verification

Measured on this host after the changes (version 0.3.42, aarch64 Android
target):

| Check | Result |
| --- | --- |
| `cargo fmt --check` | clean, exit 0 |
| Android `--lib` build | compiled in 7m 16s |
| Full `--lib` suite | **1441 passed, 7 failed, 1 ignored** |
| `physics_orbital` | 29 passed |
| `orbit::prediction` | 4 passed |
| `terrain_map` | 8 passed |
| `scripts/validate_ephemeris.sh` | 13 passed, 0 failed, 0 unverified, exit 0 |

The 7 failures are the same absent-payload terrain tests reported for the
previous tree (`earth_etopo2022_30s_ice_surface_cs2048_v3.csdem` is not
provisioned); they are not orbital regressions. The gate binary was rebuilt
after the library changed, so the 13/13 result is for this tree rather than a
stale pre-change artifact.

## Remaining

- Long-arc frame provenance is still a single `PlanetCenteredInertial` enum for
  both ICRF (validation) and the reflected flight frame. The two-body model is
  frame-agnostic, so there is no wrong value, but a future J2 or third-body
  long-arc model needs an explicit frame before it can be correct.
- Spherical harmonics still have no lower-radius policy; the exterior expansion
  is not valid inside the body. The tier is opt-in and contact normally prevents
  penetration.
- The two-body display prediction ignores J2: at 400 km, 28.5° the one-orbit
  RAAN drift is 0.455° (53.8 km) and the apsidal rotation is 0.741°. This is a
  documented display approximation, not a flight error.
- Elapsed SI seconds are still added directly to TDB; the bound is about 3 ms
  per day, i.e. metres of Moon motion and 0.045″ of Earth rotation.
