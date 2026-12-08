//! Interactive visual preview of the engine-owned combustion exhaust plume.
use alkash3d_rs::engine::{
    AlkashEngine, CombustionEquilibriumConditions,
    ElementalFuelFormula, EngineCycleParameters, ExhaustDepositionPlane, GraphicsSettings,
};
use alkash3d_rs::input::keys;
use alkash3d_rs::math::Vec3;
use alkash3d_rs::scene::EntityId;
use std::time::Instant;

fn place(engine: &mut AlkashEngine, mesh: usize, position: [f32; 3], scale: [f32; 3]) -> EntityId {
    let entity = engine.spawn_mesh_entity(mesh);
    if let Some(transform) = engine.scene.transform_mut(entity) {
        transform.position = position;
        transform.scale = scale;
    }
    entity
}

fn operating_point(fuel: ElementalFuelFormula, rpm: f64, throttle: f64) -> EngineCycleParameters {
    EngineCycleParameters {
        fuel,
        cylinder_count: 1,
        displacement_per_cylinder_m3: 0.0005,
        strokes_per_cycle: 4,
        rpm,
        volumetric_efficiency: 0.82,
        excess_air_ratio: 1.03,
        intake_temperature_k: 300.0,
        intake_pressure_pa: 30_000.0 + throttle * 70_000.0,
        requested_burn_fraction: 1.0,
        carbon_to_co_fraction: 0.0,
        // Caller-calibrated soot yield; gas composition and NOx are solved
        // from the in-cylinder equilibrium conditions below.
        carbon_to_soot_fraction: 0.0025,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os("ALKASH3D_DEBUG_LAYER").is_none() {
        // This preview is meant to show plume motion smoothly; leave D3D's
        // per-call validation disabled unless the caller explicitly requests it.
        unsafe { std::env::set_var("ALKASH3D_DEBUG_LAYER", "0"); }
    }
    println!("Одноцилиндровый мотор C₈H₁₈ | W/S — газ, WASD — движение, стрелки — обзор, ESC — выход");
    let mut engine = AlkashEngine::new(1280, 720);
    engine.set_graphics_settings(GraphicsSettings {
        msaa: false,
        ssao: false,
        bloom: false,
        volumetric: false,
        shadows: false,
        render_scale: 0.65,
    });
    engine.init()?;
    engine.set_clear_color(0.012, 0.018, 0.035, 1.0);
    engine.set_time_of_day(13.0);
    engine.camera.position = Vec3::new(4.2, 2.0, 6.0);
    engine.camera.target = Vec3::new(0.0, 1.55, 0.0);
    engine.camera.far = 45.0;
    engine.exhaust_environment.wind_velocity_m_s = [0.55, 0.05, 0.0];
    engine.exhaust_environment.temperature_k = 263.15;
    engine.exhaust_environment.relative_humidity = 0.90;
    engine.exhaust_environment.turbulent_diffusivity_m2_s = 0.08;
    // The test floor's top face is y=0; aerosol crossing it is collected by
    // the exhaust model while gaseous species continue to advect and diffuse.
    engine.exhaust_environment.deposition_plane = Some(
        ExhaustDepositionPlane::new([0.0, 1.0, 0.0], [0.0, 0.0, 0.0])?,
    );
    // Keep only a short, fresh visual plume in this interactive performance demo.
    // Aged packets are retained in the engine's coarse background inventory.
    engine.exhaust_environment.maximum_age_s = 1.2;

    let ground = engine.add_cube_colored(1.0, 0.12, 0.14, 0.17, 1.0);
    place(&mut engine, ground, [0.0, -0.12, 0.0], [9.0, 0.24, 8.0]);
    let base = engine.add_cube_colored(1.0, 0.19, 0.21, 0.24, 1.0);
    place(&mut engine, base, [-0.65, 0.48, 0.0], [1.9, 0.95, 1.1]);
    let engine_block = engine.add_cube_colored(1.0, 0.25, 0.27, 0.29, 1.0);
    place(&mut engine, engine_block, [-0.65, 1.22, 0.0], [1.35, 0.55, 0.82]);
    let pipe = engine.add_cylinder_textured(
        0.025, 1.0, 20, 1.0, [0.30, 0.32, 0.34, 1.0], None, 0.32, 0.72,
    );
    let pipe_entity = engine.spawn_mesh_entity(pipe);
    if let Some(transform) = engine.scene.transform_mut(pipe_entity) {
        transform.position = [0.35, 1.42, 0.0];
        transform.rotation[2] = std::f32::consts::FRAC_PI_2;
    }

    let fuel = ElementalFuelFormula::isooctane();
    let equilibrium = CombustionEquilibriumConditions {
        temperature_k: 2_200.0,
        pressure_pa: 4_000_000.0,
    };
    let mut throttle = 0.08_f64;
    let mut rpm = 850.0_f64;
    let mut parameters = operating_point(fuel, rpm, throttle);
    engine.register_combustion_engine(
        pipe_entity,
        parameters,
        [0.0, -0.62, 0.0],
        420.0,
        101_325.0,
    )?;
    engine.set_combustion_engine_exhaust_geometry(
        pipe_entity, 0.05, 0.0, 0.0, [0.0; 3],
    )?;
    engine.set_combustion_equilibrium_conditions(pipe_entity, Some(equilibrium))?;
    let thermal_nox_available = engine.physics.as_ref()
        .is_some_and(|physics| physics.has_thermal_nox_model());
    if thermal_nox_available {
        engine.set_combustion_kinetics_conditions(pipe_entity, Some(
            alkash3d_rs::engine::CombustionKineticsConditions {
                hot_residence_time_s: (40.0 / 360.0) * 60.0 / rpm,
            },
        ))?;
    }
    let start = Instant::now();
    let mut previous = 0.0f32;
    let mut last_report = 0.0f32;

    while engine.is_running() {
        engine.process_messages();
        if !engine.is_running() { break; }
        if engine.input.just_pressed(keys::ESCAPE) {
            engine.request_exit();
            continue;
        }

        let now = start.elapsed().as_secs_f32();
        let dt = (now - previous).clamp(0.0, 0.033);
        previous = now;

        if engine.input.is_down(keys::W) {
            throttle = (throttle + f64::from(dt) * 0.65).clamp(0.08, 1.0);
        }
        if engine.input.is_down(keys::S) {
            throttle = (throttle - f64::from(dt) * 0.65).clamp(0.08, 1.0);
        }
        let target_rpm = 850.0 + throttle * 3_150.0;
        let rpm_response = 1.0 - (-f64::from(dt) / 0.45).exp();
        rpm += (target_rpm - rpm) * rpm_response;
        parameters = operating_point(fuel, rpm, throttle);
        engine.set_combustion_engine_parameters(pipe_entity, parameters)?;
        if thermal_nox_available {
            engine.set_combustion_kinetics_conditions(pipe_entity, Some(
                alkash3d_rs::engine::CombustionKineticsConditions {
                    hot_residence_time_s: (40.0 / 360.0) * 60.0 / rpm,
                },
            ))?;
        }
        let flow = engine.combustion_engine_exhaust_flow(pipe_entity)?;
        let outlet_area_m2 = std::f64::consts::PI * 0.025_f64.powi(2);
        let outlet_speed_m_s = flow.gas_volume_flow_m3_per_second_at(420.0, 101_325.0)?
            / outlet_area_m2;
        engine.set_combustion_engine_tailpipe(
            pipe_entity, [0.0, -0.62, 0.0],
            Some([outlet_speed_m_s as f32, 0.0, 0.0]), 420.0, 101_325.0,
        )?;

        if now - last_report >= 1.0 {
            last_report = now;
            let gases = flow.gas_moles_per_second;
            println!(
                "мотор: {:.0} об/мин, газ {:.0}% | выхлоп {:.2} г/с; CO₂ {:.4} моль/с; H₂O {:.4} моль/с; CO {:.5} моль/с; NOx {:.5} моль/с; сажа {:.3} мг/с",
                rpm,
                throttle * 100.0,
                flow.total_exhaust_mass_kg_per_second * 1000.0,
                gases.carbon_dioxide,
                gases.water_vapor,
                gases.carbon_monoxide,
                gases.nitric_oxide + gases.nitrogen_dioxide,
                flow.soot_mass_kg_per_second * 1.0e6,
            );
            let timing = engine.take_update_breakdown();
            println!(
                "[TIMING] дым: выхлоп {:.2} мс (перенос {:.2}, архив {:.2}, фон {:.2}); архив {} ячеек по {:.1} м",
                timing.exhaust_ms,
                timing.exhaust_plume_ms,
                timing.exhaust_retire_ms,
                timing.exhaust_background_ms,
                engine.exhaust.background_cell_count(),
                engine.exhaust.background_cell_size_m(),
            );
            let (parcel_count, condensed_water_kg, soot_kg) = engine.exhaust.parcels()
                .fold((0usize, 0.0f64, 0.0f64), |(count, water, soot), parcel| {
                    (count + 1, water + parcel.condensed_water_mass_kg + parcel.ice_mass_kg,
                        soot + parcel.soot_mass_kg)
                });
            println!(
                "[PLUME] пакетов {}; водный аэрозоль {:.3} мг; сажа {:.3} мг",
                parcel_count, condensed_water_kg * 1.0e6, soot_kg * 1.0e6,
            );
            if let Some(parcel) = engine.exhaust.parcels().last() {
                println!(
                    "[PLUME] свежий пакет: возраст {:.3} с, T {:.1} K, sigma {:.3} м, H₂O {:.5} моль",
                    parcel.age_s, parcel.temperature_k, parcel.dispersion_sigma_m,
                    parcel.gas.water_vapor,
                );
            }
        }

        let forward = (engine.camera.target - engine.camera.position)
            .with_y(0.0).normalize_or_zero();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let speed = 2.4 * dt;
        let mut delta = Vec3::ZERO;
        if engine.input.is_down(keys::W) { delta += forward * speed; }
        if engine.input.is_down(keys::S) { delta -= forward * speed; }
        if engine.input.is_down(keys::A) { delta -= right * speed; }
        if engine.input.is_down(keys::D) { delta += right * speed; }
        engine.camera.position += delta;
        engine.camera.target += delta;
        let turn = 1.5 * dt;
        if engine.input.is_down(keys::ARROW_LEFT) { engine.camera.rotate_yaw(turn); }
        if engine.input.is_down(keys::ARROW_RIGHT) { engine.camera.rotate_yaw(-turn); }
        if engine.input.is_down(keys::ARROW_UP) { engine.camera.rotate_pitch(-turn); }
        if engine.input.is_down(keys::ARROW_DOWN) { engine.camera.rotate_pitch(turn); }

        let view_projection = engine.camera.projection_matrix() * engine.camera.view_matrix();
        let camera = engine.camera.position;
        engine.update(
            dt, -9.81, [camera.x, camera.y, camera.z], view_projection.to_cols_array(),
        );
        engine.render_frame()?;
    }

    engine.shutdown();
    Ok(())
}
