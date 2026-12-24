//! Active-vehicle and per-stage mass, inertia, and center-of-mass properties.

use crate::domain::entities::rocket::{ParallelBoosters, RocketStage};
use crate::domain::math::{DMat3, DVec3};
use crate::domain::services::rocket_dynamics::rocket_inertia_tensor_with_mass_adjustments;

fn zero_inertia_properties() -> (DMat3, DVec3) {
    (DMat3::from_diagonal(DVec3::ZERO), DVec3::ZERO)
}

fn zero_active_properties() -> ActiveVehicleMassProperties {
    ActiveVehicleMassProperties {
        mass_kg: 0.0,
        inertia_body: DMat3::from_diagonal(DVec3::ZERO),
        center_of_mass_m: DVec3::ZERO,
    }
}

fn valid_stage_dry_mass_kg(stage: &RocketStage) -> Option<f64> {
    let dry_mass_kg = f64::from(stage.dry_mass_kg);
    (dry_mass_kg.is_finite() && dry_mass_kg >= 0.0).then_some(dry_mass_kg)
}

fn valid_propellant_kg(propellant_kg: f64) -> Option<f64> {
    (propellant_kg.is_finite() && propellant_kg >= 0.0).then_some(propellant_kg)
}

fn valid_payload_kg(attached_payload_kg: f32) -> Option<f64> {
    let attached_payload_kg = f64::from(attached_payload_kg);
    (attached_payload_kg.is_finite() && attached_payload_kg >= 0.0).then_some(attached_payload_kg)
}

fn active_vehicle_mass_checked(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
) -> Option<f64> {
    if active_stage >= stages.len() {
        return None;
    }
    let mut mass = 0.0;
    for (i, stage) in stages.iter().enumerate().skip(active_stage) {
        mass += valid_stage_dry_mass_kg(stage)?;
        mass += valid_propellant_kg(propellant_remaining_kg.get(i).copied().unwrap_or(0.0))?;
        if !mass.is_finite() {
            return None;
        }
    }
    Some(mass)
}

/// Total mass of the vehicle considering only the active and future stages.
/// Invalid/non-finite inventory fails closed to zero.
pub fn active_vehicle_mass(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
) -> f64 {
    active_vehicle_mass_checked(stages, propellant_remaining_kg, active_stage).unwrap_or(0.0)
}

fn active_vehicle_mass_with_payload_checked(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
    attached_payload_kg: f32,
) -> Option<f64> {
    let serial_mass_kg =
        active_vehicle_mass_checked(stages, propellant_remaining_kg, active_stage)?;
    let total_mass_kg = serial_mass_kg + valid_payload_kg(attached_payload_kg)?;
    total_mass_kg.is_finite().then_some(total_mass_kg)
}

/// Vehicle mass including any attached payload hardware (fairing): one
/// authority so consumption/staging/jettison can never disagree about what
/// the vehicle currently weighs. Invalid inputs fail closed to zero.
pub fn active_vehicle_mass_with_payload(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
    attached_payload_kg: f32,
) -> f64 {
    active_vehicle_mass_with_payload_checked(
        stages,
        propellant_remaining_kg,
        active_stage,
        attached_payload_kg,
    )
    .unwrap_or(0.0)
}

fn booster_mass_checked(
    boosters: &ParallelBoosters,
    booster_propellant_remaining_kg: &[f64],
) -> Option<f64> {
    let dry_mass_kg = valid_stage_dry_mass_kg(&boosters.stage)?;
    let count = boosters.count();
    if booster_propellant_remaining_kg.len() < count {
        return None;
    }
    let mut mass_kg = 0.0;
    for propellant_kg in booster_propellant_remaining_kg.iter().take(count) {
        let item_kg = dry_mass_kg + valid_propellant_kg(*propellant_kg)?;
        if !item_kg.is_finite() {
            return None;
        }
        mass_kg += item_kg;
        if !mass_kg.is_finite() {
            return None;
        }
    }
    Some(mass_kg)
}

fn active_vehicle_mass_with_payload_and_boosters_checked(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
    attached_payload_kg: f32,
    boosters: Option<&ParallelBoosters>,
    booster_propellant_remaining_kg: &[f64],
) -> Option<f64> {
    let serial_mass_kg = active_vehicle_mass_with_payload_checked(
        stages,
        propellant_remaining_kg,
        active_stage,
        attached_payload_kg,
    )?;
    let booster_mass_kg = match boosters {
        Some(boosters) => booster_mass_checked(boosters, booster_propellant_remaining_kg)?,
        None => 0.0,
    };
    let total_mass_kg = serial_mass_kg + booster_mass_kg;
    total_mass_kg.is_finite().then_some(total_mass_kg)
}

/// Active serial-stack mass plus optional attached parallel boosters. Passing
/// `None` retains the serial-only result exactly. Invalid inventory fails
/// closed to zero.
pub fn active_vehicle_mass_with_payload_and_boosters(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
    attached_payload_kg: f32,
    boosters: Option<&ParallelBoosters>,
    booster_propellant_remaining_kg: &[f64],
) -> f64 {
    active_vehicle_mass_with_payload_and_boosters_checked(
        stages,
        propellant_remaining_kg,
        active_stage,
        attached_payload_kg,
        boosters,
        booster_propellant_remaining_kg,
    )
    .unwrap_or(0.0)
}

fn active_vehicle_inertia_checked(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
    attached_payload_kg: f32,
    ablation_mass_loss_kg: f64,
    radius_m: f64,
    height_m: f64,
) -> Option<(DMat3, DVec3)> {
    if active_stage >= stages.len()
        || !ablation_mass_loss_kg.is_finite()
        || ablation_mass_loss_kg < 0.0
        || !radius_m.is_finite()
        || radius_m < 0.0
        || !height_m.is_finite()
        || height_m < 0.0
    {
        return None;
    }
    let payload_mass_kg = valid_payload_kg(attached_payload_kg)?;
    let mut dry_mass_kg = 0.0;
    let mut propellant_mass_kg = 0.0;
    for (i, stage) in stages.iter().enumerate().skip(active_stage) {
        dry_mass_kg += valid_stage_dry_mass_kg(stage)?;
        propellant_mass_kg +=
            valid_propellant_kg(propellant_remaining_kg.get(i).copied().unwrap_or(0.0))?;
        if !dry_mass_kg.is_finite() || !propellant_mass_kg.is_finite() {
            return None;
        }
    }
    let (inertia_body, center_of_mass_m) = rocket_inertia_tensor_with_mass_adjustments(
        dry_mass_kg,
        propellant_mass_kg,
        payload_mass_kg,
        ablation_mass_loss_kg,
        radius_m,
        height_m,
    );
    (inertia_body.is_finite() && center_of_mass_m.is_finite())
        .then_some((inertia_body, center_of_mass_m))
}

/// Inertia tensor and center of mass for the active vehicle, using the shared
/// geometric rocket model with active stages, attached payload, and accumulated
/// ablation mass loss. Updates as the attached mass inventory changes. Invalid
/// inventory/geometry fails closed to zero inertia and center of mass.
pub fn active_vehicle_inertia(
    stages: &[RocketStage],
    propellant_remaining_kg: &[f64],
    active_stage: usize,
    attached_payload_kg: f32,
    ablation_mass_loss_kg: f64,
    radius_m: f64,
    height_m: f64,
) -> (DMat3, DVec3) {
    active_vehicle_inertia_checked(
        stages,
        propellant_remaining_kg,
        active_stage,
        attached_payload_kg,
        ablation_mass_loss_kg,
        radius_m,
        height_m,
    )
    .unwrap_or_else(zero_inertia_properties)
}

/// Inputs for calculating the rigid-body properties of the currently attached
/// vehicle. The inventory, geometry, and optional boosters are evaluated as
/// one assembly so its mass, inertia, and center of mass cannot diverge.
pub struct ActiveVehicleMassPropertiesInput<'a> {
    pub stages: &'a [RocketStage],
    pub propellant_remaining_kg: &'a [f64],
    pub active_stage: usize,
    pub attached_payload_kg: f32,
    pub ablation_mass_loss_kg: f64,
    pub radius_m: f64,
    pub height_m: f64,
    pub boosters: Option<&'a ParallelBoosters>,
    pub booster_propellant_remaining_kg: &'a [f64],
}

/// Rigid-body properties derived from one attached vehicle inventory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveVehicleMassProperties {
    pub mass_kg: f64,
    pub inertia_body: DMat3,
    pub center_of_mass_m: DVec3,
}

impl ActiveVehicleMassPropertiesInput<'_> {
    /// Calculate the active stack from the established cylinder approximation.
    /// Each attached booster contributes stage-local properties translated from
    /// its declared full-stack attachment origin via the parallel-axis theorem.
    pub fn calculate(self) -> ActiveVehicleMassProperties {
        let Some(serial_mass_with_payload_kg) = active_vehicle_mass_with_payload_checked(
            self.stages,
            self.propellant_remaining_kg,
            self.active_stage,
            self.attached_payload_kg,
        ) else {
            return zero_active_properties();
        };
        if !self.ablation_mass_loss_kg.is_finite() || self.ablation_mass_loss_kg < 0.0 {
            return zero_active_properties();
        }
        let Some((serial_inertia, serial_com)) = active_vehicle_inertia_checked(
            self.stages,
            self.propellant_remaining_kg,
            self.active_stage,
            self.attached_payload_kg,
            self.ablation_mass_loss_kg,
            self.radius_m,
            self.height_m,
        ) else {
            return zero_active_properties();
        };
        let Some(total_mass_with_booster_propellant_kg) =
            active_vehicle_mass_with_payload_and_boosters_checked(
                self.stages,
                self.propellant_remaining_kg,
                self.active_stage,
                self.attached_payload_kg,
                self.boosters,
                self.booster_propellant_remaining_kg,
            )
        else {
            return zero_active_properties();
        };
        let ablation_mass_loss_kg = self.ablation_mass_loss_kg.max(0.0);
        let serial_mass_kg = (serial_mass_with_payload_kg - ablation_mass_loss_kg).max(1.0);
        let total_mass_kg =
            (total_mass_with_booster_propellant_kg - ablation_mass_loss_kg).max(1.0);
        if !serial_mass_kg.is_finite() || !total_mass_kg.is_finite() {
            return zero_active_properties();
        }
        let Some(boosters) = self.boosters else {
            return ActiveVehicleMassProperties {
                mass_kg: total_mass_kg,
                inertia_body: serial_inertia,
                center_of_mass_m: serial_com,
            };
        };

        let mut weighted_center_m = serial_com * serial_mass_kg;
        for (attachment_m, propellant_kg) in boosters
            .attachment_positions()
            .iter()
            .zip(self.booster_propellant_remaining_kg.iter())
        {
            if !attachment_m.is_finite() {
                return zero_active_properties();
            }
            let Some(properties) =
                stage_mass_properties_checked(&boosters.stage, *propellant_kg, 0.0, 0.0)
            else {
                return zero_active_properties();
            };
            let center_m = attachment_m.as_dvec3() + properties.center_of_mass_m;
            weighted_center_m += center_m * properties.mass_kg;
        }
        let center_of_mass_m = weighted_center_m / total_mass_kg;
        let parallel_axis = |mass_kg: f64, offset_m: DVec3| {
            let squared_distance_m2 = offset_m.length_squared();
            mass_kg
                * (DMat3::from_diagonal(DVec3::splat(squared_distance_m2))
                    - DMat3::from_cols(
                        offset_m * offset_m.x,
                        offset_m * offset_m.y,
                        offset_m * offset_m.z,
                    ))
        };
        let mut inertia =
            serial_inertia + parallel_axis(serial_mass_kg, serial_com - center_of_mass_m);
        for (attachment_m, propellant_kg) in boosters
            .attachment_positions()
            .iter()
            .zip(self.booster_propellant_remaining_kg.iter())
        {
            let Some(properties) =
                stage_mass_properties_checked(&boosters.stage, *propellant_kg, 0.0, 0.0)
            else {
                return zero_active_properties();
            };
            let center_m = attachment_m.as_dvec3() + properties.center_of_mass_m;
            inertia += properties.inertia_body
                + parallel_axis(properties.mass_kg, center_m - center_of_mass_m);
        }
        if !center_of_mass_m.is_finite() || !inertia.is_finite() {
            return zero_active_properties();
        }
        ActiveVehicleMassProperties {
            mass_kg: total_mass_kg,
            inertia_body: inertia,
            center_of_mass_m,
        }
    }
}

/// Mass properties for one separated physical stage. Geometry is deliberately
/// taken from the stage itself so a detached body never inherits the full-stack
/// inertia or center of mass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageMassProperties {
    pub mass_kg: f64,
    pub inertia_body: DMat3,
    pub center_of_mass_m: DVec3,
    pub height_m: f64,
}

fn stage_mass_properties_checked(
    stage: &RocketStage,
    propellant_remaining_kg: f64,
    attached_payload_kg: f32,
    ablation_mass_loss_kg: f64,
) -> Option<StageMassProperties> {
    let dry_input_kg = valid_stage_dry_mass_kg(stage)?;
    let propellant_mass_kg = valid_propellant_kg(propellant_remaining_kg)?;
    let attached_payload_kg = valid_payload_kg(attached_payload_kg)?;
    if !ablation_mass_loss_kg.is_finite() || ablation_mass_loss_kg < 0.0 {
        return None;
    }
    let radius_m = f64::from(stage.diameter_m) * 0.5;
    let height_m = f64::from(stage.height_m);
    if !radius_m.is_finite() || radius_m < 0.0 || !height_m.is_finite() || height_m < 0.0 {
        return None;
    }
    let dry_mass_kg = (dry_input_kg - ablation_mass_loss_kg.max(0.0)).max(0.0);
    let (inertia_body, center_of_mass_m) = rocket_inertia_tensor_with_mass_adjustments(
        dry_mass_kg,
        propellant_mass_kg,
        attached_payload_kg,
        0.0,
        radius_m,
        height_m,
    );
    let mass_kg = dry_mass_kg + propellant_mass_kg + attached_payload_kg;
    if !mass_kg.is_finite() || !inertia_body.is_finite() || !center_of_mass_m.is_finite() {
        return None;
    }
    Some(StageMassProperties {
        mass_kg,
        inertia_body,
        center_of_mass_m,
        height_m,
    })
}

/// Rebuild one stage's rigid-body properties from its own dry mass, remaining
/// propellant, attached payload, and ablated mass. Invalid inputs fail closed
/// to zero mass, zero inertia, zero center of mass, and zero height.
pub fn stage_mass_properties(
    stage: &RocketStage,
    propellant_remaining_kg: f64,
    attached_payload_kg: f32,
    ablation_mass_loss_kg: f64,
) -> StageMassProperties {
    stage_mass_properties_checked(
        stage,
        propellant_remaining_kg,
        attached_payload_kg,
        ablation_mass_loss_kg,
    )
    .unwrap_or(StageMassProperties {
        mass_kg: 0.0,
        inertia_body: DMat3::from_diagonal(DVec3::ZERO),
        center_of_mass_m: DVec3::ZERO,
        height_m: 0.0,
    })
}
