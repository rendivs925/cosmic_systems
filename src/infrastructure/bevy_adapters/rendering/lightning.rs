//! Rust mirror of the WGSL lightning strike field, for tests.
//!
//! The shader in `assets/shaders/cloud_density.wgsl` is the authority: it is
//! what the deck, the terrain and the sea evaluate, and it owns the determinism
//! and energy bounds. This module repeats the same arithmetic so those
//! properties can be tested without a GPU, in the same way
//! [`super::sky::SkyParams::multi_scatter_fraction`] mirrors the WGSL fill.
//!
//! Keep every constant here in step with the shader; the values are asserted
//! against the shader source by a test.

/// Time bucket for the strike field, in seconds.
pub const PERIOD_S: f32 = 2.5;
/// Share of eligible cells that strike in one bucket, scaled by precipitation.
pub const STRIKE_SHARE: f32 = 0.10;
/// Temporal sharpness of a stroke.
pub const PULSE_SHARPNESS: f32 = 900.0;
/// Strike-field grid resolution around the body, in cells per UV unit.
pub const CELLS: f32 = 180.0;

/// WGSL `fract`: `x - floor(x)`, which differs from Rust's `fract` for
/// negative inputs.
fn wgsl_fract(x: f32) -> f32 {
    x - x.floor()
}

/// Deterministic hash in `[0, 1)`; mirrors `lightning_hash` in the shader.
pub fn hash(x: f32) -> f32 {
    wgsl_fract((x * 12.9898).sin() * 43_758.547)
}

/// Emission at a body-fixed cell, in `[0, 1.4]` of the peak flash radiance.
///
/// `precipitation` is the already-remapped precipitation share the shader
/// passes in (`saturate(remap(weather.g, 0.62, 0.95, 0.0, 1.0))`), so a clear
/// cell passes zero and must never flash.
pub fn emission(time_s: f32, precipitation: f32, cell: (f32, f32)) -> f32 {
    let precipitation = precipitation.clamp(0.0, 1.0);
    if precipitation <= 0.001 {
        return 0.0;
    }
    let bucket = (time_s / PERIOD_S).floor() % 1_021.0;
    let strike = hash(cell.0 + cell.1 * 71.0 + bucket * 131.0);
    if strike >= STRIKE_SHARE * precipitation {
        return 0.0;
    }
    let phase = wgsl_fract(time_s / PERIOD_S + strike);
    let main = (-phase * phase * PULSE_SHARPNESS).exp();
    let second = 0.4 * (-(phase - 0.12) * (phase - 0.12) * PULSE_SHARPNESS).exp();
    main + second
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_air_never_flashes() {
        for bucket in 0..200 {
            let time_s = bucket as f32 * 0.37;
            for cell in [(0.0, 0.0), (17.0, 41.0), (179.0, 179.0)] {
                assert_eq!(
                    emission(time_s, 0.0, cell),
                    0.0,
                    "clear cell {cell:?} flashed at {time_s}"
                );
            }
        }
    }

    #[test]
    fn identical_inputs_are_identical() {
        for bucket in 0..50 {
            let time_s = bucket as f32 * 0.5;
            let a = emission(time_s, 0.8, (23.0, 91.0));
            let b = emission(time_s, 0.8, (23.0, 91.0));
            assert_eq!(a, b);
        }
    }

    #[test]
    fn emission_is_bounded() {
        for bucket in 0..500 {
            let time_s = bucket as f32 * 0.013;
            for cell in [(0.0, 0.0), (12.0, 34.0), (90.0, 120.0)] {
                let e = emission(time_s, 1.0, cell);
                assert!((0.0..=1.4).contains(&e), "emission {e} out of bounds");
            }
        }
    }

    #[test]
    fn a_storm_cell_flashes_sometimes() {
        // A fully convective cell must not be silent: over 200 buckets the
        // expected number of strikes is 200 * 0.10 = 20.
        let flashes = (0..200)
            .filter(|bucket| emission(*bucket as f32 * PERIOD_S, 1.0, (57.0, 13.0)) > 0.0)
            .count();
        assert!(flashes >= 5, "only {flashes} flashes in 200 buckets");
        assert!(flashes <= 60, "{flashes} flashes is above the bound");
    }

    #[test]
    fn mirror_constants_match_the_shader() {
        let shader = include_str!("../../../../assets/shaders/cloud_density.wgsl");

        fn shader_const(shader: &str, name: &str) -> f32 {
            let prefix = format!("const {name}: f32 = ");
            let start = shader
                .find(&prefix)
                .unwrap_or_else(|| panic!("shader is missing `{name}`"))
                + prefix.len();
            let rest = &shader[start..];
            let end = rest.find(';').expect("constant must end with `;`");
            rest[..end]
                .trim()
                .parse()
                .unwrap_or_else(|_| panic!("cannot parse `{name}`"))
        }

        for (name, value) in [
            ("LIGHTNING_PERIOD_S", PERIOD_S),
            ("LIGHTNING_STRIKE_SHARE", STRIKE_SHARE),
            ("LIGHTNING_PULSE_SHARPNESS", PULSE_SHARPNESS),
            ("LIGHTNING_CELLS", CELLS),
        ] {
            assert!(
                (shader_const(shader, name) - value).abs() < 1e-6,
                "shader and Rust mirror disagree on `{name}`"
            );
        }
    }
}
