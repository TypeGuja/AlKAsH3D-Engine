//! Compare the plugin's constant-torque response against its closed-form
//! spherical-body solution with linear angular drag.

use inertial::{get_plugin_api, shape_type, PhysicsAPI, PhysicsBody, PhysicsConfig};
use std::ffi::c_void;

fn run_probe(dt: f32, steps: u32) {
    let api = get_plugin_api();
    let config = PhysicsConfig {
        max_bodies: 1,
        world_size: 10.0,
        cell_size: 1.0,
        solver_iterations: 8,
        use_simd: 1,
    };
    let instance = (api.init)(
        std::ptr::null_mut(),
        &config as *const PhysicsConfig as *const c_void,
    );
    assert!(!instance.is_null(), "plugin initialization failed");
    let physics = unsafe { &*((api.get_physics_api)(instance) as *const PhysicsAPI) };

    let mass = 1.0_f32;
    let radius = 0.5_f32;
    let damping = 0.5_f32;
    let torque_z = 0.2_f32;
    let body = PhysicsBody {
        position: [0.0; 3],
        velocity: [0.0; 3],
        acceleration: [0.0; 3],
        angular_velocity: [0.0; 3],
        angular_acceleration: [0.0; 3],
        mass,
        inv_mass: 1.0 / mass,
        restitution: 0.0,
        friction: 0.0,
        linear_damping: 0.0,
        angular_damping: damping,
        is_static: 0,
        is_asleep: 0,
        orientation: [0.0, 0.0, 0.0, 1.0],
        radius,
        shape_type: shape_type::SPHERE,
        half_extents: [0.0; 3],
    };
    let id = (physics.add_body)(instance, &body);
    assert!(id >= 0, "body creation failed");

    let torque = [0.0_f32, 0.0, torque_z];
    for _ in 0..steps {
        (physics.apply_torque)(instance, id, torque.as_ptr());
        (physics.update)(instance, dt, 0.0);
    }
    let result = (physics.get_body)(instance, id);
    (api.shutdown)(instance);

    let elapsed = dt as f64 * steps as f64;
    let inertia = 0.4 * mass as f64 * (radius as f64).powi(2);
    let alpha = torque_z as f64 / inertia;
    let c = damping as f64;
    let decay = (-c * elapsed).exp();
    let expected_omega = alpha * (1.0 - decay) / c;
    let expected_angle = alpha * (elapsed / c - (1.0 - decay) / c.powi(2));
    let measured_angle = 2.0_f64 * (result.orientation[2] as f64)
        .atan2(result.orientation[3] as f64);

    println!("dt={dt:.5}s elapsed={elapsed:.3}s");
    println!("  omega_z={:.9} expected={expected_omega:.9} error={:.3e}",
        result.angular_velocity[2], (result.angular_velocity[2] as f64 - expected_omega).abs());
    println!("  angle_z={measured_angle:.9} expected={expected_angle:.9} error={:.3e}",
        (measured_angle - expected_angle).abs());
}

fn main() {
    for dt in [0.01_f32, 0.005, 0.0025] {
        run_probe(dt, (1.0 / dt) as u32);
    }
}
