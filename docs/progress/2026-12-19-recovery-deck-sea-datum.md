# 2026-12-19 — Recovery deck follows terrain sea-level datum

Scope: audit `src/infrastructure/bevy_adapters/rocket/recovery.rs` against the
terrain source's sea-level datum contract.

## Defect

`spawn_recovery_decks` anchored a body-fixed drone-ship deck at
`planet.radius_km as f64 * 1_000.0` above the body center. Heights and the
launch pad are radial offsets from the catalog mean radius, and measured Earth
terrain exposes its sea surface through
`TerrainSource::sea_level_height_m` = EGM2008 geoid undulation plus the WGS-84
mean-sphere offset. `contact_altitude_m`, ocean contact, radar altitude and
launch-pad placement already consume that source datum; the deck did not.

With the ETOPO2022+geoid package present the local sea surface differs from the
bare mean-radius sphere (the documented deck offset is about 27.2 m), so the
deck plane was not at the same surface as the authoritative ocean.

## Fix

- `RecoveryDeckAnchor` now retains the validated `RecoveryDeckCoordinates`.
- `anchor_recovery_decks` queries the matching `PlanetComponent` and
  `PlanetTerrain`, reads
  `source.sea_level_height_m(latitude_deg, longitude_deg)`, and refreshes
  `position_body_fixed_m` to
  `coordinates.position_body_fixed(catalog_radius_m + sea_level_height_m)`
  before deriving the inertial deck state. It falls back to catalog radius and
  zero datum only when no terrain-bearing planet entity is present.
- `spawn_recovery_decks` still spawns the anchor at the catalog sphere for the
  first frame; the fixed-tick anchor system supplies the authoritative datum.

Regression coverage:

- `deck_anchor_uses_terrain_sea_level_datum` attaches a planet with a
  `TerrainSource` whose sea-level datum is 27.2 m, runs the anchor system, and
  pins both the body-fixed radius (`earth_radius + 27.2`) and the inertial deck
  position.
- Existing rotation and spawn tests were updated for the anchor's coordinates
  field.

## Verification

Executed on this checkout (Android aarch64, 0.3.42):

```text
cargo fmt --check                                      clean
recovery filter                                        26 passed
committed baseline filter                              3 passed; all three baselines unchanged
cargo_android.sh clippy --lib --tests --features dem   0 crate warnings, same 5 pre-existing test warnings
full --lib suite                                       1513 passed, 7 failed, 1 ignored
```

The 7 full-suite failures are the unchanged missing terrain-payload tests. The
local Earth source remains ETOPO1 with zero datum, so the new nonzero-datum
path is unit-tested rather than dataset-verified. No device frame is claimed.

## Changed files

- `src/infrastructure/bevy_adapters/rocket/components/mod.rs` — anchor carries
  deck coordinates.
- `src/infrastructure/bevy_adapters/rocket/recovery.rs` — datum resolution,
  tests.
- `openspec/specs/staging-recovery/spec.md` — deck datum scenario.
- `docs/scientific_correctness_audit.md` — SC-36 record.
