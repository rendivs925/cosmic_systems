#!/usr/bin/env python3
"""Generate the independent Earth-Moon-Sun trajectory reference values.

The perturbing-body states come from JPL Horizons (DE441 geometric ICRF vectors
relative to the Earth body centre), not from the project's SPICE kernel. The
integrator is a fixed-step classical RK4 over Earth point mass plus lunar and
solar differential acceleration, deliberately independent of the Rust DOP853
implementation under test. It shares only the validated GM values with the
runtime, not its propagation code.

Run from the repository root (network access required for the Horizons query):

    python3 scripts/scientific_validation/generate_earth_moon_sun_trajectory_reference.py

Print the values used by `earth-earth-moon-sun-leo-six-hours-rk4` in
`assets/configs/scientific_validation/reference_cases_v1.ron`, plus a half-step
convergence check and the Horizons epochs actually fetched.
"""

import math
import re
import urllib.request

GM_CONFIG = "assets/large_files/kernels/de440/gm_de440.tpc"

START_JD_TDB = 2_451_545.0
DURATION_S = 6.0 * 3_600.0
CHECKPOINTS_S = (3_600.0, 10_800.0, 21_600.0)
REFERENCE_STEP_S = 2.0
CONVERGENCE_STEP_S = 1.0
PERTURBER_SAMPLE_S = 600.0

EARTH_RADIUS_M = 7_000_000.0
INCLINATION_RAD = math.radians(51.6)

HORIZONS_URL = "https://ssd.jpl.nasa.gov/api/horizons.api"
PERTURBERS = {
    "moon": ("301", "Moon (301)"),
    "sun": ("10", "Sun (10)"),
}


def read_gm_m3_s2(kernel_index: str) -> float:
    text = open(GM_CONFIG, encoding="utf-8").read()
    match = re.search(
        rf"{kernel_index}\s*=\s*\(\s*([0-9EeDd+.-]+)\s*\)", text
    )
    if match is None:
        raise SystemExit(f"{kernel_index} is missing from gm_de440.tpc")
    gm_km3_s2 = float(match.group(1).replace("D", "E").replace("d", "e"))
    return gm_km3_s2 * 1.0e9


def fetch_horizons_vectors(command: str) -> str:
    start = "2000-01-01 12:00"
    stop = "2000-01-01 18:00"
    # Unitless stepping divides the six-hour span into 36 intervals of ten
    # minutes; Horizons rejects sub-minute unit strings.
    query = (
        f"{HORIZONS_URL}?format=text&COMMAND='{command}'"
        "&OBJ_DATA='NO'&MAKE_EPHEM='YES'&EPHEM_TYPE='VECTORS'"
        "&CENTER='500@399'"
        f"&START_TIME='{start.replace(' ', '%20')}'"
        f"&STOP_TIME='{stop.replace(' ', '%20')}'"
        "&STEP_SIZE='36'&REF_PLANE='FRAME'&VEC_TABLE='2'"
    )
    with urllib.request.urlopen(query, timeout=60) as response:
        text = response.read().decode("utf-8")
    if "$$SOE" not in text or "$$EOE" not in text:
        raise SystemExit(f"Horizons returned no vector table for {command}:\n{text[:400]}")
    return text


def parse_vector_table(text: str):
    body = text[text.index("$$SOE") + len("$$SOE") : text.index("$$EOE")]
    samples = []
    jd = None
    position = None
    for line in body.splitlines():
        line = line.strip()
        if not line:
            continue
        if "= A.D." in line:
            qed = float(line.split("=")[0])
            jd = qed
            position = []
        elif line.startswith("X ="):
            parts = re.findall(r"[XYZ]\s*=\s*(-?[0-9.Ee+-]+)", line)
            position = [float(value) for value in parts]
        elif line.startswith("VX="):
            parts = re.findall(r"V[XYZ]\s*=\s*(-?[0-9.Ee+-]+)", line)
            velocity = [float(value) for value in parts]
            if jd is None or position is None or len(position) != 3 or len(velocity) != 3:
                raise SystemExit(f"unparsed Horizons vector block:\n{line}")
            samples.append(
                (
                    (jd - START_JD_TDB) * 86_400.0,
                    [value * 1_000.0 for value in position],
                    [value * 1_000.0 for value in velocity],
                )
            )
            position = None
    if len(samples) < 2:
        raise SystemExit("Horizons vector table needs at least two epochs")
    return samples


def hermite(samples, t_s: float):
    """Cubic Hermite state of one perturbing body at `t_s` seconds."""
    if t_s <= samples[0][0]:
        return samples[0][1], samples[0][2]
    if t_s >= samples[-1][0]:
        return samples[-1][1], samples[-1][2]
    for (t0, p0, v0), (t1, p1, v1) in zip(samples, samples[1:]):
        if t0 <= t_s <= t1:
            h = t1 - t0
            s = (t_s - t0) / h
            s2 = s * s
            s3 = s2 * s
            h00 = 2.0 * s3 - 3.0 * s2 + 1.0
            h10 = s3 - 2.0 * s2 + s
            h01 = -2.0 * s3 + 3.0 * s2
            h11 = s3 - s2
            position = [
                h00 * p0[i] + h10 * h * v0[i] + h01 * p1[i] + h11 * h * v1[i]
                for i in range(3)
            ]
            velocity = [
                (6.0 * s2 - 6.0 * s) / h * p0[i]
                + (3.0 * s2 - 4.0 * s + 1.0) * v0[i]
                + (-6.0 * s2 + 6.0 * s) / h * p1[i]
                + (3.0 * s2 - 2.0 * s) * v1[i]
                for i in range(3)
            ]
            return position, velocity
    raise AssertionError("unreachable")


def point_mass_acceleration(position_m, mu_m3_s2: float):
    r_sq = sum(value * value for value in position_m)
    r = math.sqrt(r_sq)
    scale = -mu_m3_s2 / (r_sq * r)
    return [scale * value for value in position_m]


def differential_acceleration(
    mu_m3_s2: float, position_m, perturbing_position_m
):
    """g(vehicle) - g(Earth centre), the tide that survives the frame shift."""
    to_vehicle = [p - b for p, b in zip(position_m, perturbing_position_m)]
    vehicle_distance = math.sqrt(sum(value * value for value in to_vehicle))
    origin_distance = math.sqrt(
        sum(value * value for value in perturbing_position_m)
    )
    return [
        -mu_m3_s2
        * (
            to_vehicle[i] / vehicle_distance**3
            + perturbing_position_m[i] / origin_distance**3
        )
        for i in range(3)
    ]


def acceleration(
    position_m, t_s, mu_earth, mu_moon, mu_sun, moon_samples, sun_samples
):
    moon_position, _ = hermite(moon_samples, t_s)
    sun_position, _ = hermite(sun_samples, t_s)
    acceleration_m_s2 = point_mass_acceleration(position_m, mu_earth)
    lunar = differential_acceleration(mu_moon, position_m, moon_position)
    solar = differential_acceleration(mu_sun, position_m, sun_position)
    return [a + b + c for a, b, c in zip(acceleration_m_s2, lunar, solar)]


def derivative(state, t_s, mu_earth, mu_moon, mu_sun, moon_samples, sun_samples):
    return [
        state[3],
        state[4],
        state[5],
        *acceleration(
            state[0:3], t_s, mu_earth, mu_moon, mu_sun, moon_samples, sun_samples
        ),
    ]


def rk4_step(state, t_s, step_s, mu_earth, mu_moon, mu_sun, moon_samples, sun_samples):
    k1 = derivative(state, t_s, mu_earth, mu_moon, mu_sun, moon_samples, sun_samples)
    k2_state = [state[i] + 0.5 * step_s * k1[i] for i in range(6)]
    k2 = derivative(
        k2_state,
        t_s + 0.5 * step_s,
        mu_earth,
        mu_moon,
        mu_sun,
        moon_samples,
        sun_samples,
    )
    k3_state = [state[i] + 0.5 * step_s * k2[i] for i in range(6)]
    k3 = derivative(
        k3_state,
        t_s + 0.5 * step_s,
        mu_earth,
        mu_moon,
        mu_sun,
        moon_samples,
        sun_samples,
    )
    k4_state = [state[i] + step_s * k3[i] for i in range(6)]
    k4 = derivative(
        k4_state,
        t_s + step_s,
        mu_earth,
        mu_moon,
        mu_sun,
        moon_samples,
        sun_samples,
    )
    return [
        state[i]
        + step_s * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]) / 6.0
        for i in range(6)
    ]


def propagate(mu_earth, mu_moon, mu_sun, moon_samples, sun_samples, step_s):
    speed_mps = math.sqrt(mu_earth / EARTH_RADIUS_M)
    state = [
        EARTH_RADIUS_M,
        0.0,
        0.0,
        0.0,
        speed_mps * math.cos(INCLINATION_RAD),
        speed_mps * math.sin(INCLINATION_RAD),
    ]
    initial = list(state)
    samples = {}
    elapsed_s = 0.0
    while elapsed_s < CHECKPOINTS_S[-1] - 1.0e-9:
        state = rk4_step(
            state,
            elapsed_s,
            step_s,
            mu_earth,
            mu_moon,
            mu_sun,
            moon_samples,
            sun_samples,
        )
        elapsed_s += step_s
        for checkpoint_s in CHECKPOINTS_S:
            if abs(elapsed_s - checkpoint_s) < 1.0e-9:
                samples[checkpoint_s] = list(state)
    return initial, samples


def format_values(values):
    return " ".join(format(value, ".17g") for value in values)


def main():
    mu_earth = read_gm_m3_s2("BODY399_GM")
    mu_moon = read_gm_m3_s2("BODY301_GM")
    mu_sun = read_gm_m3_s2("BODY10_GM")

    moon_samples = parse_vector_table(fetch_horizons_vectors(PERTURBERS["moon"][0]))
    sun_samples = parse_vector_table(fetch_horizons_vectors(PERTURBERS["sun"][0]))
    for name, body_samples in (("moon", moon_samples), ("sun", sun_samples)):
        spacing = body_samples[1][0] - body_samples[0][0]
        # Horizons prints JDTDB to 1e-9 day (~86 us), so nominal 600 s
        # spacing arrives as 599.99996 s.
        if abs(spacing - PERTURBER_SAMPLE_S) > 0.01:
            raise SystemExit(f"{name} sample spacing is {spacing} s, expected {PERTURBER_SAMPLE_S}")

    initial, checkpoint_samples = propagate(
        mu_earth, mu_moon, mu_sun, moon_samples, sun_samples, REFERENCE_STEP_S
    )
    _, half_step_samples = propagate(
        mu_earth, mu_moon, mu_sun, moon_samples, sun_samples, CONVERGENCE_STEP_S
    )

    print("earth-earth-moon-sun-leo-six-hours-rk4 initial_state_m_mps", format_values(initial))
    for checkpoint_s in CHECKPOINTS_S:
        print(
            f"earth-earth-moon-sun-leo-six-hours-rk4 checkpoint_{checkpoint_s}_s",
            format_values(checkpoint_samples[checkpoint_s]),
        )

    worst_position_m = 0.0
    worst_velocity_mps = 0.0
    for checkpoint_s in CHECKPOINTS_S:
        reference = checkpoint_samples[checkpoint_s]
        half = half_step_samples[checkpoint_s]
        worst_position_m = max(
            worst_position_m, math.dist(reference[0:3], half[0:3])
        )
        worst_velocity_mps = max(
            worst_velocity_mps, math.dist(reference[3:6], half[3:6])
        )
    print("half_step_max_position_difference_m", format_values([worst_position_m]))
    print("half_step_max_velocity_difference_mps", format_values([worst_velocity_mps]))
    print(
        "horizons_moon_epochs_tdb",
        format_values([moon_samples[0][0], moon_samples[-1][0]]),
    )


if __name__ == "__main__":
    main()
