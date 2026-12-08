//! Side-by-side real-time preview of Inertial's incandescent and LED models.
use alkash3d_rs::engine::{AlkashEngine, GraphicsSettings};
use alkash3d_rs::input::keys;
use alkash3d_rs::math::Vec3;
use alkash3d_rs::{
    ElectricLampOutput, GPULight, IncandescentLamp, IncandescentLampParams, LedLamp,
    LedLampParams, LightConfig, PhysicsConfig,
};
use std::time::Instant;
use windows::core::Interface;

const INERTIAL: &str = "../alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll";
const FIRSTFIRES: &str = "../alkash3d-FirstFires/target/release/alkash3d_firstfires.dll";

fn place(engine: &mut AlkashEngine, mesh: usize, position: [f32; 3], scale: [f32; 3]) {
    let id = engine.spawn_mesh_entity(mesh);
    if let Some(transform) = engine.scene.transform_mut(id) {
        transform.position = position;
        transform.scale = scale;
    }
}

fn set_emission(engine: &mut AlkashEngine, mesh: usize, output: &ElectricLampOutput, rated_radiant_w: f32) {
    let strength = (output.radiant_power / rated_radiant_w).clamp(0.0, 1.0) * 2.6;
    for channel in 0..3 {
        engine.meshes[mesh].material_emissive[channel] = output.rgb[channel] * strength;
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Лампы накаливания и LED | Q — накаливания, E — LED, WASD/стрелки — движение, ESC — выход");
    let mut engine = AlkashEngine::new(1280, 720);
    engine.set_graphics_settings(GraphicsSettings {
        msaa: false, ssao: false, bloom: true, volumetric: false, shadows: true, render_scale: 1.0,
    });
    engine.init()?;
    engine.set_clear_color(0.008, 0.012, 0.026, 1.0);
    engine.set_time_of_day(22.0);
    engine.camera.position = Vec3::new(0.0, 1.85, 5.0);
    engine.camera.target = Vec3::new(0.0, 1.15, 0.0);
    engine.camera.far = 35.0;

    engine.init_physics(INERTIAL, PhysicsConfig {
        max_bodies: 4, world_size: 16.0, cell_size: 4.0, solver_iterations: 4, use_simd: 0,
    })?;
    let device = alkash3d_rs::get_device()?;
    engine.init_lights(FIRSTFIRES, device.as_raw(), LightConfig {
        max_lights: 8, tile_size: 16, far_plane: 24.0,
        lod_distances: [8.0, 16.0, 24.0], grid_cell_size: 6.0,
    })?;

    let ground = engine.add_cube_colored(1.0, 0.11, 0.14, 0.19, 1.0);
    place(&mut engine, ground, [0.0, -0.12, 0.0], [8.0, 0.24, 6.0]);
    let left_pedestal = engine.add_cube_colored(1.0, 0.20, 0.22, 0.25, 1.0);
    place(&mut engine, left_pedestal, [-1.15, 0.44, 0.0], [0.65, 0.64, 0.65]);
    let right_pedestal = engine.add_cube_colored(1.0, 0.20, 0.22, 0.25, 1.0);
    place(&mut engine, right_pedestal, [1.15, 0.44, 0.0], [0.65, 0.64, 0.65]);

    // Visible emitters: a narrow tungsten filament envelope and a flat LED board.
    let incandescent_mesh = engine.add_cylinder_textured(
        0.075, 0.48, 24, 1.0, [0.92, 0.82, 0.65, 1.0], None, 0.16, 0.0,
    );
    place(&mut engine, incandescent_mesh, [-1.15, 1.34, 0.0], [1.0; 3]);
    let led_mesh = engine.add_cube_colored(1.0, 0.88, 0.94, 1.0, 1.0);
    place(&mut engine, led_mesh, [1.15, 1.34, 0.0], [0.22, 0.045, 0.22]);

    let inc_light_id = engine.lights.as_mut().ok_or("FirstFires не запустился")?.add_light(&GPULight {
        position: [-1.15, 1.34, 0.0, 0.0], color: [1.0, 0.82, 0.60, 0.0],
        direction: [0.0, -1.0, 0.0, 6.0], params: [0.0; 4],
    });
    let led_light_id = engine.lights.as_mut().ok_or("FirstFires не запустился")?.add_light(&GPULight {
        position: [1.15, 1.34, 0.0, 0.0], color: [0.78, 0.88, 1.0, 0.0],
        direction: [0.0, -1.0, 0.0, 6.0], params: [0.0; 4],
    });

    let mut incandescent = IncandescentLamp::new(inc_light_id, IncandescentLampParams::default());
    let mut led = LedLamp::new(led_light_id, LedLampParams::default());
    {
        let physics = engine.physics.as_ref().ok_or("Inertial не запустился")?;
        incandescent.reset(physics)?;
        led.reset(physics)?;
    }
    incandescent.state.powered = 1;
    led.state.powered = 1;

    println!("Нить: 230 В / 60 Вт; LED: драйвер 350 мА / 3 В. Q и E переключают каждую лампу отдельно.");
    let start = Instant::now();
    let mut previous = 0.0f32;
    let mut last_report = 0.0f32;
    let (mut was_q, mut was_e) = (false, false);
    while engine.is_running() {
        engine.process_messages();
        if !engine.is_running() { break; }
        if engine.input.just_pressed(keys::ESCAPE) { engine.request_exit(); continue; }
        let now = start.elapsed().as_secs_f32();
        let dt = (now - previous).clamp(0.0, 0.033);
        previous = now;
        let q_down = engine.input.is_down(keys::Q);
        let e_down = engine.input.is_down(keys::E);
        if q_down && !was_q { incandescent.state.powered ^= 1; }
        if e_down && !was_e { led.state.powered ^= 1; }
        was_q = q_down;
        was_e = e_down;

        {
            let physics = engine.physics.as_ref().ok_or("Inertial не запустился")?;
            let lights = engine.lights.as_mut().ok_or("FirstFires не запустился")?;
            incandescent.step(physics, lights, dt)?;
            led.step(physics, lights, dt)?;
        }
        set_emission(&mut engine, incandescent_mesh, &incandescent.output, 60.0);
        set_emission(&mut engine, led_mesh, &led.output, 0.37);

        if now - last_report >= 1.0 {
            last_report = now;
            println!("нить: {} {:.0} °C, {:.2} A, {:.0} lm | LED: {} {:.0} °C, {:.0} lm",
                if incandescent.state.powered != 0 { "ВКЛ" } else { "ВЫКЛ" },
                incandescent.state.filament_temperature - 273.15, incandescent.output.current,
                incandescent.output.visible_intensity,
                if led.state.powered != 0 { "ВКЛ" } else { "ВЫКЛ" },
                led.state.junction_temperature - 273.15, led.output.visible_intensity);
        }

        let forward = (engine.camera.target - engine.camera.position).with_y(0.0).normalize_or_zero();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let speed = 3.0 * dt;
        let mut delta = Vec3::ZERO;
        if engine.input.is_down(keys::W) { delta += forward * speed; }
        if engine.input.is_down(keys::S) { delta -= forward * speed; }
        if engine.input.is_down(keys::A) { delta -= right * speed; }
        if engine.input.is_down(keys::D) { delta += right * speed; }
        engine.camera.position += delta;
        engine.camera.target += delta;
        let turn = 1.6 * dt;
        if engine.input.is_down(keys::ARROW_LEFT) { engine.camera.rotate_yaw(turn); }
        if engine.input.is_down(keys::ARROW_RIGHT) { engine.camera.rotate_yaw(-turn); }
        if engine.input.is_down(keys::ARROW_UP) { engine.camera.rotate_pitch(-turn); }
        if engine.input.is_down(keys::ARROW_DOWN) { engine.camera.rotate_pitch(turn); }

        let vp = engine.camera.projection_matrix() * engine.camera.view_matrix();
        let pos = engine.camera.position;
        engine.update(dt, -9.81, [pos.x, pos.y, pos.z], vp.to_cols_array());
        engine.render_frame()?;
    }
    engine.shutdown();
    Ok(())
}
