//! Erosion and river carving, baked into deterministic per-tile height
//! rasters (AGENTS.md sections 20-21, 44).
//!
//! Realism best practice: `shape → simulate → detail → texture`. This module
//! is the *simulate* layer applied to the analytic sculpt (T1): thermal
//! (talus/angle-of-repose) slump, hydraulic droplet erosion, and D8
//! flow-accumulation river carving. Everything runs on a per-tile fixed grid
//! at generation time (never per frame), is seeded and deterministic, and the
//! [`ErodedTerrainSource`] caches rasters so queries stay cheap and
//! reproducible. Near a tile boundary the eroded height is feathered back
//! toward the analytic base so adjacent independently-eroded tiles stay
//! continuous (no visible seams).
//!
//! Scale note (best practice): erosion is simulated coarse→fine at the tile's
//! own resolution; it is not transferred across scales.
//!
//! The implementation is split into cohesive submodules: [`simulate`] (the
//! per-tile erosion algorithms and raster baking) and [`source`] (the cached
//! [`ErodedTerrainSource`] adapter).

mod simulate;
mod source;
mod store;

pub(crate) use simulate::d8_downstream_geographic;
pub use simulate::{
    carve_rivers, erode_tile, flow_accumulation, flow_accumulation_geographic, hydraulic_erode,
    thermal_erode,
};
pub use source::{ErodedTerrainSource, ErosionTileError};
pub use store::{tile_bytes, BaseProbe, ErosionTileStore, PROBE_LEN};

/// accumulation, moisture, and standing-water channels.
#[derive(Debug, Clone)]
pub struct HeightRaster {
    pub lat_min: f64,
    pub lat_max: f64,
    pub lon_min: f64,
    pub lon_max: f64,
    pub width: u32,
    pub height: u32,
    /// Row-major (row = latitude) terrain heights, meters.
    pub data: Vec<f32>,
    /// Row-major D8 flow accumulation (accumulated rain units).
    pub flow: Vec<f32>,
    /// Row-major normalized moisture `[0, 1]`.
    pub moisture: Vec<f32>,
    /// Row-major inland water-surface height, meters. It equals `data` where
    /// there is no standing water and the depression-filled spill level where a
    /// lake exists, so `water_surface - data` is the lake depth. Derived
    /// deterministically from the eroded height and flow (never an independent
    /// terrain authority).
    pub water_surface: Vec<f32>,
}

impl HeightRaster {
    /// Cell spacing in meters approximated at the tile's latitude (assumes a
    /// near-square grid).
    pub fn spacing_m(&self) -> f64 {
        let dlat = (self.lat_max - self.lat_min) / (self.height.max(1) - 1) as f64;
        dlat.abs() * 111_320.0
    }
}

/// Erosion and tiling configuration.
#[derive(Debug, Clone)]
pub struct ErosionConfig {
    /// Tile edge length in degrees (e.g. 2° ≈ 220 km). Must be > 0.
    pub tile_deg: f64,
    /// Raster resolution per tile (vertices per side).
    pub resolution: u32,
    /// Number of hydraulic droplets per tile.
    pub droplets: u32,
    /// Thermal slump iterations (talus angle of repose).
    pub thermal_iterations: u32,
    /// Talus slope (rise/run) governing thermal slump.
    pub talus_slope: f64,
    /// Hydraulic droplet parameters.
    pub droplet_inertia: f64,
    pub droplet_capacity: f64,
    pub droplet_erosion: f64,
    pub droplet_deposition: f64,
    pub droplet_evaporation: f64,
    /// Flow accumulation above which a river channel is carved.
    pub river_flow_threshold: f32,
    /// River channel carve depth, meters.
    pub river_depth_m: f64,
    /// Minimum lake depth, meters. Depressions shallower than this (or without
    /// enough upstream flow) stay dry, so the filled surface does not turn every
    /// grid pit into a puddle.
    pub lake_min_depth_m: f32,
    /// Boundary feather band (fraction of the tile) blended back to the base
    /// analytic terrain to hide tile seams.
    pub edge_feather: f64,
    /// Max resident tiles before LRU eviction.
    pub cache_max_tiles: usize,
    /// Master seed for droplet / tile determinism.
    pub seed: u64,
}

impl Default for ErosionConfig {
    fn default() -> Self {
        Self {
            tile_deg: 2.0,
            resolution: 64,
            droplets: 3_500,
            thermal_iterations: 3,
            talus_slope: 1.2,
            droplet_inertia: 0.05,
            droplet_capacity: 4.0,
            droplet_erosion: 0.3,
            droplet_deposition: 0.3,
            droplet_evaporation: 0.02,
            river_flow_threshold: 60.0,
            river_depth_m: 40.0,
            lake_min_depth_m: 4.0,
            edge_feather: 0.12,
            cache_max_tiles: 64,
            seed: 0xE0D1_5EED,
        }
    }
}

impl ErosionConfig {
    /// Reject values that would make the static erosion model non-physical or
    /// numerically undefined before any tile work is scheduled.
    pub fn validate(&self) {
        assert!(
            self.tile_deg.is_finite() && (0.0 < self.tile_deg && self.tile_deg <= 180.0),
            "erosion tile_deg must be finite and in (0, 180] degrees"
        );
        assert!(
            self.resolution >= 2,
            "erosion resolution must contain at least two vertices per side"
        );
        assert!(
            self.talus_slope.is_finite() && self.talus_slope >= 0.0,
            "erosion talus_slope must be finite and non-negative"
        );
        assert!(
            self.droplet_inertia.is_finite() && (0.0..=1.0).contains(&self.droplet_inertia),
            "erosion droplet_inertia must be finite and in [0, 1]"
        );
        assert!(
            self.droplet_capacity.is_finite() && self.droplet_capacity >= 0.0,
            "erosion droplet_capacity must be finite and non-negative"
        );
        assert!(
            self.droplet_erosion.is_finite() && self.droplet_erosion >= 0.0,
            "erosion droplet_erosion must be finite and non-negative"
        );
        assert!(
            self.droplet_deposition.is_finite() && (0.0..=1.0).contains(&self.droplet_deposition),
            "erosion droplet_deposition must be finite and in [0, 1]"
        );
        assert!(
            self.droplet_evaporation.is_finite() && (0.0..=1.0).contains(&self.droplet_evaporation),
            "erosion droplet_evaporation must be finite and in [0, 1]"
        );
        assert!(
            self.river_flow_threshold.is_finite() && self.river_flow_threshold > 0.0,
            "erosion river_flow_threshold must be finite and positive"
        );
        assert!(
            self.river_depth_m.is_finite() && self.river_depth_m >= 0.0,
            "erosion river_depth_m must be finite and non-negative"
        );
        assert!(
            self.lake_min_depth_m.is_finite() && self.lake_min_depth_m >= 0.0,
            "erosion lake_min_depth_m must be finite and non-negative"
        );
        assert!(
            self.edge_feather.is_finite() && (0.0..=0.5).contains(&self.edge_feather),
            "erosion edge_feather must be finite and in [0, 0.5]"
        );
        assert!(
            self.cache_max_tiles > 0,
            "erosion cache_max_tiles must be positive"
        );
    }

    /// The current runtime quality: a coarse, fast per-tile bake.
    pub fn standard() -> Self {
        Self::default()
    }

    /// A denser bake for larger viewports and closer terrain.
    pub fn high() -> Self {
        Self {
            resolution: 128,
            droplets: 12_000,
            thermal_iterations: 5,
            cache_max_tiles: 96,
            ..Self::default()
        }
    }

    /// An offline-oriented quality: many more samples and droplets than a
    /// per-frame budget would ever allow. Intended to be preprocessed into an
    /// [`ErosionTileStore`] rather than baked on demand.
    pub fn ultra() -> Self {
        Self {
            resolution: 256,
            droplets: 48_000,
            thermal_iterations: 8,
            cache_max_tiles: 128,
            ..Self::default()
        }
    }

    /// Resolve a quality name from configuration/environment. Unknown names
    /// fall back to [`Self::standard`].
    pub fn from_quality_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "high" => Self::high(),
            "ultra" => Self::ultra(),
            _ => Self::standard(),
        }
    }

    /// A stable 64-bit identity for the *content* of a baked tile: every field
    /// that changes the simulated raster, plus a caller namespace (for example
    /// the base DEM path). It deliberately excludes `cache_max_tiles`, which
    /// only bounds residency. A changed signature invalidates a persisted
    /// [`ErosionTileStore`].
    pub fn bake_signature(&self, namespace: &str) -> u64 {
        // FNV-1a over a fixed little-endian encoding, so the identity is stable
        // across runs and platforms.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        feed(namespace.as_bytes());
        feed(&self.tile_deg.to_le_bytes());
        feed(&self.resolution.to_le_bytes());
        feed(&self.droplets.to_le_bytes());
        feed(&self.thermal_iterations.to_le_bytes());
        feed(&self.talus_slope.to_le_bytes());
        feed(&self.droplet_inertia.to_le_bytes());
        feed(&self.droplet_capacity.to_le_bytes());
        feed(&self.droplet_erosion.to_le_bytes());
        feed(&self.droplet_deposition.to_le_bytes());
        feed(&self.droplet_evaporation.to_le_bytes());
        feed(&self.river_flow_threshold.to_le_bytes());
        feed(&self.river_depth_m.to_le_bytes());
        feed(&self.lake_min_depth_m.to_le_bytes());
        feed(&self.edge_feather.to_le_bytes());
        feed(&self.seed.to_le_bytes());
        hash
    }
}

#[cfg(test)]
mod tests {
    use super::simulate::{
        depression_fill, idx, steepest_downhill, steepest_downhill_with_spacing, GridSpacing, Rng,
    };
    use super::source::{erosion_weight, sample};
    use super::*;
    use crate::domain::services::terrain_source::{
        ElevationBounds, ProceduralTerrainSource, TerrainSource,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::Duration;
    use std::time::Instant;

    fn base() -> ProceduralTerrainSource {
        ProceduralTerrainSource::new(7, 2_000.0, 1_200.0, 0)
    }

    fn cfg() -> ErosionConfig {
        ErosionConfig {
            tile_deg: 2.0,
            resolution: 48,
            droplets: 2000,
            thermal_iterations: 3,
            edge_feather: 0.12,
            cache_max_tiles: 8,
            ..Default::default()
        }
    }

    #[test]
    fn default_config_bake_and_cache_memory_baseline() {
        // Performance baseline for task 1.3: cold-bake time and the resident
        // erosion-cache ceiling for the default config. Each tile raster holds
        // height, flow, moisture, and standing-water channels as f32 at
        // `resolution` vertices per side.
        let cfg = ErosionConfig::default();
        cfg.validate();
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg.clone());

        let bytes_per_tile = 4 * cfg.resolution as u64 * cfg.resolution as u64 * 4;
        let capacity_bytes = bytes_per_tile * cfg.cache_max_tiles as u64;

        let cold_start = Instant::now();
        let _ = source.height_m(10.0, 20.0);
        let cold_bake_ms = cold_start.elapsed().as_secs_f64() * 1e3;

        // Walk distinct 2-degree tiles to exercise additional concurrent bakes.
        for step in 1..=4 {
            let _ = source.height_m(10.0, 20.0 + cfg.tile_deg * step as f64);
        }
        let resident = source.resident_tile_count();
        assert!(resident > 0);
        assert!(resident <= cfg.cache_max_tiles);

        println!(
            "erosion baseline: resolution={} bytes_per_tile={bytes_per_tile} \
             cache_max_tiles={} capacity_bytes={capacity_bytes} cold_bake_ms={cold_bake_ms:.2} \
             resident_tiles={resident}",
            cfg.resolution, cfg.cache_max_tiles
        );
    }

    #[derive(Debug)]
    struct PartlyMeasuredBase {
        coarse_m: f64,
        measured_m: f64,
    }

    impl TerrainSource for PartlyMeasuredBase {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            self.coarse_m
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(-1_000.0, 10_000.0)
        }

        fn resident_measured_height_m(
            &self,
            latitude_deg: f64,
            _longitude_deg: f64,
        ) -> Option<f64> {
            (latitude_deg > 0.0).then_some(self.measured_m)
        }
    }

    /// A resident measured payload is authoritative; the erosion field refines
    /// the coarse base, not the measurement. This is the regression for the
    /// coastal-pad defect: the erosion tile is baked before most payload tiles
    /// are resident, so it must not overwrite a resident measurement.
    #[test]
    fn a_resident_measured_payload_suppresses_the_erosion_refinement() {
        let source = ErodedTerrainSource::new(
            Arc::new(PartlyMeasuredBase {
                coarse_m: 100.0,
                measured_m: 5.0,
            }),
            cfg(),
        );

        assert_eq!(source.height_m(10.0, 20.0), 5.0);
        assert_eq!(source.mesh_height_m(10.0, 20.0, 12), 5.0);

        // Outside the measured area the eroded field still applies.
        let coarse = source.height_m(-10.0, 20.0);
        assert!(
            (coarse - 100.0).abs() < 1.0,
            "erosion must still refine the coarse base, got {coarse}"
        );
    }

    /// The erosion raster is simulated from an immutable bake base, not from
    /// the sampling overlay. Two sources whose payload overlays differ (and
    /// whose coarse fallbacks would differ) must produce the same surrounding
    /// field, while each still returns its own resident measurement.
    #[test]
    fn erosion_bakes_from_the_stable_base_not_the_sampling_overlay() {
        let stable: Arc<dyn TerrainSource> = Arc::new(base());
        let first = ErodedTerrainSource::with_store_over_bake_base(
            Arc::new(PartlyMeasuredBase {
                coarse_m: 100.0,
                measured_m: 5.0,
            }),
            Arc::clone(&stable),
            cfg(),
            None,
        );
        let second = ErodedTerrainSource::with_store_over_bake_base(
            Arc::new(PartlyMeasuredBase {
                coarse_m: 300.0,
                measured_m: 60.0,
            }),
            Arc::clone(&stable),
            cfg(),
            None,
        );

        for (latitude_deg, longitude_deg) in [(-10.0, 20.0), (-20.0, 30.0), (-5.0, -40.0)] {
            assert_eq!(
                first.height_m(latitude_deg, longitude_deg),
                second.height_m(latitude_deg, longitude_deg),
                "the field outside the payload must not depend on the overlay"
            );
            assert_eq!(
                first.moisture(latitude_deg, longitude_deg),
                second.moisture(latitude_deg, longitude_deg),
                "moisture comes from the baked raster, not the overlay"
            );
            assert_eq!(
                first.flow(latitude_deg, longitude_deg),
                second.flow(latitude_deg, longitude_deg),
                "flow comes from the baked raster, not the overlay"
            );
        }

        // Each source still prefers its own resident measurement.
        assert_eq!(first.height_m(10.0, 20.0), 5.0);
        assert_eq!(second.height_m(10.0, 20.0), 60.0);
    }

    #[test]
    fn mesh_height_fades_erosion_only_for_coarse_lods() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        let latitude_deg = 28.5;
        let longitude_deg = -80.6;

        let eroded = source.height_m(latitude_deg, longitude_deg);
        let base_m = base().height_m(latitude_deg, longitude_deg);
        for level in [3, 7, 9] {
            assert_eq!(
                source.mesh_height_m(latitude_deg, longitude_deg, level),
                base_m,
                "coarse L{level} renders the preprocessed base"
            );
        }
        assert_eq!(
            source.mesh_height_m(latitude_deg, longitude_deg, 12),
            eroded,
            "fine L12 renders the eroded field"
        );
        // Render LOD never changes collision or physics.
        assert_eq!(source.height_m(latitude_deg, longitude_deg), eroded);
        assert!(source.resident_tile_count() > 0);
    }

    #[test]
    fn thermal_erosion_clamps_steepest_slope_to_talus() {
        // A single steep step (height 1000 over a flat valley) must be reduced
        // toward the talus angle by thermal slump.
        let w = 16;
        let hgt = 16;
        let spacing = 1000.0; // m per cell
        let mut h = vec![0.0f32; w * hgt];
        for y in 0..hgt {
            for x in 0..w {
                h[y * w + x] = if y < 4 { 5000.0 } else { 0.0 };
            }
        }
        let steepest_before = (0..h.len())
            .map(|i| {
                let (x, y) = (i % w, i / w);
                steepest_downhill(x, y, &h, w, hgt)
                    .map(|(_, d)| d as f64 / spacing)
                    .unwrap_or(0.0)
            })
            .fold(0.0f64, f64::max);
        assert!(
            steepest_before > 1.2,
            "setup slope too gentle: {steepest_before}"
        );

        thermal_erode(&mut h, w, hgt, spacing, 1.2, 4);

        let steepest_after = (0..h.len())
            .map(|i| {
                let (x, y) = (i % w, i / w);
                steepest_downhill(x, y, &h, w, hgt)
                    .map(|(_, d)| d as f64 / spacing)
                    .unwrap_or(0.0)
            })
            .fold(0.0f64, f64::max);
        assert!(
            steepest_after < steepest_before,
            "thermal erosion must soften steepest slope: {steepest_after} vs {steepest_before}"
        );
        // Material is conserved.
        let sum: f32 = h.iter().sum();
        assert!(
            (sum - (16 * 4 * 5000) as f32).abs() < 1.0,
            "volume changed: {sum}"
        );
    }

    #[test]
    fn hydraulic_erosion_is_deterministic_and_changes_height() {
        let mut a = {
            let mut h = vec![0.0f32; 32 * 32];
            for y in 0..32 {
                for x in 0..32 {
                    h[y * 32 + x] = ((x as f32 + y as f32) * 60.0) % 6000.0;
                }
            }
            h
        };
        let mut b = a.clone();
        hydraulic_erode(&mut a, 32, 32, 1000.0, 1500, 1234, &cfg());
        hydraulic_erode(&mut b, 32, 32, 1000.0, 1500, 1234, &cfg());
        assert_eq!(a, b, "same seed must produce identical erosion");
        assert_ne!(a, vec![0.0f32; 32 * 32]);
        // At least some cell was eroded or deposited differently from flat.
        assert!(a.iter().any(|&v| v != 0.0));
    }

    #[test]
    fn flow_accumulation_accumulates_downslope() {
        // A simple ramp from (0,0) high to (w-1,*) low: flow must accumulate
        // toward the downhill side.
        let w = 16;
        let hgt = 4;
        let mut h = vec![0.0f32; w * hgt];
        for y in 0..hgt {
            for x in 0..w {
                h[y * w + x] = (w - x) as f32 * 10.0;
            }
        }
        let flow = flow_accumulation(&h, w, hgt);
        // The last column (lowest) must receive more accumulation than the first.
        let last_col: f32 = (0..hgt).map(|y| flow[y * w + (w - 1)]).sum();
        let first_col: f32 = (0..hgt).map(|y| flow[y * w]).sum();
        assert!(last_col > first_col, "flow should accumulate downhill");
    }

    #[test]
    fn depression_fill_raises_a_closed_basin_to_its_rim() {
        // A flat rim at 100 m with a single central pit at 50 m fills to the
        // lowest spill point (the rim).
        let w = 5;
        let hgt = 5;
        let mut h = vec![100.0f32; w * hgt];
        h[idx(2, 2, w)] = 50.0;
        let filled = depression_fill(&h, w, hgt);
        assert_eq!(filled[idx(2, 2, w)], 100.0, "the pit must fill to its rim");
        assert_eq!(filled[idx(0, 0, w)], 100.0, "dry rim stays unchanged");
    }

    #[test]
    fn depression_fill_leaves_a_draining_slope_unchanged() {
        // Every cell drains to the boundary, so nothing ponds.
        let w = 5;
        let hgt = 5;
        let mut h = vec![0.0f32; w * hgt];
        for y in 0..hgt {
            for x in 0..w {
                h[idx(x, y, w)] = (w - x) as f32 * 10.0;
            }
        }
        assert_eq!(depression_fill(&h, w, hgt), h);
    }

    #[test]
    fn erode_tile_water_surface_is_at_least_the_terrain() {
        let tile = erode_tile(&base(), 10.0, 12.0, 20.0, 22.0, &cfg(), 7);
        assert_eq!(tile.water_surface.len(), tile.data.len());
        assert!(tile.water_surface.iter().all(|value| value.is_finite()));
        assert!(
            tile.water_surface
                .iter()
                .zip(tile.data.iter())
                .all(|(surface, height)| *surface >= *height - 1e-3),
            "a filled surface can never sit below the terrain"
        );
    }

    #[test]
    fn lake_depth_is_installed_and_feathered_at_the_edge() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        let mut tile = source.bake_tile_containing(11.0, 21.0);
        for value in tile.water_surface.iter_mut() {
            *value += 30.0;
        }
        source
            .install_baked_tile(tile)
            .expect("a raised water surface is still valid");

        assert!(
            source.lake_depth_m(11.0, 21.0) > 0.0,
            "the tile interior must report standing water"
        );
        assert_eq!(
            source.lake_depth_m(10.0, 21.0),
            0.0,
            "lake depth must feather to zero at the tile boundary"
        );
    }

    #[test]
    fn rivers_carve_below_surroundings() {
        let w = 16;
        let hgt = 16;
        let mut h = vec![1000.0f32; w * hgt];
        let flow = vec![100.0f32; w * hgt];
        let mut moisture = vec![0.2f32; w * hgt];
        carve_rivers(&mut h, &flow, &mut moisture, 50.0, 40.0);
        assert!(
            h.iter().all(|&v| v < 995.0),
            "river cells must be carved below terrain"
        );
        assert!(
            moisture.iter().all(|&m| m > 0.2),
            "rivers must raise moisture"
        );
    }

    #[test]
    fn erode_tile_is_deterministic() {
        let b = base();
        let a = erode_tile(&b, 10.0, 12.0, 20.0, 22.0, &cfg(), 99);
        let c = erode_tile(&b, 10.0, 12.0, 20.0, 22.0, &cfg(), 99);
        assert_eq!(a.data, c.data, "same tile must erode identically");
        assert_eq!(a.flow, c.flow);
        assert_eq!(a.moisture, c.moisture);
    }

    #[test]
    fn eroded_source_is_deterministic_and_feathers_at_tile_edge() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        let interior_a = source.height_m(11.0, 21.0);
        let interior_b = source.height_m(11.0, 21.0);
        assert_eq!(interior_a, interior_b, "queries must be deterministic");
        // Near the tile boundary (tile spans 10..12 lat), the height feathers
        // back to the analytic base (finite).
        let near_edge = source.height_m(10.01, 21.0);
        assert!(near_edge.is_finite());
        // Moisture is normalized.
        let m = source.moisture(11.5, 21.5);
        assert!((0.0..=1.0).contains(&m));
    }

    #[test]
    fn river_strength_bakes_the_same_authoritative_tile_as_other_channels() {
        let source = ErodedTerrainSource::new(
            Arc::new(ProceduralTerrainSource::new(0, 0.0, 0.0, 0)),
            ErosionConfig {
                resolution: 16,
                droplets: 0,
                thermal_iterations: 0,
                river_flow_threshold: 0.5,
                ..cfg()
            },
        );

        let strength = source.river_strength(11.0, 21.0);
        assert!((0.0..=1.0).contains(&strength));
        assert!(
            strength > 0.0,
            "cached flow must become visible as a river channel"
        );
    }

    #[test]
    fn edge_factor_is_zero_at_tile_center_and_one_at_the_boundary() {
        let raster = HeightRaster {
            width: 2,
            height: 2,
            lat_min: 10.0,
            lat_max: 12.0,
            lon_min: 20.0,
            lon_max: 22.0,
            data: vec![0.0; 4],
            moisture: vec![0.0; 4],
            flow: vec![0.0; 4],
            water_surface: vec![0.0; 4],
        };

        assert_eq!(sample(&raster, 11.0, 21.0).1, 0.0);
        assert_eq!(sample(&raster, 10.0, 21.0).1, 1.0);
    }

    #[test]
    fn erosion_weight_only_fades_inside_the_configured_edge_band() {
        assert_eq!(erosion_weight(1.0, 0.12), 0.0);
        assert_eq!(erosion_weight(0.0, 0.12), 1.0);
        // `edge_factor` of 0.5 is one quarter of a tile width from its edge,
        // safely outside a 12%-wide transition band.
        assert_eq!(erosion_weight(0.5, 0.12), 1.0);
        assert!(erosion_weight(0.9, 0.12) > 0.0);
        assert!(erosion_weight(0.9, 0.12) < 1.0);
    }

    #[derive(Debug, Default)]
    struct CountingTerrain {
        height_samples: AtomicUsize,
    }

    impl TerrainSource for CountingTerrain {
        fn height_m(&self, _latitude_deg: f64, _longitude_deg: f64) -> f64 {
            self.height_samples.fetch_add(1, Ordering::Relaxed);
            // Keep the first bake in progress long enough for every worker to
            // observe the shared in-flight entry.
            thread::sleep(Duration::from_millis(1));
            0.0
        }

        fn elevation_bounds_m(&self) -> ElevationBounds {
            ElevationBounds::new(0.0, 0.0)
        }
    }

    #[test]
    fn concurrent_queries_bake_a_tile_once() {
        let base = Arc::new(CountingTerrain::default());
        let source = Arc::new(ErodedTerrainSource::new(
            base.clone(),
            ErosionConfig {
                resolution: 16,
                droplets: 0,
                thermal_iterations: 0,
                ..cfg()
            },
        ));
        let barrier = Arc::new(Barrier::new(8));
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let source = Arc::clone(&source);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    source.prepare_sample(11.0, 21.0);
                    source.height_m(11.0, 21.0)
                })
            })
            .collect();

        let heights: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().expect("erosion worker must complete"))
            .collect();
        assert!(heights.windows(2).all(|pair| pair[0] == pair[1]));
        assert_eq!(base.height_samples.load(Ordering::Relaxed), 16 * 16);
    }

    #[test]
    fn coarse_mesh_preparation_does_not_build_a_tile() {
        let base = Arc::new(CountingTerrain::default());
        let source = ErodedTerrainSource::new(
            base.clone(),
            ErosionConfig {
                resolution: 16,
                droplets: 0,
                thermal_iterations: 0,
                ..cfg()
            },
        );

        source.prepare_mesh_sample(11.0, 21.0, 4);
        assert_eq!(
            base.height_samples.load(Ordering::Relaxed),
            0,
            "coarse mesh preparation must not simulate a tile"
        );
        source.prepare_mesh_sample(11.0, 21.0, 14);
        assert_eq!(
            base.height_samples.load(Ordering::Relaxed),
            16 * 16,
            "near-field preparation still warms the erosion tile"
        );
    }

    #[test]
    fn coarse_patches_do_not_query_lake_depth() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        let mut tile = source.bake_tile_containing(11.0, 21.0);
        for value in tile.water_surface.iter_mut() {
            *value += 30.0;
        }
        source
            .install_baked_tile(tile)
            .expect("a raised water surface is still valid");

        assert!(
            source.mesh_lake_depth_m(11.0, 21.0, 14) > 0.0,
            "near-field water keeps its lake depth"
        );
        assert_eq!(
            source.mesh_lake_depth_m(11.0, 21.0, 4),
            0.0,
            "coarse water must not rebuild the lake raster it cannot show"
        );
    }

    #[test]
    fn coarse_mesh_uses_the_preprocessed_base_not_an_erosion_tile() {
        let base = Arc::new(CountingTerrain::default());
        let source = ErodedTerrainSource::new(
            base.clone(),
            ErosionConfig {
                resolution: 16,
                droplets: 0,
                thermal_iterations: 0,
                ..cfg()
            },
        );

        assert_eq!(source.mesh_height_m(11.0, 21.0, 4), 0.0);
        assert!(
            base.height_samples.load(Ordering::Relaxed) < 8,
            "coarse cover must sample the base, not simulate a 16x16 erosion tile"
        );
    }

    #[test]
    fn fine_mesh_still_uses_the_eroded_surface() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        assert_eq!(
            source.mesh_height_m(11.0, 21.0, 14),
            source.height_m(11.0, 21.0),
            "near-field rendering must keep the authoritative eroded surface"
        );
        // The handoff between the base and the eroded field is monotone and
        // bounded, so refining cannot overshoot either endpoint.
        let coarse = source.mesh_height_m(11.0, 21.0, 9);
        let fine = source.mesh_height_m(11.0, 21.0, 14);
        let mid = source.mesh_height_m(11.0, 21.0, 10);
        assert!(mid >= coarse.min(fine) - 1e-9 && mid <= coarse.max(fine) + 1e-9);
    }

    #[test]
    fn height_m_bakes_an_authoritative_tile_without_prepare_sample() {
        let base = Arc::new(CountingTerrain::default());
        let source = ErodedTerrainSource::new(
            base.clone(),
            ErosionConfig {
                resolution: 16,
                droplets: 0,
                thermal_iterations: 0,
                ..cfg()
            },
        );

        assert_eq!(source.height_m(11.0, 21.0), 0.0);
        assert_eq!(
            base.height_samples.load(Ordering::Relaxed),
            16 * 16,
            "height_m must sample the same erosion tile as prepare_sample"
        );
    }

    #[test]
    fn cached_tiles_are_touched_before_lru_eviction() {
        let source = ErodedTerrainSource::new(
            Arc::new(base()),
            ErosionConfig {
                resolution: 4,
                droplets: 0,
                thermal_iterations: 0,
                cache_max_tiles: 2,
                ..cfg()
            },
        );
        source.prepare_sample(10.5, 20.5);
        source.prepare_sample(10.5, 22.5);
        let _ = source.height_m(10.5, 20.5); // Refresh the first tile.
        source.prepare_sample(10.5, 24.5);

        let cache = source.cache.lock().expect("erosion cache lock");
        assert!(cache.tiles.contains_key(&(10, 5)));
        assert!(!cache.tiles.contains_key(&(11, 5)));
        assert!(cache.tiles.contains_key(&(12, 5)));
    }

    #[test]
    fn terrain_channels_are_cache_history_independent() {
        let source = ErodedTerrainSource::new(
            Arc::new(base()),
            ErosionConfig {
                resolution: 16,
                droplets: 100,
                thermal_iterations: 1,
                cache_max_tiles: 1,
                river_flow_threshold: 0.5,
                ..cfg()
            },
        );
        let coordinate = (11.0, 21.0);
        let before_prepare = (
            source.height_m(coordinate.0, coordinate.1),
            source.moisture(coordinate.0, coordinate.1),
            source.river_strength(coordinate.0, coordinate.1),
        );

        source.prepare_sample(coordinate.0, coordinate.1);
        assert_eq!(
            before_prepare,
            (
                source.height_m(coordinate.0, coordinate.1),
                source.moisture(coordinate.0, coordinate.1),
                source.river_strength(coordinate.0, coordinate.1),
            ),
            "prepare_sample must not change an authoritative terrain result"
        );

        source.prepare_sample(13.0, 23.0); // Evicts the coordinate's only tile.
        assert_eq!(
            before_prepare,
            (
                source.height_m(coordinate.0, coordinate.1),
                source.moisture(coordinate.0, coordinate.1),
                source.river_strength(coordinate.0, coordinate.1),
            ),
            "regenerating an evicted tile must reproduce every terrain channel"
        );
    }

    #[test]
    fn canonical_coordinates_share_tile_keys_and_samples() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());

        assert_eq!(
            ErodedTerrainSource::tile_key(10.5, 21.0, 2.0),
            ErodedTerrainSource::tile_key(10.5, 381.0, 2.0),
            "longitudes separated by a full turn must share a tile"
        );
        assert_eq!(
            ErodedTerrainSource::tile_key(100.0, 20.0, 2.0),
            ErodedTerrainSource::tile_key(80.0, -160.0, 2.0),
            "coordinates reflected across the north pole must share a tile"
        );

        for ((latitude_a, longitude_a), (latitude_b, longitude_b)) in [
            ((10.5, 21.0), (10.5, 381.0)),
            ((100.0, 20.0), (80.0, -160.0)),
        ] {
            assert_eq!(
                source.height_m(latitude_a, longitude_a),
                source.height_m(latitude_b, longitude_b)
            );
            assert_eq!(
                source.moisture(latitude_a, longitude_a),
                source.moisture(latitude_b, longitude_b)
            );
            assert_eq!(
                source.river_strength(latitude_a, longitude_a),
                source.river_strength(latitude_b, longitude_b)
            );
        }
    }

    #[test]
    fn erosion_config_rejects_non_physical_values_at_source_construction() {
        for invalid in [
            ErosionConfig {
                tile_deg: f64::NAN,
                ..cfg()
            },
            ErosionConfig {
                resolution: 1,
                ..cfg()
            },
            ErosionConfig {
                droplet_evaporation: 1.1,
                ..cfg()
            },
            ErosionConfig {
                river_flow_threshold: 0.0,
                ..cfg()
            },
            ErosionConfig {
                edge_feather: 0.6,
                ..cfg()
            },
            ErosionConfig {
                cache_max_tiles: 0,
                ..cfg()
            },
        ] {
            assert!(std::panic::catch_unwind(|| ErodedTerrainSource::new(
                Arc::new(base()),
                invalid
            ))
            .is_err());
        }
    }

    #[test]
    fn hydraulic_erosion_only_deposits_material_removed_above_the_floor() {
        let mut heights = vec![-7_999.9f32, -8_000.0];
        let initial_total: f32 = heights.iter().sum();
        let config = ErosionConfig {
            droplet_inertia: 1.0,
            droplet_capacity: 10.0,
            droplet_erosion: 0.3,
            droplet_evaporation: 0.0,
            ..cfg()
        };
        let seed = (1..)
            .find(|&candidate| Rng::new(candidate).usize(2) == 0)
            .expect("a deterministic seed must select the uphill cell");

        hydraulic_erode(&mut heights, 2, 1, 1.0, 1, seed, &config);
        let final_total: f32 = heights.iter().sum();
        assert!(
            (final_total - initial_total).abs() < 0.001,
            "the floor must not create sediment: {initial_total} -> {final_total}"
        );
        assert!(heights.iter().all(|height| *height >= -8_000.0));
    }

    #[test]
    fn d8_uses_distance_aware_and_latitude_aware_slopes() {
        let mut heights = vec![20.0f32; 3 * 3];
        heights[idx(1, 1, 3)] = 10.0;
        heights[idx(2, 1, 3)] = 1.0; // Raw drop 9 over 10 m.
        heights[idx(2, 2, 3)] = 0.0; // Raw drop 10 over sqrt(200) m.
        let uniform = GridSpacing::uniform(10.0, 3);
        assert_eq!(
            steepest_downhill_with_spacing(1, 1, &heights, 3, 3, &uniform)
                .map(|(index, _, _)| index),
            Some(idx(2, 1, 3)),
            "D8 must select the steeper cardinal slope over the lower diagonal"
        );

        let polar = GridSpacing::from_tile(88.0, 90.0, 0.0, 2.0, 3);
        assert!(polar.east_west_m[1] < polar.north_south_m);
        heights.fill(20.0);
        heights[idx(1, 1, 3)] = 10.0;
        heights[idx(2, 1, 3)] = 9.0; // Small drop over the short polar east-west cell.
        heights[idx(1, 2, 3)] = 0.0; // Larger drop over one latitude cell.
        assert_eq!(
            steepest_downhill_with_spacing(1, 1, &heights, 3, 3, &polar).map(|(index, _, _)| index),
            Some(idx(2, 1, 3)),
            "D8 must account for the latitude-dependent east-west cell width"
        );
    }

    #[test]
    fn adjacent_independent_tiles_meet_at_the_shared_boundary() {
        let source_base = base();
        let config = cfg();
        let west = erode_tile(&source_base, 10.0, 12.0, 20.0, 22.0, &config, 1);
        let east = erode_tile(&source_base, 10.0, 12.0, 22.0, 24.0, &config, 2);
        let boundary = (11.0, 22.0);
        let base_height = source_base.height_m(boundary.0, boundary.1);

        let (west_height, west_edge) = sample(&west, boundary.0, boundary.1);
        let (east_height, east_edge) = sample(&east, boundary.0, boundary.1);
        let west_blend = base_height
            + (west_height - base_height) * erosion_weight(west_edge, config.edge_feather);
        let east_blend = base_height
            + (east_height - base_height) * erosion_weight(east_edge, config.edge_feather);

        assert_eq!(west_blend, base_height, "the edge must fade to base");
        assert_eq!(east_blend, base_height, "the edge must fade to base");
        assert_eq!(west_blend, east_blend, "independent tiles must not seam");

        // The feather must not touch the tile interior.
        let (_, center_edge) = sample(&west, 11.0, 21.0);
        assert_eq!(erosion_weight(center_edge, config.edge_feather), 1.0);
    }

    #[test]
    fn resident_tile_count_never_exceeds_the_cache_limit() {
        let source = ErodedTerrainSource::new(
            Arc::new(base()),
            ErosionConfig {
                resolution: 4,
                droplets: 0,
                thermal_iterations: 0,
                cache_max_tiles: 2,
                ..cfg()
            },
        );
        for step in 0..6 {
            source.prepare_sample(10.5, 20.5 + step as f64 * 2.0);
            assert!(
                source.resident_tile_count() <= 2,
                "resident tiles must stay bounded by cache_max_tiles"
            );
        }
    }

    #[test]
    fn mesh_and_collision_heights_agree_on_the_eroded_surface() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        for (latitude_deg, longitude_deg) in [(11.0, 21.0), (-12.5, 140.25), (48.85, 2.35)] {
            assert_eq!(
                source.mesh_height_m(latitude_deg, longitude_deg, 12),
                source.height_m(latitude_deg, longitude_deg),
                "rendered patch geometry must match the collision surface"
            );
        }
    }

    #[test]
    fn shared_patch_edges_compute_identical_mesh_heights() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());
        // A matching geographic sample must resolve identically at any patch
        // level, so adjacent patches at equal or different LOD cannot crack.
        for (latitude_deg, longitude_deg) in [(10.0, 22.0), (11.0, 20.0), (-33.5, 151.25)] {
            assert_eq!(
                source.mesh_height_m(latitude_deg, longitude_deg, 4),
                source.mesh_height_m(latitude_deg, longitude_deg, 9)
            );
        }
    }

    #[test]
    fn preprocessed_store_serves_a_tile_without_rebaking() {
        let mut root = std::env::temp_dir();
        root.push(format!(
            "cosmic_erosion_source_store_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let bake_cfg = ErosionConfig {
            resolution: 16,
            droplets: 0,
            thermal_iterations: 0,
            ..cfg()
        };
        let store = Arc::new(
            ErosionTileStore::open(&root, bake_cfg.bake_signature("test")).expect("open store"),
        );

        // First source bakes and writes the tile to the store.
        let first = ErodedTerrainSource::with_store(
            Arc::new(CountingTerrain::default()),
            bake_cfg.clone(),
            Some(Arc::clone(&store)),
        );
        let first_height = first.height_m(11.0, 21.0);
        assert!(store.contains(10, 5), "the bake must persist a tile");

        // A second source sharing the store loads the tile instead of baking:
        // it only samples the base four times for the probe, not res^2 times.
        let counting = Arc::new(CountingTerrain::default());
        let second = ErodedTerrainSource::with_store(
            Arc::clone(&counting) as Arc<dyn TerrainSource>,
            bake_cfg,
            Some(store),
        );
        assert_eq!(second.height_m(11.0, 21.0), first_height);
        assert_eq!(
            counting.height_samples.load(Ordering::Relaxed),
            PROBE_LEN,
            "a store hit must not re-run the tile bake"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn store_is_invalidated_when_the_quality_changes() {
        let mut root = std::env::temp_dir();
        root.push(format!(
            "cosmic_erosion_source_quality_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let low = ErosionConfig {
            resolution: 16,
            droplets: 0,
            thermal_iterations: 0,
            ..cfg()
        };
        let high = ErosionConfig {
            resolution: 32,
            ..low.clone()
        };
        let low_store =
            Arc::new(ErosionTileStore::open(&root, low.bake_signature("test")).expect("open"));
        let source =
            ErodedTerrainSource::with_store(Arc::new(base()), low.clone(), Some(low_store));
        let _ = source.height_m(11.0, 21.0);

        // A different quality resolves to a different signature and store root
        // namespace, so it cannot read the low-quality tile.
        let high_store =
            Arc::new(ErosionTileStore::open(&root, high.bake_signature("test")).expect("open"));
        assert!(!high_store.contains(10, 5));
        assert_ne!(low.bake_signature("test"), high.bake_signature("test"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn baked_tile_matches_runtime_bake_for_every_channel() {
        let baked = ErodedTerrainSource::new(Arc::new(base()), cfg());
        let runtime = ErodedTerrainSource::new(Arc::new(base()), cfg());
        let raster = baked.bake_tile_containing(11.0, 21.0);
        baked
            .install_baked_tile(raster)
            .expect("a freshly baked tile is valid");

        for (latitude_deg, longitude_deg) in [(11.0, 21.0), (10.5, 20.5), (11.9, 21.9)] {
            assert_eq!(
                baked.height_m(latitude_deg, longitude_deg),
                runtime.height_m(latitude_deg, longitude_deg)
            );
            assert_eq!(
                baked.moisture(latitude_deg, longitude_deg),
                runtime.moisture(latitude_deg, longitude_deg)
            );
            assert_eq!(
                baked.river_strength(latitude_deg, longitude_deg),
                runtime.river_strength(latitude_deg, longitude_deg)
            );
        }
    }

    #[test]
    fn install_baked_tile_rejects_malformed_payloads() {
        let source = ErodedTerrainSource::new(Arc::new(base()), cfg());

        let mut wet = source.bake_tile_containing(11.0, 21.0);
        wet.moisture[0] = 1.5;
        assert!(source.install_baked_tile(wet).is_err());

        let mut misaligned = source.bake_tile_containing(11.0, 21.0);
        misaligned.lat_max += 1.0;
        assert!(source.install_baked_tile(misaligned).is_err());
    }

    #[test]
    fn non_finite_terrain_query_coordinates_do_not_panic() {
        let source = ErodedTerrainSource::new(
            Arc::new(ProceduralTerrainSource::new(0, 0.0, 0.0, 0)),
            ErosionConfig {
                resolution: 8,
                droplets: 0,
                thermal_iterations: 0,
                ..cfg()
            },
        );
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(source.height_m(bad, 0.0).is_finite());
            assert!(source.height_m(0.0, bad).is_finite());
            assert!(source.mesh_height_m(bad, bad, 14).is_finite());
            assert!(source.moisture(bad, 0.0).is_finite());
            assert!(source.river_strength(0.0, bad).is_finite());
            assert!(source.flow(bad, bad).is_finite());
            assert!(source.lake_depth_m(bad, 0.0).is_finite());
            assert!(source.overview_height_m(bad, 0.0).is_finite());
            assert!(source.zone_lat(bad).is_finite());
        }
    }

    #[test]
    fn hydrology_signals_are_normalized_and_channels_are_wetter() {
        let source = ErodedTerrainSource::new(
            Arc::new(ProceduralTerrainSource::new(0, 0.0, 0.0, 0)),
            ErosionConfig {
                resolution: 16,
                droplets: 0,
                thermal_iterations: 0,
                river_flow_threshold: 0.5,
                ..cfg()
            },
        );
        let base_moisture = source.base.moisture(11.0, 21.0);
        let mut channel_seen = false;
        for lat_step in 0..16 {
            for lon_step in 0..16 {
                let latitude_deg = 11.0 + lat_step as f64 * 0.05;
                let longitude_deg = 21.0 + lon_step as f64 * 0.05;
                let moisture = source.moisture(latitude_deg, longitude_deg);
                let river = source.river_strength(latitude_deg, longitude_deg);
                assert!((0.0..=1.0).contains(&moisture), "moisture out of range");
                assert!((0.0..=1.0).contains(&river), "river strength out of range");
                channel_seen |= river > 0.0;
            }
        }
        assert!(channel_seen, "a carved channel must read as a river");
        assert!(
            source.moisture(11.0, 21.0) > base_moisture,
            "a carved channel must be wetter than the base surface"
        );
    }
}
