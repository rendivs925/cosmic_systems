//! Deterministic 3D cloud-noise volumes (cloud engine spec section 3).
//!
//! The volumetric cloud renderer samples three textures generated here at
//! startup: a low-frequency Perlin-Worley *base* volume whose red channel is the
//! remapped Perlin-Worley density and whose green/blue/alpha channels are Worley
//! fBm octaves, a high-frequency Worley *detail* volume for edge erosion, and a
//! 2D *weather* map carrying coverage, precipitation, cloud-type, and a smooth
//! cell-size selector. All three are pure functions of a seed, so the same seed always yields
//! the same bytes; nothing here depends on wall-clock time, frame rate, or
//! global state. This module is presentation support only: it feeds no
//! authoritative simulation state.

/// Edge length of the base Perlin-Worley volume, in texels (spec section 7).
pub const BASE_NOISE_RES: usize = 64;
/// Edge length of the detail Worley volume, in texels (spec section 7).
pub const DETAIL_NOISE_RES: usize = 32;
/// Edge length of the 2D weather map, in texels.
pub const WEATHER_MAP_RES: usize = 256;

/// Perlin-Worley base volume as `BASE_NOISE_RES^3` RGBA8 texels.
///
/// Channels: red is the remapped Perlin-Worley base density, green/blue/alpha
/// are Worley fBm at increasing frequency. The renderer combines the three
/// Worley channels into the low-frequency fBm used to carve the base density.
pub fn base_noise_volume(seed: u64) -> Vec<u8> {
    volume(BASE_NOISE_RES, |x, y, z| {
        let p = cell_position(x, y, z, BASE_NOISE_RES, BASE_PERLIN_CELLS);
        let perlin = perlin3(seed ^ PERLIN_SALT, BASE_PERLIN_CELLS as i64, p);
        let perlin01 = (perlin * 0.5 + 0.5).clamp(0.0, 1.0);
        let w0 = worley3(seed ^ WORLEY_SALT, BASE_PERLIN_CELLS as i64, p);
        let w1 = worley3(
            seed ^ WORLEY_SALT,
            (BASE_PERLIN_CELLS * 2) as i64,
            scale(p, 2.0),
        );
        let w2 = worley3(
            seed ^ WORLEY_SALT,
            (BASE_PERLIN_CELLS * 4) as i64,
            scale(p, 4.0),
        );
        let low_fbm = w0 * 0.625 + w1 * 0.25 + w2 * 0.125;
        // remap(perlin, fbm - 1, 1, 0, 1)
        let base = remap(perlin01, low_fbm - 1.0, 1.0, 0.0, 1.0).clamp(0.0, 1.0);
        [to_u8(base), to_u8(w0), to_u8(w1), to_u8(w2)]
    })
}

/// High-frequency Worley detail volume as `DETAIL_NOISE_RES^3` RGBA8 texels.
///
/// Channels: red/green/blue are Worley octaves at increasing frequency; alpha is
/// unused but kept so the texture stays RGBA8 (a portable 3D format).
pub fn detail_noise_volume(seed: u64) -> Vec<u8> {
    volume(DETAIL_NOISE_RES, |x, y, z| {
        let p = cell_position(x, y, z, DETAIL_NOISE_RES, DETAIL_WORLEY_CELLS);
        let w0 = worley3(seed ^ DETAIL_SALT, DETAIL_WORLEY_CELLS as i64, p);
        let w1 = worley3(
            seed ^ DETAIL_SALT,
            (DETAIL_WORLEY_CELLS * 2) as i64,
            scale(p, 2.0),
        );
        let w2 = worley3(
            seed ^ DETAIL_SALT,
            (DETAIL_WORLEY_CELLS * 4) as i64,
            scale(p, 4.0),
        );
        [to_u8(w0), to_u8(w1), to_u8(w2), 255]
    })
}

/// 2D weather map as `WEATHER_MAP_RES^2` RGBA8 texels (spec section 8).
///
/// Channels: red is cloud coverage, green is convective vigour (precipitation
/// potential), blue is the cloud-type altitude morph, and alpha is a smooth
/// regional cell-size selector. Each channel is an independent seeded fBm so the
/// fields are spatially related but not identical.
///
/// Red, green and blue are histogram-equalised to a rank, not left as the raw
/// fBm. fBm concentrates almost every texel near its mean, so a threshold
/// against it only ever moves between "all" and "none": a measured regional
/// cloud fraction could not become a share of the sky, and a cloud-type
/// threshold could not split the deck between sheets and towers. As ranks the
/// channels are uniform, so `coverage` selects exactly that fraction of the map
/// and a type threshold selects exactly that share of the deck. A rank is a
/// monotone function of the periodic field, so the tile still wraps at both
/// seams.
///
/// The alpha channel stays a raw fBm: it only biases the cell size within a
/// system, so it is used as a smooth weight, not thresholded like a rank.
pub fn weather_map(seed: u64) -> Vec<u8> {
    let res = WEATHER_MAP_RES;
    let mut data = vec![0u8; res * res * 4];
    let mut coverage = vec![0.0f64; res * res];
    let mut convection = vec![0.0f64; res * res];
    let mut cloud_type = vec![0.0f64; res * res];
    for y in 0..res {
        for x in 0..res {
            let u = x as f64 / res as f64;
            let v = y as f64 / res as f64;
            let index = y * res + x;
            let bands = climate_bands(v);
            // Anisotropic octaves: fewer cells in longitude than latitude make
            // systems elongate east-west, the way fronts and trade-wind streets
            // actually do. A synoptic envelope clusters them into large systems
            // instead of leaving evenly spread speckle.
            let synoptic = fbm2_aniso(seed ^ WEATHER_SYNOPTIC_SALT, u, v, 2, 1.0, 2.0);
            coverage[index] = 0.55 * fbm2_aniso(seed ^ WEATHER_COVERAGE_SALT, u, v, 4, 2.0, 3.0)
                + 0.45 * synoptic
                + bands.coverage;
            // The morph and convection fields are mesoscale, not synoptic: a
            // deck changes between open cells, closed sheets and towers over
            // tens to a couple of hundred kilometres, so a single low-altitude
            // view can span more than one regime. One weather tile spans the
            // equatorial circumference / `WEATHER_TILE`, so five longitudinal
            // cells put the largest morph feature near 170 km and eight
            // latitudinal cells put convective cells near 100 km.
            convection[index] =
                fbm2_aniso(seed ^ WEATHER_PRECIP_SALT, u, v, 3, 5.0, 8.0) + bands.convection;
            cloud_type[index] =
                fbm2_aniso(seed ^ WEATHER_TYPE_SALT, u, v, 3, 4.0, 7.0) + bands.cloud_type;
            data[index * 4 + 3] = to_u8(fbm2(seed ^ WEATHER_WIND_SALT, u, v, 2, 1.5));
        }
    }
    write_rank(&coverage, 0, &mut data);
    write_rank(&convection, 1, &mut data);
    write_rank(&cloud_type, 2, &mut data);
    data
}

/// Latitude structure of the general circulation, as additive biases before
/// the channels are equalised to ranks.
///
/// A rank distribution is uniform over the whole map, so a threshold still
/// selects exactly the measured share of the sky. The bias only decides *where*
/// that share sits: a wet equatorial trough, clear subtropical highs, a cloudy
/// mid-latitude storm track, and thinner polar cover. It is presentation
/// geography, not a climate model, and every term is a smooth function of
/// latitude so no band edge can become a visible seam.
struct ClimateBands {
    coverage: f64,
    convection: f64,
    /// Positive is more cumuliform, negative more stratiform.
    cloud_type: f64,
}

fn climate_bands(v: f64) -> ClimateBands {
    let latitude_rad = (v - 0.5) * std::f64::consts::PI;
    let absolute = latitude_rad.abs();
    let gaussian = |centre: f64, width: f64| {
        let x = (absolute - centre) / width;
        (-x * x).exp()
    };
    let itcz = gaussian(0.0, 0.16);
    let subtropics = gaussian(0.45, 0.16);
    let storm_track = gaussian(0.85, 0.22);
    let polar = smoothstep(1.02, 1.45, absolute);
    ClimateBands {
        coverage: 0.55 * itcz - 0.62 * subtropics + 0.42 * storm_track - 0.18 * polar,
        convection: 0.70 * itcz - 0.55 * subtropics + 0.28 * storm_track - 0.40 * polar,
        cloud_type: 0.55 * itcz - 0.28 * subtropics - 0.20 * storm_track - 0.35 * polar,
    }
}

fn smoothstep(edge0: f64, edge1: f64, value: f64) -> f64 {
    let t = ((value - edge0) / (edge1 - edge0).max(f64::EPSILON)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Replace channel `channel` with the rank of `values`, uniform over `[0, 1]`.
///
/// Ties break on the texel index, so the result is a pure function of the seed
/// rather than of the sort's internal order.
fn write_rank(values: &[f64], channel: usize, data: &mut [u8]) {
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|&a, &b| {
        values[a]
            .partial_cmp(&values[b])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(&b))
    });
    let last = (values.len() - 1).max(1) as f64;
    for (rank, &texel) in order.iter().enumerate() {
        data[texel * 4 + channel] = to_u8(rank as f64 / last);
    }
}

// Number of Perlin/Worley cells across the base volume. Low enough that a single
// volume tile reads as large cloud masses when the renderer samples it, high
// enough to break the deck into distinct billows.
const BASE_PERLIN_CELLS: usize = 6;
const DETAIL_WORLEY_CELLS: usize = 8;

const PERLIN_SALT: u64 = 0x1F1E_2D3C_4B5A_6978;
const WORLEY_SALT: u64 = 0x9E37_79B9_7F4A_7C15;
const DETAIL_SALT: u64 = 0x2545_F491_4F6C_DD1D;
const WEATHER_COVERAGE_SALT: u64 = 0x1000_0000_0000_0001;
const WEATHER_PRECIP_SALT: u64 = 0x2000_0000_0000_0002;
const WEATHER_TYPE_SALT: u64 = 0x3000_0000_0000_0003;
const WEATHER_WIND_SALT: u64 = 0x4000_0000_0000_0004;
const WEATHER_SYNOPTIC_SALT: u64 = 0x5000_0000_0000_0005;

/// Map a texel index to a periodic noise coordinate. Texel `res` maps back onto
/// texel `0`, so the volume tiles seamlessly.
fn cell_position(x: usize, y: usize, z: usize, res: usize, cells: usize) -> (f64, f64, f64) {
    let s = cells as f64 / res as f64;
    (x as f64 * s, y as f64 * s, z as f64 * s)
}

fn scale(p: (f64, f64, f64), factor: f64) -> (f64, f64, f64) {
    (p.0 * factor, p.1 * factor, p.2 * factor)
}

fn volume(res: usize, mut f: impl FnMut(usize, usize, usize) -> [u8; 4]) -> Vec<u8> {
    let mut data = vec![0u8; res * res * res * 4];
    for z in 0..res {
        for y in 0..res {
            for x in 0..res {
                let texel = f(x, y, z);
                let index = ((z * res + y) * res + x) * 4;
                data[index..index + 4].copy_from_slice(&texel);
            }
        }
    }
    data
}

fn to_u8(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn remap(value: f64, old_min: f64, old_max: f64, new_min: f64, new_max: f64) -> f64 {
    if (old_max - old_min).abs() < f64::EPSILON {
        return new_min;
    }
    new_min + (value - old_min) / (old_max - old_min) * (new_max - new_min)
}

/// Deterministic 64-bit lattice hash. Wrapping multiplies keep it portable and
/// independent of floating-point behaviour.
fn hash3(seed: u64, x: i64, y: i64, z: i64) -> u64 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (z as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    h
}

fn hash01(seed: u64, x: i64, y: i64, z: i64) -> f64 {
    (hash3(seed, x, y, z) >> 11) as f64 / (1u64 << 53) as f64
}

fn fade(t: f64) -> f64 {
    // Quintic smoothstep; the classic Perlin interpolation curve.
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Periodic 3D Perlin gradient noise in roughly `[-1, 1]`.
fn perlin3(seed: u64, period: i64, p: (f64, f64, f64)) -> f64 {
    let xf = p.0.floor();
    let yf = p.1.floor();
    let zf = p.2.floor();
    let (x0, y0, z0) = (xf as i64, yf as i64, zf as i64);
    let (fx, fy, fz) = (p.0 - xf, p.1 - yf, p.2 - zf);
    let (u, v, w) = (fade(fx), fade(fy), fade(fz));

    let corner = |dx: i64, dy: i64, dz: i64| {
        let gx = (x0 + dx).rem_euclid(period);
        let gy = (y0 + dy).rem_euclid(period);
        let gz = (z0 + dz).rem_euclid(period);
        gradient(
            hash3(seed, gx, gy, gz),
            fx - dx as f64,
            fy - dy as f64,
            fz - dz as f64,
        )
    };

    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), u);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), u);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), u);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), u);
    let y0v = lerp(x00, x10, v);
    let y1v = lerp(x01, x11, v);
    lerp(y0v, y1v, w)
}

/// One of the twelve cube-edge gradient directions selected by the low bits of
/// `h` (Perlin's improved noise).
fn gradient(h: u64, dx: f64, dy: f64, dz: f64) -> f64 {
    let h = (h & 15) as u32;
    let u = if h < 8 { dx } else { dy };
    let v = if h < 4 {
        dy
    } else if h == 12 || h == 14 {
        dx
    } else {
        dz
    };
    (if h & 1 == 0 { u } else { -u }) + (if h & 2 == 0 { v } else { -v })
}

/// Periodic 3D Worley (cellular) noise in `[0, 1]`: the distance to the nearest
/// seeded feature point, clamped. Feature points are one per integer cell, so
/// the field is continuous and tiles over `period`.
fn worley3(seed: u64, period: i64, p: (f64, f64, f64)) -> f64 {
    let bx = p.0.floor() as i64;
    let by = p.1.floor() as i64;
    let bz = p.2.floor() as i64;
    let mut min_dist = f64::MAX;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let cx = bx + dx;
                let cy = by + dy;
                let cz = bz + dz;
                let hx = cx.rem_euclid(period);
                let hy = cy.rem_euclid(period);
                let hz = cz.rem_euclid(period);
                let h = hash3(seed, hx, hy, hz);
                let fx = cx as f64 + hash01(h, 1, 0, 0);
                let fy = cy as f64 + hash01(h, 0, 1, 0);
                let fz = cz as f64 + hash01(h, 0, 0, 1);
                let ddx = p.0 - fx;
                let ddy = p.1 - fy;
                let ddz = p.2 - fz;
                let dist = (ddx * ddx + ddy * ddy + ddz * ddz).sqrt();
                if dist < min_dist {
                    min_dist = dist;
                }
            }
        }
    }
    min_dist.clamp(0.0, 1.0)
}

/// Periodic 2D fBm in `[0, 1]` over a unit domain, used by the weather map.
fn fbm2(seed: u64, u: f64, v: f64, octaves: u32, frequency: f64) -> f64 {
    fbm2_aniso(seed, u, v, octaves, frequency, frequency)
}

/// Periodic 2D fBm with independent longitudinal and latitudinal cell counts.
///
/// East-west elongation is a property of the field, not a display stretch: the
/// synoptic and mesoscale structures need more cells poleward than around a
/// latitude circle so fronts and trade-wind streets do not read as isotropic
/// blobs. Both periods stay integer multiples, so each octave still wraps at the
/// antimeridian and at both poles.
fn fbm2_aniso(seed: u64, u: f64, v: f64, octaves: u32, cells_u: f64, cells_v: f64) -> f64 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut freq_u = cells_u;
    let mut freq_v = cells_v;
    let mut norm = 0.0;
    for octave in 0..octaves {
        // The map samples `u * freq` over `u` in [0, 1], so each cell period must
        // equal its frequency for the field to wrap. Neighbouring octaves double
        // both axes, preserving that invariant.
        sum += amp
            * value_noise2_aniso(
                seed.wrapping_add(octave as u64 * 0x9E37_79B9),
                u * freq_u,
                v * freq_v,
                freq_u.round() as i64,
                freq_v.round() as i64,
            );
        norm += amp;
        amp *= 0.5;
        freq_u *= 2.0;
        freq_v *= 2.0;
    }
    (sum / norm).clamp(0.0, 1.0)
}

/// Periodic 2D value noise in `[0, 1]` with independent axis periods.
fn value_noise2_aniso(seed: u64, x: f64, y: f64, period_x: i64, period_y: i64) -> f64 {
    let xi = x.floor() as i64;
    let yi = y.floor() as i64;
    let fx = fade(x - xi as f64);
    let fy = fade(y - yi as f64);
    let corner = |dx: i64, dy: i64| {
        let hx = (xi + dx).rem_euclid(period_x.max(1));
        let hy = (yi + dy).rem_euclid(period_y.max(1));
        hash01(seed, hx, hy, 0)
    };
    let x00 = corner(0, 0);
    let x10 = corner(1, 0);
    let x01 = corner(0, 1);
    let x11 = corner(1, 1);
    let top = x00 + (x10 - x00) * fx;
    let bottom = x01 + (x11 - x01) * fx;
    top + (bottom - top) * fy
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_have_the_documented_size() {
        assert_eq!(
            base_noise_volume(1).len(),
            BASE_NOISE_RES * BASE_NOISE_RES * BASE_NOISE_RES * 4
        );
        assert_eq!(
            detail_noise_volume(1).len(),
            DETAIL_NOISE_RES * DETAIL_NOISE_RES * DETAIL_NOISE_RES * 4
        );
        assert_eq!(weather_map(1).len(), WEATHER_MAP_RES * WEATHER_MAP_RES * 4);
    }

    #[test]
    fn generation_is_deterministic() {
        assert_eq!(base_noise_volume(7), base_noise_volume(7));
        assert_eq!(detail_noise_volume(7), detail_noise_volume(7));
        assert_eq!(weather_map(7), weather_map(7));
    }

    #[test]
    fn different_seeds_produce_different_fields() {
        assert_ne!(base_noise_volume(1), base_noise_volume(2));
        assert_ne!(weather_map(1), weather_map(2));
    }

    #[test]
    fn base_volume_spans_the_density_range() {
        let data = base_noise_volume(3);
        let reds: Vec<u8> = data.chunks(4).map(|t| t[0]).collect();
        let min = *reds.iter().min().unwrap();
        let max = *reds.iter().max().unwrap();
        // A useful density field must not collapse to a constant. The raw
        // Perlin-Worley base sits above zero where the Worley fBm is low; the
        // renderer carves clear air from it with the weather coverage and edge
        // erosion, so the volume itself only needs a wide, non-degenerate span.
        assert!(
            max - min > 100,
            "base density span too narrow: {min}..{max}"
        );
        assert!(
            max > 200,
            "base density never reaches full cloud (max {max})"
        );
    }

    #[test]
    fn worley_channels_are_populated() {
        let data = base_noise_volume(5);
        // The three Worley fBm channels must each vary, not be flat.
        for channel in 1..4 {
            let values: Vec<u8> = data.chunks(4).map(|t| t[channel]).collect();
            let min = *values.iter().min().unwrap();
            let max = *values.iter().max().unwrap();
            assert!(max - min > 40, "channel {channel} is nearly flat");
        }
    }

    /// The renderer turns a measured regional cloud fraction into a threshold
    /// on the coverage channel, so that channel has to be uniform: a raw fBm
    /// piles almost every texel near its mean and a threshold would jump from
    /// "all cloud" to "no cloud" over a few percent of the range.
    #[test]
    fn weather_coverage_is_rank_uniform() {
        for seed in [1u64, 11, 0x5EED_C10D] {
            let data = weather_map(seed);
            let values: Vec<u8> = data.chunks(4).map(|texel| texel[0]).collect();
            let total = values.len() as f64;
            for decile in 0..10u32 {
                let count = values
                    .iter()
                    .filter(|&&v| (v as u32 * 10 / 256) == decile)
                    .count() as f64;
                let share = count / total;
                assert!(
                    (share - 0.1).abs() < 0.02,
                    "coverage decile {decile} holds {share:.3} of the map, not a tenth"
                );
            }
            // Half the map is above the median, which is what makes
            // `coverage = 0.5` mean "half the sky".
            let above = values.iter().filter(|&&v| v >= 128).count() as f64;
            assert!((above / total - 0.5).abs() < 0.02);
        }
    }

    /// The cloud-type and convective-vigour channels are ranks for the same
    /// reason coverage is: the renderer turns them into a *share* of the deck
    /// (this much stratus, this much cumulus, this much active convection), and
    /// a raw fBm would concentrate every region near one morph instead.
    #[test]
    fn weather_type_and_convection_are_rank_uniform() {
        for seed in [1u64, 11, 0x5EED_C10D] {
            let data = weather_map(seed);
            for (channel, name) in [(1usize, "convection"), (2usize, "type")] {
                let values: Vec<u8> = data.chunks(4).map(|texel| texel[channel]).collect();
                let total = values.len() as f64;
                for decile in 0..10u32 {
                    let count = values
                        .iter()
                        .filter(|&&v| (v as u32 * 10 / 256) == decile)
                        .count() as f64;
                    let share = count / total;
                    assert!(
                        (share - 0.1).abs() < 0.02,
                        "{name} decile {decile} holds {share:.3} of the map, not a tenth"
                    );
                }
            }
        }
    }

    /// Latitude bands must organise the same global coverage share: the
    /// subtropical highs stay clearer than the mid-latitude storm track, and the
    /// equatorial trough carries the most convective vigour.
    #[test]
    fn weather_climate_bands_organise_coverage_and_convection() {
        let data = weather_map(0x5EED_C10D);
        let res = WEATHER_MAP_RES;
        let row_range = |latitude_low: f64, latitude_high: f64| {
            let to_row = |latitude: f64| (((latitude / 180.0) + 0.5) * res as f64).round() as usize;
            to_row(latitude_low)..to_row(latitude_high)
        };
        let share_above = |rows: std::ops::Range<usize>, channel: usize, threshold: u8| {
            let mut total = 0usize;
            let mut above = 0usize;
            for y in rows.clone() {
                for x in 0..res {
                    let value = data[(y * res + x) * 4 + channel];
                    total += 1;
                    if value >= threshold {
                        above += 1;
                    }
                }
            }
            above as f64 / total.max(1) as f64
        };

        let subtropics = row_range(20.0, 35.0);
        let midlatitudes = row_range(45.0, 65.0);
        let clear_share = |rows| share_above(rows, 0, 128);
        let subtropical_cover = clear_share(subtropics.clone());
        let midlatitude_cover = clear_share(midlatitudes.clone());
        assert!(
            midlatitude_cover > subtropical_cover + 0.04,
            "storm track cover {midlatitude_cover:.3} must exceed subtropical {subtropical_cover:.3}"
        );

        let tropics = row_range(-8.0, 8.0);
        let tropical_convection = share_above(tropics, 1, 128);
        let subtropical_convection = share_above(subtropics, 1, 128);
        assert!(
            tropical_convection > subtropical_convection + 0.04,
            "ITCZ convection {tropical_convection:.3} must exceed subtropical {subtropical_convection:.3}"
        );
    }

    /// The type rank has to reach both ends of the morph, or a deck can never
    /// hold a flat sheet and a convective cell field at the same time.
    #[test]
    fn weather_type_rank_reaches_both_ends_of_the_morph() {
        let data = weather_map(7);
        let mut values: Vec<u8> = data.chunks(4).map(|texel| texel[2]).collect();
        values.sort_unstable();
        let at = |q: f64| values[((values.len() - 1) as f64 * q) as usize];
        assert!(at(0.02) < 16, "the morph never reaches a stratus sheet");
        assert!(
            at(0.98) > 240,
            "the morph never reaches a convective cell field"
        );
        // A third of the map on each side of the sheet/cell split, so a run of
        // frames passes through more than one regime rather than sitting on one.
        let sheets = values.iter().filter(|&&v| v < 85).count() as f64 / values.len() as f64;
        assert!((sheets - 1.0 / 3.0).abs() < 0.02, "sheet share is {sheets}");
    }

    /// Mirror of `weather_coverage` in `cloud_density.wgsl`: the measured cloud
    /// fraction thresholds the rank field, so the fraction *is* the share of the
    /// sky that carries cloud. The previous `fraction * rank * 1.4` product
    /// turned a mid-latitude fraction into near-total cover because the rank
    /// distribution then clustered around its mean.
    ///
    /// CL-06 wraps the band in a smoothstep. The endpoints and the mean over a
    /// uniform rank are unchanged, so the measured share still holds, but the
    /// lower quarter of the band is the soft edge instead of an immediate cut.
    #[test]
    fn coverage_selects_the_measured_share_of_the_sky() {
        fn weather_coverage(fraction: f32, rank: f32) -> f32 {
            let fraction = fraction.clamp(0.0, 1.0);
            let clear_below = 1.0 - fraction;
            let band = ((rank - clear_below) / fraction.max(0.02)).clamp(0.0, 1.0);
            band * band * (3.0 - 2.0 * band)
        }
        for fraction in [0.05, 0.2, 0.5, 0.72, 0.95] {
            let samples = 1000u32;
            let covered = (0..samples)
                .filter(|i| weather_coverage(fraction, *i as f32 / samples as f32) > 0.0)
                .count();
            let share = covered as f32 / samples as f32;
            assert!(
                (share - fraction).abs() < 0.02,
                "fraction {fraction} covered {share} of the sky"
            );
        }
        // A clear fraction clears the sky, and an overcast one leaves almost
        // nothing below the threshold.
        assert_eq!(weather_coverage(0.0, 1.0), 0.0);
        assert_eq!(weather_coverage(1.0, 1.0), 1.0);
        assert_eq!(weather_coverage(1.0, 0.0), 0.0);
    }

    /// CL-06: the first quarter of the coverage band must be a resolved ramp,
    /// not a linear cut, while the band's mean stays put so the measured share
    /// does not move.
    #[test]
    fn coverage_edge_is_a_resolved_quarter_band() {
        fn band_curve(t: f32) -> f32 {
            t * t * (3.0 - 2.0 * t)
        }
        // Within the first quarter the curve is below the old linear ramp, so
        // the transition is soft rather than immediate.
        assert!(band_curve(0.05) < 0.01);
        assert!(band_curve(0.25) < 0.20);
        assert!(band_curve(0.25) > 0.10);
        // Endpoints are exact, so clear air and the dense core are unchanged.
        assert_eq!(band_curve(0.0), 0.0);
        assert_eq!(band_curve(1.0), 1.0);
        // The mean over the band is 0.5, the same as the linear ramp, which is
        // why the bright share is anchored.
        let samples = 10_000;
        let mean = (0..samples)
            .map(|i| band_curve(i as f32 / samples as f32))
            .sum::<f32>()
            / samples as f32;
        assert!((mean - 0.5).abs() < 0.001, "band mean is {mean}");
    }

    #[test]
    fn weather_channels_are_bounded_and_varied() {
        let data = weather_map(11);
        for channel in 0..4 {
            let values: Vec<u8> = data.chunks(4).map(|t| t[channel]).collect();
            let min = *values.iter().min().unwrap();
            let max = *values.iter().max().unwrap();
            assert!(max - min > 20, "weather channel {channel} is nearly flat");
        }
    }

    #[test]
    fn fbm2_is_periodic_over_the_unit_square() {
        // The renderer tiles the weather map, so the field must wrap exactly at
        // both seams. A non-wrapping period leaves a hard stripe that repeats
        // once per tile.
        for seed in [1u64, 7, 0x5EED_C10D] {
            for u in [0.0, 0.17, 0.5, 0.83] {
                let a = fbm2(seed, u, 0.0, 4, 3.0);
                let b = fbm2(seed, u, 1.0, 4, 3.0);
                assert!((a - b).abs() < 1e-9, "v seam off by {}", (a - b).abs());
            }
            for v in [0.0, 0.31, 0.5, 0.72] {
                let a = fbm2(seed, 0.0, v, 4, 3.0);
                let b = fbm2(seed, 1.0, v, 4, 3.0);
                assert!((a - b).abs() < 1e-9, "u seam off by {}", (a - b).abs());
            }
        }
    }

    #[test]
    fn perlin_is_bounded_and_periodic() {
        for i in 0..1000 {
            let t = i as f64 * 0.137;
            let value = perlin3(9, 4, (t, t * 0.5, t * 0.25));
            assert!(value.abs() <= 1.5, "perlin out of range: {value}");
        }
        // Periodicity: a shift of `period` reproduces the field exactly.
        let a = perlin3(9, 4, (0.3, 1.7, 2.9));
        let b = perlin3(9, 4, (0.3 + 4.0, 1.7 + 4.0, 2.9 + 4.0));
        assert!((a - b).abs() < 1e-12, "perlin is not periodic: {a} vs {b}");
    }

    #[test]
    fn worley_is_bounded_and_periodic() {
        for i in 0..1000 {
            let t = i as f64 * 0.211;
            let value = worley3(9, 4, (t, t * 0.3, t * 0.7));
            assert!((0.0..=1.0).contains(&value), "worley out of range: {value}");
        }
        let a = worley3(9, 4, (0.4, 1.1, 2.2));
        let b = worley3(9, 4, (0.4 + 4.0, 1.1 + 4.0, 2.2 + 4.0));
        assert!((a - b).abs() < 1e-12, "worley is not periodic: {a} vs {b}");
    }
}
