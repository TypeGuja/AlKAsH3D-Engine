use inertial::*;
use std::hint::black_box;
use std::time::Instant;

fn run(name: &str, n: usize, mut f: impl FnMut()) {
    for _ in 0..1_000 { f(); }
    let t = Instant::now();
    for _ in 0..n { f(); }
    let ns = t.elapsed().as_nanos() as f64 / n as f64;
    println!("{name:24} {ns:9.1} ns/call  {:8.2} M calls/s", 1000.0 / ns);
}

fn main() {
    let n = 5_000;
    let profile = AtmosphereProfile { reference_density: 1.225, reference_altitude: 0.0, scale_height: 8500.0, temperature: 288.15 };
    let mut density = 0.0;
    run("atmosphere exponential", n, || unsafe { black_box(inertial_sample_atmosphere(&profile, 1200.0, &mut density)); black_box(density); });
    let mut standard = StandardAtmosphereState::default();
    run("standard atmosphere", n, || unsafe { black_box(inertial_us_standard_atmosphere(1200.0, &mut standard)); black_box(standard); });
    for altitude in [86_000.0_f32, 200_000.0, 500_000.0, 1_000_000.0, 1_000_001.0] {
        let mut sample = StandardAtmosphereState::default();
        let status = unsafe { inertial_us_standard_atmosphere(altitude, &mut sample) };
        println!("atmosphere {altitude:>9.0} m: status={status}, T={:.3} K, p={:.4e} Pa, rho={:.4e} kg/m³, a={:.3} m/s",
            sample.temperature, sample.pressure, sample.density, sample.speed_of_sound);
    }
    let requests = [0.2_f32; 100]; let mut allocations = [0.0_f32; 100];
    run("oxygen budget (100)", n, || unsafe { black_box(inertial_allocate_oxygen(requests.as_ptr(), 100, 10.0, allocations.as_mut_ptr())); black_box(allocations[0]); });

    let tp = ThermalParams { area: 0.02, heat_capacity: 900.0, heat_transfer: 4.0, emissivity: 0.8, ..Default::default() };
    let env = ThermalEnvironment { air_density: 1.2, air_temperature: 293.15, oxygen_available: 0.0, ..Default::default() };
    let ts = ThermalState { mass: 1.0, temperature: 800.0, ..Default::default() };
    let mut state = ts; let mut tout = ThermalOutput::default();
    run("thermal + convection", n, || unsafe { state = ts; black_box(inertial_step_thermal(&mut state, &tp, &env, 1.0/60.0, &mut tout)); black_box(tout); });
    let burn_p = ThermalParams { area: 0.02, heat_capacity: 900.0, heat_transfer: 4.0, emissivity: 0.8,
        ignition_temperature: 500.0, burn_rate: 0.02, oxygen_per_fuel: 3.5, heat_of_combustion: 44.0e6, ..Default::default() };
    let burn_e = ThermalEnvironment { air_density: 1.2, air_temperature: 293.15, oxygen_available: 0.05, ..Default::default() };
    let burn_s = ThermalState { mass: 2.0, fuel_mass: 1.0, temperature: 900.0, burning: 1 };
    let mut burn = burn_s;
    run("thermal combustion", n, || unsafe { burn = burn_s; assert_eq!(inertial_step_thermal(&mut burn, &burn_p, &burn_e, 1.0/60.0, &mut tout), 1); black_box((burn, tout)); });
    let octane_in = OctaneCombustionInput { fuel_mass_kg: 0.00002, dry_air_mass_kg: 0.00030,
        combustion_fraction: 0.98, exhaust_temperature_k: 900.0, exhaust_pressure_pa: 180_000.0 };
    let mut octane_out = OctaneCombustionOutput::default();
    assert_eq!(unsafe { inertial_combust_octane(&octane_in, &mut octane_out) }, 1);
    assert!(octane_out.mass_balance_error_kg.abs() <= 1.0e-9);
    println!("octane sample: exhaust={:.6} g, burned={:.6} g, heat={:.3} J, lambda={:.4}, mass_error={:.3e} g",
        octane_out.exhaust_mass_kg * 1000.0, octane_out.burned_fuel_mass_kg * 1000.0,
        octane_out.heat_released_j, octane_out.excess_air_ratio,
        octane_out.mass_balance_error_kg * 1000.0);
    run("octane exhaust balance", n, || unsafe {
        assert_eq!(inertial_combust_octane(&octane_in, &mut octane_out), 1);
        black_box(octane_out);
    });
    let hot0 = ThermalState { mass: 1.0, temperature: 1000.0, ..Default::default() };
    let cold0 = ThermalState { mass: 1.0, temperature: 300.0, ..Default::default() };
    let (mut hot, mut cold) = (hot0, cold0);
    run("radiative exchange pair", n, || unsafe { hot=hot0; cold=cold0; black_box(inertial_exchange_radiation(&mut hot,&mut cold,1000.0,1000.0,0.1,1.0/60.0)); });
    run("conductive exchange pair", n, || unsafe { hot=hot0; cold=cold0; black_box(inertial_exchange_heat(&mut hot,&mut cold,1000.0,1000.0,15.0,1.0/60.0)); });
    let abl_p = AblationParams { phase_temperature: 500.0, latent_heat: 2.0e6 };
    let abl_s = ThermalState { mass: 2.0, fuel_mass: 0.0, temperature: 1200.0, burning: 0 };
    let mut abl=abl_s; let mut abl_o=AblationOutput::default();
    run("ablation phase change", n, || unsafe { abl=abl_s; black_box(inertial_ablate(&mut abl,1000.0,&abl_p,&mut abl_o)); });

    let rp = ReactionParams { species_count: 3, molar_mass:[1.0,2.0,3.0,0.0,0.0,0.0,0.0,0.0], reactants:[1.0,1.0,0.0,0.0,0.0,0.0,0.0,0.0], products:[0.0,0.0,1.0,0.0,0.0,0.0,0.0,0.0], volume:1.0, rate_coefficient:0.5, activation_energy:1000.0, reaction_heat:100.0, heat_capacity:1000.0 };
    let rs = ReactionState { moles:[2.0,1.0,0.0,0.0,0.0,0.0,0.0,0.0], temperature:900.0 };
    let mut rstate=rs; let mut rout=ReactionOutput::default();
    run("single chemical reaction", n, || unsafe { rstate=rs; black_box(inertial_step_reaction(&mut rstate,&rp,1.0/60.0,&mut rout)); });
    let mut network_state = rs;
    let mut network_outputs = [ReactionOutput::default(); 1];
    let mut composition = ReactionComposition { element_count: 1, atoms: [0.0; 32] };
    composition.atoms[0] = 1.0; composition.atoms[4] = 2.0; composition.atoms[8] = 3.0;
    let solve = ReactionSolveOptions { relative_tolerance: 1.0e-4, absolute_moles: 1.0e-8, absolute_temperature: 1.0e-4, max_steps: 128 };
    let mut stats = ReactionSolveStats::default();
    run("adaptive reaction network", n, || unsafe {
        network_state = rs;
        assert_eq!(inertial_step_reaction_network_adaptive(&mut network_state, &rp, 1, &composition, 1.0/60.0,
            &solve, network_outputs.as_mut_ptr(), &mut stats), 1);
        black_box((network_state, network_outputs, stats));
    });
    let mut sat=0.0;
    run("Antoine saturation", n, || { black_box(inertial_antoine_saturation_pressure_pa(8.07131,1730.63,-39.724,273.15,373.15,350.0,&mut sat)); black_box(sat); });
    let mtp = AntoineMassTransferParams { a: 8.07131, b: 1730.63, c_k: -39.724, minimum_k: 273.15, maximum_k: 373.15,
        molar_mass_kg_mol: 0.018, surface_area_m2: 0.01, mass_transfer_coefficient_m_s: 0.002, latent_heat_j_kg: 2.26e6 };
    let mut mtout = AntoineMassTransferOutput::default();
    run("vapour mass transfer", n, || { assert_eq!(inertial_step_antoine_mass_transfer(&mtp,350.0,340.0,10_000.0,0.2,0.01,1.0/60.0,&mut mtout), 1); black_box(mtout); });
    let band_power=[1.0_f32,2.0,1.0]; let band_nm=[589.0_f32,590.0,591.0]; let mut spec=SpectralLightOutput::default();
    run("spectral RGB output", n, || unsafe { black_box(inertial_spectral_light_output(band_power.as_ptr(),band_nm.as_ptr(),&mut spec)); black_box(spec); });

    let mut lamp=DischargeLampState::default(); let lp=DischargeLampParams::default(); let mut lo=DischargeLampOutput::default();
    run("discharge lamp step", n, || { lamp=DischargeLampState::default(); black_box(inertial_reset_discharge_lamp(&mut lamp,&lp)); black_box(inertial_step_discharge_lamp(&mut lamp,&lp,1.0/60.0,&mut lo)); });
    let mut inc=IncandescentLampState::default(); let ip=IncandescentLampParams::default(); let mut eo=ElectricLampOutput::default();
    run("incandescent lamp step", n, || unsafe { inc=IncandescentLampState::default(); black_box(inertial_reset_incandescent_lamp(&mut inc,&ip)); black_box(inertial_step_incandescent_lamp(&mut inc,&ip,1.0/60.0,&mut eo)); });
    let mut led=LedLampState::default(); let ep=LedLampParams::default();
    run("LED lamp step", n, || unsafe { led=LedLampState::default(); black_box(inertial_reset_led_lamp(&mut led,&ep)); black_box(inertial_step_led_lamp(&mut led,&ep,1.0/60.0,&mut eo)); });

    let np=SodiumPhotonParams { electron_temperature_ev:2.0,electron_density_m3:1.0e17,sodium_density_m3:1.0e20,volume_m3:1.0e-3,escape_probability:0.7 };
    let mut ns=SodiumPhotonState::default(); let mut no=SodiumPhotonOutput::default();
    run("sodium photon model", n, || { ns=SodiumPhotonState::default(); black_box(inertial_step_sodium_photon_model(&mut ns,&np,1.0/60.0,&mut no)); });
    let nxp=ThermalNoxParams { other_gas_moles:1.0,temperature_k:1800.0,pressure_pa:101325.0,log_o2_dissociation_kp:-10.0,hot_residence_time_s:0.01 };
    let nxs=ThermalNoxState { nitrogen_moles:0.78,oxygen_moles:0.21,nitric_oxide_moles:0.0 };
    let mut nx=nxs;
    run("thermal NOx step", n, || unsafe { nx=nxs; black_box(inertial_step_thermal_nox(&mut nx,&nxp)); });
}
