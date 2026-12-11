# Analytic Orbit Markers Specification

## Purpose

Provides physically defined apoapsis and periapsis markers for the rocket trajectory display from authoritative f64 two-body orbital geometry.

## Requirements

### Requirement: Apsis markers use analytic orbital geometry
The system SHALL derive apoapsis and periapsis positions from the current bound state vector and gravitational parameter, rather than selecting the nearest propagated sample.

#### Scenario: Eccentric bound orbit
- **WHEN** a bound orbit has non-negligible eccentricity
- **THEN** the displayed apoapsis and periapsis markers SHALL lie at the analytic extrema of the osculating conic

#### Scenario: Circular orbit
- **WHEN** an orbit has no unique apsis direction within the configured eccentricity tolerance
- **THEN** the system SHALL omit apsis markers

### Requirement: Surface-intersecting predictions do not report a false periapsis
The system SHALL omit a periapsis marker when a predicted trajectory intersects the planet surface before reaching its physical periapsis.

#### Scenario: Ballistic impact
- **WHEN** a propagated trajectory reaches the planet surface before periapsis
- **THEN** the trajectory SHALL end at the impact intersection and no periapsis marker SHALL be displayed

### Requirement: Surface impact classification covers every conic

The system SHALL classify a surface impact from the osculating conic periapsis
`r_p = p/(1+e)` for elliptic, parabolic, and hyperbolic states. A bound conic
always returns to periapsis; an open conic only reaches it while the vehicle is
still before periapsis.

#### Scenario: Inbound hyperbolic impact
- **WHEN** a hyperbolic state is still before a periapsis that lies below the
  surface
- **THEN** the trajectory SHALL be classified as surface-intersecting and SHALL
  end at the impact intersection

#### Scenario: Outbound hyperbolic escape
- **WHEN** a hyperbolic state is past a periapsis that lies below the surface
- **THEN** the trajectory SHALL NOT be classified as surface-intersecting and
  SHALL be presented as an escaping arc

#### Scenario: Parabolic impact
- **WHEN** a parabolic state is before a sub-surface periapsis
- **THEN** it SHALL be classified exactly like the hyperbolic case
