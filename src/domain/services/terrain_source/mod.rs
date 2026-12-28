//! Authoritative terrain height source (AGENTS.md sections 20-21).
//!
//! `TerrainSource` is the single terrain-data boundary. Render meshes and
//! collision queries consume the same authoritative source.
//!
//! Heights are in meters above the planet's mean radius (geocentric). Earth
//! measured terrain uses WGS 84 ellipsoidal heights, so sea level is the local
//! EGM2008 geoid undulation rather than zero; `sea_level_height_m` is the one
//! authority for that offset. The source is planet-scoped: the planet is bound
//! when the source is attached to a celestial body, so the interface takes
//! latitude/longitude only.
//!
//! Procedural generation is deterministic: it uses seeded value noise with no
//! runtime state, so identical inputs always produce identical output
//! independent of frame rate, spawn order, or camera movement.
//!
//! The implementation is split into cohesive submodules: [`noise`] (value
//! noise), [`procedural`] (procedural sources), [`layered`] (layer
//! composition), [`appearance`] (surface appearance law), and [`catalog`]
//! (Earth/Moon/Mars data-backed sources).

use crate::domain::services::cube_sphere::{PatchGeometricError, TerrainPatch};
use crate::domain::services::elevation_pyramid::TileElevationSource;
use std::fmt::Debug;
use std::sync::Arc;

mod appearance;
mod catalog;
mod layered;
mod noise;
mod procedural;

pub use appearance::{
    slope_deg_at, surface_appearance, surface_roughness, with_river_appearance, SurfaceAppearance,
};
pub use catalog::EarthTerrainSource;
#[cfg(feature = "dem")]
pub use catalog::{
    earth_eroded_base, earth_erosion_config, earth_erosion_namespace, erosion_store,
    resolved_earth_dem, EarthDemSelection, EarthTerrainDataError, MarsTerrainSource,
    MoonTerrainSource, DEFAULT_EARTH_DEM_PATH, DEFAULT_EARTH_ELEVATION_MANIFEST_ROOT,
    DEFAULT_EARTH_GEOID_PATH, DEFAULT_EROSION_CACHE_MAX_BYTES, DEFAULT_MARS_DEM_PATH,
    DEFAULT_MOON_DEM_PATH, EARTH_SITE_PLATFORM_CLEARANCE_M, FALLBACK_EARTH_DEM_PATH,
};
pub use layered::{
    DetailLodFade, FarDetailLayer, LayeredTerrainSource, TerrainDetailLayer, TerrainElevationLayer,
};
pub use noise::ValueNoise;
pub use procedural::{
    PadFlatZone, PadTrenchZone, ProceduralDetailSource, ProceduralFarDetailSource,
    ProceduralTerrainConfig, ProceduralTerrainSource, LAUNCH_HARDSTAND_CUTOUT_RADIUS_M,
    LAUNCH_HARDSTAND_HALF_EXTENT_M, LAUNCH_TRENCH_BLEND_M, LAUNCH_TRENCH_DEPTH_M,
    LAUNCH_TRENCH_FAR_Z_M, LAUNCH_TRENCH_HALF_WIDTH_M, LAUNCH_TRENCH_NEAR_Z_M,
};

/// Helper: `smoothstep(edge0, edge1, x)`.
pub(crate) fn ss(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Broad surface classification supplied by the authoritative terrain source.
/// More detailed material or biome distinctions remain presentation concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceClass {
    /// The source has no physical land-cover classification.
    #[default]
    Unknown,
    /// Surface lies at or below the source's sea-level datum.
    Ocean,
    /// Surface lies above the source's sea-level datum.
    Land,
}

/// A coherent terrain sample from the authoritative source.
///
/// Heights are meters above mean radius; moisture, river strength, and flow are
/// normalized to `[0, 1]`. The type deliberately excludes a surface normal:
/// normals require a body radius and remain the responsibility of
/// `terrain_collision::sample_surface`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerrainSurfaceSample {
    pub final_height_m: f64,
    pub moisture: f64,
    pub river_strength: f64,
    /// Normalized hydrological flow accumulation in `[0, 1]`, distinct from
    /// `river_strength`: it is nonzero well below the channel-carving threshold,
    /// so it can drive riparian / alluvial material even where no river is
    /// carved. Sources without a hydrology model default to zero.
    pub flow: f64,
    pub surface_class: SurfaceClass,
}

impl Default for TerrainSurfaceSample {
    fn default() -> Self {
        Self {
            final_height_m: 0.0,
            moisture: 0.5,
            river_strength: 0.0,
            flow: 0.0,
            surface_class: SurfaceClass::Unknown,
        }
    }
}

/// A source of terrain surface heights in meters above the mean radius.
pub trait TerrainSource: Send + Sync + Debug {
    fn height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64;

    /// Offset applied to this source's heights to express them above the
    /// catalog mean-radius sphere. Measured Earth terrain is ingested as
    /// WGS-84 ellipsoidal heights, so its offset varies with latitude; sources
    /// already in the mean-radius datum return zero.
    ///
    /// Consumers that need the original ellipsoidal height (for example a
    /// geodetic site record) subtract this value. Geometry, collision and
    /// atmosphere always consume [`Self::height_m`] directly.
    fn radial_datum_offset_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    /// Height used to classify *appearance* (surface material, vegetation
    /// suitability) rather than geometry.
    ///
    /// A prepared launch platform is graded flat, but that is a construction,
    /// not a change of the surrounding landform. Classification therefore reads
    /// the natural surface so the pad does not become a flat-material disc
    /// (TM-01). Geometry, collision, radar altitude and orbit prediction must use
    /// [`Self::height_m`], never this.
    fn appearance_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        self.height_m(latitude_deg, longitude_deg)
    }

    /// Conservative elevation interval for this source in meters above the
    /// body's mean radius. Streaming uses it for culling and LOD; collision and
    /// mesh sampling remain authoritative through [`Self::height_m`].
    fn elevation_bounds_m(&self) -> ElevationBounds;

    /// Conservative source-specific geometric error for a cube-sphere patch.
    /// The default retains the global envelope used before terrain sources could
    /// expose indexed metadata, so all existing sources remain safe.
    fn patch_geometric_error(&self, _patch: &TerrainPatch) -> PatchGeometricError {
        let bounds = self.elevation_bounds_m();
        PatchGeometricError::from_elevation_bounds(bounds.min_m, bounds.max_m)
    }

    /// Optional streamed elevation tile authority backing this source. The
    /// streaming layer installs decoded payload tiles through this handle; a
    /// source without an offline payload pyramid returns `None` and keeps its
    /// resident authority unchanged.
    fn elevation_tile_source(&self) -> Option<Arc<TileElevationSource>> {
        None
    }

    /// Coherent authoritative sample. Existing height and material metadata
    /// methods remain supported as compatibility accessors.
    fn surface_sample(&self, latitude_deg: f64, longitude_deg: f64) -> TerrainSurfaceSample {
        TerrainSurfaceSample {
            final_height_m: self.height_m(latitude_deg, longitude_deg),
            moisture: self.moisture(latitude_deg, longitude_deg).clamp(0.0, 1.0),
            river_strength: self
                .river_strength(latitude_deg, longitude_deg)
                .clamp(0.0, 1.0),
            flow: self.flow(latitude_deg, longitude_deg).clamp(0.0, 1.0),
            surface_class: self.surface_class(latitude_deg, longitude_deg),
        }
    }

    /// Height of the source's sea-level datum in the same ellipsoidal frame as
    /// [`Self::height_m`]. Zero for bodies without a geoid model; Earth terrain
    /// returns the local EGM2008 undulation.
    fn sea_level_height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    /// Height from a higher-resolution *measured* payload tile resident at this
    /// point, or `None` when only the generic surface applies.
    ///
    /// Refinement layers consult this before replacing measured ground: a
    /// generated field is allowed to add detail to coarse data, but it must not
    /// overwrite a resident measurement. The default has no payloads.
    fn resident_measured_height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> Option<f64> {
        None
    }

    /// Compatibility classification for sources that only expose elevation.
    fn surface_class(&self, latitude_deg: f64, longitude_deg: f64) -> SurfaceClass {
        if self.height_m(latitude_deg, longitude_deg)
            <= self.sea_level_height_m(latitude_deg, longitude_deg)
        {
            SurfaceClass::Ocean
        } else {
            SurfaceClass::Land
        }
    }

    /// Presentation height at one cube-sphere LOD. The default is the exact
    /// physical sample. Expensive layered sources may return a deterministic
    /// coarse representation for distant meshes, but collision, altitude, and
    /// all simulation systems must continue to use [`Self::height_m`].
    fn mesh_height_m(&self, latitude_deg: f64, longitude_deg: f64, _patch_level: u32) -> f64 {
        self.height_m(latitude_deg, longitude_deg)
    }

    /// Prepare expensive, deterministic data for a sample. This is invoked only
    /// by terrain worker tasks; fixed-step collision queries must use `height_m`
    /// without causing I/O or a terrain bake.
    fn prepare_sample(&self, _latitude_deg: f64, _longitude_deg: f64) {}

    /// Prepare the data a rendered mesh at `patch_level` will actually read.
    /// Defaults to the full authoritative preparation. A source whose expensive
    /// detail is faded out at coarse LODs can skip it there, so whole-planet
    /// cover does not build data the mesh cannot show.
    fn prepare_mesh_sample(&self, latitude_deg: f64, longitude_deg: f64, _patch_level: u32) {
        self.prepare_sample(latitude_deg, longitude_deg);
    }

    /// Coarse, non-authoritative height for whole-body presentation such as the
    /// rocket overview map. Sources with expensive local detail should expose a
    /// cheap base value here; physics, collision, and terrain meshes must keep
    /// using [`Self::height_m`].
    fn overview_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        self.height_m(latitude_deg, longitude_deg)
    }

    /// Normalized soil moisture in `[0, 1]` (drives vegetation/biome). Sources
    /// without a moisture model default to a neutral `0.5` so biomes still
    /// vary by elevation and latitude.
    fn moisture(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.5
    }

    /// Normalized river-channel strength in `[0, 1]`. This is presentation
    /// metadata derived from the same authoritative terrain source; a default
    /// of zero keeps sources without hydrology dry.
    fn river_strength(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    /// Normalized hydrological flow accumulation in `[0, 1]`, nonzero below the
    /// river-carving threshold. Presentation metadata derived from the same
    /// authoritative terrain source; sources without hydrology default to zero.
    fn flow(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    /// Depth of standing inland water (lakes, ponds) in meters, zero where the
    /// surface is dry or on the open ocean. Presentation metadata derived from
    /// the same authoritative terrain source; sources without hydrology default
    /// to zero. It is never read by collision, altitude, or physics.
    fn lake_depth_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    /// Inland water depth a rendered patch at `patch_level` should carry.
    /// Defaults to the authoritative lake depth. A source whose lake field is
    /// derived from expensive detail may return zero below the level where a
    /// lake is representable, instead of rebuilding that field for coarse cover.
    fn mesh_lake_depth_m(&self, latitude_deg: f64, longitude_deg: f64, _patch_level: u32) -> f64 {
        self.lake_depth_m(latitude_deg, longitude_deg)
    }

    /// Normalized vegetation cover in `[0, 1]` used to place scatter. This is
    /// the authoritative presentation signal for whether ground is forest,
    /// grassland, or bare. It is deliberately independent of the rendered
    /// albedo, and defaults to bare so a source without a climate model grows no
    /// scatter until it explicitly overrides this or composes one.
    fn vegetation_density(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    /// Coarse, non-authoritative moisture for whole-body presentation.
    fn overview_moisture(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        self.moisture(latitude_deg, longitude_deg)
    }

    /// Coarse, non-authoritative slope for whole-body presentation. It derives
    /// from overview heights so it cannot initialize local terrain caches.
    fn overview_slope_deg(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        let d = 0.02; // ~2 km probe for a stable, feature-scale gradient
        let hx = self.overview_height_m(latitude_deg, longitude_deg + d)
            - self.overview_height_m(latitude_deg, longitude_deg - d);
        let hy = self.overview_height_m(latitude_deg + d, longitude_deg)
            - self.overview_height_m(latitude_deg - d, longitude_deg);
        let lat_m = 111_320.0;
        let lon_m = (111_320.0 * latitude_deg.to_radians().cos()).abs().max(1.0);
        let gradient = (hx / (2.0 * d * lon_m)).hypot(hy / (2.0 * d * lat_m));
        gradient.atan().to_degrees()
    }

    /// Normalized latitude zone in `[0, 1]` (`0` = south pole, `1` = north
    /// pole), used to fade cold-biome coloring toward the poles. Default maps
    /// latitude linearly; planets cold/temperate callers may override.
    fn zone_lat(&self, latitude_deg: f64) -> f64 {
        ((latitude_deg + 90.0) / 180.0).clamp(0.0, 1.0)
    }
}

/// Conservative elevation interval in meters above mean radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ElevationBounds {
    pub min_m: f64,
    pub max_m: f64,
}

impl ElevationBounds {
    pub fn new(min_m: f64, max_m: f64) -> Self {
        assert!(
            min_m.is_finite() && max_m.is_finite() && min_m <= max_m,
            "terrain elevation bounds must be finite and ordered"
        );
        Self { min_m, max_m }
    }

    /// Conservative bounds for the sum of two independent elevation layers.
    pub fn combine(self, other: Self) -> Self {
        Self::new(self.min_m + other.min_m, self.max_m + other.max_m)
    }
}

/// Central angle in degrees between two lat/lon points.
pub fn central_angle_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (a1, b1, a2, b2) = (
        lat1.to_radians(),
        lon1.to_radians(),
        lat2.to_radians(),
        lon2.to_radians(),
    );
    let d = (a1.sin() * a2.sin() + a1.cos() * a2.cos() * (b2 - b1).cos())
        .clamp(-1.0, 1.0)
        .acos();
    d.to_degrees()
}

#[cfg(test)]
#[derive(Debug)]
struct FlatTerrainSource;

#[cfg(test)]
impl TerrainSource for FlatTerrainSource {
    fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
        0.0
    }

    fn elevation_bounds_m(&self) -> ElevationBounds {
        ElevationBounds::new(0.0, 0.0)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "dem")]
    use super::catalog::earth_eroded_base;
    use super::*;
    #[cfg(feature = "dem")]
    use crate::domain::services::dem_terrain_source::{CubeSphereDem, DemTerrainSource};
    use crate::domain::services::erosion::{ErodedTerrainSource, ErosionConfig};
    #[cfg(feature = "dem")]
    use crate::domain::services::global_raster::GlobalRasterSpec;
    #[cfg(feature = "dem")]
    use crate::domain::services::planet_factory::PlanetFactory;
    #[cfg(feature = "dem")]
    use crate::domain::services::reference_frames::geodetic_to_terrain_lat_lon;
    #[cfg(feature = "dem")]
    use crate::domain::value_objects::celestial_body_id::CelestialBodyId;
    #[cfg(feature = "dem")]
    use crate::domain::value_objects::launch_site_coordinates::predefined_sites;
    use std::sync::Arc;

    #[test]
    fn procedural_regeneration_is_identical() {
        let source = ProceduralTerrainSource::new(42, 2_500.0, 1_200.0, 0);
        let a = source.height_m(12.34, -45.67);
        let b = source.height_m(12.34, -45.67);
        assert_eq!(a, b);
    }

    #[test]
    fn surface_sample_preserves_legacy_terrain_metadata_defaults() {
        let source = FlatTerrainSource;
        assert_eq!(
            source.surface_sample(0.0, 0.0),
            TerrainSurfaceSample {
                final_height_m: 0.0,
                moisture: 0.5,
                river_strength: 0.0,
                flow: 0.0,
                surface_class: SurfaceClass::Ocean,
            }
        );
    }

    #[derive(Debug)]
    struct TerrainMetadataSource {
        moisture: f64,
        river_strength: f64,
        flow: f64,
    }

    impl TerrainSource for TerrainMetadataSource {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            0.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(0.0, 0.0)
        }

        fn moisture(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            self.moisture
        }

        fn river_strength(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            self.river_strength
        }

        fn flow(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            self.flow
        }
    }

    #[test]
    fn layered_source_exposes_detail_biomes_and_drainage() {
        let layered = LayeredTerrainSource::new(
            TerrainElevationLayer::new(Arc::new(FlatTerrainSource), ElevationBounds::new(0.0, 0.0)),
            Some(TerrainElevationLayer::new(
                Arc::new(TerrainMetadataSource {
                    moisture: 0.2,
                    river_strength: 0.1,
                    flow: 0.05,
                }),
                ElevationBounds::new(0.0, 0.0),
            )),
            Some(TerrainDetailLayer::new(
                Arc::new(TerrainMetadataSource {
                    moisture: 0.8,
                    river_strength: 0.7,
                    flow: 0.6,
                }),
                ElevationBounds::new(0.0, 0.0),
                DetailLodFade::new(3, 6),
            )),
        );

        assert!((layered.moisture(0.0, 0.0) - 0.59).abs() < 1e-12);
        assert_eq!(layered.river_strength(0.0, 0.0), 0.7);
        assert_eq!(layered.flow(0.0, 0.0), 0.6);
    }

    #[cfg(feature = "dem")]
    #[test]
    fn moon_dem_treats_negative_elevation_as_solid_surface() {
        let source = MoonTerrainSource {
            source: Arc::new(DemTerrainSource::from_dem(
                CubeSphereDem::new(2, vec![-200; 24]).expect("valid cube-sphere DEM"),
            )),
        };

        assert_eq!(source.height_m(0.0, 0.0), -200.0);
        assert_eq!(source.surface_class(0.0, 0.0), SurfaceClass::Land);
        assert_eq!(
            source.surface_sample(0.0, 0.0).surface_class,
            SurfaceClass::Land
        );
    }

    #[cfg(feature = "dem")]
    #[test]
    fn mars_dem_treats_negative_elevation_as_solid_surface() {
        let source = MarsTerrainSource {
            source: Arc::new(DemTerrainSource::from_dem(
                CubeSphereDem::new(2, vec![-200; 24]).expect("valid cube-sphere DEM"),
            )),
        };

        assert_eq!(source.height_m(0.0, 0.0), -200.0);
        assert_eq!(source.surface_class(0.0, 0.0), SurfaceClass::Land);
    }

    #[test]
    fn procedural_is_independent_of_evaluation_order() {
        let source = ProceduralTerrainSource::new(42, 2_500.0, 1_200.0, 0);
        let points = [(-30.0, 120.0), (30.0, -120.0), (0.0, 0.0)];
        let forward: Vec<f64> = points
            .iter()
            .map(|(la, lo)| source.height_m(*la, *lo))
            .collect();
        let reverse: Vec<f64> = points
            .iter()
            .rev()
            .map(|(la, lo)| source.height_m(*la, *lo))
            .collect();
        assert_eq!(forward[0], reverse[2]);
        assert_eq!(forward[2], reverse[0]);
    }

    #[test]
    fn different_seeds_differ() {
        let a = ProceduralTerrainSource::new(1, 2_500.0, 1_200.0, 0);
        let b = ProceduralTerrainSource::new(2, 2_500.0, 1_200.0, 0);
        let (la, lo) = (10.0, 20.0);
        assert_ne!(a.height_m(la, lo), b.height_m(la, lo));
    }

    #[cfg(feature = "dem")]
    #[test]
    fn earth_source_without_a_package_has_no_tile_handle_and_missing_root_errors() {
        let selection = crate::domain::services::terrain_source::resolved_earth_dem();
        let source = EarthTerrainSource::with_dem_path(&selection.path)
            .expect("resident Earth DEM must load");
        assert!(
            source.elevation_tile_source().is_none(),
            "a plain measured source must not advertise a payload handle"
        );

        let missing = EarthTerrainSource::with_dem_and_elevation_manifest(
            &selection.path,
            "assets/large_files/terrain/missing_earth_elevation_pyramid",
        );
        assert!(matches!(
            missing,
            Err(EarthTerrainDataError::ElevationPyramid(_))
        ));

        let missing_roots = EarthTerrainSource::with_dem_and_elevation_manifest_roots(
            &selection.path,
            [
                "assets/large_files/terrain/missing_elevation_root_a",
                "assets/large_files/terrain/missing_elevation_root_b",
            ],
        );
        assert!(matches!(
            missing_roots,
            Err(EarthTerrainDataError::ElevationPyramid(_))
        ));
    }

    #[cfg(feature = "dem")]
    #[test]
    fn papua_site_elevation_comes_from_the_regional_payload() {
        use crate::domain::services::reference_frames::terrain_lat_lon_to_body_fixed;
        let source = EarthTerrainSource::new();
        let tiles = source
            .elevation_tile_source()
            .expect("default Earth source must expose composed payloads");
        let terrain_latitude_deg =
            crate::domain::services::regional_dem::geodetic_to_terrain_latitude_deg(-8.0);
        let direction = terrain_lat_lon_to_body_fixed(terrain_latitude_deg, 139.5);
        assert!(
            tiles
                .ensure_covering_tile_loaded(terrain_latitude_deg, 139.5)
                .expect("the Papua payload must decode"),
            "the site must have a covering regional tile"
        );

        let measured_m = tiles
            .sample_resident(direction)
            .expect("the finest covering payload is resident");
        let datum_offset_m = source.radial_datum_offset_m(terrain_latitude_deg, 139.5);
        // Verified ellipsoidal probe from the package bake
        // (docs/datasets/earth_regional_papua_v1.md); the runtime value is in
        // the catalog mean-radius terrain datum and includes the datum shift.
        assert!(
            (measured_m - datum_offset_m - 71.978).abs() < 0.01,
            "Papua ellipsoidal payload height {} must match the baked probe",
            measured_m - datum_offset_m
        );
        assert_eq!(
            tiles.height_m(terrain_latitude_deg, 139.5),
            measured_m,
            "the tile source must sample the regional payload at the site"
        );
        let covering = tiles
            .covering_tile_for_direction(direction)
            .expect("the payload manifest covers the site");
        assert_eq!(
            covering.patch.level, 12,
            "the site must resolve at the finest declared payload level"
        );
        assert_eq!((covering.width, covering.height), (64, 64));

        // The global 30 arc-second base remains the fallback: without a payload
        // root the same point is several metres higher and the source advertises
        // no tile handle.
        // The measured base itself, without erosion/detail: this is the probe
        // recorded for the resident 30 arc-second package.
        let global = DemTerrainSource::from_path_with_geoid_and_datum(
            DEFAULT_EARTH_DEM_PATH,
            DEFAULT_EARTH_GEOID_PATH,
            GlobalRasterSpec::egm2008_geoid_0p5deg(),
            PlanetFactory::create_by_id(&CelestialBodyId::earth())
                .unwrap()
                .radius_km as f64
                * 1_000.0,
        )
        .expect("resident Earth DEM must load");
        let global_offset_m = global.radial_datum_offset_m(terrain_latitude_deg, 139.5);
        let fallback_m = global.height_m(terrain_latitude_deg, 139.5) - global_offset_m;
        // The provisioned ETOPO 2022 fixture is resampled from the public
        // 30-arc-second ERDDAP surface on a 4-sample grid; the coastal probe
        // is 78.67 m against the 77.59 m full-resolution reference, within
        // 1.5 m of the 30-arc-second package's 927 m cell scale.
        assert!(
            (fallback_m - 77.59).abs() < 1.5,
            "ellipsoidal global fallback {fallback_m} must match the measured base"
        );
        assert!(
            fallback_m - (measured_m - datum_offset_m) > 3.0,
            "the regional package must refine the site: {} vs {fallback_m}",
            measured_m - datum_offset_m
        );
    }

    #[cfg(feature = "dem")]
    #[test]
    fn default_earth_source_composes_all_regional_payloads_when_present() {
        let ksc_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_ksc");
        let ksc_3dep_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_ksc_3dep");
        let starbase_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_starbase");
        let vandenberg_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_vandenberg");
        let wallops_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_wallops");
        let kourou_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_kourou");
        let baikonur_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_baikonur");
        let mahia_root =
            std::path::Path::new("assets/large_files/terrain/earth_elevation_pyramid_mahia");
        if !ksc_root.exists()
            || !ksc_3dep_root.exists()
            || !starbase_root.exists()
            || !vandenberg_root.exists()
            || !wallops_root.exists()
            || !kourou_root.exists()
            || !baikonur_root.exists()
            || !mahia_root.exists()
        {
            return;
        }
        let source = EarthTerrainSource::new();
        let tiles = source
            .elevation_tile_source()
            .expect("default Earth source must expose composed payloads");
        assert!(tiles.package_count() >= 9);
        let regions = tiles.coverage_regions();
        assert!(regions
            .iter()
            .any(|region| region == "papua_coastal_lowland"));
        assert!(regions.iter().any(|region| region == "ksc_florida"));
        assert!(regions.iter().any(|region| region == "ksc_3dep_launch"));
        assert!(regions.iter().any(|region| region == "starbase_boca_chica"));

        let sample = |latitude_deg: f64, longitude_deg: f64| {
            let terrain_latitude_deg =
                crate::domain::services::regional_dem::geodetic_to_terrain_latitude_deg(
                    latitude_deg,
                );
            assert!(tiles
                .ensure_covering_tile_loaded(terrain_latitude_deg, longitude_deg)
                .expect("regional payload tile must load"));
            // Probes below are ellipsoidal package values; remove the
            // mean-sphere datum shift that the runtime source applies.
            tiles.height_m(terrain_latitude_deg, longitude_deg)
                - source.radial_datum_offset_m(terrain_latitude_deg, longitude_deg)
        };

        let height_m = sample(28.5721, -80.6480);
        assert!(
            (height_m - -28.779).abs() < 0.5,
            "KSC 3DEP launch height {height_m} should match the verified probe"
        );

        let height_m = sample(28.45, -80.75);
        assert!(
            (height_m - -29.661).abs() < 0.5,
            "KSC NASADEM height {height_m} should match the verified probe"
        );

        let height_m = sample(25.9971, -97.1553);
        assert!(
            (height_m - -22.485).abs() < 0.5,
            "Starbase payload height {height_m} should match the verified probe"
        );

        let height_m = sample(34.7420, -120.5720);
        assert!(
            (height_m - 68.098).abs() < 0.5,
            "Vandenberg payload height {height_m} should match the verified probe"
        );

        let height_m = sample(37.9402, -75.4665);
        assert!(
            (height_m - -24.436).abs() < 0.5,
            "Wallops payload height {height_m} should match the verified probe"
        );

        let height_m = sample(5.1590, -52.6490);
        assert!(
            (height_m - -38.213).abs() < 0.5,
            "Kourou payload height {height_m} should match the verified probe"
        );

        let height_m = sample(45.9650, 63.3050);
        assert!(
            (height_m - 80.008).abs() < 0.5,
            "Baikonur payload height {height_m} should match the verified probe"
        );

        let height_m = sample(-39.2600, 177.8640);
        assert!(
            (height_m - 58.317).abs() < 0.5,
            "Mahia payload height {height_m} should match the verified probe"
        );
    }

    #[cfg(feature = "dem")]
    #[test]
    fn default_earth_source_adds_bounded_detail_over_the_eroded_dem_package() {
        let default_source = EarthTerrainSource::new();
        let selection = crate::domain::services::terrain_source::resolved_earth_dem();
        let earth = PlanetFactory::create_by_id(&CelestialBodyId::earth()).expect("Earth exists");
        let earth_radius_m = f64::from(earth.radius_km) * 1_000.0;
        // Match the production measured authority's vertical datum; a raw
        // `from_path` package omits the WGS-84 ellipsoid-to-mean-sphere shift
        // and would differ from the composed source by kilometres, not detail.
        let package_source = match selection.geoid.as_deref() {
            Some(geoid) => DemTerrainSource::from_path_with_geoid_and_datum(
                &selection.path,
                geoid,
                GlobalRasterSpec::egm2008_geoid_0p5deg(),
                earth_radius_m,
            )
            .expect("resident Earth terrain package must load"),
            None => DemTerrainSource::from_path(&selection.path)
                .expect("resident Earth terrain package must load"),
        };
        // Erosion is part of Earth's base authority, so the bounded detail is
        // the difference from the eroded base, not the un-eroded package.
        let eroded_package = earth_eroded_base(Arc::new(package_source));

        for (latitude_deg, longitude_deg) in [(-40.0, 100.0), (62.0, -35.0), (-12.0, 145.0)] {
            let detail_m = default_source.height_m(latitude_deg, longitude_deg)
                - eroded_package.height_m(latitude_deg, longitude_deg);
            assert!(
                (ProceduralDetailSource::elevation_bounds_m().min_m
                    ..=ProceduralDetailSource::elevation_bounds_m().max_m)
                    .contains(&detail_m),
                "procedural detail must stay within its declared bounds: {detail_m}"
            );
        }
    }

    #[cfg(feature = "dem")]
    #[test]
    fn default_earth_source_grades_launch_pads_above_the_sea_datum() {
        let source = EarthTerrainSource::new();
        let tiles = source
            .elevation_tile_source()
            .expect("Earth exposes a payload pyramid");
        let earth = PlanetFactory::create_by_id(&CelestialBodyId::earth()).expect("Earth exists");

        for site in [
            predefined_sites::kennedy_space_center(),
            predefined_sites::papua_indonesia_coastal_lowland(),
        ] {
            let (latitude_deg, longitude_deg) = geodetic_to_terrain_lat_lon(&site, &earth);
            let measured = tiles
                .resident_measured_height_m(latitude_deg, longitude_deg)
                .expect("every site payload is preloaded before the grade anchor samples");
            let sea_level_m = source.sea_level_height_m(latitude_deg, longitude_deg);
            let expected = measured.max(sea_level_m + EARTH_SITE_PLATFORM_CLEARANCE_M);
            assert_eq!(
                source.height_m(latitude_deg, longitude_deg),
                expected,
                "the graded pad must sit on the measured payload or the platform floor at {latitude_deg}, {longitude_deg}"
            );
            assert_eq!(
                source.mesh_height_m(latitude_deg, longitude_deg, 12),
                expected,
                "the rendered pad must agree with collision at {latitude_deg}, {longitude_deg}"
            );
        }
    }

    /// TD-08: one geoid, one ellipsoidal height, one orthometric subtraction.
    /// The Papua control point is a real coastal lowland: the EGM2008 undulation
    /// is about 71.4 m there, the measured payload is 0.56 m above sea, and the
    /// site platform floor raises the composed pad to 3.0 m. Every consumer must
    /// agree on those numbers; a second correction would move them by 71 m.
    #[cfg(feature = "dem")]
    #[test]
    fn papua_control_point_reports_one_datum_across_consumers() {
        use crate::domain::services::reference_frames::terrain_lat_lon_to_body_fixed;
        use crate::domain::services::terrain_collision::radar_altitude_m;
        const EARTH_RADIUS_M: f64 = 6_371_000.0;

        let source = EarthTerrainSource::new();
        let tiles = source
            .elevation_tile_source()
            .expect("default Earth source must expose composed payloads");
        let terrain_latitude_deg =
            crate::domain::services::regional_dem::geodetic_to_terrain_latitude_deg(-8.0);
        assert!(tiles
            .ensure_covering_tile_loaded(terrain_latitude_deg, 139.5)
            .expect("the Papua payload must decode"));

        let datum_offset_m = source.radial_datum_offset_m(terrain_latitude_deg, 139.5);
        let sea_m = source.sea_level_height_m(terrain_latitude_deg, 139.5);
        let payload_m = tiles.height_m(terrain_latitude_deg, 139.5);
        let composed_m = source.height_m(terrain_latitude_deg, 139.5);

        // The EGM2008 undulation at the site, from the published 0.5 degree grid.
        // Sea level in the catalog mean-radius datum also includes the
        // ellipsoid-to-mean-sphere offset.
        let undulation_m = sea_m - datum_offset_m;
        assert!(
            (70.0..73.0).contains(&undulation_m),
            "unexpected EGM2008 undulation at the control point: {undulation_m} m"
        );
        // Measured NASADEM is already ellipsoidal after the ingest adds the
        // geoid once: 0.56 m orthometric, not -71 m or +143 m. Both terms are
        // in the same mean-radius terrain datum so the datum shift cancels.
        let payload_orthometric_m = payload_m - sea_m;
        assert!(
            (0.2..1.0).contains(&payload_orthometric_m),
            "measured payload must be a low coastal plain: {payload_orthometric_m} m"
        );
        // The graded pad floor is 3 m above the same datum.
        let composed_orthometric_m = composed_m - sea_m;
        assert!(
            (2.9..3.1).contains(&composed_orthometric_m),
            "the platform floor must be 3 m over the same datum: {composed_orthometric_m} m"
        );
        assert_eq!(
            source.surface_class(terrain_latitude_deg, 139.5),
            SurfaceClass::Land
        );
        assert_eq!(
            source.mesh_height_m(terrain_latitude_deg, 139.5, 12),
            composed_m,
            "the rendered mesh must share the collision height at the pad"
        );

        // Collision consumes the same ellipsoidal height: a point on the composed
        // surface has zero radar altitude.
        let direction = terrain_lat_lon_to_body_fixed(terrain_latitude_deg, 139.5);
        let at_surface = direction * (EARTH_RADIUS_M + composed_m);
        assert!(
            radar_altitude_m(&source, at_surface, EARTH_RADIUS_M).abs() < 1e-6,
            "collision must use the one ellipsoidal height"
        );
    }

    #[test]
    fn procedural_detail_is_deterministic_seam_safe_and_varied_nearby() {
        let detail = ProceduralDetailSource::new(99);
        let point = (28.573, -80.647);
        assert_eq!(
            detail.height_m(point.0, point.1),
            detail.height_m(point.0, point.1)
        );

        let nearby: Vec<f64> = (0..8)
            .map(|step| detail.height_m(point.0, point.1 + step as f64 * 0.0005))
            .collect();
        let range = nearby.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - nearby.iter().copied().fold(f64::INFINITY, f64::min);
        assert!(range > 0.01, "expected local relief, got range {range}");
        assert!(
            nearby.iter().all(|height| (-36.0..=24.0).contains(height)),
            "local detail exceeded its bounded envelope: {nearby:?}"
        );

        let east = detail.height_m(10.0, 179.9999);
        let west = detail.height_m(10.0, -179.9999);
        assert!(
            (east - west).abs() < 1.0,
            "detail must remain continuous across the longitude seam: {east} vs {west}"
        );
    }

    #[derive(Debug)]
    struct ConstantTerrain(f64);

    impl TerrainSource for ConstantTerrain {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            self.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(self.0, self.0)
        }
    }

    #[test]
    fn layered_source_sums_explicit_contributions_with_conservative_bounds() {
        let source = LayeredTerrainSource::new(
            TerrainElevationLayer::new(
                Arc::new(ConstantTerrain(10.0)),
                ElevationBounds::new(10.0, 10.0),
            ),
            Some(TerrainElevationLayer::new(
                Arc::new(ConstantTerrain(-4.0)),
                ElevationBounds::new(-4.0, -4.0),
            )),
            Some(TerrainDetailLayer::new(
                Arc::new(ConstantTerrain(-2.0)),
                ElevationBounds::new(-2.0, 4.0),
                DetailLodFade::new(3, 6),
            )),
        );

        assert_eq!(source.height_m(12.0, -45.0), 4.0);
        assert_eq!(source.elevation_bounds_m(), ElevationBounds::new(4.0, 10.0));
    }

    #[test]
    fn detail_lod_fade_is_continuous_and_does_not_change_physical_height() {
        let fade = DetailLodFade::new(3, 6);
        assert_eq!(fade.weight_for_level(3), 0.0);
        assert_eq!(fade.weight_for_level(6), 1.0);
        assert!(fade.weight_for_level(4) > 0.0 && fade.weight_for_level(4) < 1.0);
        assert!(fade.weight_for_level(5) > fade.weight_for_level(4));
        assert!((fade.weight_for_level(4) + fade.weight_for_level(5) - 1.0).abs() < 1e-12);

        let source = LayeredTerrainSource::new(
            TerrainElevationLayer::new(
                Arc::new(ConstantTerrain(10.0)),
                ElevationBounds::new(10.0, 10.0),
            ),
            None,
            Some(TerrainDetailLayer::new(
                Arc::new(ConstantTerrain(4.0)),
                ElevationBounds::new(4.0, 4.0),
                fade,
            )),
        );
        assert_eq!(source.height_m(0.0, 0.0), 14.0);
        assert_eq!(source.height_m(0.0, 0.0), 14.0);
    }

    #[test]
    fn layered_source_is_deterministic_and_continuous_at_the_longitude_seam() {
        let make_source = || {
            let base = Arc::new(ProceduralTerrainSource::new(42, 2_500.0, 1_200.0, 0));
            let detail = Arc::new(ProceduralDetailSource::new(99));
            LayeredTerrainSource::new(
                TerrainElevationLayer::new(base.clone(), base.elevation_bounds_m()),
                None,
                Some(TerrainDetailLayer::new(
                    detail,
                    ProceduralDetailSource::elevation_bounds_m(),
                    DetailLodFade::new(3, 6),
                )),
            )
        };
        let first = make_source();
        let second = make_source();
        let point = (10.0, 179.9999);
        assert_eq!(
            first.height_m(point.0, point.1),
            second.height_m(point.0, point.1)
        );

        let east = first.height_m(10.0, 180.0);
        let west = first.height_m(10.0, -180.0);
        assert!(
            (east - west).abs() < 1e-6,
            "layered source must be continuous at the longitude seam: {east} vs {west}"
        );
    }

    #[test]
    fn collision_and_render_samples_agree_on_composed_height() {
        let base = Arc::new(ProceduralTerrainSource::new(42, 2_500.0, 1_200.0, 0));
        let detail = Arc::new(ProceduralDetailSource::new(99));
        let source = LayeredTerrainSource::new(
            TerrainElevationLayer::new(base.clone(), base.elevation_bounds_m()),
            None,
            Some(TerrainDetailLayer::new(
                detail,
                ProceduralDetailSource::elevation_bounds_m(),
                DetailLodFade::new(3, 6),
            )),
        );
        let (lat, lon) = (33.0, -110.0);
        let render_height = source.height_m(lat, lon);
        let collision = crate::domain::services::terrain_collision::sample_surface(
            &source,
            lat,
            lon,
            6_371_000.0,
        );
        assert_eq!(collision.height_m, render_height);
    }

    #[test]
    fn composed_layered_authority_consumes_the_eroded_field() {
        let base = Arc::new(ProceduralTerrainSource::new(7, 2_000.0, 1_200.0, 0));
        let cfg = ErosionConfig {
            resolution: 16,
            droplets: 500,
            thermal_iterations: 1,
            cache_max_tiles: 4,
            ..ErosionConfig::default()
        };
        let eroded = Arc::new(ErodedTerrainSource::new(base.clone(), cfg));
        let layered = LayeredTerrainSource::new(
            TerrainElevationLayer::new(eroded.clone(), base.elevation_bounds_m()),
            None,
            None,
        );

        // Find the interior cell the erosion bake changed most, then prove the
        // composed authority reports that eroded height, not the analytic base.
        let raster = eroded.bake_tile_containing(11.0, 21.0);
        let res = raster.width as usize;
        let mut changed: Option<(f64, f64, f64)> = None;
        for y in 2..res - 2 {
            for x in 2..res - 2 {
                let latitude_deg = raster.lat_min
                    + (raster.lat_max - raster.lat_min) * y as f64 / (res - 1) as f64;
                let longitude_deg = raster.lon_min
                    + (raster.lon_max - raster.lon_min) * x as f64 / (res - 1) as f64;
                let delta = (f64::from(raster.data[y * res + x])
                    - base.height_m(latitude_deg, longitude_deg))
                .abs();
                let replaces = match changed {
                    Some((_, _, current)) => delta > current,
                    None => true,
                };
                if replaces {
                    changed = Some((latitude_deg, longitude_deg, delta));
                }
            }
        }
        let (latitude_deg, longitude_deg, delta) =
            changed.expect("the erosion tile must have an interior");
        assert!(delta > 0.0, "erosion must modify the tile interior");
        assert_ne!(
            layered.height_m(latitude_deg, longitude_deg),
            base.height_m(latitude_deg, longitude_deg),
            "the composed authority must consume the eroded field"
        );

        let sample = layered.surface_sample(latitude_deg, longitude_deg);
        assert!((0.0..=1.0).contains(&sample.moisture));
        assert!((0.0..=1.0).contains(&sample.river_strength));
    }

    #[test]
    fn layered_collision_and_render_heights_agree_at_fine_level() {
        let base = Arc::new(ProceduralTerrainSource::new(42, 2_500.0, 1_200.0, 0));
        let detail = Arc::new(ProceduralDetailSource::new(99));
        let source = LayeredTerrainSource::new(
            TerrainElevationLayer::new(base.clone(), base.elevation_bounds_m()),
            None,
            Some(TerrainDetailLayer::new(
                detail,
                ProceduralDetailSource::elevation_bounds_m(),
                DetailLodFade::new(3, 6),
            )),
        );
        let (lat, lon) = (33.0, -110.0);

        // At a fine level the detail fade is fully applied, so rendered patch
        // geometry resolves the same height as the collision surface.
        assert_eq!(source.mesh_height_m(lat, lon, 6), source.height_m(lat, lon));
        // Matching geographic samples also agree across patch levels (the eroded
        // base is LOD-independent), which keeps shared edges crack-free.
        assert_eq!(
            source.mesh_height_m(lat, lon, 6),
            source.mesh_height_m(lat, lon, 7)
        );
    }

    #[test]
    fn crater_height_is_a_depression() {
        // At the crater center the height is the negative depth (bowl).
        let h = ProceduralTerrainSource::crater_height(10.0, 10.0, 10.0, 10.0, 3.0, 500.0);
        assert!((h + 500.0).abs() < 1e-6);
        // Far away the crater contributes nothing.
        assert_eq!(
            ProceduralTerrainSource::crater_height(10.0, 40.0, 10.0, 10.0, 3.0, 500.0),
            0.0
        );
    }

    #[test]
    fn crater_rim_is_continuous_at_its_outer_radius() {
        let radius_deg = 3.0;
        let depth_m = 500.0;
        let just_inside = ProceduralTerrainSource::crater_height(
            radius_deg - 0.000_001,
            10.0,
            0.0,
            10.0,
            radius_deg,
            depth_m,
        );
        let at_radius = ProceduralTerrainSource::crater_height(
            radius_deg, 10.0, 0.0, 10.0, radius_deg, depth_m,
        );
        let outside = ProceduralTerrainSource::crater_height(
            radius_deg + 0.000_001,
            10.0,
            0.0,
            10.0,
            radius_deg,
            depth_m,
        );

        assert!(
            (just_inside - at_radius).abs() < 0.001,
            "crater rim must not jump at its outer radius: {just_inside} vs {at_radius}"
        );
        assert_eq!(at_radius, outside);
    }

    #[test]
    fn longitude_noise_is_seamless() {
        let source = ProceduralTerrainSource::default();
        let a = source.height_m(10.0, 179.5);
        let b = source.height_m(10.0, -179.5);
        // Points 1° apart across the ±180° seam stay continuous (3D noise).
        assert!((a - b).abs() < 800.0, "seam discontinuity: {a} vs {b}");
        // ...and are far closer than two distant longitudes.
        let far = source.height_m(10.0, 20.0);
        assert!(
            (a - far).abs() > 5.0,
            "expected terrain to vary between distant longitudes: {a} vs {far}"
        );
    }

    #[test]
    fn domain_warped_height_stays_deterministic_and_bounded() {
        // Adjacent points are continuous; continental and rolling fBm remain
        // bounded before the regional mountain contribution is added.
        let source = ProceduralTerrainSource::new(99, 2_000.0, 800.0, 0);
        let a = source.height_m(36.5, -90.4);
        let b = source.height_m(36.5, -90.4);
        assert_eq!(a, b, "height must be deterministic");
        let h = source.height_m(10.0, 20.0);
        assert!(h.is_finite());
        let bounds = source.elevation_bounds_m();
        for (la, lo) in [(-20.0, 30.0), (50.0, -120.0), (0.0, 0.0), (80.0, 90.0)] {
            let v = source.height_m(la, lo);
            assert!(
                v >= bounds.min_m && v <= bounds.max_m,
                "height {v} exceeded envelope {bounds:?} at ({la},{lo})"
            );
        }
    }

    #[test]
    fn continental_orogeny_excludes_oceanic_mountains() {
        let source = ProceduralTerrainSource::from_config(ProceduralTerrainConfig::new(
            99, 2_000.0, 800.0, 0,
        ));
        let mut has_oceanic_region = false;
        let mut has_mountain_region = false;

        for latitude_deg in (-80..=80).step_by(10) {
            for longitude_deg in (-180..180).step_by(10) {
                let direction = ProceduralTerrainSource::direction(
                    f64::from(latitude_deg),
                    f64::from(longitude_deg),
                );
                let continent = source.continental_mask(direction);
                let mountain = source.mountain_region_mask(direction, continent);
                let established_land = ss(0.52, 0.68, continent);
                assert!(mountain <= established_land + 1e-12);
                has_oceanic_region |= continent < 0.001 && mountain == 0.0;
                if continent <= 0.52 {
                    assert_eq!(
                        mountain, 0.0,
                        "submerged continental shelf must not receive mountain uplift"
                    );
                }
                has_mountain_region |= mountain > 0.1;
            }
        }

        assert!(
            has_oceanic_region,
            "expected an oceanic region without mountains"
        );
        assert!(has_mountain_region, "expected a continental mountain belt");
    }

    #[test]
    #[should_panic(expected = "rolling terrain amplitude")]
    fn terrain_config_rejects_negative_rolling_amplitude() {
        let _ = ProceduralTerrainConfig::new(1, -1.0, 1_200.0, 0);
    }

    #[test]
    fn moisture_is_normalized_deterministic() {
        let source = ProceduralTerrainSource::new(42, 2_500.0, 1_200.0, 0);
        for (la, lo) in [(0.0, 0.0), (30.0, -60.0), (-45.0, 120.0)] {
            let m = source.moisture(la, lo);
            assert!((0.0..=1.0).contains(&m), "moisture {m} out of range");
            assert_eq!(m, source.moisture(la, lo));
        }
    }

    #[test]
    fn surface_appearance_varies_continuously() {
        // Wet grassland → arid desert: distinct albedo.
        let wet = surface_appearance(300.0, 0.8, 0.5, 5.0);
        let dry = surface_appearance(300.0, 0.05, 0.5, 5.0);
        assert_ne!(wet.albedo, dry.albedo, "moisture must change the biome");
        // Snow line shifts toward white above 5 km, and is rougher below.
        let low = surface_appearance(1_000.0, 0.5, 0.5, 10.0);
        let high = surface_appearance(5_500.0, 0.5, 0.5, 10.0);
        assert!(
            high.albedo[0] > 0.75 && high.albedo[1] > 0.8,
            "snow must be near-white"
        );
        assert!(high.roughness < low.roughness, "snow is less rough");
        // Steep faces read as bare rock.
        let cliff = surface_appearance(1_000.0, 0.5, 0.5, 60.0);
        assert!(
            (cliff.albedo[0] - 0.20).abs() < 0.08 && (cliff.albedo[1] - 0.18).abs() < 0.08,
            "cliff should trend toward rocky grey {:?}",
            cliff.albedo
        );
        // Seafloor below sea level.
        assert_eq!(surface_appearance(-100.0, 0.5, 0.5, 0.0).metallic, 0.0);
    }

    /// A humid lowland must stay vegetated. The old elevation-only shoreline
    /// ramp painted every 0–4 m coastal plain sand, so measured marsh and
    /// rainforest read as a beige strip below the treeline.
    #[test]
    fn humid_lowland_is_not_a_planet_wide_beach() {
        let wet_lowland = surface_appearance(1.0, 0.85, 0.5, 2.0);
        let dry_lowland = surface_appearance(1.0, 0.12, 0.5, 2.0);
        assert!(
            wet_lowland.albedo[1] > wet_lowland.albedo[0] * 1.3,
            "wet lowland should be vegetation, got {:?}",
            wet_lowland.albedo
        );
        assert!(
            dry_lowland.albedo[0] > dry_lowland.albedo[1],
            "dry lowland should trend toward sand/desert, got {:?}",
            dry_lowland.albedo
        );
        // A genuine beach is still sand: dry, low and nearly flat.
        let beach = surface_appearance(0.15, 0.2, 0.5, 1.0);
        assert!(
            beach.albedo[0] > beach.albedo[1] && beach.albedo[1] > beach.albedo[2],
            "a dry beach should still be sand, got {:?}",
            beach.albedo
        );
    }

    /// The renderer evaluates `surface_roughness` per vertex, while the material
    /// scalar still comes from `surface_appearance`. They must never disagree:
    /// a drift here would put a step between the per-vertex field and the
    /// fallback material at every LOD transition.
    #[test]
    fn surface_roughness_is_the_appearance_law() {
        for elevation_m in [
            -2_000.0, -300.0, -1.0, 0.0, 1.0, 4.0, 300.0, 2_500.0, 5_200.0,
        ] {
            for zone_lat in [0.0, 0.25, 0.5, 0.75, 1.0] {
                for slope_deg in [0.0, 10.0, 34.0, 45.0, 70.0] {
                    let appearance = surface_appearance(elevation_m, 0.5, zone_lat, slope_deg);
                    assert_eq!(
                        appearance.roughness,
                        surface_roughness(elevation_m, zone_lat, slope_deg),
                        "roughness drifted at {elevation_m} m, zone {zone_lat}, slope {slope_deg}"
                    );
                }
            }
        }
    }

    /// Roughness must vary smoothly with the only inputs the renderer can supply
    /// per vertex, because a per-patch constant was what produced patch-shaped
    /// tone blocks (TD-05).
    #[test]
    fn surface_roughness_is_continuous_in_height_and_slope() {
        let mut previous = surface_roughness(-50.0, 0.5, 5.0);
        let mut worst = 0.0f64;
        for step in 1..=200 {
            let height = -50.0 + f64::from(step) * 0.5;
            let current = f64::from(surface_roughness(height, 0.5, 5.0));
            worst = worst.max((current - f64::from(previous)).abs());
            previous = surface_roughness(height, 0.5, 5.0);
        }
        // The waterline is the one real discontinuity in the law (glossy
        // seafloor against rough land); everything else must move in small
        // steps so a mesh interpolates it cleanly.
        assert!(
            worst < 0.5,
            "roughness jumped by {worst} over a 0.5 m height step"
        );
        let flat = surface_roughness(300.0, 0.5, 0.0);
        let steep = surface_roughness(300.0, 0.5, 45.0);
        assert!(steep > flat, "steeper ground must be rougher");
        let equator = surface_roughness(300.0, 0.5, 0.0);
        let pole = surface_roughness(300.0, 1.0, 0.0);
        assert!(pole <= equator, "cold ground must not be rougher");
    }

    #[test]
    fn procedural_moisture_noise_does_not_flood_the_landscape() {
        let detail = ProceduralDetailSource::new(99);
        let mut wet_samples = 0;
        for latitude_deg in [-8.0, 28.5, 45.0] {
            for longitude_deg in [139.5, -80.6, 0.0, 20.0] {
                wet_samples += usize::from(detail.moisture(latitude_deg, longitude_deg) > 0.28);
                assert_eq!(
                    detail.river_strength(latitude_deg, longitude_deg),
                    0.0,
                    "moisture noise without flow accumulation must not emit river water"
                );
            }
        }
        assert!(
            wet_samples > 0,
            "moisture must still vary independently of river water"
        );
    }

    #[test]
    fn vegetation_density_tracks_climate_not_rendered_color() {
        let detail = ProceduralDetailSource::new(0x00E4_27A6);
        // Humid tropics outrank the dry subtropical belt regardless of how the
        // albedo happens to render there.
        let tropics = detail.vegetation_density(-8.0, 139.5);
        let subtropics = detail.vegetation_density(25.0, 10.0);
        assert!(
            tropics > subtropics,
            "tropical lowland {tropics} should exceed dry subtropics {subtropics}"
        );
        assert!((0.0..=1.0).contains(&tropics));
    }

    #[test]
    fn grassland_uses_a_natural_non_pastel_green_reflectance() {
        let grassland = surface_appearance(300.0, 0.5, 0.5, 5.0);

        assert!(grassland.albedo[1] > grassland.albedo[0]);
        assert!(grassland.albedo[1] > grassland.albedo[2]);
        assert!(
            grassland.albedo[1] < 0.25,
            "grass reflectance should remain physically subdued: {:?}",
            grassland.albedo
        );
    }

    #[test]
    fn snow_line_descends_toward_the_poles() {
        // The same altitude is bare ground at the equator and snow-covered near
        // the pole because the snow line drops with latitude.
        let equatorial = surface_appearance(1_200.0, 0.5, 0.5, 5.0);
        let polar = surface_appearance(1_200.0, 0.5, 0.98, 5.0);

        assert!(
            equatorial.albedo[0] < 0.5,
            "equatorial lowland must not be snow: {:?}",
            equatorial.albedo
        );
        assert!(
            polar.albedo[0] > 0.7 && polar.albedo[1] > 0.75,
            "polar terrain must read as snow: {:?}",
            polar.albedo
        );
        assert!(polar.roughness < equatorial.roughness, "snow is less rough");
    }

    #[test]
    fn river_appearance_is_darker_smoother_and_blue_shifted() {
        let ground = surface_appearance(300.0, 0.5, 0.5, 5.0);
        let river = with_river_appearance(ground, 1.0);

        assert!(river.albedo[0] < ground.albedo[0]);
        assert!(river.albedo[2] > river.albedo[1]);
        assert!(river.roughness < ground.roughness);
    }

    #[test]
    fn slope_deg_at_is_finite_and_zero_on_flat() {
        let flat = FlatTerrainSource;
        let s = slope_deg_at(&flat, 0.0, 0.0);
        assert!(s.abs() < 1e-6, "flat terrain must have ~0 slope, got {s}");
        let proc = ProceduralTerrainSource::default();
        assert!(slope_deg_at(&proc, 10.0, 20.0).is_finite());
    }
}
