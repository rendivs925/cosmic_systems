#!/usr/bin/env python3
"""Generate the independent Earth-J2 trajectory reference values.

The reference uses the pinned EGM2008 degree-two field and the CSPICE-validated
ICRF/J2000 Earth pole (the recorded J2000 orientation is a rotation about +Z, so
the pole is +Z). The integrator is a fixed-step classical RK4, deliberately
independent of the Rust DOP853 implementation under test. It shares only the
validated field inputs, not the propagation code.

Run from the repository root:

    python3 scripts/scientific_validation/generate_j2_trajectory_reference.py

Print the values used by `earth-j2-leo-six-hours-rk4` in
`assets/configs/scientific_validation/reference_cases_v1.ron`, plus a
half-step convergence check.
"""

import math
import re

J2_CONFIG = "assets/large_files/kernels/de440/egm2008_earth_j2.ron"
GM_CONFIG = "assets/large_files/kernels/de440/gm_de440.tpc"

EARTH_RADIUS_M = 7_000_000.0
INCLINATION_RAD = math.radians(51.6)
CHECKPOINTS_S = (3_600.0, 10_800.0, 21_600.0)
REFERENCE_STEP_S = 0.5
CONVERGENCE_STEP_S = 0.25


def read_j2_model():
    text = open(J2_CONFIG, encoding="utf-8").read()
    reference_radius_m = float(
        re.search(r"reference_radius_m:\s*([0-9_.eE+-]+)", text)
        .group(1)
        .replace("_", "")
    )
    j2 = float(
        re.search(r"j2:\s*([0-9_.eE+-]+)", text).group(1).replace("_", "")
    )
    return reference_radius_m, j2


def read_earth_gm_m3_s2():
    text = open(GM_CONFIG, encoding="utf-8").read()
    match = re.search(
        r"BODY399_GM\s*=\s*\(\s*([0-9EeDd+.-]+)\s*\)", text
    )
    if match is None:
        raise SystemExit("BODY399_GM is missing from gm_de440.tpc")
    gm_km3_s2 = float(match.group(1).replace("D", "E").replace("d", "e"))
    return gm_km3_s2 * 1.0e9


def acceleration_m_s2(state, mu_m3_s2, reference_radius_m, j2):
    x, y, z = state[0], state[1], state[2]
    r_squared = x * x + y * y + z * z
    r = math.sqrt(r_squared)
    point_scale = -mu_m3_s2 / (r_squared * r)
    factor = (
        1.5
        * j2
        * mu_m3_s2
        * reference_radius_m
        * reference_radius_m
        / (r_squared * r_squared * r)
    )
    z_ratio_squared = z * z / r_squared
    return [
        point_scale * x + factor * (x * (5.0 * z_ratio_squared - 1.0)),
        point_scale * y + factor * (y * (5.0 * z_ratio_squared - 1.0)),
        point_scale * z + factor * (z * (5.0 * z_ratio_squared - 1.0) - 2.0 * z),
    ]


def derivative(state, mu_m3_s2, reference_radius_m, j2):
    acceleration = acceleration_m_s2(
        state, mu_m3_s2, reference_radius_m, j2
    )
    return [state[3], state[4], state[5], *acceleration]


def rk4_step(state, step_s, mu_m3_s2, reference_radius_m, j2):
    k1 = derivative(state, mu_m3_s2, reference_radius_m, j2)
    k2_state = [state[i] + 0.5 * step_s * k1[i] for i in range(6)]
    k2 = derivative(k2_state, mu_m3_s2, reference_radius_m, j2)
    k3_state = [state[i] + 0.5 * step_s * k2[i] for i in range(6)]
    k3 = derivative(k3_state, mu_m3_s2, reference_radius_m, j2)
    k4_state = [state[i] + step_s * k3[i] for i in range(6)]
    k4 = derivative(k4_state, mu_m3_s2, reference_radius_m, j2)
    return [
        state[i]
        + step_s
        * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i])
        / 6.0
        for i in range(6)
    ]


def propagate(mu_m3_s2, reference_radius_m, j2, step_s):
    speed_mps = math.sqrt(mu_m3_s2 / EARTH_RADIUS_M)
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
            state, step_s, mu_m3_s2, reference_radius_m, j2
        )
        elapsed_s += step_s
        for checkpoint_s in CHECKPOINTS_S:
            if abs(elapsed_s - checkpoint_s) < 1.0e-9:
                samples[checkpoint_s] = list(state)
    return initial, samples


def format_values(values):
    return " ".join(format(value, ".17g") for value in values)


def main():
    reference_radius_m, j2 = read_j2_model()
    mu_m3_s2 = read_earth_gm_m3_s2()
    initial, samples = propagate(
        mu_m3_s2, reference_radius_m, j2, REFERENCE_STEP_S
    )
    _, half_step_samples = propagate(
        mu_m3_s2, reference_radius_m, j2, CONVERGENCE_STEP_S
    )

    print("earth-j2-leo-six-hours-rk4 initial_state_m_mps", format_values(initial))
    for checkpoint_s in CHECKPOINTS_S:
        print(
            f"earth-j2-leo-six-hours-rk4 checkpoint_{checkpoint_s}_s",
            format_values(samples[checkpoint_s]),
        )

    worst_position_m = 0.0
    worst_velocity_mps = 0.0
    for checkpoint_s in CHECKPOINTS_S:
        reference = samples[checkpoint_s]
        half = half_step_samples[checkpoint_s]
        worst_position_m = max(
            worst_position_m,
            math.dist(reference[0:3], half[0:3]),
        )
        worst_velocity_mps = max(
            worst_velocity_mps,
            math.dist(reference[3:6], half[3:6]),
        )
    print("half_step_max_position_difference_m", format_values([worst_position_m]))
    print("half_step_max_velocity_difference_mps", format_values([worst_velocity_mps]))


if __name__ == "__main__":
    main()
