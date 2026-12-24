# simulation-epoch Specification

## Purpose

Defines one explicit civil and dynamical epoch authority so all simulation and
presentation consumers evaluate the same physical instant in every mode.

## Requirements

### Requirement: One authoritative simulation epoch

The system SHALL maintain one authoritative epoch that carries UTC, TAI, TT,
TDB, and, when Earth orientation is enabled, UT1 representations of the same
instant. All body translation, orientation, force, telemetry, and presentation
consumers SHALL derive their epoch from this authority rather than from Bevy
wall-clock, fixed-clock, or presentation-scale clocks.

#### Scenario: Time acceleration

- **WHEN** time acceleration changes
- **THEN** it changes the rate at which the authoritative epoch advances without
  changing the epoch represented by an already completed fixed tick

#### Scenario: Non-finite time acceleration

- **WHEN** a time-acceleration request is `NaN` or infinite
- **THEN** the clock falls back to real time (`1×`) and the queued-warp backlog
  remains finite, so fixed ticks continue to advance the authoritative epoch

#### Scenario: Cross-mode epoch agreement

- **WHEN** normal, craft, and rocket modes start with the same epoch and run the
  same completed fixed ticks
- **THEN** each mode exposes the same TDB epoch to shared ephemeris consumers

### Requirement: Civil-time conversion is explicit and bounded

The system SHALL convert selectable UTC start times through a versioned
leap-second source to TAI, TT, and TDB. Earth-specific UT1 conversion SHALL use
a versioned Earth-orientation dataset and SHALL report unavailable or
out-of-coverage data rather than silently substituting UTC.

#### Scenario: Leap-second conversion

- **WHEN** a UTC epoch crosses a recorded leap second
- **THEN** its TAI representation differs by the recorded discontinuity while
  TT and TDB remain continuous dynamical-time representations

#### Scenario: Missing Earth orientation data

- **WHEN** Earth orientation is requested outside the available EOP coverage
- **THEN** the system reports that the requested orientation is unavailable and
  does not claim reference-grade Earth-fixed output

#### Scenario: Selecting a new start epoch

- **WHEN** a UTC start epoch is selected inside leap-second coverage
- **THEN** elapsed simulation time and any unexecuted warp backlog from the
  previous epoch are cleared, so the new epoch advances only through fixed ticks
  accrued after the selection

### Requirement: An automatic stop is distinguishable from an operator pause

The system SHALL record why the authoritative simulation clock is paused. When the
shared ephemeris cannot evaluate the authoritative epoch, the clock SHALL stop and
SHALL report that the stop was automatic, distinguishably from a deliberate
operator or replay pause.

#### Scenario: Coverage exhaustion

- **WHEN** the authoritative epoch leaves the declared kernel coverage while the
  shared ephemeris snapshot is refreshed
- **THEN** the clock pauses with an automatic reason, no evaluable epoch remains in
  the invalidated snapshot, and the reason is not reported as an operator pause

#### Scenario: Out-of-range calendar years fail as errors

- **WHEN** a UTC calendar year outside the supported proleptic-Gregorian range
  is converted or parsed from an LSK date
- **THEN** the conversion returns an invalid-date/entry error instead of
  overflowing or panicking
