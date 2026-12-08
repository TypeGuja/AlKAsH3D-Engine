// src/car_physics.rs
//! Реальная физика вождения через Inertial (в отличие от `car_sim.rs` —
//! аркадной кинематики, оставленной НЕТРОНУТОЙ и по-прежнему доступной,
//! просто не используемой машиной игрока в `main_car.rs`).
//!
//! Кузов — настоящее твёрдое тело в Inertial (box-коллайдер, см.
//! `PhysicsBody::shape_type`/`AlkashEngine::add_box_body`). Ничего не
//! телепортируется и не пишется в позицию/скорость напрямую — ЕДИНСТВЕННЫЙ
//! канал влияния на машину — `apply_physics_force_at_point` (сила плюс
//! момент, см. его комментарий в `engine/physics_bridge.rs`), тот же
//! механизм, каким в реальности на кузов действуют настоящие пружины
//! подвески и трение шин о дорогу. Интегрирование, столкновения с бочками,
//! сон/пробуждение — всё это уже честно считает Fortran-солвер
//! (`solve_contacts_vectorized`/`batch_integrate`), эта функция лишь решает,
//! КАКИЕ силы приложить в этом кадре.
//!
//! Подвеска — по одному raycast'у вдоль оси стойки на колесо (см. упрощение в
//! комментарии внутри `step`) + классическая пружина-демпфер. Тяга/
//! торможение/руление — продольная и поперечная сила трения в точке
//! колеса, ограниченная кругом трения (friction circle) от оценки нагрузки
//! шины по проекции силы подвески на нормаль дороги — то есть газ на
//! разгруженном (после прыжка,
//! например) колесе честно даёт меньше тяги, а не одинаковую всегда.

use crate::engine::AlkashEngine;
use crate::math::{Quat, Vec3};
use crate::plugin::{shape_type, PhysicsBody};

/// Настройки одной машины — вынесены в структуру по тому же принципу, что
/// и `car_sim::CarParams`, чтобы `main_car.rs` мог задать их один раз при
/// спавне.
#[derive(Debug, Clone, Copy)]
pub struct CarPhysicsParams {
    /// Расстояние от верхнего крепления до центра колеса при ненагруженной
    /// пружине.
    pub suspension_rest_length: f32,
    /// Максимальный ход подвески СВЕРХ состояния покоя (сжатие).
    pub suspension_max_travel: f32,
    /// Жёсткость пружины, Н/м.
    pub suspension_stiffness: f32,
    /// Демпфирование, Н·с/м.
    pub suspension_damping: f32,
    /// Additional bump-stop stiffness once compression exceeds max travel.
    pub bump_stop_stiffness: f32,
    /// Радиус колеса (метры), вычитается из длины луча до дороги.
    pub wheel_radius_m: f32,
    /// Момент инерции колеса вокруг оси качения (кг·м²).
    pub wheel_inertia_kg_m2: f32,
    /// Коэффициент трения шины о землю (радиус круга трения — `mu * N`,
    /// где `N` оценивается проекцией силы подвески на нормаль дороги).
    pub tire_friction: f32,
    /// Максимальная продольная сила тяги на ОДНО колесо, Н (двигатель).
    pub engine_force: f32,
    /// Максимальная тормозная сила на ОДНО колесо, Н (ручник/тормоз).
    pub brake_force: f32,
    /// Maximum service-brake force at each wheel, in newtons.
    pub service_brake_force: f32,
    /// Продольная жёсткость шины (Н на м/с проскальзывания).
    pub longitudinal_stiffness: f32,
    /// "Жёсткость" бокового сцепления шины, Н/(м/с) — насколько сильно
    /// шина сопротивляется боковому проскальзыванию (упрощённая линейная
    /// модель вместо честной кривой Pacejka — см. комментарий в `step`).
    pub lateral_stiffness: f32,
    pub max_steer_angle: f32,
    pub steer_speed: f32,
}

impl Default for CarPhysicsParams {
    fn default() -> Self {
        Self {
            suspension_rest_length: 0.42,
            suspension_max_travel: 0.16,
            suspension_stiffness: 45000.0,
            suspension_damping: 4200.0,
            bump_stop_stiffness: 120_000.0,
            wheel_radius_m: 0.33,
            wheel_inertia_kg_m2: 1.2,
            tire_friction: 1.2,
            engine_force: 3200.0,
            brake_force: 7000.0,
            service_brake_force: 9_000.0,
            longitudinal_stiffness: 18000.0,
            lateral_stiffness: 14000.0,
            max_steer_angle: 32.0f32.to_radians(),
            steer_speed: 2.6,
        }
    }
}

fn car_params_are_valid(params: &CarPhysicsParams) -> bool {
    let values = [
        params.suspension_rest_length,
        params.suspension_max_travel,
        params.suspension_stiffness,
        params.suspension_damping,
        params.bump_stop_stiffness,
        params.wheel_radius_m,
        params.wheel_inertia_kg_m2,
        params.tire_friction,
        params.engine_force,
        params.brake_force,
        params.service_brake_force,
        params.longitudinal_stiffness,
        params.lateral_stiffness,
        params.max_steer_angle,
        params.steer_speed,
    ];
    values.iter().all(|value| value.is_finite())
        && params.suspension_rest_length > 0.0
        && params.suspension_max_travel >= 0.0
        && params.suspension_stiffness >= 0.0
        && params.suspension_damping >= 0.0
        && params.bump_stop_stiffness >= 0.0
        && params.wheel_radius_m > 0.0
        && params.wheel_inertia_kg_m2 > 0.0
        && params.tire_friction >= 0.0
        && params.engine_force >= 0.0
        && params.brake_force >= 0.0
        && params.service_brake_force >= 0.0
        && params.longitudinal_stiffness >= 0.0
        && params.lateral_stiffness >= 0.0
        && params.max_steer_angle >= 0.0
        && params.steer_speed >= 0.0
}

fn suspension_length_and_compression(
    ray_distance: f32,
    wheel_radius: f32,
    rest_length: f32,
    max_travel: f32,
) -> (f32, f32) {
    let length = (ray_distance - wheel_radius).clamp(0.0, rest_length + max_travel);
    let compression = (rest_length - length).clamp(0.0, rest_length);
    (length, compression)
}

fn horizontal_plane_hit(origin: Vec3, ray_direction: Vec3, ground_y: f32) -> Option<(f32, Vec3, Vec3)> {
    if !origin.is_finite() || !ray_direction.is_finite() || !ground_y.is_finite()
        || ray_direction.y >= -1.0e-5
    {
        return None;
    }
    let distance = ((ground_y - origin.y) / ray_direction.y).max(0.0);
    if !distance.is_finite() {
        return None;
    }
    Some((distance, origin + ray_direction * distance, Vec3::Y))
}

fn suspension_normal_load(suspension_force: f32, ground_normal: Vec3, suspension_up: Vec3) -> f32 {
    if !suspension_force.is_finite() || !ground_normal.is_finite() || !suspension_up.is_finite() {
        return 0.0;
    }
    let alignment = ground_normal.normalize_or_zero().dot(suspension_up.normalize_or_zero())
        .clamp(0.0, 1.0);
    suspension_force.max(0.0) * alignment
}

fn suspension_spring_force(
    compression: f32,
    compression_rate: f32,
    stiffness: f32,
    damping: f32,
    max_travel: f32,
    bump_stop_stiffness: f32,
) -> f32 {
    let inputs = [compression, compression_rate, stiffness, damping, max_travel, bump_stop_stiffness];
    if inputs.iter().any(|value| !value.is_finite())
        || stiffness < 0.0
        || damping < 0.0
        || max_travel < 0.0
        || bump_stop_stiffness < 0.0
    {
        return 0.0;
    }
    let compression = compression.max(0.0);
    let bump_stop_compression = (compression - max_travel).max(0.0);
    (stiffness * compression
        + bump_stop_stiffness * bump_stop_compression
        + damping * compression_rate)
        .max(0.0)
}

fn inverse_local_inertia(body: &PhysicsBody) -> Vec3 {
    if body.is_static != 0 || !body.mass.is_finite() || body.mass <= 0.0 {
        return Vec3::ZERO;
    }
    let moments = if body.shape_type == shape_type::BOX {
        let [hx, hy, hz] = body.half_extents;
        [
            body.mass / 3.0 * (hy * hy + hz * hz),
            body.mass / 3.0 * (hx * hx + hz * hz),
            body.mass / 3.0 * (hx * hx + hy * hy),
        ]
    } else if body.shape_type == shape_type::CAPSULE {
        let r = body.radius as f64;
        let h = body.half_extents[0] as f64;
        let volume_factor = 2.0 * r * r * h + (4.0 / 3.0) * r.powi(3);
        if !volume_factor.is_finite() || volume_factor <= 0.0 {
            return Vec3::ZERO;
        }
        let m = body.mass as f64;
        let axial = m * (r.powi(4) * h + (8.0 / 15.0) * r.powi(5)) / volume_factor;
        let transverse = m
            * ((2.0 / 3.0) * r.powi(2) * h.powi(3)
                + (4.0 / 3.0) * r.powi(3) * h.powi(2)
                + 1.5 * r.powi(4) * h
                + (8.0 / 15.0) * r.powi(5))
            / volume_factor;
        [transverse as f32, axial as f32, transverse as f32]
    } else {
        let moment = 0.4 * body.mass * body.radius * body.radius;
        [moment; 3]
    };
    Vec3::new(
        if moments[0].is_finite() && moments[0] > 1.0e-8 { 1.0 / moments[0] } else { 0.0 },
        if moments[1].is_finite() && moments[1] > 1.0e-8 { 1.0 / moments[1] } else { 0.0 },
        if moments[2].is_finite() && moments[2] > 1.0e-8 { 1.0 / moments[2] } else { 0.0 },
    )
}

fn point_effective_inverse_mass(
    body: &PhysicsBody,
    orientation: Quat,
    offset: Vec3,
    direction: Vec3,
) -> f32 {
    let translational = body.inv_mass.max(0.0);
    let inverse_local = inverse_local_inertia(body);
    if inverse_local == Vec3::ZERO || !offset.is_finite() || !direction.is_finite() {
        return translational;
    }
    let angular_axis = offset.cross(direction);
    let local_axis = orientation.inverse() * angular_axis;
    let angular_response = orientation * (local_axis * inverse_local);
    (translational + angular_axis.dot(angular_response).max(0.0)).max(0.0)
}

fn apply_predicted_impulse(
    body: &PhysicsBody,
    orientation: Quat,
    offset: Vec3,
    impulse: Vec3,
    linear_velocity: &mut Vec3,
    angular_velocity: &mut Vec3,
) {
    if body.is_static != 0 || !body.mass.is_finite() || body.mass <= 0.0 {
        return;
    }
    *linear_velocity += impulse * body.inv_mass.max(0.0);
    let angular_impulse = offset.cross(impulse);
    let local_impulse = orientation.inverse() * angular_impulse;
    *angular_velocity += orientation * (inverse_local_inertia(body) * local_impulse);
}

fn longitudinal_tire_force(
    slip_speed: f32,
    stiffness: f32,
    friction_limit: f32,
    effective_inverse_mass: f32,
    dt: f32,
) -> f32 {
    if !slip_speed.is_finite()
        || !stiffness.is_finite()
        || !friction_limit.is_finite()
        || !effective_inverse_mass.is_finite()
        || !dt.is_finite()
        || stiffness <= 0.0
        || friction_limit <= 0.0
        || effective_inverse_mass <= 0.0
        || dt <= 0.0
    {
        return 0.0;
    }
    let no_overshoot_limit = slip_speed.abs() / (dt * effective_inverse_mass);
    let limit = friction_limit.min(no_overshoot_limit);
    (stiffness * slip_speed).clamp(-limit, limit)
}

fn wheel_brake_torque_limit(
    is_front: bool,
    service_brake: f32,
    service_brake_force: f32,
    handbrake: bool,
    parking_brake_force: f32,
    wheel_radius: f32,
) -> f32 {
    if !service_brake.is_finite() || !service_brake_force.is_finite()
        || !parking_brake_force.is_finite() || !wheel_radius.is_finite()
    {
        return 0.0;
    }
    let service_torque = service_brake.clamp(0.0, 1.0)
        * service_brake_force.max(0.0) * wheel_radius.max(0.0);
    let parking_torque = if handbrake && !is_front {
        parking_brake_force.max(0.0) * wheel_radius.max(0.0)
    } else {
        0.0
    };
    service_torque + parking_torque
}

fn advance_wheel_angular_velocity(
    angular_velocity: f32,
    drive_torque: f32,
    brake_torque_limit: f32,
    tire_force: f32,
    radius: f32,
    inertia: f32,
    dt: f32,
) -> f32 {
    if !angular_velocity.is_finite()
        || !drive_torque.is_finite()
        || !brake_torque_limit.is_finite()
        || !tire_force.is_finite()
        || !radius.is_finite()
        || !inertia.is_finite()
        || !dt.is_finite()
        || inertia <= 0.0
        || radius <= 0.0
        || dt <= 0.0
    {
        return 0.0;
    }

    let brake_delta = (brake_torque_limit / inertia * dt).max(0.0);
    let after_motor = angular_velocity + drive_torque / inertia * dt;
    let after_brake = if brake_delta > 0.0 {
        after_motor - after_motor.clamp(-brake_delta, brake_delta)
    } else {
        after_motor
    };
    after_brake - tire_force * radius / inertia * dt
}

/// Управляющий ввод текущего кадра — та же форма, что и `car_sim::CarInput`
/// (независимая копия, не общий тип: этот модуль сознательно не зависит от
/// `car_sim`, см. шапку файла).
#[derive(Debug, Clone, Copy, Default)]
pub struct CarInput {
    pub throttle: f32,
    pub steer: f32,
    pub handbrake: bool,
    pub brake: f32,
}

/// Единственное состояние, которое эта модель хранит САМА между кадрами —
/// угол руля (плавно едет к целевому, как и в `car_sim::CarState`). Всё
/// остальное (позиция/скорость/ориентация) — честно читается из
/// физического тела каждый кадр через `get_physics_body`, а не кэшируется
/// здесь, чтобы не могло разойтись с тем, что реально посчитал солвер.
pub fn resolve_directional_drive_control(requested_direction: f32, speed_m_s: f32) -> (f32, f32) {
    let direction = if requested_direction.is_finite() {
        requested_direction.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let speed = if speed_m_s.is_finite() { speed_m_s } else { 0.0 };
    if direction != 0.0 && speed * direction < -0.5 {
        (0.0, 1.0)
    } else {
        (direction, 0.0)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CarPhysicsState {
    pub steer_angle: f32,
    /// Позиции центров колёс в локальных координатах кузова после
    /// прохождения хода подвески; используются для визуального меша.
    pub wheel_visual_positions: [[f32; 3]; 4],
    /// Угловые скорости колёс (рад/с) и накопленные углы для визуала.
    pub wheel_angular_velocity: [f32; 4],
    pub wheel_rotation_angles: [f32; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversing_input_brakes_until_vehicle_nearly_stops()
    {
        assert_eq!(resolve_directional_drive_control(-1.0, 4.0), (0.0, 1.0));
        assert_eq!(resolve_directional_drive_control(-1.0, 0.3), (-1.0, 0.0));
        assert_eq!(resolve_directional_drive_control(-1.0, -2.0), (-1.0, 0.0));
        assert_eq!(resolve_directional_drive_control(1.0, -4.0), (0.0, 1.0));
    }

    #[test]
    fn ray_length_accounts_for_tire_radius_and_static_sag() {
        let params = CarPhysicsParams::default();
        let load_per_wheel = 950.0 * 9.8 / 4.0;
        let sag = load_per_wheel / params.suspension_stiffness;
        let ray_distance = params.wheel_radius_m + params.suspension_rest_length - sag;
        let (spring_length, compression) = suspension_length_and_compression(
            ray_distance,
            params.wheel_radius_m,
            params.suspension_rest_length,
            params.suspension_max_travel,
        );
        assert!((compression - sag).abs() < 1e-6);
        assert!((compression * params.suspension_stiffness - load_per_wheel).abs() < 0.1);
        assert!((spring_length - (params.suspension_rest_length - sag)).abs() < 1e-6);
    }

    #[test]
    fn tire_contact_effective_mass_includes_chassis_rotation() {
        let body = PhysicsBody {
            position: [0.0; 3],
            velocity: [0.0; 3],
            acceleration: [0.0; 3],
            angular_velocity: [0.0; 3],
            angular_acceleration: [0.0; 3],
            mass: 1000.0,
            inv_mass: 0.001,
            restitution: 0.0,
            friction: 0.0,
            linear_damping: 0.0,
            angular_damping: 0.0,
            is_static: 0,
            is_asleep: 0,
            orientation: [0.0, 0.0, 0.0, 1.0],
            radius: 0.0,
            shape_type: shape_type::BOX,
            half_extents: [1.0, 0.5, 2.0],
        };
        let center = point_effective_inverse_mass(
            &body,
            Quat::IDENTITY,
            Vec3::ZERO,
            Vec3::X,
        );
        let offset = point_effective_inverse_mass(
            &body,
            Quat::IDENTITY,
            Vec3::NEG_Y,
            Vec3::X,
        );
        assert!((center - body.inv_mass).abs() < 1.0e-6);
        assert!(offset > center);
        assert!((offset - 0.0034).abs() < 1.0e-5);
    }

    #[test]
    fn suspension_axis_ray_fallback_intersects_horizontal_ground() {
        let origin = Vec3::new(3.0, 2.0, -4.0);
        let down = Vec3::new(0.0, -0.8, 0.6).normalize();
        let (distance, point, normal) = horizontal_plane_hit(origin, down, 0.0).unwrap();
        assert!((distance - 2.5).abs() < 1.0e-6);
        assert!(point.y.abs() < 1.0e-6);
        assert!((normal - Vec3::Y).length() < 1.0e-6);
        assert!(horizontal_plane_hit(origin, Vec3::X, 0.0).is_none());
    }

    #[test]
    fn car_params_reject_nonphysical_values() {
        let mut params = CarPhysicsParams::default();
        assert!(car_params_are_valid(&params));
        params.suspension_damping = -1.0;
        assert!(!car_params_are_valid(&params));
        params = CarPhysicsParams::default();
        params.wheel_inertia_kg_m2 = f32::NAN;
        assert!(!car_params_are_valid(&params));
    }

    #[test]
    fn tire_normal_load_uses_force_projection_onto_ground()
    {
        assert!((suspension_normal_load(1000.0, Vec3::Y, Vec3::Y) - 1000.0).abs() < 1e-4);
        let slope_normal = Vec3::new(0.0, 0.5, 3.0_f32.sqrt() * 0.5);
        assert!((suspension_normal_load(1000.0, slope_normal, Vec3::Y) - 500.0).abs() < 1e-3);
        assert_eq!(suspension_normal_load(1000.0, Vec3::X, Vec3::Y), 0.0);
    }

    #[test]
    fn suspension_bump_stop_adds_load_after_max_travel() {
        let params = CarPhysicsParams::default();
        let at_limit = suspension_spring_force(
            params.suspension_max_travel,
            0.0,
            params.suspension_stiffness,
            params.suspension_damping,
            params.suspension_max_travel,
            params.bump_stop_stiffness,
        );
        let over_limit = suspension_spring_force(
            params.suspension_max_travel + 0.05,
            0.0,
            params.suspension_stiffness,
            params.suspension_damping,
            params.suspension_max_travel,
            params.bump_stop_stiffness,
        );
        assert!(over_limit > at_limit);
        assert!((over_limit - at_limit - 0.05 * (params.suspension_stiffness + params.bump_stop_stiffness)).abs() < 0.1);
    }

    #[test]
    fn longitudinal_tire_force_cannot_reverse_slip_in_one_step() {
        let force = longitudinal_tire_force(0.1, 10000.0, 1000.0, 0.1, 0.1);
        let remaining_slip = 0.1 - force * 0.1 * 0.1;
        assert!(force > 0.0);
        assert!(remaining_slip >= -1.0e-6);
        assert!(remaining_slip < 1.0e-5);
    }

    #[test]
    fn service_brake_acts_on_all_wheels_and_parking_brake_on_rear_only() {
        let front_service = wheel_brake_torque_limit(true, 1.0, 9000.0, false, 7000.0, 0.33);
        let rear_service = wheel_brake_torque_limit(false, 1.0, 9000.0, false, 7000.0, 0.33);
        let front_parking = wheel_brake_torque_limit(true, 0.0, 9000.0, true, 7000.0, 0.33);
        let rear_parking = wheel_brake_torque_limit(false, 0.0, 9000.0, true, 7000.0, 0.33);
        assert!((front_service - 2970.0).abs() < 1.0e-3);
        assert_eq!(front_service, rear_service);
        assert_eq!(front_parking, 0.0);
        assert!((rear_parking - 2310.0).abs() < 1.0e-3);
    }

    #[test]
    fn wheel_tire_reaction_slows_wheel_and_brake_cannot_reverse_it() {
        let wheel_after_tire = advance_wheel_angular_velocity(10.0, 0.0, 0.0, 100.0, 0.3, 1.0, 0.1);
        assert!(wheel_after_tire < 10.0);

        let wheel_after_brake = advance_wheel_angular_velocity(1.0, 0.0, 100.0, 0.0, 0.3, 1.0, 0.1);
        assert!(wheel_after_brake >= 0.0);
        assert!(wheel_after_brake < 1.0);
    }
}

impl CarPhysicsState {
    /// Один шаг: обновляет угол руля, затем считает и прикладывает силы
    /// подвески + тяги/торможения/поворота на все 4 колеса. Вызывать ДО
    /// `engine.update()` этого же кадра (там реально происходит
    /// интегрирование — эта функция только копит силы в аккумуляторе
    /// физического плагина).
    ///
    /// `wheel_local_positions` — [FL, FR, RL, RR] в ЛОКАЛЬНЫХ осях кузова
    /// (см. `CarHandle::wheel_local_positions`/`spawn_physics_car`) —
    /// индексы 0,1 (FL/FR) считаются передними (получают угол руля и НЕ
    /// получают тягу — переднеприводность здесь сознательно не нужна,
    /// см. ниже), индексы 2,3 (RL/RR) — задними (тяга/торможение).
    pub fn step(
        &mut self,
        engine: &mut AlkashEngine,
        body_id: i32,
        wheel_local_positions: &[[f32; 3]; 4],
        input: CarInput,
        params: &CarPhysicsParams,
        ground_y: f32,
        dt: f32,
    ) {
        if !dt.is_finite() || dt <= 0.0 || !car_params_are_valid(params) {
            return;
        }
        let steer_input = if input.steer.is_finite() { input.steer.clamp(-1.0, 1.0) } else { 0.0 };
        let target_steer = steer_input * params.max_steer_angle;
        let max_delta = params.steer_speed * dt;
        let diff = (target_steer - self.steer_angle).clamp(-max_delta, max_delta);
        self.steer_angle += diff;

        let Some(body) = engine.get_physics_body(body_id) else { return };
        let orientation = Quat::from_xyzw(
            body.orientation[0],
            body.orientation[1],
            body.orientation[2],
            body.orientation[3],
        );
        let com = Vec3::from(body.position);
        let lin_vel = Vec3::from(body.velocity);
        let ang_vel = Vec3::from(body.angular_velocity);
        // Tire/suspension forces are accumulated by the engine and integrated
        // together after this function. Predict their impulses locally so
        // later wheel contacts see the velocity changes from earlier ones.
        let mut predicted_lin_vel = lin_vel;
        let mut predicted_ang_vel = ang_vel;
        let suspension_up = (orientation * Vec3::Y).normalize_or_zero();
        let suspension_up = if suspension_up.length_squared() > 0.5 { suspension_up } else { Vec3::Y };
        let suspension_down = -suspension_up;

        for (i, local_pos) in wheel_local_positions.iter().enumerate() {
            let local_pos = Vec3::from(*local_pos);
            let is_front = i < 2;
            let old_wheel_omega = self.wheel_angular_velocity[i];
            let throttle = if input.throttle.is_finite() {
                input.throttle.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let service_brake = if input.brake.is_finite() {
                input.brake.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let drive_torque = if !input.handbrake && service_brake <= 0.0 && !is_front {
                throttle * params.engine_force.max(0.0) * params.wheel_radius_m
            } else {
                0.0
            };
            let brake_torque_limit = wheel_brake_torque_limit(
                is_front,
                service_brake,
                params.service_brake_force,
                input.handbrake,
                params.brake_force,
                params.wheel_radius_m,
            );
            let wheel_omega_free = advance_wheel_angular_velocity(
                old_wheel_omega,
                drive_torque,
                brake_torque_limit,
                0.0,
                params.wheel_radius_m,
                params.wheel_inertia_kg_m2,
                dt,
            );
            // `local_pos` задаёт положение центра колеса в ненагруженной
            // геометрии. Верхнее крепление находится на rest_length выше;
            // луч идёт от него, а колесо перемещается вдоль подвески.
            let mount_local = local_pos + Vec3::new(0.0, params.suspension_rest_length, 0.0);
            let mount_offset = orientation * mount_local;
            let world_mount = com + mount_offset;

            // The spring axis follows the chassis; the fallback still intersects a horizontal floor exactly.
            let max_reach = params.wheel_radius_m
                + params.suspension_rest_length
                + params.suspension_max_travel;
            let ray_hit = engine.physics_raycast(
                world_mount.to_array(),
                suspension_down.to_array(),
                max_reach,
                Some(body_id),
            );
            let (ground_dist, ground_point, mut ground_normal) = ray_hit
                .map(|hit| (hit.distance, Vec3::from(hit.point), Vec3::from(hit.normal)))
                .or_else(|| horizontal_plane_hit(world_mount, suspension_down, ground_y))
                .unwrap_or((f32::INFINITY, world_mount, Vec3::Y));
            if ground_normal.length_squared() < 0.5 {
                ground_normal = Vec3::Y;
            } else {
                ground_normal = ground_normal.normalize();
            }
            if ground_normal.dot(suspension_up) < 0.0 {
                ground_normal = -ground_normal;
            }

            let (spring_length, compression) = suspension_length_and_compression(
                ground_dist,
                params.wheel_radius_m,
                params.suspension_rest_length,
                params.suspension_max_travel,
            );
            let wheel_center_world = world_mount - suspension_up * spring_length;
            self.wheel_visual_positions[i] =
                (orientation.inverse() * (wheel_center_world - com)).to_array();
            if ground_dist > max_reach {
                self.wheel_angular_velocity[i] = wheel_omega_free;
                self.wheel_rotation_angles[i] +=
                    0.5 * (old_wheel_omega + wheel_omega_free) * dt;
                continue; // колесо в воздухе — подвеска этого колеса ничего не прикладывает
            }

            // Скорость верхнего крепления нужна демпферу подвески.
            let mount_velocity = predicted_lin_vel + predicted_ang_vel.cross(mount_offset);

            // Damping opposes compression along the same axis as the spring force.
            // неподвижна, а пружина движется по вертикальному лучу.
            let compression_rate = -mount_velocity.dot(suspension_up);
            let suspension_force = suspension_spring_force(
                compression,
                compression_rate,
                params.suspension_stiffness,
                params.suspension_damping,
                params.suspension_max_travel,
                params.bump_stop_stiffness,
            ); // пружина может только ТОЛКАТЬ, не тянуть

            // ИСПРАВЛЕНО (баг "руль поворачивается, машина не поворачивает"):
            // `local_right` ОБЯЗАН поворачиваться вместе с `local_forward` на
            // тот же `steer_angle` (остаётся перпендикулярен ему) — иначе
            // боковая сила увода шины (`lat_force` ниже, см. её комментарий)
            // считалась бы вдоль оси КУЗОВА, как будто руль всегда прямо, и
            // передние колёса физически вели бы себя неотличимо от задних. А
            // ведь именно эта сила (реакция шины на то, что повёрнутое
            // колесо "смотрит" не туда, куда реально едет кузов) и создаёт
            // основной момент поворота у настоящей машины — без неё
            // оставалась лишь слабая добавка от вектора тяги.
            let local_forward = if is_front {
                Vec3::new(self.steer_angle.sin(), 0.0, self.steer_angle.cos())
            } else {
                Vec3::Z
            };
            let forward_world = (orientation * local_forward)
                .reject_from(ground_normal)
                .normalize_or_zero();
            let right_world = ground_normal.cross(forward_world).normalize_or_zero();

            let tire_offset = ground_point - com;
            let normal_load = suspension_normal_load(suspension_force, ground_normal, suspension_up);
            let max_friction = params.tire_friction.max(0.0) * normal_load;

            engine.apply_physics_force_at_point(
                body_id,
                (suspension_up * suspension_force).to_array(),
                world_mount.to_array(),
            );
            apply_predicted_impulse(
                &body,
                orientation,
                mount_offset,
                suspension_up * (suspension_force * dt),
                &mut predicted_lin_vel,
                &mut predicted_ang_vel,
            );

            let tire_velocity = predicted_lin_vel + predicted_ang_vel.cross(tire_offset);
            let v_long = tire_velocity.dot(forward_world);
            let v_lat = tire_velocity.dot(right_world);
            let longitudinal_slip = wheel_omega_free * params.wheel_radius_m - v_long;
            let effective_inverse_mass = point_effective_inverse_mass(
                &body,
                orientation,
                tire_offset,
                forward_world,
            ) + params.wheel_radius_m * params.wheel_radius_m / params.wheel_inertia_kg_m2;
            let long_force = longitudinal_tire_force(
                longitudinal_slip,
                params.longitudinal_stiffness,
                max_friction,
                effective_inverse_mass,
                dt,
            );
            let wheel_omega_after_contact = advance_wheel_angular_velocity(
                old_wheel_omega,
                drive_torque,
                brake_torque_limit,
                long_force,
                params.wheel_radius_m,
                params.wheel_inertia_kg_m2,
                dt,
            );
            self.wheel_angular_velocity[i] = wheel_omega_after_contact;
            self.wheel_rotation_angles[i] +=
                0.5 * (old_wheel_omega + wheel_omega_after_contact) * dt;

            // Friction-circle budget left after longitudinal traction.
            let remaining_sq = (max_friction * max_friction - long_force * long_force).max(0.0);
            let remaining = remaining_sq.sqrt();
            let lateral_inverse_mass = point_effective_inverse_mass(
                &body,
                orientation,
                tire_offset,
                right_world,
            );
            let max_stopping_force = if lateral_inverse_mass > 0.0 {
                v_lat.abs() / (dt * lateral_inverse_mass)
            } else {
                0.0
            };
            let lat_force = (-params.lateral_stiffness * v_lat)
                .clamp(-remaining, remaining)
                .clamp(-max_stopping_force, max_stopping_force);
            let tire_force = forward_world * long_force + right_world * lat_force;
            engine.apply_physics_force_at_point(
                body_id,
                tire_force.to_array(),
                ground_point.to_array(),
            );
            apply_predicted_impulse(
                &body,
                orientation,
                tire_offset,
                tire_force * dt,
                &mut predicted_lin_vel,
                &mut predicted_ang_vel,
            );
        }
    }
}
