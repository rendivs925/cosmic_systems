//! Feature-gated, deterministic cube-sphere DEM terrain authority.
//!
//! The on-disk format stores signed meter elevations in the [`TerrainSource`]
//! height frame; Earth packages use WGS 84 ellipsoidal heights plus a geoid
//! model for sea level. It is intentionally small and std-only:
//! a fixed header followed by six row-major `i16` faces in [`CubeFace::ALL`]
//! order. Runtime loading is explicit and performs no network or background IO.

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use crate::domain::math::DVec3;

use crate::domain::services::cube_sphere::{
    face_uv, face_uv_to_direction, CubeFace, PatchGeometricError, TerrainPatch,
};
use crate::domain::services::geoid::{GeoidError, GeoidModel};
use crate::domain::services::global_raster::GlobalRasterSpec;
use crate::domain::services::reference_frames::{
    body_fixed_to_terrain_lat_lon, ellipsoid_mean_sphere_offset_bounds_m,
    ellipsoid_mean_sphere_offset_m, wgs84_mean_sphere_offset_bounds_m, wgs84_mean_sphere_offset_m,
};
use crate::domain::services::terrain_source::{ElevationBounds, TerrainSource};

/// Magic bytes for the versioned cube-sphere DEM format.
pub const DEM_MAGIC: [u8; 8] = *b"CSDEM\0\0\0";
/// The format version that persists the precomputed patch metadata pyramid.
pub const DEM_FORMAT_VERSION: u32 = 2;
const LEGACY_DEM_FORMAT_VERSION: u32 = 1;
/// ETOPO1's global raw-grid dimensions, including both longitude seam columns.
pub const ETOPO1_COLUMNS: usize = 21_601;
pub const ETOPO1_ROWS: usize = 10_801;
/// LOLA LDEM_16's global pixel-registered grid dimensions.
pub const LOLA_LDEM16_COLUMNS: usize = 5_760;
pub const LOLA_LDEM16_ROWS: usize = 2_880;
/// LOLA LDEM_128's global pixel-registered grid dimensions.
pub const LOLA_LDEM128_COLUMNS: usize = 46_080;
pub const LOLA_LDEM128_ROWS: usize = 23_040;
/// MOLA MEGR's global pixel-registered mean-radius grid dimensions at 32
/// pixels per degree.
pub const MOLA_MEGR32_COLUMNS: usize = 11_520;
pub const MOLA_MEGR32_ROWS: usize = 5_760;
/// MOLA MEGR's global pixel-registered mean-radius grid dimensions at 64
/// pixels per degree.
pub const MOLA_MEGR64_COLUMNS: usize = 23_040;
pub const MOLA_MEGR64_ROWS: usize = 11_520;

const MOLA_MEGR32_RADIUS_OFFSET_M: f64 = 3_396_000.0;

const HEADER_BYTES: usize = 24;
const FACE_COUNT: usize = 6;
const HEIGHT_BYTES: usize = std::mem::size_of::<i16>();
/// Bound startup metadata work and memory while still giving the 2048-sample
/// Earth DEM 256x256 geographic error regions per cube face.
const MAX_METADATA_LEVEL: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DemPatchMetadata {
    min_m: i16,
    max_m: i16,
}

impl DemPatchMetadata {
    fn elevation_bounds_m(self) -> ElevationBounds {
        ElevationBounds::new(f64::from(self.min_m), f64::from(self.max_m))
    }

    fn geometric_error(self) -> PatchGeometricError {
        let bounds = self.elevation_bounds_m();
        PatchGeometricError::from_elevation_bounds(bounds.min_m, bounds.max_m)
    }

    fn combine(self, other: Self) -> Self {
        Self {
            min_m: self.min_m.min(other.min_m),
            max_m: self.max_m.max(other.max_m),
        }
    }
}

/// Read-only aggregate DEM ranges in the existing cube-sphere hierarchy.
/// Levels deeper than `max_level` inherit their nearest indexed ancestor, which
/// remains conservative without inventing detail beyond the source raster.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DemMetadataPyramid {
    levels: Vec<Vec<DemPatchMetadata>>,
}

impl DemMetadataPyramid {
    fn build(resolution: u32, heights_m: &[i16]) -> Self {
        let max_level = metadata_max_level(resolution);
        let mut levels = (0..=max_level).map(|_| Vec::new()).collect::<Vec<_>>();
        let leaf_width = 1usize << max_level;
        let mut leaves = Vec::with_capacity(FACE_COUNT * leaf_width * leaf_width);
        for face in CubeFace::ALL {
            for tile_y in 0..leaf_width {
                for tile_x in 0..leaf_width {
                    leaves.push(sample_patch_bounds(
                        heights_m,
                        resolution as usize,
                        face,
                        max_level,
                        tile_x,
                        tile_y,
                    ));
                }
            }
        }
        levels[max_level as usize] = leaves;

        for level in (0..max_level).rev() {
            let width = 1usize << level;
            let child_width = width * 2;
            let children = &levels[level as usize + 1];
            let mut parents = Vec::with_capacity(FACE_COUNT * width * width);
            for face_index in 0..FACE_COUNT {
                for tile_y in 0..width {
                    for tile_x in 0..width {
                        let child = |x: usize, y: usize| {
                            children[face_index * child_width * child_width + y * child_width + x]
                        };
                        let x = tile_x * 2;
                        let y = tile_y * 2;
                        parents.push(
                            child(x, y)
                                .combine(child(x + 1, y))
                                .combine(child(x, y + 1))
                                .combine(child(x + 1, y + 1)),
                        );
                    }
                }
            }
            levels[level as usize] = parents;
        }

        Self { levels }
    }

    fn metadata_for(&self, patch: &TerrainPatch) -> DemPatchMetadata {
        let face_index = cube_face_index(patch.face);
        let tile_limit = 1u64.checked_shl(patch.level).unwrap_or(u64::MAX);
        if u64::from(patch.tile_x) >= tile_limit || u64::from(patch.tile_y) >= tile_limit {
            // An out-of-range tile sheet has no local metadata; the whole cube
            // face is the conservative enclosing bound.
            return self.levels[0][face_index];
        }
        let level = patch.level.min(self.levels.len() as u32 - 1);
        let shift = patch.level - level;
        let width = 1usize << level;
        let tile_x = patch.tile_x.checked_shr(shift).unwrap_or(0) as usize;
        let tile_y = patch.tile_y.checked_shr(shift).unwrap_or(0) as usize;
        self.levels[level as usize][face_index * width * width + tile_y * width + tile_x]
    }

    fn global_bounds(&self) -> ElevationBounds {
        CubeFace::ALL
            .into_iter()
            .map(|face| self.metadata_for(&TerrainPatch::root(face)))
            .reduce(DemPatchMetadata::combine)
            .expect("cube-sphere DEM has six root faces")
            .elevation_bounds_m()
    }

    fn byte_len(resolution: u32) -> Result<usize, DemError> {
        Self::record_count(resolution)?
            .checked_mul(4)
            .ok_or_else(|| {
                DemError::InvalidFormat("metadata payload byte count overflows usize".into())
            })
    }

    fn record_count(resolution: u32) -> Result<usize, DemError> {
        let max_level = metadata_max_level(resolution);
        (0..=max_level).try_fold(0usize, |total, level| {
            let width = 1usize << level;
            let records = FACE_COUNT
                .checked_mul(width)
                .and_then(|value| value.checked_mul(width))
                .ok_or_else(|| {
                    DemError::InvalidFormat("metadata record count overflows usize".into())
                })?;
            total.checked_add(records).ok_or_else(|| {
                DemError::InvalidFormat("metadata record count overflows usize".into())
            })
        })
    }

    fn from_bytes(resolution: u32, bytes: &[u8]) -> Result<Self, DemError> {
        let expected_bytes = Self::byte_len(resolution)?;
        if bytes.len() != expected_bytes {
            return Err(DemError::InvalidFormat(format!(
                "expected {expected_bytes} metadata bytes, found {}",
                bytes.len()
            )));
        }
        let max_level = metadata_max_level(resolution);
        let mut offset = 0;
        let mut levels = Vec::with_capacity(max_level as usize + 1);
        for level in 0..=max_level {
            let width = 1usize << level;
            let records = FACE_COUNT * width * width;
            let mut metadata = Vec::with_capacity(records);
            for _ in 0..records {
                metadata.push(DemPatchMetadata {
                    min_m: i16::from_le_bytes([bytes[offset], bytes[offset + 1]]),
                    max_m: i16::from_le_bytes([bytes[offset + 2], bytes[offset + 3]]),
                });
                offset += 4;
            }
            levels.push(metadata);
        }
        Ok(Self { levels })
    }

    fn append_bytes(&self, bytes: &mut Vec<u8>) {
        for level in &self.levels {
            for metadata in level {
                bytes.extend_from_slice(&metadata.min_m.to_le_bytes());
                bytes.extend_from_slice(&metadata.max_m.to_le_bytes());
            }
        }
    }
}

/// Failures while loading, validating, or converting a cube-sphere DEM.
#[derive(Debug)]
pub enum DemError {
    Io(std::io::Error),
    InvalidFormat(String),
    Geoid(GeoidError),
}

impl Display for DemError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "DEM I/O error: {error}"),
            Self::InvalidFormat(message) => write!(formatter, "invalid DEM format: {message}"),
            Self::Geoid(error) => write!(formatter, "DEM geoid error: {error}"),
        }
    }
}

impl Error for DemError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::InvalidFormat(_) => None,
            Self::Geoid(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for DemError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<GeoidError> for DemError {
    fn from(error: GeoidError) -> Self {
        Self::Geoid(error)
    }
}

/// Decoded cube-sphere DEM data. Each face has `resolution * resolution`
/// row-major signed-meter samples, indexed as `v * resolution + u`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CubeSphereDem {
    resolution: u32,
    heights_m: Vec<i16>,
    metadata: DemMetadataPyramid,
}

impl CubeSphereDem {
    pub fn new(resolution: u32, heights_m: Vec<i16>) -> Result<Self, DemError> {
        let expected_samples = expected_samples(resolution)?;
        if heights_m.len() != expected_samples {
            return Err(DemError::InvalidFormat(format!(
                "expected {expected_samples} height samples for resolution {resolution}, found {}",
                heights_m.len()
            )));
        }
        Ok(Self {
            resolution,
            metadata: DemMetadataPyramid::build(resolution, &heights_m),
            heights_m,
        })
    }

    pub const fn resolution(&self) -> u32 {
        self.resolution
    }

    /// Decode the versioned format from a complete byte buffer.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DemError> {
        if bytes.len() < HEADER_BYTES {
            return Err(DemError::InvalidFormat(
                "file is shorter than the header".into(),
            ));
        }
        if bytes[0..8] != DEM_MAGIC {
            return Err(DemError::InvalidFormat("unexpected magic bytes".into()));
        }
        let version = read_u32(bytes, 8)?;
        if version != DEM_FORMAT_VERSION {
            return Err(DemError::InvalidFormat(format!(
                "unsupported version {version}; expected preprocessed version {DEM_FORMAT_VERSION}"
            )));
        }
        let resolution = read_u32(bytes, 12)?;
        let face_count = read_u32(bytes, 16)?;
        let sample_bytes = read_u32(bytes, 20)?;
        if face_count != FACE_COUNT as u32 {
            return Err(DemError::InvalidFormat(format!(
                "expected {FACE_COUNT} faces in CubeFace order, found {face_count}"
            )));
        }
        if sample_bytes != HEIGHT_BYTES as u32 {
            return Err(DemError::InvalidFormat(format!(
                "expected {HEIGHT_BYTES}-byte signed elevations, found {sample_bytes}"
            )));
        }

        let sample_count = expected_samples(resolution)?;
        let payload_bytes = sample_count.checked_mul(HEIGHT_BYTES).ok_or_else(|| {
            DemError::InvalidFormat("height payload byte count overflows usize".into())
        })?;
        let metadata_bytes = DemMetadataPyramid::byte_len(resolution)?;
        let expected_bytes = HEADER_BYTES
            .checked_add(payload_bytes)
            .and_then(|bytes| bytes.checked_add(metadata_bytes))
            .ok_or_else(|| DemError::InvalidFormat("DEM byte count overflows usize".into()))?;
        if bytes.len() != expected_bytes {
            return Err(DemError::InvalidFormat(format!(
                "expected {expected_bytes} bytes, found {}",
                bytes.len()
            )));
        }

        let payload_end = HEADER_BYTES + payload_bytes;
        let (samples, remainder) = bytes[HEADER_BYTES..payload_end].as_chunks::<HEIGHT_BYTES>();
        debug_assert!(remainder.is_empty());
        let heights_m = samples
            .iter()
            .map(|sample| i16::from_le_bytes(*sample))
            .collect();
        let metadata = DemMetadataPyramid::from_bytes(resolution, &bytes[payload_end..])?;
        Ok(Self {
            resolution,
            heights_m,
            metadata,
        })
    }

    /// Encode the stable versioned format.
    pub fn to_bytes(&self) -> Vec<u8> {
        let metadata_bytes = DemMetadataPyramid::byte_len(self.resolution)
            .expect("validated DEM resolution has a representable metadata payload");
        let mut bytes =
            Vec::with_capacity(HEADER_BYTES + self.heights_m.len() * HEIGHT_BYTES + metadata_bytes);
        bytes.extend_from_slice(&DEM_MAGIC);
        bytes.extend_from_slice(&DEM_FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&self.resolution.to_le_bytes());
        bytes.extend_from_slice(&(FACE_COUNT as u32).to_le_bytes());
        bytes.extend_from_slice(&(HEIGHT_BYTES as u32).to_le_bytes());
        for height_m in &self.heights_m {
            bytes.extend_from_slice(&height_m.to_le_bytes());
        }
        self.metadata.append_bytes(&mut bytes);
        bytes
    }

    pub fn read_path(path: impl AsRef<Path>) -> Result<Self, DemError> {
        Self::from_bytes(&fs::read(path)?)
    }

    pub fn write_path(&self, path: impl AsRef<Path>) -> Result<(), DemError> {
        fs::write(path, self.to_bytes())?;
        Ok(())
    }

    /// Upgrade a legacy v1 package offline. The runtime reader deliberately
    /// rejects v1 because rebuilding immutable metadata belongs in asset
    /// preparation, not application startup.
    pub fn upgrade_legacy_v1_path(
        input_path: impl AsRef<Path>,
        output_path: impl AsRef<Path>,
    ) -> Result<(), DemError> {
        let bytes = fs::read(input_path)?;
        Self::from_legacy_v1_bytes(&bytes)?.write_path(output_path)
    }

    fn from_legacy_v1_bytes(bytes: &[u8]) -> Result<Self, DemError> {
        if bytes.len() < HEADER_BYTES {
            return Err(DemError::InvalidFormat(
                "legacy file is shorter than the header".into(),
            ));
        }
        if bytes[0..8] != DEM_MAGIC || read_u32(bytes, 8)? != LEGACY_DEM_FORMAT_VERSION {
            return Err(DemError::InvalidFormat(
                "expected a legacy version 1 CSDEM package".into(),
            ));
        }
        let resolution = read_u32(bytes, 12)?;
        if read_u32(bytes, 16)? != FACE_COUNT as u32 || read_u32(bytes, 20)? != HEIGHT_BYTES as u32
        {
            return Err(DemError::InvalidFormat("invalid legacy DEM header".into()));
        }
        let payload_bytes = expected_samples(resolution)?
            .checked_mul(HEIGHT_BYTES)
            .ok_or_else(|| {
                DemError::InvalidFormat("height payload byte count overflows usize".into())
            })?;
        if bytes.len() != HEADER_BYTES + payload_bytes {
            return Err(DemError::InvalidFormat(
                "invalid legacy DEM payload length".into(),
            ));
        }
        let (samples, remainder) = bytes[HEADER_BYTES..].as_chunks::<HEIGHT_BYTES>();
        debug_assert!(remainder.is_empty());
        Self::new(
            resolution,
            samples
                .iter()
                .map(|sample| i16::from_le_bytes(*sample))
                .collect(),
        )
    }

    /// Bilinearly sample signed metres at a face-UV coordinate, clamping `u` and
    /// `v` to `[0, 1]`. This is the authoritative face-grid accessor shared by
    /// runtime sampling, collision, and the offline elevation tile converter.
    pub fn sample_face_m(&self, face: CubeFace, u: f64, v: f64) -> f64 {
        let resolution = self.resolution as usize;
        let coordinate = |value: f64| value.clamp(0.0, 1.0) * (resolution - 1) as f64;
        let x = coordinate(u);
        let y = coordinate(v);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(resolution - 1);
        let y1 = (y0 + 1).min(resolution - 1);
        let tx = x - x0 as f64;
        let ty = y - y0 as f64;
        let face_offset = cube_face_index(face) * resolution * resolution;
        let height = |column, row| self.heights_m[face_offset + row * resolution + column] as f64;
        let west = height(x0, y0) + (height(x1, y0) - height(x0, y0)) * tx;
        let east = height(x0, y1) + (height(x1, y1) - height(x0, y1)) * tx;
        west + (east - west) * ty
    }

    fn patch_geometric_error(&self, patch: &TerrainPatch) -> PatchGeometricError {
        self.metadata.metadata_for(patch).geometric_error()
    }

    /// Convert a complete ETOPO1 signed-`i16` little-endian raster into a
    /// cube-sphere DEM. ETOPO1 rows run north to south and its first/last
    /// longitude columns are the same meridian; the shared sampler wraps at
    /// the first column to avoid a duplicated seam.
    pub fn from_etopo1_raw(raw: &[u8], resolution: u32) -> Result<Self, DemError> {
        Self::from_global_raster_raw(raw, GlobalRasterSpec::etopo1(), resolution)
    }

    /// Convert the normalized ETOPO 2022 30 arc-second raster emitted by
    /// `scripts/ingest_etopo2022.py` into a cube-sphere DEM. Heights are WGS 84
    /// ellipsoid metres, north-to-south, with a periodic longitude span.
    pub fn from_etopo2022_raw(raw: &[u8], resolution: u32) -> Result<Self, DemError> {
        Self::from_global_raster_raw(raw, GlobalRasterSpec::etopo2022_30s(), resolution)
    }

    /// Resample any normalized global equirectangular signed-`i16` raster onto
    /// the cube-sphere. This is the one offline resampling path shared by the
    /// ETOPO1 and ETOPO 2022 converters.
    pub fn from_global_raster_raw(
        raw: &[u8],
        spec: GlobalRasterSpec,
        resolution: u32,
    ) -> Result<Self, DemError> {
        spec.validate().map_err(DemError::InvalidFormat)?;
        let expected_bytes = spec.expected_bytes().ok_or_else(|| {
            DemError::InvalidFormat("global raster byte count overflows usize".into())
        })?;
        if raw.len() != expected_bytes {
            return Err(DemError::InvalidFormat(format!(
                "global raster input must be {expected_bytes} bytes for {}x{} signed i16 LE samples, found {}",
                spec.columns,
                spec.rows,
                raw.len()
            )));
        }

        let samples = expected_samples(resolution)?;
        let mut heights_m = Vec::with_capacity(samples);
        for face in CubeFace::ALL {
            for row in 0..resolution {
                let v = row as f64 / (resolution - 1) as f64;
                for column in 0..resolution {
                    let u = column as f64 / (resolution - 1) as f64;
                    let direction = face_uv_to_direction(face, u, v);
                    let (latitude_deg, longitude_deg) = direction_to_lat_lon(direction);
                    heights_m.push(round_height_m(spec.sample_m(
                        raw,
                        latitude_deg,
                        longitude_deg,
                    ))?);
                }
            }
        }
        Self::new(resolution, heights_m)
    }

    /// Convert the PDS LOLA LDEM_16 signed-`i16` little-endian radius map
    /// into a cube-sphere DEM. Its samples are 0.5-meter offsets above the
    /// 1,737,400-meter ME/PA reference sphere, with north-to-south rows and
    /// east-positive longitudes from zero through 360 degrees.
    pub fn from_lola_ldem_16_raw(raw: &[u8], resolution: u32) -> Result<Self, DemError> {
        Self::from_lola_ldem_raw(
            raw,
            LOLA_LDEM16_COLUMNS,
            LOLA_LDEM16_ROWS,
            "LDEM_16",
            resolution,
        )
    }

    /// Convert a PDS LOLA LDEM_128 signed-`i16` little-endian height map (128
    /// pixels per degree, 236.9 m samples) into the cube-sphere format. The
    /// product shares LDEM_16's 0-360 degree east-positive, north-to-south
    /// pixel registration and 0.5 m height scaling, so the same sampler applies.
    pub fn from_lola_ldem_128_raw(raw: &[u8], resolution: u32) -> Result<Self, DemError> {
        Self::from_lola_ldem_raw(
            raw,
            LOLA_LDEM128_COLUMNS,
            LOLA_LDEM128_ROWS,
            "LDEM_128",
            resolution,
        )
    }

    fn from_lola_ldem_raw(
        raw: &[u8],
        columns: usize,
        rows: usize,
        product: &str,
        resolution: u32,
    ) -> Result<Self, DemError> {
        let expected_bytes = columns
            .checked_mul(rows)
            .and_then(|samples| samples.checked_mul(HEIGHT_BYTES))
            .ok_or_else(|| DemError::InvalidFormat("LOLA LDEM dimensions overflow".into()))?;
        if raw.len() != expected_bytes {
            return Err(DemError::InvalidFormat(format!(
                "LOLA {product} raw input must be {expected_bytes} bytes for {columns}x{rows} signed i16 LE samples, found {}",
                raw.len()
            )));
        }

        let samples = expected_samples(resolution)?;
        let mut heights_m = Vec::with_capacity(samples);
        for face in CubeFace::ALL {
            for row in 0..resolution {
                let v = row as f64 / (resolution - 1) as f64;
                for column in 0..resolution {
                    let u = column as f64 / (resolution - 1) as f64;
                    let direction = face_uv_to_direction(face, u, v);
                    let (latitude_deg, longitude_deg) = direction_to_lat_lon(direction);
                    heights_m.push(
                        sample_lola_ldem_m(raw, columns, rows, latitude_deg, longitude_deg).round()
                            as i16,
                    );
                }
            }
        }
        Self::new(resolution, heights_m)
    }

    /// Convert the PDS MOLA MEGR 32 signed-`i16` big-endian mean-radius map
    /// into elevations above the supplied Mars catalog radius. The map is
    /// pixel-registered with north-to-south rows and east-positive longitudes.
    pub fn from_mola_megr_32_raw(
        raw: &[u8],
        resolution: u32,
        reference_radius_m: f64,
    ) -> Result<Self, DemError> {
        Self::from_mola_megr_raw(
            raw,
            MOLA_MEGR32_COLUMNS,
            MOLA_MEGR32_ROWS,
            resolution,
            reference_radius_m,
            "MEGR 32",
        )
    }

    /// Convert the PDS MOLA MEGR 64 signed-`i16` big-endian global
    /// mean-radius map. The four 180 x 90 degree source tiles must be stitched
    /// into one north-to-south, east-positive raster first; the sample
    /// convention is otherwise identical to MEGR 32.
    pub fn from_mola_megr_64_raw(
        raw: &[u8],
        resolution: u32,
        reference_radius_m: f64,
    ) -> Result<Self, DemError> {
        Self::from_mola_megr_raw(
            raw,
            MOLA_MEGR64_COLUMNS,
            MOLA_MEGR64_ROWS,
            resolution,
            reference_radius_m,
            "MEGR 64",
        )
    }

    fn from_mola_megr_raw(
        raw: &[u8],
        columns: usize,
        rows: usize,
        resolution: u32,
        reference_radius_m: f64,
        product: &str,
    ) -> Result<Self, DemError> {
        if !reference_radius_m.is_finite() || reference_radius_m <= 0.0 {
            return Err(DemError::InvalidFormat(
                "Mars reference radius must be finite and positive".into(),
            ));
        }
        let expected_bytes = columns
            .checked_mul(rows)
            .and_then(|samples| samples.checked_mul(HEIGHT_BYTES))
            .ok_or_else(|| DemError::InvalidFormat("MOLA MEGR dimensions overflow".into()))?;
        if raw.len() != expected_bytes {
            return Err(DemError::InvalidFormat(format!(
                "MOLA {product} raw input must be {expected_bytes} bytes for {columns}x{rows} signed i16 BE samples, found {}",
                raw.len()
            )));
        }

        let samples = expected_samples(resolution)?;
        let mut heights_m = Vec::with_capacity(samples);
        for face in CubeFace::ALL {
            for row in 0..resolution {
                let v = row as f64 / (resolution - 1) as f64;
                for column in 0..resolution {
                    let u = column as f64 / (resolution - 1) as f64;
                    let direction = face_uv_to_direction(face, u, v);
                    let (latitude_deg, longitude_deg) = direction_to_lat_lon(direction);
                    let height_m =
                        sample_mola_megr_radius_m(raw, columns, rows, latitude_deg, longitude_deg)
                            - reference_radius_m;
                    heights_m.push(round_height_m(height_m)?);
                }
            }
        }
        Self::new(resolution, heights_m)
    }
}

/// Vertical datum of a resident DEM.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DemVerticalDatum {
    /// Samples are already radial offsets from the catalog mean radius.
    MeanRadius,
    /// Samples are WGS-84 ellipsoidal heights. Add the latitude-dependent
    /// ellipsoid-to-mean-sphere offset so `mean_radius + height` is the
    /// physical ellipsoid surface.
    Wgs84Ellipsoidal { mean_radius_m: f64 },
    /// Samples are already relative to the catalog mean radius, but the body's
    /// reference surface is an oblate ellipsoid. Add the ellipsoid-to-mean
    /// radius offset so `mean_radius + height` lies on the ellipsoid surface.
    EllipsoidOffset {
        semi_major_axis_m: f64,
        inverse_flattening: f64,
        mean_radius_m: f64,
    },
}

impl DemVerticalDatum {
    fn offset_m(self, latitude_deg: f64) -> f64 {
        if !latitude_deg.is_finite() {
            return 0.0;
        }
        match self {
            Self::MeanRadius => 0.0,
            Self::Wgs84Ellipsoidal { mean_radius_m } => {
                wgs84_mean_sphere_offset_m(latitude_deg, mean_radius_m)
            }
            Self::EllipsoidOffset {
                semi_major_axis_m,
                inverse_flattening,
                mean_radius_m,
            } => ellipsoid_mean_sphere_offset_m(
                latitude_deg,
                semi_major_axis_m,
                inverse_flattening,
                mean_radius_m,
            ),
        }
    }

    fn offset_bounds_m(self) -> (f64, f64) {
        match self {
            Self::MeanRadius => (0.0, 0.0),
            Self::Wgs84Ellipsoidal { mean_radius_m } => {
                wgs84_mean_sphere_offset_bounds_m(mean_radius_m)
            }
            Self::EllipsoidOffset {
                semi_major_axis_m,
                inverse_flattening,
                mean_radius_m,
            } => ellipsoid_mean_sphere_offset_bounds_m(
                semi_major_axis_m,
                inverse_flattening,
                mean_radius_m,
            ),
        }
    }
}

/// A `TerrainSource` backed by an entirely resident, immutable cube-sphere
/// DEM. Sampling never performs file I/O, cache mutation, or fallback lookup.
#[derive(Debug, Clone)]
pub struct DemTerrainSource {
    dem: Arc<CubeSphereDem>,
    /// Local sea-level offset in the same ellipsoidal frame as the DEM. Earth
    /// packages use EGM2008; other bodies leave it at zero.
    geoid: Option<Arc<GeoidModel>>,
    /// Vertical datum of `dem`'s samples.
    datum: DemVerticalDatum,
}

impl DemTerrainSource {
    pub fn from_dem(dem: CubeSphereDem) -> Self {
        Self {
            dem: Arc::new(dem),
            geoid: None,
            datum: DemVerticalDatum::MeanRadius,
        }
    }

    pub fn from_dem_with_geoid(dem: CubeSphereDem, geoid: Arc<GeoidModel>) -> Self {
        Self {
            dem: Arc::new(dem),
            geoid: Some(geoid),
            datum: DemVerticalDatum::MeanRadius,
        }
    }

    /// Build a source whose DEM samples are WGS-84 ellipsoidal heights.
    pub fn from_dem_with_geoid_and_datum(
        dem: CubeSphereDem,
        geoid: Arc<GeoidModel>,
        datum: DemVerticalDatum,
    ) -> Self {
        Self {
            dem: Arc::new(dem),
            geoid: Some(geoid),
            datum,
        }
    }

    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, DemError> {
        Ok(Self::from_dem(CubeSphereDem::read_path(path)?))
    }

    /// Load a DEM with an explicit vertical datum and no geoid model.
    pub fn from_path_with_datum(
        path: impl AsRef<Path>,
        datum: DemVerticalDatum,
    ) -> Result<Self, DemError> {
        Ok(Self {
            dem: Arc::new(CubeSphereDem::read_path(path)?),
            geoid: None,
            datum,
        })
    }

    /// Load a resident DEM together with its geoid model. The geoid is required
    /// for ellipsoidal Earth terrain; loading it here keeps sea-level queries on
    /// the same immutable data as the height field.
    pub fn from_path_with_geoid(
        path: impl AsRef<Path>,
        geoid_path: impl AsRef<Path>,
        geoid_spec: GlobalRasterSpec,
    ) -> Result<Self, DemError> {
        let dem = CubeSphereDem::read_path(path)?;
        let geoid = GeoidModel::from_path(geoid_path, geoid_spec)?;
        Ok(Self::from_dem_with_geoid(dem, Arc::new(geoid)))
    }

    /// Load a WGS-84 ellipsoidal Earth DEM and normalize its heights to the
    /// catalog mean-radius terrain datum at query time.
    pub fn from_path_with_geoid_and_datum(
        path: impl AsRef<Path>,
        geoid_path: impl AsRef<Path>,
        geoid_spec: GlobalRasterSpec,
        mean_radius_m: f64,
    ) -> Result<Self, DemError> {
        let dem = CubeSphereDem::read_path(path)?;
        let geoid = GeoidModel::from_path(geoid_path, geoid_spec)?;
        Ok(Self::from_dem_with_geoid_and_datum(
            dem,
            Arc::new(geoid),
            DemVerticalDatum::Wgs84Ellipsoidal { mean_radius_m },
        ))
    }

    pub fn resolution(&self) -> u32 {
        self.dem.resolution()
    }

    /// Conservative interval of the latitude-dependent datum offset over one
    /// patch. The offset is smooth, so five samples cover it well for LOD error;
    /// use the exact loop over corners plus center and keep the extremes.
    fn patch_datum_offset_range_m(&self, patch: &TerrainPatch) -> Option<(f64, f64)> {
        if self.datum == DemVerticalDatum::MeanRadius {
            return None;
        }
        let (u0, v0, u1, v1) = patch.uv_bounds();
        let samples = [
            (u0, v0),
            (u1, v0),
            (u0, v1),
            (u1, v1),
            ((u0 + u1) * 0.5, (v0 + v1) * 0.5),
        ];
        let mut minimum_m = f64::INFINITY;
        let mut maximum_m = f64::NEG_INFINITY;
        for (u, v) in samples {
            let direction = face_uv_to_direction(patch.face, u, v);
            let (latitude_deg, _) = body_fixed_to_terrain_lat_lon(direction);
            let offset_m = self.datum.offset_m(latitude_deg);
            minimum_m = minimum_m.min(offset_m);
            maximum_m = maximum_m.max(offset_m);
        }
        (maximum_m > minimum_m).then_some((minimum_m, maximum_m))
    }
}

impl TerrainSource for DemTerrainSource {
    fn height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        if !latitude_deg.is_finite() || !longitude_deg.is_finite() {
            return 0.0;
        }
        let latitude_rad = latitude_deg.clamp(-90.0, 90.0).to_radians();
        let longitude_rad = longitude_deg.to_radians();
        let direction = DVec3::new(
            latitude_rad.cos() * longitude_rad.cos(),
            latitude_rad.sin(),
            latitude_rad.cos() * longitude_rad.sin(),
        );
        let (face, u, v) = face_uv(direction);
        self.dem.sample_face_m(face, u, v) + self.datum.offset_m(latitude_deg)
    }

    fn radial_datum_offset_m(&self, latitude_deg: f64, _longitude_deg: f64) -> f64 {
        if !latitude_deg.is_finite() {
            return 0.0;
        }
        self.datum.offset_m(latitude_deg)
    }

    fn elevation_bounds_m(&self) -> ElevationBounds {
        let bounds = self.dem.metadata.global_bounds();
        let (minimum_offset_m, maximum_offset_m) = self.datum.offset_bounds_m();
        ElevationBounds::new(
            bounds.min_m + minimum_offset_m,
            bounds.max_m + maximum_offset_m,
        )
    }

    fn patch_geometric_error(&self, patch: &TerrainPatch) -> PatchGeometricError {
        let base = self.dem.patch_geometric_error(patch);
        let Some((minimum_offset_m, maximum_offset_m)) = self.patch_datum_offset_range_m(patch)
        else {
            return base;
        };
        base.combine(PatchGeometricError::from_elevation_bounds(
            minimum_offset_m,
            maximum_offset_m,
        ))
    }

    fn sea_level_height_m(&self, latitude_deg: f64, longitude_deg: f64) -> f64 {
        if !latitude_deg.is_finite() || !longitude_deg.is_finite() {
            return 0.0;
        }
        let geoid_m = self
            .geoid
            .as_ref()
            .map(|geoid| geoid.undulation_m(latitude_deg, longitude_deg))
            .unwrap_or(0.0);
        geoid_m + self.datum.offset_m(latitude_deg)
    }
}

/// Convert an ETOPO1 raw signed-`i16` little-endian raster into the versioned
/// cube-sphere format. This is an offline tool; it never runs in the simulator.
pub fn convert_etopo1_raw(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    resolution: u32,
) -> Result<(), DemError> {
    let raw = fs::read(input_path)?;
    CubeSphereDem::from_etopo1_raw(&raw, resolution)?.write_path(output_path)
}

/// Convert the normalized ETOPO 2022 30 arc-second WGS 84 raster into the
/// versioned cube-sphere format. This is an offline tool; the simulator never
/// reads source rasters.
pub fn convert_etopo2022_raw(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    resolution: u32,
) -> Result<(), DemError> {
    let raw = fs::read(input_path)?;
    CubeSphereDem::from_etopo2022_raw(&raw, resolution)?.write_path(output_path)
}

/// Convert a PDS LOLA LDEM_16 or LDEM_128 raw height map into the versioned
/// cube-sphere format. The product is inferred from the exact raster size, so
/// a truncated or mislabelled download is rejected instead of baked. This is an
/// offline tool; the simulator never reads source rasters.
pub fn convert_lola_ldem_raw(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    resolution: u32,
) -> Result<(), DemError> {
    let raw = fs::read(input_path)?;
    let ldem16_bytes = LOLA_LDEM16_COLUMNS
        .checked_mul(LOLA_LDEM16_ROWS)
        .and_then(|samples| samples.checked_mul(HEIGHT_BYTES))
        .expect("LDEM_16 byte count fits usize");
    let ldem128_bytes = LOLA_LDEM128_COLUMNS
        .checked_mul(LOLA_LDEM128_ROWS)
        .and_then(|samples| samples.checked_mul(HEIGHT_BYTES))
        .expect("LDEM_128 byte count fits usize");
    let dem = match raw.len() {
        length if length == ldem16_bytes => CubeSphereDem::from_lola_ldem_16_raw(&raw, resolution)?,
        length if length == ldem128_bytes => {
            CubeSphereDem::from_lola_ldem_128_raw(&raw, resolution)?
        }
        length => {
            return Err(DemError::InvalidFormat(format!(
                "LOLA raw input is {length} bytes; expected {ldem16_bytes} (LDEM_16) or {ldem128_bytes} (LDEM_128)"
            )))
        }
    };
    dem.write_path(output_path)
}

/// Convert a PDS MOLA MEGR 32 or MEGR 64 raw radius map into the versioned
/// cube-sphere format. The product is inferred from the exact raster size so a
/// truncated or mislabelled download is rejected instead of baked. This is an
/// offline tool; the simulator never reads source rasters.
pub fn convert_mola_megr_raw(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    resolution: u32,
    reference_radius_m: f64,
) -> Result<(), DemError> {
    let raw = fs::read(input_path)?;
    let meg32_bytes = MOLA_MEGR32_COLUMNS
        .checked_mul(MOLA_MEGR32_ROWS)
        .and_then(|samples| samples.checked_mul(HEIGHT_BYTES))
        .expect("MEGR 32 byte count fits usize");
    let meg64_bytes = MOLA_MEGR64_COLUMNS
        .checked_mul(MOLA_MEGR64_ROWS)
        .and_then(|samples| samples.checked_mul(HEIGHT_BYTES))
        .expect("MEGR 64 byte count fits usize");
    let dem = match raw.len() {
        length if length == meg32_bytes => {
            CubeSphereDem::from_mola_megr_32_raw(&raw, resolution, reference_radius_m)?
        }
        length if length == meg64_bytes => {
            CubeSphereDem::from_mola_megr_64_raw(&raw, resolution, reference_radius_m)?
        }
        length => {
            return Err(DemError::InvalidFormat(format!(
                "MOLA MEGR raw input is {length} bytes; expected {meg32_bytes} (MEGR 32) or {meg64_bytes} (MEGR 64)"
            )))
        }
    };
    dem.write_path(output_path)
}

fn expected_samples(resolution: u32) -> Result<usize, DemError> {
    if resolution < 2 {
        return Err(DemError::InvalidFormat(
            "cube-sphere DEM resolution must be at least 2".into(),
        ));
    }
    let side = usize::try_from(resolution)
        .map_err(|_| DemError::InvalidFormat("resolution does not fit usize".into()))?;
    side.checked_mul(side)
        .and_then(|samples_per_face| samples_per_face.checked_mul(FACE_COUNT))
        .ok_or_else(|| DemError::InvalidFormat("DEM sample count overflows usize".into()))
}

fn metadata_max_level(resolution: u32) -> u32 {
    (resolution - 1).ilog2().min(MAX_METADATA_LEVEL)
}

fn sample_patch_bounds(
    heights_m: &[i16],
    resolution: usize,
    face: CubeFace,
    level: u32,
    tile_x: usize,
    tile_y: usize,
) -> DemPatchMetadata {
    let span = 1usize << level;
    let max_sample = resolution - 1;
    let first_x = tile_x * max_sample / span;
    let first_y = tile_y * max_sample / span;
    let last_x = ((tile_x + 1) * max_sample).div_ceil(span).min(max_sample);
    let last_y = ((tile_y + 1) * max_sample).div_ceil(span).min(max_sample);
    let face_offset = cube_face_index(face) * resolution * resolution;
    let mut metadata = DemPatchMetadata {
        min_m: i16::MAX,
        max_m: i16::MIN,
    };
    for row in first_y..=last_y {
        for column in first_x..=last_x {
            let height_m = heights_m[face_offset + row * resolution + column];
            metadata.min_m = metadata.min_m.min(height_m);
            metadata.max_m = metadata.max_m.max(height_m);
        }
    }
    metadata
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, DemError> {
    let field = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| DemError::InvalidFormat("truncated header field".into()))?;
    Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
}

fn cube_face_index(face: CubeFace) -> usize {
    match face {
        CubeFace::PosX => 0,
        CubeFace::NegX => 1,
        CubeFace::PosY => 2,
        CubeFace::NegY => 3,
        CubeFace::PosZ => 4,
        CubeFace::NegZ => 5,
    }
}

fn direction_to_lat_lon(direction: DVec3) -> (f64, f64) {
    body_fixed_to_terrain_lat_lon(direction)
}

fn sample_lola_ldem_m(
    raw: &[u8],
    columns: usize,
    rows: usize,
    latitude_deg: f64,
    longitude_deg: f64,
) -> f64 {
    let latitude = latitude_deg.clamp(-90.0, 90.0);
    let longitude = longitude_deg.rem_euclid(360.0);
    // LDEM_16 is pixel registered: its 0/360 and +/-90 degree bounds describe
    // cell edges, so shift continuous coordinates to the center-sample index.
    let x = (longitude / 360.0 * columns as f64 - 0.5).rem_euclid(columns as f64);
    let y = ((90.0 - latitude) / 180.0 * rows as f64 - 0.5).clamp(0.0, (rows - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1) % columns;
    let y1 = (y0 + 1).min(rows - 1);
    let tx = x - x.floor();
    let ty = y - y0 as f64;
    let height = |column, row| lola_ldem_height_m(raw, columns, column, row);
    let north = height(x0, y0) + (height(x1, y0) - height(x0, y0)) * tx;
    let south = height(x0, y1) + (height(x1, y1) - height(x0, y1)) * tx;
    north + (south - north) * ty
}

fn lola_ldem_height_m(raw: &[u8], columns: usize, column: usize, row: usize) -> f64 {
    let offset = (row * columns + column) * HEIGHT_BYTES;
    f64::from(i16::from_le_bytes([raw[offset], raw[offset + 1]])) * 0.5
}

fn sample_mola_megr_radius_m(
    raw: &[u8],
    columns: usize,
    rows: usize,
    latitude_deg: f64,
    longitude_deg: f64,
) -> f64 {
    let latitude = latitude_deg.clamp(-90.0, 90.0);
    let longitude = longitude_deg.rem_euclid(360.0);
    let x = (longitude / 360.0 * columns as f64 - 0.5).rem_euclid(columns as f64);
    let y = ((90.0 - latitude) / 180.0 * rows as f64 - 0.5).clamp(0.0, (rows - 1) as f64);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1) % columns;
    let y1 = (y0 + 1).min(rows - 1);
    let tx = x - x.floor();
    let ty = y - y0 as f64;
    let radius = |column, row| mola_megr_radius_m(raw, columns, column, row);
    let north = radius(x0, y0) + (radius(x1, y0) - radius(x0, y0)) * tx;
    let south = radius(x0, y1) + (radius(x1, y1) - radius(x0, y1)) * tx;
    north + (south - north) * ty
}

fn mola_megr_radius_m(raw: &[u8], columns: usize, column: usize, row: usize) -> f64 {
    let offset = (row * columns + column) * HEIGHT_BYTES;
    f64::from(i16::from_be_bytes([raw[offset], raw[offset + 1]])) + MOLA_MEGR32_RADIUS_OFFSET_M
}

fn round_height_m(height_m: f64) -> Result<i16, DemError> {
    let rounded = height_m.round();
    if !rounded.is_finite() || !(f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&rounded) {
        return Err(DemError::InvalidFormat(format!(
            "cube-sphere DEM elevation {height_m} m is outside the signed-meter range"
        )));
    }
    Ok(rounded as i16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::services::terrain_source::SurfaceClass;

    fn face_heights(resolution: u32) -> Vec<i16> {
        CubeFace::ALL
            .into_iter()
            .enumerate()
            .flat_map(|(face_index, _)| {
                std::iter::repeat_n(
                    (face_index as i16 + 1) * 100,
                    (resolution * resolution) as usize,
                )
            })
            .collect()
    }

    #[test]
    fn versioned_dem_round_trips_in_cube_face_order() {
        let dem = CubeSphereDem::new(2, face_heights(2)).expect("valid faces");
        let decoded = CubeSphereDem::from_bytes(&dem.to_bytes()).expect("valid binary");
        assert_eq!(decoded, dem);
        for (index, face) in CubeFace::ALL.into_iter().enumerate() {
            assert_eq!(
                decoded.sample_face_m(face, 0.5, 0.5),
                (index as f64 + 1.0) * 100.0
            );
        }
    }

    #[test]
    fn legacy_packages_upgrade_offline_to_the_preprocessed_format() {
        let dem = CubeSphereDem::new(2, face_heights(2)).expect("valid faces");
        let mut legacy = dem.to_bytes();
        legacy[8..12].copy_from_slice(&LEGACY_DEM_FORMAT_VERSION.to_le_bytes());
        legacy.truncate(HEADER_BYTES + dem.heights_m.len() * HEIGHT_BYTES);

        assert!(matches!(
            CubeSphereDem::from_bytes(&legacy),
            Err(DemError::InvalidFormat(_))
        ));
        assert_eq!(CubeSphereDem::from_legacy_v1_bytes(&legacy).unwrap(), dem);
    }

    #[test]
    fn parser_rejects_unknown_versions_and_invalid_payloads() {
        let dem = CubeSphereDem::new(2, face_heights(2)).expect("valid faces");
        let mut unknown_version = dem.to_bytes();
        unknown_version[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert!(matches!(
            CubeSphereDem::from_bytes(&unknown_version),
            Err(DemError::InvalidFormat(_))
        ));
        assert!(matches!(
            CubeSphereDem::from_bytes(&dem.to_bytes()[..HEADER_BYTES]),
            Err(DemError::InvalidFormat(_))
        ));
    }

    #[test]
    fn dem_sampling_is_bilinear_and_matches_cube_face_authority() {
        let mut heights = face_heights(2);
        heights[0..4].copy_from_slice(&[0, 10, 20, 30]);
        let source =
            DemTerrainSource::from_dem(CubeSphereDem::new(2, heights).expect("valid faces"));
        assert_eq!(source.dem.sample_face_m(CubeFace::PosX, 0.5, 0.5), 15.0);
        assert_eq!(source.height_m(0.0, 0.0), 15.0);
    }

    #[test]
    fn metadata_pyramid_tightens_error_for_local_dem_regions() {
        let resolution = 17;
        let mut heights = vec![0; (resolution * resolution * FACE_COUNT as u32) as usize];
        let face_offset =
            cube_face_index(CubeFace::PosX) * resolution as usize * resolution as usize;
        for row in 0..resolution as usize {
            for column in 0..resolution as usize {
                heights[face_offset + row * resolution as usize + column] =
                    if column < 12 { -200 } else { 1_200 };
            }
        }
        let source = DemTerrainSource::from_dem(CubeSphereDem::new(resolution, heights).unwrap());
        let root = TerrainPatch::root(CubeFace::PosX);
        let west = TerrainPatch {
            face: CubeFace::PosX,
            level: 2,
            tile_x: 0,
            tile_y: 0,
        };
        let east = TerrainPatch { tile_x: 3, ..west };

        assert_eq!(
            source.patch_geometric_error(&root).elevation_range_m,
            1_400.0
        );
        assert_eq!(source.patch_geometric_error(&west).elevation_range_m, 0.0);
        assert_eq!(source.patch_geometric_error(&east).elevation_range_m, 0.0);
    }

    #[test]
    fn out_of_range_patch_geometry_falls_back_to_the_face_bound() {
        let source = DemTerrainSource::from_dem(CubeSphereDem::new(2, face_heights(2)).unwrap());
        let root = TerrainPatch::root(CubeFace::NegZ);
        for invalid in [
            TerrainPatch {
                face: CubeFace::NegZ,
                level: 0,
                tile_x: 1,
                tile_y: 0,
            },
            TerrainPatch {
                face: CubeFace::NegZ,
                level: 0,
                tile_x: 0,
                tile_y: 1,
            },
            TerrainPatch {
                face: CubeFace::NegZ,
                level: 1,
                tile_x: 2,
                tile_y: 0,
            },
            TerrainPatch {
                face: CubeFace::NegZ,
                level: u32::MAX,
                tile_x: u32::MAX,
                tile_y: u32::MAX,
            },
        ] {
            assert_eq!(
                source.patch_geometric_error(&invalid),
                source.patch_geometric_error(&root)
            );
        }
    }

    #[test]
    fn global_bounds_include_every_cube_face() {
        let source = DemTerrainSource::from_dem(CubeSphereDem::new(2, face_heights(2)).unwrap());

        assert_eq!(
            source.elevation_bounds_m(),
            ElevationBounds::new(100.0, 600.0)
        );
    }

    #[test]
    fn deep_patches_inherit_the_nearest_indexed_metadata() {
        let resolution = 17;
        let mut heights = face_heights(resolution);
        let face_offset =
            cube_face_index(CubeFace::PosX) * resolution as usize * resolution as usize;
        heights[face_offset] = -400;
        heights[face_offset + 1] = 900;
        let source = DemTerrainSource::from_dem(CubeSphereDem::new(resolution, heights).unwrap());
        let indexed = TerrainPatch {
            face: CubeFace::PosX,
            level: 4,
            tile_x: 0,
            tile_y: 0,
        };
        let deep = TerrainPatch {
            level: 12,
            ..indexed
        };

        assert_eq!(
            source.patch_geometric_error(&deep),
            source.patch_geometric_error(&indexed)
        );
    }

    #[test]
    fn etopo1_coordinates_use_north_to_south_rows_and_wrapped_longitude() {
        let north_west = (90.0, -180.0);
        let south_east = (-90.0, 180.0);
        assert_eq!(
            (
                (north_west.1 + 180.0) / 360.0 * (ETOPO1_COLUMNS - 1) as f64,
                0.0
            ),
            (0.0, 0.0)
        );
        assert_eq!(
            ((90.0 - south_east.0) / 180.0 * (ETOPO1_ROWS - 1) as f64),
            (ETOPO1_ROWS - 1) as f64
        );
    }

    /// TD-09: every adjacent cube-face pair shares its edge samples. The same
    /// great-circle point sampled through either face must return the same
    /// height; the DEM stores one f32 per shared edge sample, so this is exact.
    #[test]
    fn global_dem_shares_face_seam_samples() {
        let selection = crate::domain::services::terrain_source::resolved_earth_dem();
        let source =
            DemTerrainSource::from_path(&selection.path).expect("resident Earth DEM must load");
        let faces = [
            (CubeFace::PosX, DVec3::X),
            (CubeFace::NegX, -DVec3::X),
            (CubeFace::PosY, DVec3::Y),
            (CubeFace::NegY, -DVec3::Y),
            (CubeFace::PosZ, DVec3::Z),
            (CubeFace::NegZ, -DVec3::Z),
        ];
        let mut pairs = 0;
        for (index, (face_a, normal_a)) in faces.iter().enumerate() {
            for (face_b, normal_b) in faces.iter().skip(index + 1) {
                if normal_a.dot(*normal_b).abs() > 0.5 {
                    continue; // opposite faces do not share an edge
                }
                pairs += 1;
                let along = normal_a.cross(*normal_b).normalize();
                for step in 0..=64 {
                    let s = -1.0 + 2.0 * step as f64 / 64.0;
                    let direction = (*normal_a + *normal_b + along * s).normalize();
                    let face_uv_of = |face: CubeFace| {
                        let x = direction.x.abs();
                        let y = direction.y.abs();
                        let z = direction.z.abs();
                        match face {
                            CubeFace::PosX | CubeFace::NegX => (
                                ((direction.y / x) + 1.0) / 2.0,
                                ((direction.z / x) + 1.0) / 2.0,
                            ),
                            CubeFace::PosY | CubeFace::NegY => (
                                ((direction.x / y) + 1.0) / 2.0,
                                ((direction.z / y) + 1.0) / 2.0,
                            ),
                            CubeFace::PosZ | CubeFace::NegZ => (
                                ((direction.x / z) + 1.0) / 2.0,
                                ((direction.y / z) + 1.0) / 2.0,
                            ),
                        }
                    };
                    let (ua, va) = face_uv_of(*face_a);
                    let (ub, vb) = face_uv_of(*face_b);
                    let ha = source.dem.sample_face_m(*face_a, ua, va);
                    let hb = source.dem.sample_face_m(*face_b, ub, vb);
                    assert!(
                        (ha - hb).abs() < 1e-6,
                        "{face_a:?}/{face_b:?} at step {step}: {ha} vs {hb} m"
                    );
                }
            }
        }
        assert_eq!(
            pairs, 12,
            "a cube has twelve edges and twelve adjacent pairs"
        );
    }

    /// TD-09: the global DEM is continuous across the antimeridian and collapses
    /// every longitude onto the same polar sample.
    #[test]
    fn global_dem_is_continuous_across_the_antimeridian_and_poles() {
        let selection = crate::domain::services::terrain_source::resolved_earth_dem();
        let source =
            DemTerrainSource::from_path(&selection.path).expect("resident Earth DEM must load");

        // 1e-6 degrees is about 0.1 m on the ground; the sampled heights must not
        // step by more than the interpolation tolerance at that separation.
        for latitude_deg in [-80.0, -45.0, 0.0, 45.0, 80.0, 89.9] {
            let east = source.height_m(latitude_deg, 180.0 - 1e-6);
            let west = source.height_m(latitude_deg, -180.0 + 1e-6);
            assert!(
                (east - west).abs() < 0.01,
                "antimeridian step at {latitude_deg}: {east} vs {west} m"
            );
        }

        // The pole is one point: every longitude must return the same sample.
        for latitude_deg in [90.0, -90.0] {
            let reference = source.height_m(latitude_deg, 0.0);
            for step in 0..360 {
                let longitude_deg = -180.0 + f64::from(step);
                let height_m = source.height_m(latitude_deg, longitude_deg);
                assert!(
                    (height_m - reference).abs() < 1e-3,
                    "polar clamp at {latitude_deg}, {longitude_deg}: {height_m} vs {reference} m"
                );
            }
        }
    }

    #[test]
    fn wgs84_datum_converts_ellipsoidal_heights_to_the_mean_radius_datum() {
        let dem_spec = GlobalRasterSpec {
            columns: 4,
            rows: 2,
            longitude_origin_deg: -135.0,
            longitude_step_deg: 90.0,
            longitude_period_columns: 4,
            latitude_origin_deg: 45.0,
            latitude_step_deg: 90.0,
            height_scale_m: 1.0,
        };
        let geoid_spec = GlobalRasterSpec {
            height_scale_m: 0.01,
            ..dem_spec
        };
        let raster = |value: i16| -> Vec<u8> {
            std::iter::repeat_n(value, 8)
                .flat_map(i16::to_le_bytes)
                .collect()
        };
        let dem = CubeSphereDem::from_global_raster_raw(&raster(0), dem_spec, 2).unwrap();
        let geoid = GeoidModel::from_raw(raster(0), geoid_spec).unwrap();
        let source = DemTerrainSource::from_dem_with_geoid_and_datum(
            dem,
            Arc::new(geoid),
            DemVerticalDatum::Wgs84Ellipsoidal {
                mean_radius_m: 6_371_000.0,
            },
        );

        let equator_offset_m = source.radial_datum_offset_m(0.0, 0.0);
        let polar_offset_m = source.radial_datum_offset_m(90.0, 0.0);
        assert!((equator_offset_m - 7_137.0).abs() < 1.0e-6);
        assert!((polar_offset_m + 14_247.685_754_8).abs() < 1.0e-3);

        assert!((source.height_m(0.0, 0.0) - equator_offset_m).abs() < 1.0e-6);
        assert!((source.sea_level_height_m(0.0, 0.0) - equator_offset_m).abs() < 1.0e-6);
        assert!(
            (source.height_m(0.0, 0.0) - source.sea_level_height_m(0.0, 0.0)).abs() < 1.0e-6,
            "the datum shift must cancel in orthometric relief"
        );

        let bounds = source.elevation_bounds_m();
        assert!(bounds.min_m <= -14_247.0);
        assert!(bounds.max_m >= 7_137.0);
        assert_eq!(source.radial_datum_offset_m(f64::NAN, 0.0), 0.0);
        assert_eq!(source.sea_level_height_m(f64::NAN, 0.0), 0.0);
        assert_eq!(source.sea_level_height_m(0.0, f64::INFINITY), 0.0);
    }

    #[test]
    fn ellipsoid_offset_handles_non_earth_ellipsoids() {
        let dem_spec = GlobalRasterSpec {
            columns: 4,
            rows: 2,
            longitude_origin_deg: -135.0,
            longitude_step_deg: 90.0,
            longitude_period_columns: 4,
            latitude_origin_deg: 45.0,
            latitude_step_deg: 90.0,
            height_scale_m: 1.0,
        };
        let geoid_spec = GlobalRasterSpec {
            height_scale_m: 0.01,
            ..dem_spec
        };
        let zeros = |value: i16| -> Vec<u8> {
            std::iter::repeat_n(value, 8)
                .flat_map(i16::to_le_bytes)
                .collect()
        };
        let dem = CubeSphereDem::from_global_raster_raw(&zeros(0), dem_spec, 2).unwrap();
        let geoid = GeoidModel::from_raw(zeros(0), geoid_spec).unwrap();
        let source = DemTerrainSource::from_dem_with_geoid_and_datum(
            dem,
            Arc::new(geoid),
            DemVerticalDatum::EllipsoidOffset {
                semi_major_axis_m: 3_396_200.0,
                inverse_flattening: 1.0 / 0.00589,
                mean_radius_m: 3_389_500.0,
            },
        );

        // Mars equatorial radius 3396.2 km minus the catalog mean 3389.5 km.
        let equatorial_offset_m = source.radial_datum_offset_m(0.0, 0.0);
        assert!((equatorial_offset_m - 6_700.0).abs() < 1.0e-6);
        let polar_offset_m = source.radial_datum_offset_m(90.0, 0.0);
        assert!(polar_offset_m < 0.0 && polar_offset_m > -40_000.0);
        assert!((source.height_m(0.0, 0.0) - source.sea_level_height_m(0.0, 0.0)).abs() < 1.0e-6);
    }

    #[test]
    fn patch_geometric_error_includes_the_datum_offset_range() {
        let dem_spec = GlobalRasterSpec {
            columns: 4,
            rows: 2,
            longitude_origin_deg: -135.0,
            longitude_step_deg: 90.0,
            longitude_period_columns: 4,
            latitude_origin_deg: 45.0,
            latitude_step_deg: 90.0,
            height_scale_m: 1.0,
        };
        let geoid_spec = GlobalRasterSpec {
            height_scale_m: 0.01,
            ..dem_spec
        };
        let zeros = |value: i16| -> Vec<u8> {
            std::iter::repeat_n(value, 8)
                .flat_map(i16::to_le_bytes)
                .collect()
        };
        let dem = CubeSphereDem::from_global_raster_raw(&zeros(0), dem_spec, 2).unwrap();
        let geoid = GeoidModel::from_raw(zeros(0), geoid_spec).unwrap();
        let source = DemTerrainSource::from_dem_with_geoid_and_datum(
            dem,
            Arc::new(geoid),
            DemVerticalDatum::Wgs84Ellipsoidal {
                mean_radius_m: 6_371_000.0,
            },
        );

        let root = TerrainPatch::root(CubeFace::PosX);
        let root_error = source.patch_geometric_error(&root);
        assert!(
            root_error.elevation_range_m > 1_000.0,
            "coarse patch must include the ellipsoid offset range, got {}",
            root_error.elevation_range_m
        );

        let equator = TerrainPatch::for_direction(DVec3::X, 8);
        let fine_error = source.patch_geometric_error(&equator);
        assert!(
            fine_error.elevation_range_m > 0.0,
            "a non-equatorial fine patch still has a small datum range"
        );
        assert!(
            fine_error.elevation_range_m < root_error.elevation_range_m,
            "datum error must shrink with patch size"
        );
    }

    #[test]
    fn geoid_moves_the_sea_level_classification() {
        let dem_raw = [0u8; 16];
        let dem_spec = GlobalRasterSpec {
            columns: 4,
            rows: 2,
            longitude_origin_deg: -135.0,
            longitude_step_deg: 90.0,
            longitude_period_columns: 4,
            latitude_origin_deg: 45.0,
            latitude_step_deg: 90.0,
            height_scale_m: 1.0,
        };
        let dem = CubeSphereDem::from_global_raster_raw(&dem_raw, dem_spec, 2).unwrap();
        let geoid_spec = GlobalRasterSpec {
            height_scale_m: 0.01,
            ..dem_spec
        };
        let low = GeoidModel::from_raw(
            [-100i16, -100, -100, -100, -100, -100, -100, -100]
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
            geoid_spec,
        )
        .unwrap();
        let high = GeoidModel::from_raw(
            [100i16, 100, 100, 100, 100, 100, 100, 100]
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect(),
            geoid_spec,
        )
        .unwrap();
        let at_sea_level = DemTerrainSource::from_dem_with_geoid(dem.clone(), Arc::new(low));
        let below_sea_level = DemTerrainSource::from_dem_with_geoid(dem, Arc::new(high));
        assert_eq!(at_sea_level.surface_class(0.0, 0.0), SurfaceClass::Land);
        assert_eq!(below_sea_level.surface_class(0.0, 0.0), SurfaceClass::Ocean);
    }

    /// TD-08: the geoid is a single sea-level offset. Every consumer must
    /// report the same ellipsoidal height and derive orthometric height by one
    /// subtraction. A double correction here would be 5 m, not a rounding
    /// difference.
    #[test]
    fn geoid_is_applied_once_across_source_mesh_and_collision() {
        let dem_spec = GlobalRasterSpec {
            columns: 4,
            rows: 2,
            longitude_origin_deg: -135.0,
            longitude_step_deg: 90.0,
            longitude_period_columns: 4,
            latitude_origin_deg: 45.0,
            latitude_step_deg: 90.0,
            height_scale_m: 1.0,
        };
        let geoid_spec = GlobalRasterSpec {
            height_scale_m: 0.01,
            ..dem_spec
        };
        let raster = |value: i16| -> Vec<u8> {
            std::iter::repeat_n(value, 8)
                .flat_map(i16::to_le_bytes)
                .collect()
        };

        let land_dem = CubeSphereDem::from_global_raster_raw(&raster(6), dem_spec, 2).unwrap();
        let geoid = GeoidModel::from_raw(raster(500), geoid_spec).unwrap();
        let land = DemTerrainSource::from_dem_with_geoid(land_dem, Arc::new(geoid));

        // Ellipsoidal 6 m, geoid 5 m: 1 m orthometric above sea.
        assert_eq!(land.height_m(0.0, 0.0), 6.0);
        assert_eq!(land.sea_level_height_m(0.0, 0.0), 5.0);
        assert_eq!(land.mesh_height_m(0.0, 0.0, 8), 6.0);
        assert_eq!(land.surface_class(0.0, 0.0), SurfaceClass::Land);
        assert_eq!(land.lake_depth_m(0.0, 0.0), 0.0);
        assert_eq!(
            land.height_m(0.0, 0.0) - land.sea_level_height_m(0.0, 0.0),
            1.0
        );

        const RADIUS_M: f64 = 6_371_000.0;
        let direction = crate::domain::math::DVec3::new(0.0, 0.0, -1.0);
        let at_surface = direction * (RADIUS_M + land.height_m(0.0, 0.0));
        assert!(
            crate::domain::services::terrain_collision::radar_altitude_m(
                &land, at_surface, RADIUS_M
            )
            .abs()
                < 1e-9,
            "collision must consume the same ellipsoidal height"
        );

        // Ellipsoidal 3 m, geoid 5 m: 2 m below sea. A second subtraction in
        // classification would still say ocean, but a second *addition* to the
        // ellipsoidal height would say land; pin the sign.
        let sea_dem = CubeSphereDem::from_global_raster_raw(&raster(3), dem_spec, 2).unwrap();
        let sea_geoid = GeoidModel::from_raw(raster(500), geoid_spec).unwrap();
        let sea = DemTerrainSource::from_dem_with_geoid(sea_dem, Arc::new(sea_geoid));
        assert_eq!(sea.height_m(0.0, 0.0), 3.0);
        assert_eq!(sea.surface_class(0.0, 0.0), SurfaceClass::Ocean);
        assert_eq!(
            sea.height_m(0.0, 0.0) - sea.sea_level_height_m(0.0, 0.0),
            -2.0
        );
        let below_surface = direction * (RADIUS_M + sea.height_m(0.0, 0.0));
        assert!(
            crate::domain::services::terrain_collision::radar_altitude_m(
                &sea,
                below_surface,
                RADIUS_M
            )
            .abs()
                < 1e-9
        );
    }

    #[test]
    fn global_raster_conversion_reuses_the_shared_sampler() {
        let raw = [
            1, 0, 2, 0, 3, 0, 4, 0, // north
            10, 0, 20, 0, 30, 0, 40, 0, // south
        ];
        let spec = GlobalRasterSpec {
            columns: 4,
            rows: 2,
            longitude_origin_deg: -135.0,
            longitude_step_deg: 90.0,
            longitude_period_columns: 4,
            latitude_origin_deg: 45.0,
            latitude_step_deg: 90.0,
            height_scale_m: 1.0,
        };
        let dem = CubeSphereDem::from_global_raster_raw(&raw, spec, 2).unwrap();

        assert_eq!(dem.heights_m.len(), 24);
        assert!(dem.heights_m.iter().all(|height| (1..=40).contains(height)));
        assert!(
            dem.heights_m.iter().copied().max().unwrap()
                - dem.heights_m.iter().copied().min().unwrap()
                > 10
        );
        assert!(matches!(
            CubeSphereDem::from_global_raster_raw(&raw[..8], spec, 2),
            Err(DemError::InvalidFormat(_))
        ));
    }

    #[test]
    fn lola_ldem_sampling_uses_north_to_south_rows_and_east_longitude() {
        let raw = [
            0, 0, 2, 0, 4, 0, 6, 0, // north: 0, 1, 2, 3 meters
            8, 0, 10, 0, 12, 0, 14, 0, // equator: 4, 5, 6, 7 meters
            16, 0, 18, 0, 20, 0, 22, 0, // south: 8, 9, 10, 11 meters
        ];

        assert_eq!(sample_lola_ldem_m(&raw, 4, 3, 60.0, 45.0), 0.0);
        assert_eq!(sample_lola_ldem_m(&raw, 4, 3, 0.0, 135.0), 5.0);
        assert_eq!(sample_lola_ldem_m(&raw, 4, 3, -60.0, 225.0), 10.0);
        assert_eq!(sample_lola_ldem_m(&raw, 4, 3, 60.0, -45.0), 3.0);
    }

    #[test]
    fn mola_megr_sampling_uses_big_endian_radius_offsets_and_pixel_centers() {
        let raw = [
            0, 0, 0, 1, 0, 2, 0, 3, // north: 3,396,000 through 3,396,003 m
            0, 4, 0, 5, 0, 6, 0, 7, // equator
            0, 8, 0, 9, 0, 10, 0, 11, // south
        ];

        assert_eq!(
            sample_mola_megr_radius_m(&raw, 4, 3, 60.0, 45.0),
            3_396_000.0
        );
        assert_eq!(
            sample_mola_megr_radius_m(&raw, 4, 3, 0.0, 135.0),
            3_396_005.0
        );
        assert_eq!(
            sample_mola_megr_radius_m(&raw, 4, 3, -60.0, 225.0),
            3_396_010.0
        );
        assert_eq!(
            sample_mola_megr_radius_m(&raw, 4, 3, 60.0, -45.0),
            3_396_003.0
        );
    }

    #[test]
    fn converted_dem_rejects_elevations_outside_signed_meters() {
        assert!(matches!(
            round_height_m(f64::from(i16::MAX) + 1.0),
            Err(DemError::InvalidFormat(_))
        ));
    }

    #[test]
    fn lola_product_converters_require_the_exact_raster_size() {
        // A truncated or mislabelled download must fail before any sampling, so
        // the 128 pixel-per-degree product cannot be confused with LDEM_16.
        for error in [
            CubeSphereDem::from_lola_ldem_16_raw(&[], 8),
            CubeSphereDem::from_lola_ldem_128_raw(&[], 8),
        ] {
            assert!(matches!(error, Err(DemError::InvalidFormat(_))));
        }
    }

    #[test]
    fn mola_product_converters_require_the_exact_raster_size() {
        for error in [
            CubeSphereDem::from_mola_megr_32_raw(&[], 8, 3_389_500.0),
            CubeSphereDem::from_mola_megr_64_raw(&[], 8, 3_389_500.0),
        ] {
            assert!(matches!(error, Err(DemError::InvalidFormat(_))));
        }
    }
}
