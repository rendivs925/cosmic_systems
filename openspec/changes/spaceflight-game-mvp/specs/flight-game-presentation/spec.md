## Purpose

Makes rocket mode understandable and satisfying as a desktop game through clear flow, camera control, flight feedback, and failure recovery.

## ADDED Requirements

### Requirement: Rocket mode provides a game flow
The system SHALL present title, profile, vehicle assembly, mission briefing, flight, pause, and debrief states without affecting solar-system or craft modes.

#### Scenario: Enter a mission
- **WHEN** a player starts rocket mode and selects a mission
- **THEN** the system guides the player through vehicle selection and briefing before entering flight

### Requirement: Flight HUD communicates decisive state
The system SHALL display altitude, velocity, throttle, propellant, stage, flight assistance, mission objective, time warp, warnings, and major vehicle events during flight.

#### Scenario: Stage event
- **WHEN** staging, payload deployment, landing gear deployment, or parachute deployment occurs
- **THEN** the HUD confirms the event and updates the relevant vehicle state

### Requirement: Players can control the flight camera
The system SHALL offer chase, cockpit, orbital map, and free-look cameras, with a clear indication of the selected camera and no camera state used as physics authority.

#### Scenario: Switch camera during flight
- **WHEN** a player selects another supported flight camera
- **THEN** presentation changes immediately while the authoritative vehicle trajectory continues unchanged

### Requirement: Failure supports fast learning and retry
The system SHALL pause or conclude terminal vehicle failure with a concise explanation and let the player restart the current mission from its briefing.

#### Scenario: Terrain impact
- **WHEN** the active mission vehicle crashes on terrain
- **THEN** the game presents the crash result, relevant flight metrics, and a retry action

### Requirement: Flight telemetry has explicit physical frames and datums
The system SHALL label and compute every displayed flight quantity against a stated reference frame or datum, and SHALL show an undefined value as unavailable rather than as zero.

#### Scenario: Atmospheric and orbital speed
- **WHEN** the vehicle is in the atmosphere or in orbit
- **THEN** the HUD distinguishes inertial speed, ground-relative speed, and air-relative speed, and does not report the ground-relative value as the total velocity

#### Scenario: Altitude datum
- **WHEN** the HUD displays altitude
- **THEN** altitude above terrain, altitude above the local sea-level datum (including geoid undulation), radar altitude, and height above the launch-pad plane are separately identified

#### Scenario: Undefined flow angle
- **WHEN** the air-relative velocity is zero
- **THEN** angle of attack and sideslip read as unavailable, not zero

### Requirement: Ground scatter and foliage are temporally stable
The system SHALL evaluate the foliage wind phase in the body-fixed frame, SHALL sample the alpha-cut foliage atlas through a complete mip chain whose transparent texels carry a non-black colour, and SHALL NOT let planetary rotation by itself produce apparent foliage motion.

#### Scenario: Stationary vehicle on a rotating planet
- **WHEN** the vehicle is stationary with an unchanged measured wind
- **THEN** vegetation sways only with the intended wind clock, and distant alpha-tested foliage does not break into dark specks or detach from the ground

### Requirement: Remaining delta-v is staged and thrust-to-weight is physical
The system SHALL compute remaining delta-v as the sum of per-stage ideal rocket-equation terms using the live propellant inventory, and SHALL compute thrust-to-weight from delivered thrust and local gravitational acceleration.

#### Scenario: Multi-stage vehicle on the pad
- **WHEN** a two-stage vehicle is fully fuelled on the pad
- **THEN** the remaining delta-v includes both stages and the current velocity remains a separate quantity
