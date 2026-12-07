# Whole-scene drift: camera offsets were smoothed in the inertial frame

## Symptom

The user reported that the entire scene moved even with no hand on the screen:
ground, vehicle and shadows all drifting together. Clouds were static, and the
latest build was confirmed running (`git 4d0ec7e`), so wind and cloud motion were
not the cause.

## Mechanism

On Earth's surface a body-fixed point moves at `omega * R ~ 465 m/s` in the
inertial render frame. The touch camera switches the controller to `Free` mode
on the first drag. For `Free`/`Surface`/`Orbital`, `camera_reference_pose`
stored the camera **position offset in the inertial frame** and
`update_rocket_camera` smooths that stored offset every frame:

```text
smoothed = lerp(previous_offset, target_offset, alpha)
```

The target offset therefore moves at 465 m/s. An exponential filter with a
10 fps frame and `smooth_factor = 0.1` has a steady-state lag of tens of metres
(`(1-alpha)/alpha * dt * 465 m/s`), and the lag changes with frame time. The
camera never truly settles, so the whole world appears to slide and shimmer
after any touch, even when the target itself is stationary in body-fixed
coordinates.

The same bug does not apply to Chase/Cockpit: their offsets are already stored
in the vehicle body frame.

## Fix

`camera_reference_pose` and `camera_pose_from_reference` now use two separate
references:

- **Position reference:** Chase/Cockpit use the vehicle attitude; every
  exterior mode uses the planet's body-to-inertial rotation. The stored offset is
  body-fixed, so planet rotation no longer moves the smoothing target.
- **Rotation reference:** unchanged. Chase/Cockpit follow the vehicle; exterior
  modes stay in the render frame, so a touchdown attitude change cannot tilt the
  horizon.

`update_rocket_camera` resolves the presentation body rotation once and passes it
to every reference conversion and to the clearance test.

## Tests

`free_camera_pose_follows_planet_rotation_but_not_vehicle_attitude` proves:

- changing the vehicle attitude with the same planet rotation leaves the
  camera offset unchanged;
- changing the planet rotation rotates the camera offset with it;
- the composition round-trips the stored pose.

The existing touchdown, Chase and origin-rebase tests still pass, along with the
full camera suite (18 tests).

## Evidence status

This is a code-level root cause with a regression test, not yet a device-frame
claim. The user's three answers (whole scene, camera still, clouds static) match
this mechanism. Install the rebuilt APK and confirm that the view is stable
after letting go of a drag.
