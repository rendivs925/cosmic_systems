# 2026-12-09 — Ephemeris time and orientation authority

Scope: `src/domain/services/ephemeris/`, `src/domain/services/simulation_time.rs`,
`src/domain/services/simulation_epoch.rs`, and the Bevy ephemeris snapshot.

## Confirmed defects fixed

1. **The first NAIF LSK leap-second entry was skipped.**
   `LeapSecondTable::parse_lsk` split on `DELTET/DELTA_AT` and then used
   `lines().skip(1)`. The assignment remainder already starts on the first
   entry line (`DELTET/DELTA_AT = ( 10, @1972-JAN-1`), so 1972-01-01 through
   1972-06-30 UTC were rejected as outside leap-second coverage even though the
   manifest declares that range. The parser now reads every line and ignores
   only lines without `@`, and rejects a table whose offsets decrease.

2. **TDB-to-UTC selected the previous leap-second interval.**
   `LeapSecondTable::epoch_from_tdb` seeded UTC from the latest offset and
   applied one correction. For the first seconds after a leap second, the
   correction selected the old offset: 2015-07-01 00:00 UTC round-tripped
   +0.999995 s, and 1972-07-01 failed after the missing-entry bug above. The
   inverse now finds the latest TAI interval whose start is at or before the
   instant. UTC round-trip error is below 1e-6 s at all tested boundaries (the probe printed 0).

3. **Mercury orientation depended on HashMap order and could omit nutation.**
   PCK files store `BODY1_NUT_PREC_ANGLES` under the Mercury system ID (1),
   while the physical body (199) carries the pole and prime-meridian
   coefficients. ANISE aliases ID 1 to the body for frame lookup, and the J2000
   orientation ID is also 1. Repeated loads of the same manifest alternated
   between the correct IAU_MERCURY orientation and one missing the
   +0.00114880462420058 deg prime-meridian nutation correction (about
   2e-5 rad). `SpiceEphemeris` now merges the single-object system angle table
   (`1 -> 199`, `2 -> 299`) into the physical body before
   `convert_tpc_items`. Repeated native loads and the native/embedded WASM
   loaders are now bit-identical for every kernel-backed orientation.

## Regression tests added

- `simulation_epoch::tests::lsk_keeps_the_first_1972_leap_second_entry`
- `simulation_epoch::tests::tdb_to_utc_uses_the_offset_active_at_each_leap_second_boundary`
  (2006, 2012, 2015, 2017; boundary and ±0.5 s)
- `simulation_time::tests::selected_utc_start_publishes_the_correct_utc_across_a_leap_second`
- `ephemeris::tests::state_rejects_an_epoch_outside_the_declared_coverage`
- `ephemeris::tests::state_reports_an_unavailable_target_without_substitution`
- `ephemeris::tests::embedded_kernel_set_matches_the_manifest_backed_authority`
  now compares every kernel-backed state, GM, and orientation bit-for-bit
  between the native and embedded loaders.
- `ephemeris::tests::provisioned_mercury_orientation_includes_the_pck_nutation_terms`
- `ephemeris::tests::repeated_authority_loads_evaluate_identical_orientations`

## Verification

Ran on this checkout with the pinned kernels present:

```
cargo fmt --check
cargo test --lib --features dem ephemeris
cargo test --lib --features dem simulation_
cargo test --lib --features dem reference_frames
cargo test --lib --features dem de440_states_match_recorded_horizons_references_across_epochs -- --ignored
cargo run --bin scientific_validation
```

- Ephemeris suite: 34 passed, 1 ignored.
- Simulation epoch/time suite: 33 passed.
- Reference frames: 21 passed.
- Recorded DE441/JPL Horizons multi-epoch regression: 1 passed.
- External CSPICE reference suite: 6 passed, 0 failed, 0 unverified.
  Earth/SSB J2000 residual 30.52 m (budget 100 m), velocity 6.21e-6 m/s
  (budget 1e-3 m/s); Earth orientation 5.96e-8 rad (budget 1e-7 rad).
- Ad-hoc probes (not committed tests) measured 0.49 µs/state evaluation,
  7.4 µs/orientation, 0.10 µs/GM on this host; a 64 Hz snapshot is roughly
  80 µs of authority time per tick before presentation.

The full `cargo test --lib --features dem` currently reports 1420 passed,
2 failed, 2 ignored. The two failures are outside this change:

- `terrain::streaming::tests::papua_prelaunch_selects_and_requests_scatter_lods`
- `application::headless_scenario::tests::committed_deck_landing_reproduces_its_verified_touchdown`
  (the flight records a crash at about 25 m/s)

`cargo clippy --lib --features dem -- -D warnings` is blocked by the pre-existing
unused `mut`/`vegetation` binding at
`src/infrastructure/bevy_adapters/terrain/render.rs:2178`.

## Remaining, not changed

- `dataset_statuses_at_tdb` only range-checks datasets declared with the TDB
  time scale. The leap-second (UTC) and Earth-orientation (UT1) roles always
  report `Validated`, and `epoch_from_utc` accepts UTC dates after the manifest's
  declared LSK end (2017-01-01). This needs a policy decision: treat 2017 as the
  last recorded leap (offset frozen until the next announcement) or restrict
  future starts. It is a reporting/enforcement gap today, not an ephemeris
  state error.
- `openspec/specs/celestial-ephemerides/spec.md` says the unelapsed startup
  epoch is JD TDB 2451545.0, but the implementation deliberately starts at
  2000-01-01 03:00 UTC (JD 2451544.625 UTC) for daylight at the Papua site.
- The manifest does not declare the spec's per-kernel version, NAIF identifiers,
  units, or licence fields; frames/units are documented in
  `docs/scientific_solar_system_fidelity.md` and the NAIF mapping is in code.
- Outer-planet catalog positions use planetary-system barycenters
  (`de440s.bsp` has no 599/699/799/899 body-center segments); the offset is
  negligible for current Earth/Moon flight but not a body-center state.
- No device/runtime frame was captured here. `adb devices` shows no attached
  device, so the evidence above is test and probe output rather than an on-device
  frame or startup log.
