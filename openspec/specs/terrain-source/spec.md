# Terrain Source Specification

## Purpose

Defines the terrain data abstraction for the rocket simulator: a `TerrainSource` interface separating terrain data from rendering and collision, with procedural, heightmap, and DEM implementations planned so the renderer never depends on the data source.
## Requirements
### Requirement: Terrain data is separate from rendering and collision

The system SHALL model terrain as a data source (`TerrainSource`) with render mesh and collision as separate consumers, so replacing the data source does not rewrite the renderer or collision code.

#### Scenario: Source-to-mesh independence

- **WHEN** the terrain source implementation changes (procedural to DEM)
- **THEN** the render mesh and collision systems continue to work unchanged

#### Scenario: Shared height function

- **WHEN** any consumer needs terrain height at a position
- **THEN** it calls the shared terrain height function provided by the active source

### Requirement: Procedural generation is deterministic

The system SHALL generate procedural terrain deterministically from a seed, coordinates, resolution, and parameters, with identical inputs producing identical output. This includes any composed erosion and hydrology stage, whose output SHALL be independent of evaluation order and of cache history.

#### Scenario: Deterministic regeneration

- **WHEN** the same seed, coordinates, and resolution are used to generate terrain twice
- **THEN** the two outputs are identical

#### Scenario: Generation independence from runtime

- **WHEN** terrain is generated
- **THEN** the result does not depend on frame rate, spawn order, or camera movement

#### Scenario: Erosion determinism and cache history

- **WHEN** the composed source is queried again after a cached erosion tile has been evicted
- **THEN** the height, moisture, and river strength are identical to their first values

### Requirement: Presentation preparation is LOD-aware

The terrain source SHALL expose a mesh-preparation entry point and mesh lake
depth that take the rendered patch level. A source with expensive derived detail
SHALL be able to prepare and expose only what that mesh can represent, while the
authoritative `height_m`, collision, and physics queries remain level-independent.

#### Scenario: Coarse mesh skips derived detail

- **WHEN** a worker prepares a patch whose mesh cannot represent the source's
  derived detail
- **THEN** the source is not required to build that detail

#### Scenario: Authoritative queries are unaffected

- **WHEN** collision or altitude samples the same location
- **THEN** it uses the full authoritative value regardless of render LOD

### Requirement: Heightmap and DEM sources are supported

The system SHALL support heightmap-based terrain sources and provide an interface for real planetary DEM data without rewiring the renderer.

#### Scenario: Heightmap source

- **WHEN** a heightmap terrain source is active
- **THEN** terrain height is sampled from the heightmap data

#### Scenario: DEM-ready interface

- **WHEN** real DEM data becomes available
- **THEN** a DEM terrain source can be added behind the same `TerrainSource` interface

### Requirement: Launch-site patches reuse the shared source

Existing localized launch-site patches (KSC, RTLS, drone ship, lunar) SHALL continue to exist as detailed site objects but MUST sample their height from the shared terrain source architecture rather than a bespoke path.

#### Scenario: Site height via shared source

- **WHEN** a launch-site patch is rendered or queried for collision
- **THEN** its height comes from the shared terrain source interface

#### Scenario: Existing sites preserved

- **WHEN** the terrain source architecture is introduced
- **THEN** the existing launch-site patches remain available as before

### Requirement: Climate vegetation density is the procedural fallback

The terrain source SHALL expose its deterministic climate-derived `vegetation_density` as the documented fallback signal for vegetation when no measured land-cover package is available, computed from climate inputs such as moisture, latitude, and altitude rather than from rendered color.

#### Scenario: Fallback drives placement without a package

- **WHEN** no measured land-cover package is loaded
- **THEN** vegetation placement uses the source's climate-derived density

#### Scenario: Fallback is deterministic and climate-based

- **WHEN** the same coordinate is sampled twice
- **THEN** the fallback density is identical, and it tracks climate rather than the rendered albedo

### Requirement: Measured land cover is a presentation-only overlay

The system SHALL allow a measured land-cover package to override the fallback density and species mix for vegetation presentation only. The terrain source's sampled height, collision surface, and physics authority MUST NOT depend on measured land cover.

#### Scenario: Overlay does not change terrain authority

- **WHEN** a measured land-cover package replaces the fallback for a coordinate
- **THEN** the source's height and collision samples for that coordinate are unchanged

#### Scenario: Fallback remains available

- **WHEN** the measured package is absent or out of coverage
- **THEN** the source continues to supply its climate-derived vegetation density

### Requirement: Tile-backed terrain source preserves a resident fallback

The terrain authority SHALL always provide a resident coarse elevation surface
for every body with terrain, so height queries succeed even when no
high-resolution tile is resident.

#### Scenario: Query outside resident tile coverage

- **WHEN** a height or collision query is made where no high-resolution tile is
  resident
- **THEN** the authority returns the resident coarse surface value with its
  declared conservative error

#### Scenario: Query inside resident coverage

- **WHEN** a height or collision query is made where a high-resolution tile is
  resident
- **THEN** the authority returns the tile's measured elevation

### Requirement: Terrain height sampling never performs I/O or blocks

Authoritative terrain sampling used by collision, radar altitude, and physics
SHALL read only already-resident data and SHALL NOT load, decode, or await a
payload tile.

#### Scenario: Fixed-step collision during tile load

- **WHEN** the rocket queries terrain height while a payload tile is being
  decoded by a worker task
- **THEN** the query completes synchronously from resident data without
  blocking on the worker

### Requirement: Tile residency is bounded and deterministic

The set of resident elevation tiles SHALL be bounded by an explicit budget with
deterministic eviction, and a cache miss SHALL produce the same samples as a
cache hit for the same tile.

#### Scenario: Eviction then reload

- **WHEN** a resident tile is evicted and later reloaded
- **THEN** the reloaded tile produces identical elevation samples to the
  original

### Requirement: Terrain authority composes one eroded hydrology field

The system SHALL compose the deterministic erosion/hydrology field into the single authoritative `TerrainSource`, so collision, mesh generation, and surface-material consumers all sample the same eroded elevation and hydrology rather than a separate erosion path.

#### Scenario: Single elevation authority

- **WHEN** any consumer needs a terrain height, moisture, or river strength
- **THEN** it samples the one composed terrain authority and no second elevation implementation is introduced

#### Scenario: Erosion is configured and validated at construction

- **WHEN** the erosion composition is constructed with non-physical or numerically undefined parameters
- **THEN** construction fails before any terrain is sampled

### Requirement: Mesh heights are erosion-consistent and seam-safe

The presentation height used for cube-sphere mesh generation SHALL be consistent with the authoritative physical height field at the patch's own level, and matching geographic samples on adjacent patches SHALL produce identical heights so LOD transitions and patch boundaries remain crack-free.

#### Scenario: Render and collision agree

- **WHEN** a location is sampled for both collision and rendered patch geometry at the same level
- **THEN** the two heights agree

#### Scenario: Shared edge sample is identical

- **WHEN** two adjacent patches share a boundary sample at the same level
- **THEN** both patches compute the same mesh height at that sample

### Requirement: Hydrology signals are shared across consumers

The system SHALL expose flow-derived moisture and river-channel strength from the authoritative terrain source so river presentation and wet-biome selection consume the hydrology that carved the surface, and SHALL keep moisture and river strength normalized to `[0, 1]`.

#### Scenario: River presentation uses carved hydrology

- **WHEN** presentation selects river geometry or a wet biome
- **THEN** it reads moisture and river strength from the same authority that produced the eroded height

#### Scenario: Signals stay normalized

- **WHEN** any consumer reads moisture or river-channel strength
- **THEN** the value lies within `[0, 1]`

### Requirement: Layered terrain elevation is coherent across LOD

The system SHALL compose base planetary shape, global elevation, optional local DEM elevation, and bounded procedural detail through the active shared terrain source. The same geographic coordinate SHALL resolve to a continuous terrain surface independent of the current render LOD.

#### Scenario: Parent-child elevation agreement
- **WHEN** a parent terrain tile is replaced by child tiles at the same geographic boundary
- **THEN** their shared edge samples resolve to the same terrain height within the configured numerical tolerance

#### Scenario: Procedural detail fade
- **WHEN** procedural detail is unavailable or intentionally omitted at a coarse LOD
- **THEN** its contribution fades continuously to the shared base surface rather than producing a height step

#### Scenario: DEM fallback
- **WHEN** local DEM coverage is unavailable for a coordinate
- **THEN** the terrain source remains deterministic and supplies its configured global or procedural fallback height

### Requirement: Synthetic detail must not fabricate coastline

Where a body has an ocean, bounded synthetic detail SHALL NOT lower ground that
is at or above the local sea datum. On such ground the layer's negative
contribution MAY be reduced to zero, but its positive contribution SHALL always
be applied. Below the datum the guard SHALL NOT rewrite measured bathymetry: the
signed detail SHALL be restored, and the removal SHALL fade continuously so the
composed height does not step at the waterline.

The land guard SHALL span at least enough height to cover the layer's own
negative amplitude, so that no point inside the window can be lowered below the
datum by the layer's worst case. The same rule SHALL apply in the physical
height, the mesh height and every level of detail.

The mechanism SHALL be opt-in per detail layer, because a body without an ocean
cannot be flooded by it and must keep its signed relief.

#### Scenario: Negative detail at the datum

- **WHEN** a detail layer with a sea-level guard contributes a negative value to
  ground at or just above the datum
- **THEN** the composed height is not lowered below the datum, while the same
  layer's positive contribution is applied unchanged

#### Scenario: Worst case cannot cross the datum

- **WHEN** the layer's minimum possible contribution is applied across the whole
  guard window
- **THEN** the composed height remains at or above the datum everywhere in that
  window

#### Scenario: Ocean floor keeps its relief

- **WHEN** the measured base is well below the datum
- **THEN** the layer keeps its signed contribution and the bathymetry is not
  changed by the guard

#### Scenario: Waterline stays continuous

- **WHEN** the base height crosses the datum
- **THEN** the guard fades out below it and the composed height has no step

#### Scenario: Mesh and collision agree

- **WHEN** the same coordinate is queried through the physical height and the
  mesh height at any level of detail
- **THEN** both apply the same guard and resolve the same composed height

### Requirement: The sea datum is applied exactly once

The terrain authority SHALL expose heights on one body frame and one sea-level
datum: ellipsoidal heights plus the local geoid undulation. A consumer that needs
orthometric height SHALL subtract that datum exactly once. A producer that
ingests orthometric source data SHALL convert it to the ellipsoidal frame once
and no runtime consumer SHALL repeat the correction.

#### Scenario: Consumer agreement at a control point

- **WHEN** the same coastal control point is sampled by the terrain source, the
  rendered mesh, the land/sea classification, and collision
- **THEN** they agree on one ellipsoidal height and on one orthometric height
  within the documented tolerance

#### Scenario: Orthometric consumer

- **WHEN** a consumer reports height above sea level
- **THEN** it subtracts the exposed datum once and does not apply a second
  correction of its own

#### Scenario: Orthometric payload ingest

- **WHEN** a regional payload stores orthometric heights
- **THEN** the ingest adds the local undulation once and the runtime samples the
  resulting ellipsoidal height without adding it again

#### Scenario: Double correction is visible

- **WHEN** a correction is applied twice or omitted
- **THEN** the control point moves by the full undulation, which is metres at
  the reviewed coastal sites, not a rounding difference

### Requirement: Elevation is continuous across cube-face seams and poles

The terrain authority SHALL sample one height per geographic direction. A point
on the shared edge of two cube faces SHALL return the same height through either
face. Longitudes either side of the antimeridian SHALL agree within the local
interpolation tolerance, and every longitude at a pole SHALL collapse to the
same polar sample.

#### Scenario: Adjacent face seam

- **WHEN** the same great-circle point on a shared cube-face edge is sampled
  through either face
- **THEN** both samples return the same stored height

#### Scenario: Antimeridian

- **WHEN** two points separated by a sub-metre step across ±180° are sampled
- **THEN** their heights differ by no more than the interpolation tolerance

#### Scenario: Polar clamp

- **WHEN** the pole is sampled at different longitudes
- **THEN** every longitude returns the same height

### Requirement: Raster, geoid, and appearance sampling fail closed on invalid inputs

The system SHALL not emit non-finite values from global raster/geoid sampling
or presentation texture/climate utility helpers.

#### Scenario: Non-finite or truncated raster inputs

- **WHEN** global raster/geoid sampling receives non-finite coordinates, an
  invalid layout, or a truncated raster
- **THEN** it returns a zero metre sample instead of `NaN` or an out-of-bounds
  read

#### Scenario: Non-finite appearance utility inputs

- **WHEN** soil texture normalization, climate wind projection, or planet
  visual-rotation/radius helpers receive non-finite values
- **THEN** soil falls back to neutral loam, wind returns the calm eastward
  fallback, and rotation/visual radius return zero rather than `NaN`


#### Scenario: Invalid terrain presentation package bounds and samples

- **WHEN** a surface-fields or land-cover package is constructed with
  non-finite coverage bounds, or sampled at a non-finite coordinate
- **THEN** construction is rejected and sampling returns `None` instead of
  fabricating a sample or `NaN`

#### Scenario: Invalid terrain and shell sampling inputs

- **WHEN** terrain metrics measure an all-ocean source, an eroded terrain
  source is queried at non-finite coordinates, a DEM patch tile is outside its
  level's grid, or a volumetric shell receives non-finite or non-positive
  bounds/cell size
- **THEN** metrics return a finite zero land mean, terrain queries return finite
  values without panicking, invalid DEM patches conservatively inherit their
  whole-face bound, and invalid shell requests return `None`
