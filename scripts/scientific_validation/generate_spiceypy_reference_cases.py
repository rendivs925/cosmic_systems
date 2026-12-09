#!/usr/bin/env python3
"""Print the CSPICE values recorded in reference_cases_v1.ron.

This is a validation-only reproduction tool. Install SpiceyPy outside the
repository, then run it from the repository root with the pinned kernels
provisioned. It neither participates in runtime simulation nor updates cases.
"""

import argparse
import math
import re

import spiceypy as spice


KERNEL_ROOT = "assets/large_files/kernels/de440"


def load(*kernel_names):
    spice.kclear()
    for kernel_name in kernel_names:
        spice.furnsh(f"{KERNEL_ROOT}/{kernel_name}")


def values(items):
    return " ".join(format(value, ".17g") for value in items)


CASE_IDS = (
    "earth-orientation-j2000-cspice",
    "ksc-earth-fixed-cspice",
    "sun-from-earth-j2000-cspice",
    "earth-two-body-7000km-cspice",
    "earth-two-body-leo-one-day-cspice",
    "earth-two-body-high-eccentricity-cspice",
    "earth-two-body-hyperbolic-cspice",
    "earth-two-body-parabolic-cspice",
    "earth-two-body-periapsis-passage-cspice",
    "earth-j2-7000km-cspice",
    "earth-moon-sun-7000km-cspice",
    "planet-sun-7000km-cspice",
)

# Periapsis radius, eccentricity and starting true anomaly for the propagation
# cases that exercise open and highly eccentric conics.
CONIC_CASES = {
    "earth-two-body-high-eccentricity-cspice": (7000.0, 0.9, 45.0, 21_600.0),
    "earth-two-body-hyperbolic-cspice": (7000.0, 2.0, 60.0, 14_400.0),
    "earth-two-body-parabolic-cspice": (7000.0, 1.0, 60.0, 7_200.0),
    "earth-two-body-periapsis-passage-cspice": (7000.0, 0.9, 270.0, 3_448.0),
}


def conic_state(rp_km, eccentricity, true_anomaly_deg, gm_km3_s2):
    """Perifocal state (km, km/s) on a conic at a true anomaly."""
    true_anomaly_rad = math.radians(true_anomaly_deg)
    semi_latus_rectum_km = rp_km * (1.0 + eccentricity)
    radius_km = semi_latus_rectum_km / (
        1.0 + eccentricity * math.cos(true_anomaly_rad)
    )
    speed_scale = math.sqrt(gm_km3_s2 / semi_latus_rectum_km)
    return [
        radius_km * math.cos(true_anomaly_rad),
        radius_km * math.sin(true_anomaly_rad),
        0.0,
        -speed_scale * math.sin(true_anomaly_rad),
        speed_scale * (eccentricity + math.cos(true_anomaly_rad)),
        0.0,
    ]


def point_mass_acceleration(position_km, gm_km3_s2, body_km):
    offset = [p - b for p, b in zip(position_km, body_km)]
    distance = math.sqrt(sum(value * value for value in offset))
    return [-gm_km3_s2 * value / distance**3 for value in offset]


def differential_acceleration(position_km, body_km, gm_km3_s2):
    """Same-epoch tidal acceleration relative to the accelerating Earth origin."""
    to_body = [b - p for p, b in zip(position_km, body_km)]
    body_distance = math.sqrt(sum(value * value for value in to_body))
    origin_distance = math.sqrt(sum(value * value for value in body_km))
    return [
        gm_km3_s2 * (offset / body_distance**3 - origin / origin_distance**3)
        for offset, origin in zip(to_body, body_km)
    ]


def load_earth_j2_model():
    """Read the pinned EGM2008 degree-two values used by the runtime."""
    text = open(
        "assets/large_files/kernels/de440/egm2008_earth_j2.ron", encoding="utf-8"
    ).read()
    reference_radius_m = float(
        re.search(r"reference_radius_m:\s*([0-9_.eE+-]+)", text).group(1).replace("_", "")
    )
    j2 = float(re.search(r"j2:\s*([0-9_.eE+-]+)", text).group(1).replace("_", ""))
    return reference_radius_m / 1000.0, j2


def j2_acceleration(position_km, gm_km3_s2, model, pole):
    reference_radius_km, j2 = model
    r_sq = sum(value * value for value in position_km)
    r = math.sqrt(r_sq)
    pole_norm = math.sqrt(sum(value * value for value in pole))
    pole = [value / pole_norm for value in pole]
    z = sum(p * k for p, k in zip(position_km, pole))
    factor = 1.5 * j2 * gm_km3_s2 * reference_radius_km**2 / (r_sq * r_sq * r)
    return [
        factor * (position_km[index] * (5.0 * z * z / r_sq - 1.0) - 2.0 * z * pole[index])
        for index in range(3)
    ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--case", choices=CASE_IDS)
    selected_case = parser.parse_args().case

    load("naif0012.tls", "pck00011.tpc", "gm_de440.tpc", "de440s.bsp")
    epoch = spice.str2et("JD 2451545.0 TDB")

    rotation, angular_velocity = spice.xf2rav(spice.sxform("J2000", "IAU_EARTH", epoch))
    if selected_case in (None, "earth-orientation-j2000-cspice"):
        print("earth-orientation-j2000-cspice quaternion_wxyz", values(spice.m2q(rotation)))
        print("earth-orientation-j2000-cspice angular_velocity_rad_s", values(angular_velocity))

    radii_km = spice.bodvrd("EARTH", "RADII", 3)[1]
    flattening = (radii_km[0] - radii_km[2]) / radii_km[0]
    ksc_position_km = spice.georec(
        math.radians(-80.6480), math.radians(28.5721), 0.003, radii_km[0], flattening
    )
    if selected_case in (None, "ksc-earth-fixed-cspice"):
        print("ksc-earth-fixed-cspice position_km", values(ksc_position_km))

    sun_state_km_kmps, _ = spice.spkezr("SUN", epoch, "J2000", "NONE", "EARTH")
    if selected_case in (None, "sun-from-earth-j2000-cspice"):
        print("sun-from-earth-j2000-cspice direction", values(spice.vhat(sun_state_km_kmps[:3])))

    earth_gm_km3_s2 = spice.bodvrd("EARTH", "GM", 1)[1][0]
    if selected_case in (None, "earth-two-body-7000km-cspice"):
        print("earth-two-body-7000km-cspice gm_km3_s2", format(earth_gm_km3_s2, ".17g"))
    state_km_kmps = [7000.0, 0.0, 0.0, 0.0, math.sqrt(earth_gm_km3_s2 / 7000.0), 0.0]
    propagated_km_kmps = spice.conics(
        spice.oscelt(state_km_kmps, epoch, earth_gm_km3_s2), epoch + 86_400.0
    )
    if selected_case in (None, "earth-two-body-leo-one-day-cspice"):
        print("earth-two-body-leo-one-day-cspice state_km_kmps", values(propagated_km_kmps))

    for case_id, (rp_km, eccentricity, true_anomaly_deg, duration_s) in CONIC_CASES.items():
        if selected_case not in (None, case_id):
            continue
        initial_km_kmps = conic_state(rp_km, eccentricity, true_anomaly_deg, earth_gm_km3_s2)
        final_km_kmps = spice.conics(
            spice.oscelt(initial_km_kmps, epoch, earth_gm_km3_s2), epoch + duration_s
        )
        print(f"{case_id} initial_state_m_mps", values(v * 1000.0 for v in initial_km_kmps))
        print(f"{case_id} final_state_m_mps", values(v * 1000.0 for v in final_km_kmps))
        print(f"{case_id} duration_s", format(duration_s, ".17g"))

    vehicle_km = (7000.0, 0.0, 0.0)
    vehicle_m = [value * 1000.0 for value in vehicle_km]
    earth_point_km_s2 = point_mass_acceleration(vehicle_km, earth_gm_km3_s2, (0.0, 0.0, 0.0))

    if selected_case in (None, "earth-j2-7000km-cspice"):
        model = load_earth_j2_model()
        pole = spice.pxform("IAU_EARTH", "J2000", epoch)[:, 2]
        acceleration = [
            point + j2
            for point, j2 in zip(
                earth_point_km_s2,
                j2_acceleration(vehicle_km, earth_gm_km3_s2, model, pole),
            )
        ]
        print(
            "earth-j2-7000km-cspice acceleration_mps2",
            values(value * 1000.0 for value in acceleration),
        )

    if selected_case in (None, "earth-moon-sun-7000km-cspice"):
        acceleration = earth_point_km_s2[:]
        for body in ("SUN", "MOON"):
            mu = spice.bodvrd(body, "GM", 1)[1][0]
            state, _ = spice.spkezr(body, epoch, "J2000", "NONE", "EARTH")
            differential = differential_acceleration(vehicle_km, state[:3], mu)
            acceleration = [a + b for a, b in zip(acceleration, differential)]
        print(
            "earth-moon-sun-7000km-cspice acceleration_mps2",
            values(value * 1000.0 for value in acceleration),
        )

    if selected_case in (None, "planet-sun-7000km-cspice"):
        sun_mu = spice.bodvrd("SUN", "GM", 1)[1][0]
        sun_state, _ = spice.spkezr("SUN", epoch, "J2000", "NONE", "EARTH")
        acceleration = [
            point + tidal
            for point, tidal in zip(
                earth_point_km_s2,
                differential_acceleration(vehicle_km, sun_state[:3], sun_mu),
            )
        ]
        print(
            "planet-sun-7000km-cspice acceleration_mps2",
            values(value * 1000.0 for value in acceleration),
        )


if __name__ == "__main__":
    main()
