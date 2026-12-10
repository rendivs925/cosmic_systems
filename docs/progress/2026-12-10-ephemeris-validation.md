# Ephemeris accuracy gate and inclined-pole frame tests — 2026-12-10

Scope: `src/domain/services/ephemeris/`, `simulation_epoch.rs`,
`body_orientation.rs`, `reference_frames.rs`, `scientific_validation/`,
`src/bin/scientific_validation.rs`.

No public interface changed. The work turns two claims that were only asserted
into checks that run — ephemeris accuracy against independent external
references, and the inertial-frame angular velocity of a body whose pole is not
the Z axis — and the second check found a real orientation defect on Mars, which
is fixed here.

## Authority verified before any test ran

| Check | Method | Result |
| --- | --- | --- |
| Kernel file identity | `sha256sum` of all 6 manifest kernels | 6/6 match `assets/configs/ephemeris/de440.ron` |
| SPK segment inventory | parsed the DAF summary record of `de440s.bsp` | 14 segments: 1–10 relative to SSB, 199 rel 1, 299 rel 2, 301 rel 3, 399 rel 3 |
| Kernel coverage | same parse | JD TDB 2396752.5–2506352.5 = 1849-12-26 – 2149-12-21 |
| Declared coverage | manifest | JD TDB 2415020.5–2469807.5 = 1900-01-01 – 2050-01-01, a deliberate subset |
| Gravitational parameters | `gm_de440.tpc` | `BODY599_GM` = 1.266865319e8, distinct from the Jupiter-system `BODY5_GM` = 1.267127641e8; the code selects the body value |
| Leap-second data | `naif0012.tls` | DELTET K/EB/M present; TAI−UTC entries 10…37 s, last effective 2017-JAN-1 |

The runtime authority is **DE440s**, not DE440, and the manifest names it as
such. Accuracy budgets are therefore written as DE440s-vs-DE441, which is the
correct comparison.

## Measured residuals

Produced by `scripts/validate_ephemeris.sh` on this host, version 0.3.42, all
six cases `Passed`, process exit 0.

| Case | Residual | Budget | Source of reference |
| --- | --- | --- | --- |
| Earth/SSB @ JD TDB 2451545.0 | 30.523780 m, 6.208e-6 m/s | 100 m, 1e-3 m/s | JPL Horizons, DE441, geometric ICRF vectors |
| Earth orientation @ J2000 | 5.960e-8 rad | 1e-7 rad | CSPICE N0067 via SpiceyPy 8.2.0, `IAU_EARTH` from `pck00011.tpc` |
| KSC Earth-fixed @ J2000 | 0.478611 m | 1 m | CSPICE, `sxform("J2000","IAU_EARTH")` |
| Sun direction from Earth @ J2000 | 0 rad | 1e-7 rad | CSPICE |
| Two-body acceleration @ 7000 km | 1.776e-15 m/s² | 1e-10 m/s² | CSPICE, `gm_de440.tpc` |
| Two-body LEO 86400 s | 1.313e-4 m, 1.418e-7 m/s | 1 m, 1e-3 m/s | CSPICE |

Interpretation, kept separate from the numbers:

- The 30.52 m Earth residual is the DE440s↔DE441 model difference, not an
  implementation error, and it consumes 30% of the budget. The budget is a real
  constraint rather than a rubber stamp.
- 5.960e-8 rad is `2^-24`, i.e. the f64 floor of `2·acos(dot)` for a quaternion
  pair that agrees to double precision. The orientation path is numerically
  exact against CSPICE, not merely inside tolerance.
- 0.479 m at KSC confirms the passive inertial→body-fixed convention, the WGS-84
  geodetic path and the terrain/IAU axis swap are each correct. A transposed
  DCM or an active/passive inversion would show as hundreds of kilometres.

## Commands

```bash
# Build and run the release gate for ephemeris accuracy.
sh scripts/validate_ephemeris.sh

# Unit and integration suites for the subsystem.
sh scripts/cargo_android.sh test --lib --no-run -j 2
```

The Android-target test binary needs the NDK `libc++_shared.so`, which is not on
Termux's default loader path. `scripts/validate_ephemeris.sh` sets
`LD_LIBRARY_PATH` to the NDK sysroot; run the test binary the same way:

```bash
. scripts/android_env.sh
BIN=target/aarch64-linux-android/android/build/cosmic_systems/dfaec3c3dbd9ba6f/out/cosmic_systems_wasm-dfaec3c3dbd9ba6f
export LD_LIBRARY_PATH="$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android"
export CARGO_MANIFEST_DIR="$PWD"   # the 22 rocket_config tests read this directly
"$BIN" --test-threads=2
```

`CARGO_MANIFEST_DIR` is not set when the test binary is invoked directly rather
than through `cargo test`, and `application/rocket_config` reads it to locate
`assets/configs/rocket/`. Without it those 22 tests panic with
`cargo sets CARGO_MANIFEST_DIR: NotPresent`; that is a harness artifact, not a
failure.

Counts measured on this host after both changes (Mars fix and pause reason):

| Suite | Result |
| --- | --- |
| Full `--lib` | 1413 passed, 7 failed, 1 ignored |
| `ephemeris` filter | 33 passed |
| `rocket_config` filter | 22 passed |
| `inclined_pck_pole` | passed, all four assertions |
| `scripts/validate_ephemeris.sh` | 6 passed, 0 failed, 0 unverified, exit 0 |

The 7 failures are the missing terrain payload, not a regression:
`earth_datasets_v1.ron` declares
`assets/large_files/terrain/earth_etopo2022_30s_ice_surface_cs2048_v3.csdem` and
this checkout provisions only the older `…_v2.csdem`. Per AGENTS.md this is
reported as an absent dataset.

## Defect found and fixed: Mars did not rotate

`mars_iau2000_v1.tpc` declares the Martian prime meridian with two coefficients:

```
BODY499_PM = ( 176.630 350.89198226 )
```

ANISE's `PhaseAngle::maybe_new` rejects any phase-angle polynomial with fewer than
three coefficients (`data.len() < 3 → None`). `convert_tpc_items` therefore stored
no prime meridian for body 499, `dcm_to_parent` evaluated `twist_rad` as `0.0`, and
Mars was left **frozen at W = 0** — not rotating, and 176.63° away from its
published phase.

Why it survived unnoticed:

- The pole assertions pass, because a prime-meridian rotation is about the body Z
  axis and does not move Z.
- `angular_velocity_inertial_rad_s` was ~1e-13 rad/s instead of 7.09e-5 rad/s. The
  1e-13 residue is exactly the 0.1°/century pole-precession term, which is the
  signature of a missing `Ẇ` and not of a units error.
- The only Mars orientation test asserted finiteness and a provenance string, so a
  frozen planet was inside its contract.

Fix: `sanitize_mars_iau2000_override` now pads `PoleRa`, `PoleDec` and
`PrimeMeridian` to three coefficients with zeroes, which is exactly NAIF's
definition of an unspecified higher-order coefficient. Both the filesystem and the
embedded WASM loaders call this sanitizer, so both paths are repaired.

Measured after the fix: the new test's four assertions pass, so the angular
velocity is within a relative 1e-6 of the published 7.088218e-5 rad/s (i.e.
within ~7e-11 rad/s, where the ±1 s central difference contributes 8e-10
relative), points along the published pole, sweeps the prime meridian 350.89°
in one day, and maps onto the reflected solar-inertial rotation axis.

Effect on the simulation: Mars rotates at its published rate and phase in the
solar map and in every consumer of the shared orientation snapshot. Before the
fix its surface was static and mis-phased by 176.63°.

## What changed

1. `authority.rs`: `sanitize_mars_iau2000_override` pads the Mars phase-angle
   polynomials to the three coefficients ANISE requires, restoring the discards
   above. This is the only behaviour change in the pass.
2. `de440_states_match_recorded_horizons_references_across_epochs` is no longer
   `#[ignore]`d. The test target already hard-requires the provisioned kernels at
   compile time (`include_bytes!` in `authority.rs`), so the ignore guard was
   protecting nothing. `cargo test` now fails on a time-scale or frame
   regression instead of passing silently.
3. `reference_frames.rs` gained
   `inclined_pck_pole_keeps_angular_velocity_in_inertial_axes`. Every previous
   pseudovector test used an identity body-fixed rotation, where inertial and
   body-fixed components coincide; the Mars case separates them. It asserts the
   pole mapping, the angular-velocity magnitude and direction, a one-day
   prime-meridian sweep, and the reflected-frame rotation axis — the sweep is what
   caught the frozen planet.
4. `src/bin/scientific_validation.rs` no longer prints the `f64::MAX` sentinel
   that scalar cases store as a "no velocity budget" marker.

## Limitations confirmed by this pass (documented, not changed)

- **UTC reach is narrower than kernel coverage.** `DE440s` covers 1849–2149 and
  the manifest advertises 1900–2050, but `epoch_from_utc` fails before
  1972-01-01 because that is the first `naif0012.tls` entry. The reachable UTC
  window is 1972-01-01 … 2050-01-01.
- **The leap-second table is pinned at 2017.** A leap second declared after
  2017-01-01 would not be present, and nothing detects the staleness; UTC-based
  epochs would silently keep TAI−UTC = 37 s.
- **Earth-fixed is IAU, not ITRF.** `EarthOrientation` is declared unavailable
  and `require_ut1_julian_date()` errors rather than substituting UTC. The 1 m
  launch-site agreement validates the implementation against CSPICE `IAU_EARTH`,
  not absolute geolocation; against ITRF the difference is of order a second of
  rotation, a few hundred metres at the equator. Terrain and vehicle share the
  same frame, so the simulated world is internally consistent.
- **Outer planets are system barycenters.** "Jupiter" is NAIF 5, whose offset
  from Jupiter's centre reaches ~140 km. Correct for map display and for
  inverse-square gravity at planetary range; wrong for any operation that needs
  the body centre, none of which exists today.
- **`TdbEpoch` is a JD f64.** Epoch quantization near J2000 is ≈40 µs, about
  1.2 mm of Earth orbital displacement. It is the precision floor of the public
  epoch type and is not adequate for sub-millisecond timing.

## Automatic stop is distinguishable from an operator pause

`update_ephemeris_snapshot` already logged the coverage error, but it stopped the
clock by setting `SimulationTime::paused` — the same flag the flight-control pause
key sets. Every consumer, log line and any future UI could therefore only say
"paused", and nothing stopped code from resuming a clock whose scientific basis
had expired.

`SimulationTime` now records `PauseReason`: `Operator` (the pause key, or a replay
session) or `EphemerisUnavailable` (the shared ephemeris could not evaluate the
authoritative epoch). `pause()`, `resume()` and `set_pause_reason()` are the only
mutation paths for the flag, so the reason cannot silently disagree with it;
`pause_reason()` reads it. The ephemeris adapter pauses with
`EphemerisUnavailable` and logs that the simulation stopped because the shared
ephemeris could not evaluate the epoch. Replay stores and restores the live reason
instead of a bare boolean.

Two consequences of the distinction:

- The pause key refuses to resume an `EphemerisUnavailable` stop and warns
  instead. Resuming would integrate one tick against a body state the authority
  could not produce, then stop again, logging the failure every tick.
- Selecting a UTC start through `set_scientific_epoch_from_utc` clears an
  automatic stop, because choosing an epoch inside coverage removes the cause. It
  leaves an operator pause alone.

Tests: `coverage_exhaustion_pauses_the_clock_without_looking_like_an_operator_pause`
advances the clock to 2050-09 (1.6e9 s after the 2000-01-01 start), refreshes the
snapshot, and asserts the clock stopped with the automatic reason and that no
evaluable epoch survived. `pause_reason_distinguishes_an_operator_pause_from_an_automatic_stop`
covers the state machine; `selecting_an_epoch_inside_coverage_clears_an_automatic_stop_but_not_an_operator_pause`
and `pause_toggle_refuses_to_resume_an_automatic_ephemeris_stop` cover the two
exits.

## Not verified here

No visual or frame-rate claim is made. This host has no display, no adb and no
GPU profiler. The `spiceypy` installation referenced by the recorded
`generation_command` strings is absent from this checkout, so the reference
values cannot be regenerated here; they were consumed as recorded.
