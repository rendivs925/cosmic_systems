// Shared cloud density field (cloud engine spec sections 3.3 and 7).
//
// The volumetric deck and the terrain's cloud shadows must agree: a shadow that
// does not line up with the cloud that casts it is worse than no shadow. Both
// shaders therefore evaluate this single density field, parameterized over the
// noise textures so it can read either material's bindings.
//
// Inputs are body-fixed positions relative to the planet centre. Rotating the
// sample point is the caller's job because the cloud shader marches in inertial
// space and converts per sample, while the terrain shader converts once and
// marches entirely in the body frame.
//
// Presentation only: nothing here feeds collision or any simulation state.

const PI: f32 = 3.141592653589793;
// Regional tiling of the periodic weather map; see `sample_density`.
const WEATHER_TILE: f32 = 48.0;

// Density-field parameters shared by the cloud material and the terrain
// material's shadow uniform. Field order and types must match `CloudField` in
// `infrastructure/bevy_adapters/rendering/materials.rs`.
struct CloudField {
    bottom_radius: f32,
    top_radius: f32,
    absorption: f32,
    time_s: f32,
    // Share of the sky the deck covers, thresholded against the weather map's
    // rank channel by `weather_coverage`.
    coverage: f32,
    cloud_type: f32,
    // How far the weather map's type rank may move this deck's morph from
    // `cloud_type`; see `sample_density`.
    morph_variation: f32,
    density_scale: f32,
    noise_scale: f32,
    detail_scale: f32,
    erosion_scale: f32,
    wind_speed: f32,
    wind_direction: vec2<f32>,
}

// Cloud-shadow state shared by the ground materials (terrain and water).
// Field order and types must match `CloudShadow` in
// `infrastructure/bevy_adapters/rendering/materials.rs`.
struct CloudShadow {
    field: CloudField,
    // Unit direction from the planet toward the Sun, inertial frame.
    sun_direction: vec3<f32>,
    // Beam transmittance of the atmosphere above the deck.
    sun_transmittance: vec3<f32>,
    // Directional-light colour premultiplied by its illuminance, the same scale
    // the drawn deck is lit with. A lightning flash is bounded relative to it,
    // so the ground and the deck brighten together.
    sun_irradiance: vec3<f32>,
    // Inertial-to-body rotation as an xyzw quaternion.
    inertial_to_body: vec4<f32>,
}

// Steps along a ray through the deck, used both for the Sun path that decides a
// shadow and for the mirror path the sea reflects. The deck is a few kilometres
// thick and the noise field's features are sub-kilometre, so this is a coarse
// estimate of the beam's optical depth: enough to place a shadow under each
// cloud mass, not enough to resolve individual cell edges.
const CLOUD_DECK_MARCH_STEPS: u32 = 6u;
// Single-scattering albedo of cloud droplets at visible wavelengths. Water
// absorbs almost nothing, so droplets scatter conservatively (spec section 4:
// 0.99-1.0). Must match `CLOUD_SINGLE_SCATTER_ALBEDO` in rendering/materials.rs.
const CLOUD_ALBEDO: f32 = 0.99;
// A real overcast deck still delivers about a fifth of the clear-sky irradiance
// as diffuse skylight. Neither ground material injects the deck's hemisphere
// radiance into the scene ambient, so keeping that fraction of the blocked beam
// stands in for it; without this an overcast day is far darker than reality.
// Presentation approximation only.
//
// Do not lower this back toward 0.2: the terrain also multiplies the baked
// landscape self-shadow into the same direct term, so a cloud over a terrain
// shadow compounded to ~8 % of the beam and read as a dark patch moving with
// the deck, not as weather. 0.45 leaves the overcast cue while keeping a shadow
// readable; the floor is the one knob both terrain and water share.
const CLOUD_SHADOW_DIFFUSE_FLOOR: f32 = 0.45;

// --- Convection, precipitation and lightning ------------------------------
//
// The weather map's green channel is the convective/precipitation rank (baked
// from `WEATHER_PRECIP_SALT`). The same factor forces the tallest towers, feeds
// the precipitation shaft, darkens a raining base and gates the strike field, so
// all four weather effects agree about where the storm is.

/// Precipitation shaft density below the deck base, in the field's units. Thin
/// on purpose: the shaft is a veil under a cell, not a second deck.
const PRECIPITATION_DENSITY: f32 = 0.06;
/// Shaft depth as a multiple of the deck thickness.
const PRECIPITATION_DEPTH_FRACTION: f32 = 1.6;
/// Extra extinction at the base of a raining cell.
const CONVECTIVE_BASE_DARKENING: f32 = 1.2;

/// Strike-field grid resolution around the body, in cells per UV unit. 180
/// cells across the equator is ~2 degrees, about 220 km at Earth's radius: the
/// scale of a storm cell, not of a bolt.
const LIGHTNING_CELLS: f32 = 180.0;
/// Time bucket for the strike field, in seconds. One cell can fire at most once
/// per bucket, which bounds the whole-planet flash rate.
const LIGHTNING_PERIOD_S: f32 = 2.5;
/// Share of eligible cells that strike in one bucket, scaled by precipitation.
const LIGHTNING_STRIKE_SHARE: f32 = 0.10;
/// Temporal sharpness of a stroke; a phase of 0.1 is already dark.
const LIGHTNING_PULSE_SHARPNESS: f32 = 900.0;
/// Peak flash radiance as a multiple of the local solar irradiance. Bounded
/// presentation value: a real return stroke briefly outshines the Sun, but this
/// is a cloud-volume emission, not a resolved channel, so the excess is capped.
const LIGHTNING_PEAK: f32 = 6.0;

fn saturate(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

fn remap(v: f32, l1: f32, h1: f32, l2: f32, h2: f32) -> f32 {
    return l2 + (v - l1) / max(h1 - l1, 1e-6) * (h2 - l2);
}

// Positive near/far intersection distances, or a negative pair on a miss.
fn ray_sphere(origin: vec3<f32>, dir: vec3<f32>, radius: f32) -> vec2<f32> {
    let b = dot(origin, dir);
    let c = dot(origin, origin) - radius * radius;
    let discriminant = b * b - c;
    if discriminant < 0.0 {
        return vec2(-1.0, -1.0);
    }
    let root = sqrt(discriminant);
    return vec2(-b - root, -b + root);
}

// Lifted-condensation-level vertical profile. Three regimes are blended rather
// than two: stratus is a thin flat sheet, stratocumulus is a thicker broken
// sheet, and cumulus has a flat base with a billowing middle and a soft top
// (Nubis / HZD cloud model). A two-way stratus/cumulus blend left the middle of
// the type range with no distinct shape, so most of a partly cloudy sky read as
// the same flat slab.
fn height_profile(height_fraction: f32, cloud_type: f32) -> f32 {
    let stratus = saturate(remap(height_fraction, 0.0, 0.1, 0.0, 1.0))
        * saturate(remap(height_fraction, 0.15, 0.35, 1.0, 0.0));
    let stratocumulus = saturate(remap(height_fraction, 0.0, 0.05, 0.0, 1.0))
        * saturate(remap(height_fraction, 0.3, 0.6, 1.0, 0.0));
    let cumulus = saturate(remap(height_fraction, 0.0, 0.15, 0.0, 1.0))
        * saturate(remap(height_fraction, 0.45, 0.9, 1.0, 0.0));
    let t = saturate(cloud_type);
    let below_mid = mix(stratus, stratocumulus, saturate(t * 2.0));
    let above_mid = mix(stratocumulus, cumulus, saturate(t * 2.0 - 1.0));
    return mix(
        below_mid,
        above_mid,
        smoothstep(0.45, 0.55, t),
    );
}

/// Local fraction of the sky the deck covers, in [0, 1].
///
/// The measured regional cloud fraction is a share of the sky, and the coverage
/// channel of the weather map is baked as a rank (uniform over the tile), so the
/// fraction is used as a threshold on that rank: everything below
/// `1 - fraction` is genuinely clear air, and the band above it ramps from a
/// thin edge to the dense core of a system. Scaling the field instead (`coverage
/// * weather * 1.4`) left almost no clear sky, because an fBm concentrates its
/// values near the mean and the product therefore saturates everywhere.
fn weather_coverage(field: CloudField, weather_rank: f32) -> f32 {
    let fraction = saturate(field.coverage);
    let clear_below = 1.0 - fraction;
    let band = saturate((weather_rank - clear_below) / max(fraction, 0.02));
    // Resolved edge: the old linear ramp crossed from clear air to full coverage
    // at a constant rate, so its first texel was already a fifth of the way in
    // and sub-pixel rank noise read as a hard cut. The smoothstep keeps the same
    // endpoints and the same mean over a uniform rank, but its first quarter of
    // the band is the soft edge (`coverage * 0.25`), and the interior reaches
    // the dense core gradually.
    return smoothstep(0.0, 1.0, band);
}

// How far the density field is stretched along the wind. Convection in the
// boundary layer organizes into streets and rolls aligned with the wind, and an
// isotropic field reads as uniform popcorn no matter how correct its coverage
// is. This is a presentation approximation: the wind uniform is one measured
// site value, not a varying field, so the street axis does not turn with
// latitude.
const CLOUD_STREAK_STRETCH: f32 = 2.4;

/// Compress the horizontal part of a sample coordinate along `wind`, so the
/// features in a field sampled at the result are `stretch` times longer along
/// the wind than across it. The vertical coordinate is untouched.
///
/// This is a linear map of the sample coordinate, so the noise volume stays
/// seamless: its period simply grows by the same factor along the wind. The
/// caller's coordinate is body-fixed Cartesian, whose y axis is the spin axis,
/// so "horizontal" here is the equatorial plane; near the poles that plane is
/// not the local horizon, which is accepted as part of the same global-wind
/// approximation.
fn stretch_along_wind(p: vec3<f32>, wind: vec2<f32>, stretch: f32) -> vec3<f32> {
    let wind_length = length(wind);
    if wind_length < 1e-4 {
        return p;
    }
    let dir = wind / wind_length;
    let horizontal = p.xz;
    let along = dot(horizontal, dir);
    let stretched = horizontal - dir * along + dir * (along / max(stretch, 1.0));
    return vec3<f32>(stretched.x, p.y, stretched.y);
}

/// Mip level a march step of `step_m` can resolve.
///
/// The base volume holds six cells per tile, so one cell is
/// `1 / (noise_scale * 6)` metres across. A step shorter than a cell resolves
/// level zero; a step twice a cell resolves only the first mip, and so on. The
/// level is not clamped from above: past the last mip the sampler returns the
/// mean, which is exactly the right answer for a deck that no longer has
/// resolvable structure.
// Texels along one edge of the base noise volume. Must match `BASE_NOISE_RES`
// in `domain/services/cloud_noise.rs`; a mismatch would make the footprint
// filter blur the wrong scale. Guarded by a Rust test.
const CLOUD_BASE_NOISE_RES: f32 = 64.0;

/// Mip level that averages the field to the size of one screen pixel.
///
/// `density_lod` is driven by the ray step and knows only the feature size. At
/// altitude the step through a nadir deck is short while a pixel covers
/// kilometres, so the finest mips alias and cloud edges break into per-pixel
/// speckle. This level is derived from the pixel footprint instead: at the
/// equator the base texel is `1 / (noise_scale * CLOUD_BASE_NOISE_RES)` metres,
/// so a pixel covering `footprint_m` needs `log2(footprint / texel)` mips.
/// Up close the footprint is smaller than a texel and this returns zero.
fn footprint_lod(field: CloudField, footprint_m: f32) -> f32 {
    let texel_m = 1.0 / max(field.noise_scale * CLOUD_BASE_NOISE_RES, 1e-9);
    return max(log2(max(footprint_m / texel_m, 1.0)), 0.0);
}

fn density_lod(field: CloudField, step_m: f32) -> f32 {
    let cell_m = 1.0 / max(field.noise_scale * 6.0, 1e-9);
    return max(log2(max(step_m / cell_m, 1.0)), 0.0);
}

fn weather_uv(body_dir: vec3<f32>) -> vec2<f32> {
    let u = atan2(body_dir.z, body_dir.x) / (2.0 * PI) + 0.5;
    let v = asin(clamp(body_dir.y, -1.0, 1.0)) / PI + 0.5;
    return vec2(u, v);
}

/// Weather-map texel at a body direction, advected by the measured wind.
///
/// The map's fBm spans the whole sphere, so one tile puts every feature at
/// synoptic scale and a flight view sees a constant value. Sampling the
/// periodic map at an integer tiling factor adds regional structure; integer
/// multiples keep the longitude and pole seams closed, and scaling the whole UV
/// (drift included) preserves the wind's physical speed. `WEATHER_TILE * 3` fBm
/// cells keeps the largest features near 300 km.
///
/// The map is a body-fixed equirectangular field, so one UV unit spans the
/// equatorial circumference; dividing by it converts metres per second into UV
/// per second (latitude foreshortening is ignored, which is a presentation
/// approximation).
fn weather_sample(
    field: CloudField,
    weather_map: texture_2d<f32>,
    weather_map_sampler: sampler,
    body_dir: vec3<f32>,
) -> vec4<f32> {
    let drift = field.wind_direction * field.wind_speed * field.time_s
        / (2.0 * PI * max(field.bottom_radius, 1.0));
    return textureSampleLevel(
        weather_map,
        weather_map_sampler,
        (weather_uv(body_dir) + drift) * WEATHER_TILE,
        0.0,
    );
}

/// Deterministic hash in [0, 1) from one scalar.
///
/// The strike field must be reproducible for a pinned clock, so captures and
/// reruns of the same time agree. `sin`-hash is not cryptographic, and does not
/// need to be: it only decorrelates neighbouring cells.
fn lightning_hash(x: f32) -> f32 {
    return fract(sin(x * 12.9898) * 43758.5453);
}

/// Lightning emission at a body direction, in `[0, LIGHTNING_PEAK]` of the
/// local solar irradiance.
///
/// The strike field is a body-fixed horizontal grid keyed to the weather map's
/// UV. A ground fragment and a cloud sample directly above it evaluate the same
/// direction, so the lit ground and the flashing deck cannot disagree about
/// which column is striking. Cells strike only where the precipitation rank
/// shows deep convection; each strike is a short double pulse at its own phase
/// inside the bucket, so the planet does not flash in global synchrony.
fn cloud_lightning_emission(
    field: CloudField,
    weather: vec4<f32>,
    body_dir: vec3<f32>,
) -> f32 {
    // No deck, no storm. The terrain and sea keep a default `CloudShadow` until
    // the first cloud update, and a field without a shell must not produce a
    // static flash at time zero on the ground.
    if field.bottom_radius <= 0.0 || field.top_radius <= field.bottom_radius {
        return 0.0;
    }
    let precipitation = saturate(remap(weather.g, 0.70, 0.95, 0.0, 1.0));
    if precipitation <= 0.001 {
        return 0.0;
    }
    let cell = floor(weather_uv(body_dir) * LIGHTNING_CELLS);
    // Wrap the bucket so a long session cannot push the hash argument far
    // enough for f32 range reduction to degrade it.
    let bucket = floor(field.time_s / LIGHTNING_PERIOD_S) % 1021.0;
    let strike = lightning_hash(cell.x + cell.y * 71.0 + bucket * 131.0);
    if strike >= LIGHTNING_STRIKE_SHARE * precipitation {
        return 0.0;
    }
    // Each striking cell fires at its own phase inside the bucket.
    let phase = fract(field.time_s / LIGHTNING_PERIOD_S + strike);
    let main = exp(-phase * phase * LIGHTNING_PULSE_SHARPNESS);
    let secondary = phase - 0.12;
    let second = 0.4 * exp(-secondary * secondary * LIGHTNING_PULSE_SHARPNESS);
    return main + second;
}

// Cloud density at a body-fixed, planet-relative position, in [0, 1].
//
// `lod` picks the noise volume's mip level. A ray march through a distant deck
// takes steps kilometres long, and a step that long cannot resolve a 4 km cell:
// sampling the finest mip there aliases the field into blocky silhouettes, most
// visibly along the limb where one step spans the whole cell. Callers pass the
// level their step length can actually resolve, so the far deck is drawn from
// the same field at the scale it is being seen.
fn sample_density(
    field: CloudField,
    base_noise: texture_3d<f32>,
    base_noise_sampler: sampler,
    detail_noise: texture_3d<f32>,
    detail_noise_sampler: sampler,
    weather_map: texture_2d<f32>,
    weather_map_sampler: sampler,
    body_pos: vec3<f32>,
    lod: f32,
) -> f32 {
    let altitude = length(body_pos) - field.bottom_radius;
    let layer = max(field.top_radius - field.bottom_radius, 1.0);
    if altitude > layer {
        return 0.0;
    }
    let height_fraction = saturate(altitude / layer);
    let body_dir = normalize(body_pos);
    let weather = weather_sample(field, weather_map, weather_map_sampler, body_dir);
    // Green is the convective/precipitation rank: the deep end of it rains,
    // darkens the base and can strike. Everything below uses the same value, so
    // the shaft, the base and the flash agree about where the storm is.
    let precipitation = saturate(remap(weather.g, 0.62, 0.95, 0.0, 1.0));

    if altitude < 0.0 {
        // Precipitation shaft below the base. A raining cell leaves a veil that
        // thins downward; a clear cell leaves none, so the sub-base air stays
        // exactly empty where it was before. This is the only density the field
        // returns below the base, and the ground shadow march includes it.
        let depth = layer * PRECIPITATION_DEPTH_FRACTION;
        if precipitation <= 0.001 || altitude < -depth {
            return 0.0;
        }
        let falloff = 1.0 + altitude / depth;
        return saturate(precipitation * falloff * PRECIPITATION_DENSITY);
    }

    let wind_offset = vec3<f32>(field.wind_direction.x, 0.0, field.wind_direction.y)
        * (field.time_s * field.wind_speed * field.noise_scale);

    // Weather map: coverage carves clear air, cloud type morphs the profile.
    let coverage = weather_coverage(field, weather.r);
    if coverage < 0.01 {
        return 0.0;
    }
    // Morphology is regional, not global. Blue is the cloud-type rank: because
    // it is a rank, a threshold on it selects a share of the deck rather than a
    // slice of one narrow band, so one deck holds flat sheets, broken cells and
    // towering cumulus in different places instead of one shape everywhere.
    // Green is the convective-vigour rank: the top tenth of the map converts
    // actively, and the third above 0.55 is broken cumulus. Where convection is
    // deep the vertical profile is forced to its fullest, so towers rise out of
    // the deck at the weather that is actually raining.
    let region_type = mix(field.cloud_type, weather.b, field.morph_variation);
    let convection =
        saturate(remap(weather.g, 0.55, 0.9, 0.0, 1.0)) * field.morph_variation;
    let cloud_type = saturate(region_type + 0.4 * convection);
    let gradient = height_profile(height_fraction, cloud_type);
    if gradient <= 0.001 {
        return 0.0;
    }

    let sample_pos = body_pos * field.noise_scale + wind_offset;
    let base = textureSampleLevel(
        base_noise,
        base_noise_sampler,
        stretch_along_wind(sample_pos, field.wind_direction, CLOUD_STREAK_STRETCH),
        lod,
    );
    // Cell-size spectrum. The base volume's green/blue/alpha channels are Worley
    // octaves at 6/12/24 cells across the tile, so one fetch already carries
    // three cloud-cell sizes (roughly 4.5, 2.25 and 1.1 km at the Earth deck).
    // Re-weighting them changes the dominant cell size without moving the sample
    // coordinate - a coordinate warp was tried and produced swirls - and without
    // another fetch.
    //
    // The selector is regional plus per-cell: the weather map's smooth alpha
    // channel biases a whole system one way, and the coarse Worley channel makes
    // neighbouring cells differ, so one deck holds large soft masses beside
    // small broken cells instead of one repeated puff. Both are already fetched.
    // A coarser carve reads as a larger cell; a finer one breaks the same mass
    // into smaller cells.
    let low_fbm = base.g * 0.625 + base.b * 0.25 + base.a * 0.125;
    let regional_size = saturate(remap(weather.a, 0.25, 0.75, 0.0, 1.0));
    let size_selector = saturate(mix(regional_size, base.g, 0.65));
    // Selector zero reproduces the existing carve exactly, so the coverage
    // invariant is anchored at the current field; higher values push the carve
    // toward the finer octaves and break one mass into smaller cells.
    let fine_fbm = base.b * 0.35 + base.a * 0.65;
    let cell_fbm = mix(low_fbm, fine_fbm, size_selector);
    var base_density = remap(base.r, cell_fbm - 1.0, 1.0, 0.0, 1.0);
    base_density = base_density * gradient;
    let density_with_coverage = saturate(remap(base_density, 1.0 - coverage, 1.0, 0.0, 1.0));
    if density_with_coverage <= 0.001 {
        return 0.0;
    }

    // The erosion follows the same street axis, so cell edges are fibrous
    // along the wind instead of randomly ragged.
    let detail = textureSampleLevel(
        detail_noise,
        detail_noise_sampler,
        stretch_along_wind(
            sample_pos * field.detail_scale + wind_offset * 1.5,
            field.wind_direction,
            CLOUD_STREAK_STRETCH,
        ),
        lod,
    );
    let high_fbm = detail.r * 0.625 + detail.g * 0.25 + detail.b * 0.125;
    // HZD/Nubis: invert the detail Worley at the cloud base so the first few
    // hundred metres are fibrous and translucent, then use the non-inverted
    // field toward the top so the upper body stays compact. The old curve did
    // the opposite, which made every cloud look like it had a hard, dense slab
    // for a base and a frayed top.
    let erosion = mix(
        high_fbm,
        1.0 - high_fbm,
        saturate(1.0 - height_fraction * 1.6),
    );
    let final_density = saturate(remap(
        density_with_coverage,
        erosion * field.erosion_scale * 0.55,
        1.0,
        0.0,
        1.0,
    ));
    // A raining cell is darker at its base: the tower above removes the light
    // that would otherwise reach it, and the cell carries more liquid water.
    // Extinction rises through the same optical-depth path as the rest of the
    // deck, so it also darkens the ground shadow under that cell.
    let base_weight = saturate(1.0 - height_fraction * 2.5);
    let base_gain = 1.0 + CONVECTIVE_BASE_DARKENING * precipitation * base_weight;
    return saturate(final_density * field.density_scale * base_gain);
}

/// Rotate `v` by the unit quaternion `q` (xyz = axis*sin, w = cos).
fn rotate_by_quat(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

/// Gate on how far the Sun is above a sample's local horizon: direct sunlight
/// only reaches a sample while the Sun is up. At cloud altitude the geometric
/// horizon sits slightly below the tangent plane (`acos(sqrt(1 - (R/(R+h))^2))`
/// is about 1.8 degrees at 3 km), so the gate opens a little below zero and
/// fades through civil twilight. Without it the sun march reports a clear path
/// for a below-horizon Sun and lights the night-side deck with the full solar
/// irradiance.
fn cloud_sun_gate(cos_elevation: f32) -> f32 {
    return smoothstep(-0.05, 0.02, cos_elevation);
}

/// Density-length (density times path length, in the field's units) along
/// `dir_body` from a point below the deck out through its top. Zero when the
/// point is not under the deck or the ray misses it.
///
/// This is the one march both the ground shadow (along the Sun) and the sea's
/// mirror path (along the reflected view) use, so a reflected deck has exactly
/// the opacity of the deck drawn above it.
fn cloud_deck_density_length(
    field: CloudField,
    body_pos: vec3<f32>,
    dir_body: vec3<f32>,
    base_noise: texture_3d<f32>,
    base_noise_sampler: sampler,
    detail_noise: texture_3d<f32>,
    detail_noise_sampler: sampler,
    weather_map: texture_2d<f32>,
    weather_map_sampler: sampler,
) -> f32 {
    if field.bottom_radius <= 0.0 || dot(dir_body, dir_body) < 1e-6 {
        return 0.0;
    }
    // A deck below the fragment cannot shadow it, and a ray that starts inside
    // the shell is not the geometry either caller asks about.
    if length(body_pos) >= field.bottom_radius {
        return 0.0;
    }
    let dir = normalize(dir_body);
    let bottom = ray_sphere(body_pos, dir, field.bottom_radius);
    let top = ray_sphere(body_pos, dir, field.top_radius);
    // The fragment sits inside both spheres, so the ray leaves the air below the
    // base at the far root of the base sphere and leaves the deck at the far
    // root of the top sphere.
    let base_exit = bottom.y;
    let exit = top.y;
    if base_exit <= 0.0 || exit <= base_exit {
        return 0.0;
    }
    // Precipitation shaft below the base. It is smooth, so one midpoint sample
    // over the sub-base segment captures it without spending the deck's step
    // budget; clear air returns zero there, leaving every non-convective shadow
    // exactly as it was.
    let shaft_mid = body_pos + dir * (0.5 * base_exit);
    var density_length = sample_density(
        field,
        base_noise,
        base_noise_sampler,
        detail_noise,
        detail_noise_sampler,
        weather_map,
        weather_map_sampler,
        shaft_mid,
        density_lod(field, base_exit),
    ) * base_exit;

    // The deck itself, base to top on its own step count.
    let steps = f32(CLOUD_DECK_MARCH_STEPS);
    let step_length = (exit - base_exit) / steps;
    let lod = density_lod(field, step_length);
    for (var i: u32 = 0u; i < CLOUD_DECK_MARCH_STEPS; i = i + 1u) {
        let sample_pos = body_pos + dir * (base_exit + (f32(i) + 0.5) * step_length);
        density_length += sample_density(
            field,
            base_noise,
            base_noise_sampler,
            detail_noise,
            detail_noise_sampler,
            weather_map,
            weather_map_sampler,
            sample_pos,
            lod,
        ) * step_length;
    }
    return density_length;
}

/// Radiance an optically thick deck returns downward toward a surface below it.
///
/// Cloud droplets are nearly conservative scatterers, so a thick deck reflects
/// most of the sunlight it intercepts as a near-Lambertian layer:
/// `albedo * E * cos(sun zenith) / PI`, tinted white at the sunlit top. The sea
/// uses this as the radiance in its mirror direction whenever the deck is in
/// the way, which is what stops an overcast sea from reflecting a blue sky that
/// is not there. The forward-scattering lobe is deliberately omitted: from
/// below, a water cloud's diffuse transmission dominates its directed lobe.
fn cloud_deck_diffuse_radiance(
    field: CloudField,
    sun_direction_body: vec3<f32>,
    sun_irradiance: vec3<f32>,
    sun_transmittance: vec3<f32>,
    surface_position_body: vec3<f32>,
) -> vec3<f32> {
    if field.bottom_radius <= 0.0 {
        return vec3(0.0);
    }
    let sun_elevation = dot(normalize(surface_position_body), sun_direction_body);
    let sun_cos = saturate(sun_elevation);
    return sun_irradiance * sun_transmittance * (CLOUD_ALBEDO / PI) * sun_cos
        * cloud_sun_gate(sun_elevation);
}

/// Fraction of direct sunlight that survives the cloud deck between a ground
/// point and the Sun, in [0, 1].
///
/// `planet_relative_pos` is the ground position in the inertial render frame,
/// relative to the planet centre; the function rotates it and the Sun into the
/// body-fixed frame the density field lives in. The march uses the same field
/// and the same extinction coefficient the volumetric deck is drawn with, so a
/// shadow is exactly as opaque as the cloud above it. The result includes the
/// documented diffuse floor. Presentation only: it scales the direct-sun term
/// and never touches terrain height, collision, altitude, or simulation state.
fn cloud_shadow_visibility(
    shadow: CloudShadow,
    planet_relative_pos: vec3<f32>,
    base_noise: texture_3d<f32>,
    base_noise_sampler: sampler,
    detail_noise: texture_3d<f32>,
    detail_noise_sampler: sampler,
    weather_map: texture_2d<f32>,
    weather_map_sampler: sampler,
) -> f32 {
    // No deck reported yet, or a degenerate Sun direction.
    if shadow.field.bottom_radius <= 0.0
        || dot(shadow.sun_direction, shadow.sun_direction) < 1e-6 {
        return 1.0;
    }
    let body_pos = rotate_by_quat(shadow.inertial_to_body, planet_relative_pos);
    let sun_body = normalize(rotate_by_quat(shadow.inertial_to_body, shadow.sun_direction));
    let field = shadow.field;
    // A deck below the fragment cannot shadow it.
    if length(body_pos) >= field.bottom_radius {
        return 1.0;
    }
    // Clear-sky rejection before the density march. A ground pixel with both a
    // clear column overhead and a clear gap toward the Sun cannot receive a
    // cloud shadow, so it skips the six-step 3D march entirely. Two 2D weather
    // samples cost a fraction of one march step, and the sunward probe keeps a
    // low-Sun shadow from a neighbouring cell.
    let body_dir = normalize(body_pos);
    let overhead = weather_sample(field, weather_map, weather_map_sampler, body_dir);
    let sunward_pos =
        body_pos + sun_body * max(field.top_radius - length(body_pos), 0.0);
    let sunward = weather_sample(
        field,
        weather_map,
        weather_map_sampler,
        normalize(sunward_pos),
    );
    if weather_coverage(field, max(overhead.r, sunward.r)) < 0.01 {
        return 1.0;
    }
    let density_length = cloud_deck_density_length(
        field,
        body_pos,
        sun_body,
        base_noise,
        base_noise_sampler,
        detail_noise,
        detail_noise_sampler,
        weather_map,
        weather_map_sampler,
    );
    let transmittance = exp(-density_length * field.absorption);
    return mix(CLOUD_SHADOW_DIFFUSE_FLOOR, 1.0, transmittance);
}
