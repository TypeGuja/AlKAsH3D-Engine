//! Interactive gas-discharge lamp demonstration. Inertial advances the
//! plasma/electron/thermal state in Fortran; FirstFires turns its spectrum
//! into the lamp's rendered point light.
use alkash3d_rs::engine::{AlkashEngine, GraphicsSettings, Mesh, Vertex};
use alkash3d_rs::input::keys;
use alkash3d_rs::math::Vec3;
use alkash3d_rs::{DischargeLampParamsV2, DischargeLampV2, GPULight, LightConfig, PhysicsConfig};
use std::time::Instant;
use windows::core::Interface;

const INERTIAL: &str = "../alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll";
const FIRSTFIRES: &str = "../alkash3d-FirstFires/target/release/alkash3d_firstfires.dll";

fn place(engine: &mut AlkashEngine, mesh: usize, position: [f32; 3], scale: [f32; 3]) {
    let id = engine.spawn_mesh_entity(mesh);
    if let Some(t) = engine.scene.transform_mut(id) {
        t.position = position;
        t.scale = scale;
    }
}

fn rounded_end_mesh(radius: f32, tint: [f32; 3]) -> Result<Mesh, Box<dyn std::error::Error>> {
    let (rings, segments) = (12u32, 20u32);
    let mut vertices = Vec::with_capacity(((rings + 1) * (segments + 1)) as usize);
    let mut indices = Vec::with_capacity((rings * segments * 6) as usize);
    for ring in 0..=rings {
        let phi = std::f32::consts::PI * ring as f32 / rings as f32;
        for segment in 0..=segments {
            let theta = std::f32::consts::TAU * segment as f32 / segments as f32;
            let n = [phi.cos(), phi.sin() * theta.cos(), phi.sin() * theta.sin()];
            vertices.push(Vertex::with_normal_uv(
                n[0] * radius, n[1] * radius, n[2] * radius,
                n[0], n[1], n[2], tint[0], tint[1], tint[2], 1.0,
                segment as f32 / segments as f32, ring as f32 / rings as f32,
            ));
        }
    }
    for ring in 0..rings {
        for segment in 0..segments {
            let a = ring * (segments + 1) + segment;
            let b = a + segments + 1;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    Ok(Mesh::from_vertices_and_indices(&vertices, &indices)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Натриевая газоразрядная лампа | WASD — движение, стрелки — обзор, E — включить/выключить, ESC — выход");
    let mut engine = AlkashEngine::new(1280, 720);
    engine.set_graphics_settings(GraphicsSettings {
        msaa: false, ssao: false, bloom: true, volumetric: false, shadows: true, render_scale: 1.0,
    });
    engine.init()?;
    engine.set_clear_color(0.008, 0.012, 0.026, 1.0);
    engine.set_time_of_day(23.0);
    engine.camera.position = Vec3::new(3.0, 2.65, 7.2);
    engine.camera.target = Vec3::new(0.35, 2.15, 0.0);
    engine.camera.far = 60.0;

    engine.init_physics(INERTIAL, PhysicsConfig {
        max_bodies: 4, world_size: 24.0, cell_size: 4.0, solver_iterations: 4, use_simd: 0,
    })?;
    let device = alkash3d_rs::get_device()?;
    engine.init_lights(FIRSTFIRES, device.as_raw(), LightConfig {
        max_lights: 8, tile_size: 16, far_plane: 30.0,
        lod_distances: [10.0, 20.0, 30.0], grid_cell_size: 6.0,
    })?;

    // Small night street corner with a steel pole and an overhanging
    // sodium-vapour street fixture.
    let floor = engine.add_cube_colored(1.0, 0.11, 0.14, 0.19, 1.0);
    place(&mut engine, floor, [0.0, -0.15, 0.0], [10.0, 0.3, 9.0]);
    let sidewalk = engine.add_cube_colored(1.0, 0.25, 0.27, 0.29, 1.0);
    place(&mut engine, sidewalk, [0.0, 0.025, -0.45], [5.5, 0.05, 3.0]);
    let pole = engine.add_cylinder_textured(
        0.075, 3.95, 20, 1.0, [0.22, 0.25, 0.28, 1.0], None, 0.42, 0.65,
    );
    let pole_id = engine.spawn_mesh_entity(pole);
    if let Some(t) = engine.scene.transform_mut(pole_id) {
        t.position = [-0.35, 2.0, 0.0];
        t.rotation[2] = std::f32::consts::FRAC_PI_2;
    }
    let footing = engine.add_cube_colored(1.0, 0.28, 0.30, 0.32, 1.0);
    place(&mut engine, footing, [-0.35, 0.18, 0.0], [0.34, 0.36, 0.34]);
    let arm = engine.add_cube_colored(1.0, 0.22, 0.25, 0.28, 1.0);
    place(&mut engine, arm, [0.30, 3.82, 0.0], [1.35, 0.09, 0.10]);
    let housing = engine.add_cube_colored(1.0, 0.20, 0.23, 0.25, 1.0);
    place(&mut engine, housing, [0.92, 3.76, 0.0], [1.05, 0.15, 0.40]);
    let diffuser = engine.add_cube_colored(1.0, 0.75, 0.42, 0.17, 1.0);
    place(&mut engine, diffuser, [0.92, 3.65, 0.0], [0.82, 0.025, 0.27]);
    // The arc tube starts pale/white and its emitted spectrum shifts to
    // sodium amber as the modeled gas heats up.
    let tube_cold = [0.92, 0.95, 1.0];
    let tube_mesh = engine.add_cylinder_textured(
        0.045, 0.62, 24, 1.0, [tube_cold[0], tube_cold[1], tube_cold[2], 1.0], None, 0.18, 0.0,
    );
    place(&mut engine, tube_mesh, [0.92, 3.63, 0.0], [1.0; 3]);
    let rounded_tip = engine.add_mesh(rounded_end_mesh(0.045, tube_cold)?);
    place(&mut engine, rounded_tip, [0.61, 3.63, 0.0], [1.0; 3]);
    place(&mut engine, rounded_tip, [1.23, 3.63, 0.0], [1.0; 3]);
    let electrode = engine.add_cylinder_textured(
        0.014, 0.09, 12, 1.0, [0.65, 0.63, 0.58, 1.0], None, 0.35, 0.35,
    );
    place(&mut engine, electrode, [0.63, 3.63, 0.0], [1.0; 3]);
    place(&mut engine, electrode, [1.21, 3.63, 0.0], [1.0; 3]);

    // Low initial intensity avoids washing out the scene before the first
    // plasma step has produced a spectrum.
    let lamp_light = GPULight {
        position: [0.92, 3.62, 0.0, 0.0], color: [1.0, 0.44, 0.075, 0.0],
        direction: [0.0, -1.0, 0.0, 7.0], params: [0.0; 4],
    };
    let light_id = engine.lights.as_mut().ok_or("FirstFires не запустился")?.add_light(&lamp_light);
    let mut lamp_params = DischargeLampParamsV2::default();
    // Model a ~100 W lamp as a 90 V arc plus 90% ballast efficiency.
    // This keeps arc heat/light separate from power lost in the ballast.
    lamp_params.base.nominal_current = 1.10;
    lamp_params.arc_voltage = 90.0;
    lamp_params.ballast_efficiency = 0.90;
    // This street lamp represents a high-pressure sodium lamp: tune the
    // lumped thermal balance to settle near 700 °C after its warm-up.
    // (A low-pressure sodium lamp would use roughly 285 °C instead.)
    lamp_params.base.cooling_rate = 0.10;
    // One lumped thermal node uses a fixed effective heat capacity. With
    // constant input and linear heat loss, its temperature rises quickly at
    // first and then approaches its equilibrium asymptotically; no artificial
    // temperature-dependent "mass" is needed to slow the last part down.
    lamp_params.base.thermal_mass = 12.0;
    lamp_params.base.visible_efficiency = 0.00001;
    // Three broad bands approximate the yellow sodium doublet and its warm
    // orange-red continuum after the arc tube reaches operating temperature.
    let sodium_spectrum = [
        1.00, 0.55, 0.055,
        1.00, 0.40, 0.025,
        0.96, 0.22, 0.010,
    ];
    let cold_spectrum = [
        0.92, 0.95, 1.00,
        0.98, 0.98, 1.00,
        1.00, 0.94, 0.86,
    ];
    lamp_params.base.line_rgb = cold_spectrum;
    let mut discharge = DischargeLampV2::new(light_id, lamp_params);
    discharge.state.powered = 1;
    if !discharge.reset(engine.physics.as_ref().ok_or("Inertial не запустился")?) {
        return Err("В DLL Inertial нет расчёта газового разряда".into());
    }
    discharge.state.powered = 1;

    println!("При розжиге свечение белое; по мере нагрева переходит в оранжевый натриевый цвет.");
    println!("Расчёт разряда идёт в Inertial (Fortran); спектр и свет — в FirstFires.");
    println!("E переключает питание: после отключения виден короткий спад свечения и повторный розжиг.");
    let start = Instant::now();
    let mut previous = 0.0f32;
    let mut last_report = 0.0f32;
    let mut was_e = false;
    while engine.is_running() {
        engine.process_messages();
        if !engine.is_running() { break; }
        if engine.input.just_pressed(keys::ESCAPE) { engine.request_exit(); continue; }
        let now = start.elapsed().as_secs_f32();
        let dt = (now - previous).clamp(0.0, 0.033);
        previous = now;
        let e_down = engine.input.is_down(keys::E);
        if e_down && !was_e { discharge.state.powered = 1 - discharge.state.powered; }
        was_e = e_down;
        // The discharge model reports gas temperature in K. Use its actual
        // warm-up/cool-down rise for both the tube tint and line spectrum.
        let temperature_rise = (discharge.state.gas_temperature - discharge.params.base.ambient_temperature).max(0.0);
        let warm = 1.0 - (-temperature_rise / 250.0).exp();
        let operating_fraction = (temperature_rise / 680.0).clamp(0.0, 1.0);
        // Keep the cold arc almost dark. The fourth-power curve makes the
        // visible output build gradually across the HPS operating range.
        let thermal_glow = operating_fraction.powi(4);
        for i in 0..9 {
            discharge.params.base.line_rgb[i] = cold_spectrum[i] * (1.0 - warm) + sodium_spectrum[i] * warm;
        }
        // Sodium radiation becomes much more efficient as vapour pressure
        // rises. Let the emitted light grow even while ballast current falls.
        discharge.params.base.visible_efficiency = 0.00001 + 0.29999 * thermal_glow;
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
        let turn = 1.7 * dt;
        if engine.input.is_down(keys::ARROW_LEFT) { engine.camera.rotate_yaw(turn); }
        if engine.input.is_down(keys::ARROW_RIGHT) { engine.camera.rotate_yaw(-turn); }
        if engine.input.is_down(keys::ARROW_UP) { engine.camera.rotate_pitch(-turn); }
        if engine.input.is_down(keys::ARROW_DOWN) { engine.camera.rotate_pitch(turn); }

        if let (Some(physics), Some(lights)) = (engine.physics.as_ref(), engine.lights.as_mut()) {
            if !discharge.step(physics, lights, dt) {
                return Err("Не удалось связать Inertial с FirstFires для газоразрядной лампы".into());
            }
        }
        // Use the actual calculated spectrum for the tube's emitted RGB.
        // Normalize only its chromaticity; radiant power controls brightness.
        let rgb_sum = discharge.output.base.rgb.iter().map(|v| v.max(0.0)).sum::<f32>();
        let rgb_color = if rgb_sum > 1.0e-12 && rgb_sum.is_finite() {
            discharge.output.base.rgb.map(|v| v.max(0.0) / rgb_sum)
        } else {
            [0.0; 3]
        };
        let emission_strength = (discharge.output.base.radiant_power / 3.0).clamp(0.0, 1.0) * 4.5;
        for channel in 0..3 {
            let value = rgb_color[channel] * emission_strength;
            engine.meshes[tube_mesh].material_emissive[channel] = value;
            engine.meshes[rounded_tip].material_emissive[channel] = value;
        }
        if now - last_report >= 1.0 {
            last_report = now;
            println!("питание={} розжиг={} ток дуги={:.3} A температура газа={:.1} °C RGB=({:.3}, {:.3}, {:.3}) яркость={:.2} lm",
                if discharge.state.powered != 0 { "ВКЛ" } else { "ВЫКЛ" },
                if discharge.output.base.ignited != 0 { "да" } else { "нет" }, discharge.output.base.arc_current,
                discharge.output.base.gas_temperature - 273.15,
                rgb_color[0], rgb_color[1], rgb_color[2],
                discharge.output.base.visible_intensity);
            println!("Мощность дуги={:.1} W, входная={:.1} W, потери балласта={:.1} W",
                discharge.output.base.electrical_power, discharge.output.input_power_w,
                discharge.output.ballast_loss_w);
        }
        let vp = engine.camera.projection_matrix() * engine.camera.view_matrix();
        let pos = engine.camera.position;
        engine.update(dt, -9.81, [pos.x, pos.y, pos.z], vp.to_cols_array());
        engine.render_frame()?;
    }
    engine.shutdown();
    Ok(())
}
