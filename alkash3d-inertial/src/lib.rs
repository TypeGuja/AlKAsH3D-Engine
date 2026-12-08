// inertial/src/lib.rs
//! Физический плагин "inertial" для Alkash3D — ABI-совместимая обёртка
//! (PluginAPI/PhysicsAPI) поверх РЕАЛЬНОГО Fortran-солвера.
//!
//! ИСПРАВЛЕНО (полная история): раньше этот файл содержал полностью
//! самостоятельную, наивную O(N²) Rust-реализацию физики — не
//! использующую ни Fortran-ядра (broad_phase.f90/narrow_phase.f90/
//! solver.f90/kernels_optimized.f90), ни объявленный, но неиспользуемый
//! rayon. В ней же был реальный баг в `resolve_contact`: коррекция
//! проникновения брала только normal[0] (X-компоненту нормали) и
//! применяла её ко всем трём осям позиции — то есть тела расталкивались
//! не вдоль нормали контакта, а в произвольном направлении. Плюс
//! `remove_body` использовал `Vec::remove` — сдвигая ID всех тел после
//! удалённого, из-за чего сохранённые где-то ID тихо начинали указывать
//! не на то тело. Плюс `println!` на каждый вызов `update_physics`.
//!
//! Теперь: вся физика реально считается в Fortran (broad phase — uniform
//! grid O(N), narrow phase — честный sphere-sphere тест, солвер —
//! безопасно распараллеленный через atomic-update, интеграция — по-
//! настоящему многопоточная через std::thread::scope), а этот файл —
//! только мост между ABI-структурами движка (PhysicsBody и т.п., без
//! информации о форме/инерции) и Fortran-структурами (FortranRigidBody, с
//! тензором инерции). ID тел — стабильные handle'ы, не совпадающие с
//! текущей позицией в солвере, так что удаление тел больше не портит
//! чужие ID.

mod ffi;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_char;
use std::sync::Mutex;

use ffi::{FortranContact, FortranConstraint, FortranRigidBody, FortranPhysics};
pub use ffi::{DischargeLampOutput, DischargeLampOutputV2, DischargeLampParams, DischargeLampParamsV2, DischargeLampState,
    ElectricLampOutput, IncandescentLampParams, IncandescentLampState, LedLampParams, LedLampState,
    AntoineMassTransferOutput, AntoineMassTransferParams, AntoineMassTransferStefanParams,
    SodiumPhotonOutput, SodiumPhotonParams,
    SodiumPhotonState, SpectralLightOutput};
pub use ffi::{ThermalNoxParams, ThermalNoxState};

/// Input for a cycle-level, complete-oxidation octane balance. The combustion
/// fraction is supplied by the engine's ignition/combustion model; this
/// kernel limits oxidation by available oxygen and reports any remaining fuel.
/// Masses are kg, temperature K, pressure Pa.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OctaneCombustionInput {
    pub fuel_mass_kg: f64,
    pub dry_air_mass_kg: f64,
    pub combustion_fraction: f64,
    pub exhaust_temperature_k: f64,
    pub exhaust_pressure_pa: f64,
}

/// Exhaust species order: CO2, H2O(v), O2, N2, Ar, unburned C8H18.
/// Moles are per call/cycle; heat is LHV energy released in joules.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OctaneCombustionOutput {
    pub species_moles: [f64; 6],
    pub burned_fuel_mass_kg: f64,
    pub oxygen_consumed_kg: f64,
    pub heat_released_j: f64,
    pub exhaust_mass_kg: f64,
    pub exhaust_moles: f64,
    pub ideal_exhaust_volume_m3: f64,
    pub excess_air_ratio: f64,
    pub mass_balance_error_kg: f64,
}

extern "C" {
    fn inertial_octane_combustion(
        input: *const OctaneCombustionInput,
        output: *mut OctaneCombustionOutput,
        status: *mut i32,
    );
}

/// Calculate idealized engine-out products for one octane/air charge.
///
/// The function is transactional: null pointers, invalid inputs, numerical
/// failures, or a mass-balance failure return 0 and leave `output` unchanged.
/// Returns 1 on success. This balance assumes complete oxidation of the
/// requested burned fraction; it does not predict CO, soot, or NOx chemistry.
#[no_mangle]
pub unsafe extern "C" fn inertial_combust_octane(
    input: *const OctaneCombustionInput,
    output: *mut OctaneCombustionOutput,
) -> i32 {
    if input.is_null() || output.is_null() {
        return 0;
    }
    let input_value = *input;
    let mut result = OctaneCombustionOutput::default();
    let mut status = 0_i32;
    inertial_octane_combustion(&input_value, &mut result, &mut status);
    if status != 1
        || result.species_moles.iter().any(|v| !v.is_finite() || *v < 0.0)
        || [
            result.burned_fuel_mass_kg,
            result.oxygen_consumed_kg,
            result.heat_released_j,
            result.exhaust_mass_kg,
            result.exhaust_moles,
            result.ideal_exhaust_volume_m3,
            result.excess_air_ratio,
            result.mass_balance_error_kg,
        ]
        .iter()
        .any(|v| !v.is_finite())
    {
        return 0;
    }
    *output = result;
    1
}

/// Advance the finite-residence lean thermal-NOx kernel from an explicit
/// state. Inputs are copied first; rejected states leave caller memory intact.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_nox(
    state: *mut ThermalNoxState,
    params: *const ThermalNoxParams,
) -> i32 {
    if state.is_null() || params.is_null() {
        return 0;
    }
    let mut next = *state;
    let p = *params;
    let values = [
        next.nitrogen_moles,
        next.oxygen_moles,
        next.nitric_oxide_moles,
        p.other_gas_moles,
        p.temperature_k,
        p.pressure_pa,
        p.log_o2_dissociation_kp,
        p.hot_residence_time_s,
    ];
    if values.iter().any(|v| !v.is_finite())
        || next.nitrogen_moles < 0.0
        || next.oxygen_moles < 0.0
        || next.nitric_oxide_moles < 0.0
        || p.other_gas_moles < 0.0
        || !(500.0..=3500.0).contains(&p.temperature_k)
        || p.pressure_pa <= 0.0
        || !(0.0..=0.1).contains(&p.hot_residence_time_s)
        || next.nitrogen_moles + next.oxygen_moles + next.nitric_oxide_moles
            + p.other_gas_moles <= 0.0
    {
        return 0;
    }
    let mut status = 0_i32;
    ffi::inertial_step_thermal_nox_kernel(&mut next, &p, &mut status);
    if status == 0 {
        return 0;
    }
    if [next.nitrogen_moles, next.oxygen_moles, next.nitric_oxide_moles]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.0)
    {
        return 0;
    }
    *state = next;
    1
}

/// Parameters of the lumped atmospheric heating and combustion model (SI).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalParams {
    pub area: f32, pub drag_coefficient: f32, pub heating_coefficient: f32,
    pub heat_capacity: f32, pub heat_transfer: f32, pub emissivity: f32,
    pub ignition_temperature: f32, pub burn_rate: f32, pub oxygen_per_fuel: f32,
    pub heat_of_combustion: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalEnvironment {
    pub air_density: f32, pub air_temperature: f32, pub oxygen_available: f32,
    pub relative_velocity: [f32; 3],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalState { pub mass: f32, pub fuel_mass: f32, pub temperature: f32, pub burning: i32 }
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalOutput {
    pub drag_force: [f32; 3], pub aerodynamic_heating: f32, pub combustion_power: f32,
    pub oxygen_consumed: f32, pub fuel_consumed: f32, pub heat_loss: f32,
}

/// Generic irreversible reaction; units are mol, m³, K, J and seconds.
/// Rate coefficient units depend on the total reaction order.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ReactionParams {
    pub species_count: i32,
    pub molar_mass: [f32; 8], pub reactants: [f32; 8], pub products: [f32; 8],
    pub volume: f32, pub rate_coefficient: f32, pub activation_energy: f32,
    pub reaction_heat: f32, pub heat_capacity: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionState { pub moles: [f32; 8], pub temperature: f32 }
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionOutput { pub extent: f32, pub heat_released: f32 }
/// Atom counts in species-major order: atoms[species * 4 + element].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ReactionComposition { pub element_count: i32, pub atoms: [f32; 32] }
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ReactionSolveOptions {
    pub relative_tolerance: f32, pub absolute_moles: f32, pub absolute_temperature: f32,
    pub max_steps: i32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionSolveStats { pub accepted_steps: i32, pub rejected_steps: i32, pub status: i32 }

extern "C" {
    fn inertial_thermal_step(state: *mut ThermalState, params: *const ThermalParams,
        environment: *const ThermalEnvironment, dt: f32, output: *mut ThermalOutput);
    fn inertial_thermal_step_radiative_kernel(state: *mut ThermalState, params: *const ThermalParams,
        environment: *const ThermalEnvironment, radiative_temperature: f32, surface_area: f32,
        dt: f32, output: *mut ThermalOutput);
    fn inertial_thermal_step_radiative_source_kernel(state: *mut ThermalState, params: *const ThermalParams,
        environment: *const ThermalEnvironment, radiative_temperature: f32, surface_area: f32,
        external_heat_power_w: f32, dt: f32, output: *mut ThermalOutput);
    fn inertial_thermal_step_radiative_source_arrhenius_kernel(state: *mut ThermalState,
        params: *const ThermalParams, environment: *const ThermalEnvironment,
        radiative_temperature: f32, surface_area: f32, external_heat_power_w: f32,
        activation_energy: f32, reference_temperature: f32, dt: f32, output: *mut ThermalOutput);
    fn inertial_heat_exchange(a: *mut ThermalState, b: *mut ThermalState,
        heat_capacity_a: f32, heat_capacity_b: f32, conductance: f32, dt: f32);
    fn inertial_isothermal_density(reference_density: f32, reference_altitude: f32,
        scale_height: f32, altitude: f32, density: *mut f32);
    fn inertial_apply_ablation(state: *mut ThermalState, heat_capacity: f32, phase_temperature: f32,
        latent_heat: f32, removed: *mut f32, latent_used: *mut f32, residual: *mut f32);
    fn inertial_allocate_oxygen_kernel(requests: *const f32, count: i32, available: f32, allocations: *mut f32);
    fn inertial_radiation_exchange_kernel(a: *mut ThermalState, b: *mut ThermalState,
        heat_capacity_a: f32, heat_capacity_b: f32, effective_area: f32, dt: f32);
    fn inertial_radiation_network_kernel(temperatures: *mut f64, heat_capacities: *const f64,
        n_bodies: i32, body_a: *const i32, body_b: *const i32, effective_areas: *const f64,
        n_links: i32, dt: f64, status: *mut i32);
    fn inertial_reaction_kernel(state: *mut ReactionState, params: *const ReactionParams,
        dt: f32, output: *mut ReactionOutput);
    fn inertial_reaction_network_kernel(state: *mut ReactionState, reactions: *const ReactionParams,
        count: i32, dt: f32, outputs: *mut ReactionOutput);
    fn inertial_reaction_adaptive_kernel(state: *mut ReactionState, reactions: *const ReactionParams,
        count: i32, dt: f32, rtol: f32, atol_moles: f32, atol_temp: f32, max_steps: i32,
        outputs: *mut ReactionOutput, stats: *mut ReactionSolveStats);
    fn inertial_reaction_adaptive_orders_kernel(state: *mut ReactionState, reactions: *const ReactionParams,
        kinetic_orders: *const f32, count: i32, dt: f32, rtol: f32, atol_moles: f32, atol_temp: f32,
        max_steps: i32, outputs: *mut ReactionOutput, stats: *mut ReactionSolveStats);
    fn inertial_standard_atmosphere_kernel(altitude: f32, output: *mut StandardAtmosphereState);
}

/// Error-controlled reaction integration. On numerical failure, state and
/// reaction outputs remain unchanged; `stats` reports attempted steps.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_reaction_network_adaptive(
    state: *mut ReactionState, reactions: *const ReactionParams, count: i32,
    composition: *const ReactionComposition, dt: f32, options: *const ReactionSolveOptions,
    outputs: *mut ReactionOutput, stats: *mut ReactionSolveStats,
) -> i32 {
    if state.is_null() || reactions.is_null() || composition.is_null() || outputs.is_null()
        || options.is_null() || stats.is_null() || !(1..=16).contains(&count)
        || !dt.is_finite() || !(0.0..=60.0).contains(&dt) { return 0; }
    let o = &*options;
    if !o.relative_tolerance.is_finite() || !(1e-7..=0.1).contains(&o.relative_tolerance)
        || !o.absolute_moles.is_finite() || o.absolute_moles <= 0.0
        || !o.absolute_temperature.is_finite() || o.absolute_temperature <= 0.0
        || !(1..=1_000_000).contains(&o.max_steps) { return 0; }
    let mut next = *state;
    let mut result = vec![ReactionOutput::default(); count as usize];
    if inertial_step_reaction_network(&mut next, reactions, count, composition, 0.0, result.as_mut_ptr()) == 0 {
        return 0;
    }
    let mut report = ReactionSolveStats::default();
    inertial_reaction_adaptive_kernel(&mut next, reactions, count, dt, o.relative_tolerance,
        o.absolute_moles, o.absolute_temperature, o.max_steps, result.as_mut_ptr(), &mut report);
    *stats = report;
    if report.status != 1 || !next.temperature.is_finite() || next.temperature < 1.0
        || next.moles.iter().any(|v| !v.is_finite() || *v < 0.0)
        || result.iter().any(|v| !v.extent.is_finite() || !v.heat_released.is_finite()) { return 0; }
    *state = next;
    std::ptr::copy_nonoverlapping(result.as_ptr(), outputs, result.len());
    1
}

/// Versioned adaptive solver with caller-supplied kinetic orders. The flat
/// order array contains eight f32 values per reaction in reaction-major order;
/// stoichiometric coefficients remain solely responsible for mass balance
/// and reactant limits.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_reaction_network_adaptive_with_orders(
    state: *mut ReactionState,
    reactions: *const ReactionParams,
    kinetic_orders: *const f32,
    count: i32,
    composition: *const ReactionComposition,
    dt: f32,
    options: *const ReactionSolveOptions,
    outputs: *mut ReactionOutput,
    stats: *mut ReactionSolveStats,
) -> i32 {
    if state.is_null() || reactions.is_null() || kinetic_orders.is_null() || composition.is_null()
        || outputs.is_null() || options.is_null() || stats.is_null()
        || !(1..=16).contains(&count) || !dt.is_finite() || !(0.0..=60.0).contains(&dt) {
        return 0;
    }
    let reaction_slice = std::slice::from_raw_parts(reactions, count as usize);
    let orders = std::slice::from_raw_parts(kinetic_orders, count as usize * 8);
    for (reaction, order_row) in reaction_slice.iter().zip(orders.chunks_exact(8)) {
        if !(1..=8).contains(&reaction.species_count) { return 0; }
        for (index, order) in order_row.iter().enumerate() {
            if !order.is_finite() || *order < 0.0
                || (index >= reaction.species_count as usize && *order != 0.0)
                || (*order > 0.0 && reaction.reactants[index] <= 0.0) {
                return 0;
            }
        }
    }
    let o = &*options;
    if !o.relative_tolerance.is_finite() || !(1e-7..=0.1).contains(&o.relative_tolerance)
        || !o.absolute_moles.is_finite() || o.absolute_moles <= 0.0
        || !o.absolute_temperature.is_finite() || o.absolute_temperature <= 0.0
        || !(1..=1_000_000).contains(&o.max_steps) { return 0; }
    let mut next = *state;
    let mut result = vec![ReactionOutput::default(); count as usize];
    if inertial_step_reaction_network(&mut next, reactions, count, composition, 0.0, result.as_mut_ptr()) == 0 {
        return 0;
    }
    let mut report = ReactionSolveStats::default();
    inertial_reaction_adaptive_orders_kernel(&mut next, reactions, kinetic_orders, count, dt,
        o.relative_tolerance, o.absolute_moles, o.absolute_temperature, o.max_steps,
        result.as_mut_ptr(), &mut report);
    *stats = report;
    if report.status != 1 || !next.temperature.is_finite() || next.temperature < 1.0
        || next.moles.iter().any(|v| !v.is_finite() || *v < 0.0)
        || result.iter().any(|v| !v.extent.is_finite() || !v.heat_released.is_finite()) { return 0; }
    *state = next;
    std::ptr::copy_nonoverlapping(result.as_ptr(), outputs, result.len());
    1
}

/// Advance up to 16 reactions in one cell. `outputs` must point to `count`
/// writable non-overlapping elements. Every reaction must share species,
/// molar masses, volume and total heat capacity. Composition must list all
/// conserved elements; otherwise a chemically invalid mechanism can pass.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_reaction_network(
    state: *mut ReactionState, reactions: *const ReactionParams, count: i32,
    composition: *const ReactionComposition, dt: f32, outputs: *mut ReactionOutput,
) -> i32 {
    if state.is_null() || reactions.is_null() || composition.is_null() || outputs.is_null()
        || !(1..=16).contains(&count) || !dt.is_finite() || !(0.0..=60.0).contains(&dt) { return 0; }
    let mechanism = std::slice::from_raw_parts(reactions, count as usize);
    let comp = &*composition;
    if !(1..=4).contains(&comp.element_count) { return 0; }
    let first = &mechanism[0];
    if !(1..=8).contains(&first.species_count) { return 0; }
    let species_count = first.species_count as usize;
    // Do not silently ignore malformed entries outside the declared table.
    // A zero composition row is allowed for an inert carrier (for example Ar),
    // but that species must remain unchanged in every reaction.
    for i in 0..8 {
        for e in 0..4 {
            let atoms = comp.atoms[i * 4 + e];
            if !atoms.is_finite() || atoms < 0.0
                || ((i >= species_count || e >= comp.element_count as usize) && atoms != 0.0) {
                return 0;
            }
        }
    }
    let mut next = *state;
    let mut dummy = ReactionOutput::default();
    for i in 0..species_count {
        let mut total = 0.0_f64;
        for e in 0..comp.element_count as usize {
            let atoms = comp.atoms[i * 4 + e];
            total += atoms as f64;
        }
        if total <= 0.0 && mechanism.iter().any(|reaction| {
            reaction.reactants[i] != reaction.products[i]
        }) { return 0; }
    }
    for reaction in mechanism {
        if reaction.species_count != first.species_count || reaction.volume != first.volume ||
            reaction.heat_capacity != first.heat_capacity ||
            reaction.molar_mass[..first.species_count as usize] != first.molar_mass[..first.species_count as usize] ||
            inertial_step_reaction(&mut next, reaction, 0.0, &mut dummy) == 0 { return 0; }
        for e in 0..comp.element_count as usize {
            let mut before = 0.0_f64; let mut after = 0.0_f64;
            for i in 0..first.species_count as usize {
                let atoms = comp.atoms[i * 4 + e] as f64;
                before += atoms * reaction.reactants[i] as f64;
                after += atoms * reaction.products[i] as f64;
            }
            if (before - after).abs() > 1.0e-6 * before.max(after) { return 0; }
        }
    }
    let mut result = vec![ReactionOutput::default(); count as usize];
    inertial_reaction_network_kernel(&mut next, reactions, count, dt, result.as_mut_ptr());
    if !next.temperature.is_finite() || next.temperature < 1.0 ||
        next.moles.iter().any(|v| !v.is_finite() || *v < 0.0) ||
        result.iter().any(|r| !r.extent.is_finite() || !r.heat_released.is_finite()) { return 0; }
    *state = next;
    std::ptr::copy_nonoverlapping(result.as_ptr(), outputs, result.len());
    1
}

/// Legacy single-reaction entry point. Validates total mass balance, but has
/// no elemental composition input and therefore cannot prove atom balance.
/// Use `inertial_step_reaction_network` with count 1 and a complete
/// `ReactionComposition` when elemental validation is required. Atomic on
/// error; does not mutate the state or output on rejection.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_reaction(
    state: *mut ReactionState, params: *const ReactionParams, dt: f32, output: *mut ReactionOutput,
) -> i32 {
    if state.is_null() || params.is_null() || output.is_null() || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt) { return 0; }
    let p = &*params;
    let mut next = *state;
    if !(1..=8).contains(&p.species_count) || !next.temperature.is_finite() || next.temperature < 1.0
        || !p.volume.is_finite() || p.volume <= 0.0 || !p.rate_coefficient.is_finite() || p.rate_coefficient < 0.0
        || !p.activation_energy.is_finite() || p.activation_energy < 0.0 || !p.reaction_heat.is_finite()
        || !p.heat_capacity.is_finite() || p.heat_capacity <= 0.0 { return 0; }
    let mut reactant_mass = 0.0_f64; let mut product_mass = 0.0_f64;
    for i in 0..8 {
        if !next.moles[i].is_finite() || next.moles[i] < 0.0 { return 0; }
        if i >= p.species_count as usize { continue; }
        let (m, r, q) = (p.molar_mass[i], p.reactants[i], p.products[i]);
        if !m.is_finite() || m <= 0.0 || !r.is_finite() || r < 0.0 || !q.is_finite() || q < 0.0 { return 0; }
        reactant_mass += (m as f64) * (r as f64);
        product_mass += (m as f64) * (q as f64);
    }
    if reactant_mass <= 0.0 || product_mass <= 0.0 ||
        (reactant_mass - product_mass).abs() > 1.0e-6 * reactant_mass.max(product_mass) { return 0; }
    let mut result = ReactionOutput::default();
    inertial_reaction_kernel(&mut next, params, dt, &mut result);
    if !next.temperature.is_finite() || next.temperature < 1.0 ||
        next.moles.iter().any(|v| !v.is_finite() || *v < 0.0) ||
        !result.extent.is_finite() || !result.heat_released.is_finite() { return 0; }
    *state = next;
    *output = result;
    1
}

/// Explicit pairwise thermal radiation. Effective area combines view factor,
/// area and emissivity; callers must account for occlusion and geometry.
#[no_mangle]
pub unsafe extern "C" fn inertial_exchange_radiation(
    a: *mut ThermalState, b: *mut ThermalState, heat_capacity_a: f32,
    heat_capacity_b: f32, effective_area: f32, dt: f32,
) -> i32 {
    if a.is_null() || b.is_null() || a == b { return 0; }
    let mut next_a = *a; let mut next_b = *b;
    let values = [next_a.mass, next_b.mass, next_a.temperature, next_b.temperature,
        heat_capacity_a, heat_capacity_b, effective_area, dt];
    if values.iter().any(|v| !v.is_finite()) || next_a.mass <= 0.0 || next_b.mass <= 0.0
        || next_a.temperature < 1.0 || next_b.temperature < 1.0 || heat_capacity_a <= 0.0
        || heat_capacity_b <= 0.0 || effective_area < 0.0 || !(0.0..=60.0).contains(&dt) { return 0; }
    inertial_radiation_exchange_kernel(&mut next_a, &mut next_b, heat_capacity_a, heat_capacity_b, effective_area, dt);
    if !next_a.temperature.is_finite() || !next_b.temperature.is_finite() { return 0; }
    *a = next_a; *b = next_b;
    1
}

/// Simultaneous, energy-conserving radiative exchange over a body network.
/// Link endpoints are zero-based; all buffers must be valid and non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn inertial_exchange_radiation_network(
    temperatures: *mut f64,
    heat_capacities: *const f64,
    body_count: i32,
    body_a: *const i32,
    body_b: *const i32,
    effective_areas: *const f64,
    link_count: i32,
    dt: f64,
) -> i32 {
    if temperatures.is_null() || heat_capacities.is_null()
        || body_count <= 0 || body_count > 32_768 || link_count < 0 || link_count > 262_144
        || !dt.is_finite() || !(0.0..=60.0).contains(&dt)
    { return 0; }
    if link_count > 0 && (body_a.is_null() || body_b.is_null() || effective_areas.is_null()) {
        return 0;
    }
    let count = body_count as usize;
    let initial_temperature = std::slice::from_raw_parts(temperatures, count);
    let capacity = std::slice::from_raw_parts(heat_capacities, count);
    if initial_temperature.iter().any(|value| !value.is_finite() || *value < 1.0)
        || capacity.iter().any(|value| !value.is_finite() || *value <= 0.0)
    { return 0; }
    let links = link_count as usize;
    if links > 0 {
        let a = std::slice::from_raw_parts(body_a, links);
        let b = std::slice::from_raw_parts(body_b, links);
        let area = std::slice::from_raw_parts(effective_areas, links);
        if a.iter().zip(b).any(|(a, b)| *a < 0 || *b < 0
            || *a >= body_count || *b >= body_count || a == b)
            || area.iter().any(|value| !value.is_finite() || *value < 0.0)
        { return 0; }
    }
    let mut next = initial_temperature.to_vec();
    let mut status = 0;
    inertial_radiation_network_kernel(
        next.as_mut_ptr(), heat_capacities, body_count, body_a, body_b,
        effective_areas, link_count, dt, &mut status,
    );
    if status != 1 || next.iter().any(|value| !value.is_finite() || *value < 1.0) {
        return 0;
    }
    std::ptr::copy_nonoverlapping(next.as_ptr(), temperatures, count);
    1
}

/// Divide a finite oxygen budget among requests proportionally. Buffers must
/// be valid, non-overlapping arrays of `count` f32 values.
#[no_mangle]
pub unsafe extern "C" fn inertial_allocate_oxygen(
    requests: *const f32, count: i32, available: f32, allocations: *mut f32,
) -> i32 {
    if count < 0 || !available.is_finite() || available < 0.0 { return 0; }
    if count == 0 { return 1; }
    if requests.is_null() || allocations.is_null() { return 0; }
    let values = std::slice::from_raw_parts(requests, count as usize);
    if values.iter().any(|v| !v.is_finite() || *v < 0.0) { return 0; }
    inertial_allocate_oxygen_kernel(requests, count, available, allocations);
    1
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AblationParams { pub phase_temperature: f32, pub latent_heat: f32 }
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AblationOutput { pub mass_lost: f32, pub latent_energy: f32, pub residual_energy: f32 }

/// Phase-change loss in a uniformly heated single-material body; outputs are
/// kg and J. Unused energy is reported if the entire body is consumed.
#[no_mangle]
pub unsafe extern "C" fn inertial_ablate(
    state: *mut ThermalState, heat_capacity: f32, params: *const AblationParams, output: *mut AblationOutput,
) -> i32 {
    if state.is_null() || params.is_null() || output.is_null() { return 0; }
    let p = &*params;
    let mut next = *state;
    let values = [heat_capacity, p.phase_temperature, p.latent_heat,
        next.mass, next.fuel_mass, next.temperature];
    if values.iter().any(|v| !v.is_finite()) || heat_capacity <= 0.0 || p.phase_temperature < 1.0
        || p.latent_heat <= 0.0 || next.mass <= 0.0 || next.fuel_mass < 0.0
        || next.fuel_mass > next.mass || next.temperature < 1.0 { return 0; }
    let mut result = AblationOutput::default();
    inertial_apply_ablation(&mut next, heat_capacity, p.phase_temperature, p.latent_heat,
        &mut result.mass_lost, &mut result.latent_energy, &mut result.residual_energy);
    if [next.mass, next.fuel_mass, next.temperature, result.mass_lost, result.latent_energy, result.residual_energy]
        .iter().any(|v| !v.is_finite()) { return 0; }
    *state = next;
    *output = result;
    1
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AtmosphereProfile {
    pub reference_density: f32,
    pub reference_altitude: f32,
    pub scale_height: f32,
    pub temperature: f32,
}

/// U.S. Standard Atmosphere 1976 sample. Geometric altitude input is metres;
/// outputs are K, Pa, kg/m³, Pa, kg/m³, and m/s respectively.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct StandardAtmosphereState {
    pub temperature: f32,
    pub pressure: f32,
    pub density: f32,
    pub oxygen_partial_pressure: f32,
    pub oxygen_mass_density: f32,
    pub speed_of_sound: f32,
}

/// Sample the U.S. Standard Atmosphere 1976 lower layers and its
/// species-based upper extension through 1000 km geometric altitude.
/// `speed_of_sound` is zero where continuum acoustics is undefined, including
/// the vacuum result above the model boundary; this remains a valid sample.
#[no_mangle]
pub unsafe extern "C" fn inertial_us_standard_atmosphere(
    altitude: f32, output: *mut StandardAtmosphereState,
) -> i32 {
    if output.is_null() || !altitude.is_finite() { return 0; }
    let mut result = StandardAtmosphereState::default();
    inertial_standard_atmosphere_kernel(altitude.max(-500.0), &mut result);
    let values = [result.temperature, result.pressure, result.density,
        result.oxygen_partial_pressure, result.oxygen_mass_density, result.speed_of_sound];
    if values.iter().any(|v| !v.is_finite() || *v < 0.0)
        || result.temperature < 1.0 { return 0; }
    *output = result;
    1
}

/// Samples an isothermal atmosphere in SI units. The caller supplies the
/// profile; no Earth-specific values or altitude reference are assumed.
#[no_mangle]
pub unsafe extern "C" fn inertial_sample_atmosphere(
    profile: *const AtmosphereProfile, altitude: f32, density: *mut f32,
) -> i32 {
    if profile.is_null() || density.is_null() { return 0; }
    let p = &*profile;
    if [p.reference_density, p.reference_altitude, p.scale_height, p.temperature, altitude]
        .iter().any(|v| !v.is_finite()) || p.reference_density < 0.0
        || p.scale_height <= 0.0 || p.temperature < 1.0 { return 0; }
    let mut value = 0.0;
    inertial_isothermal_density(p.reference_density, p.reference_altitude, p.scale_height, altitude, &mut value);
    if !value.is_finite() { return 0; }
    *density = value;
    1
}

/// Exchanges heat between two bodies in contact; conductance is W/K.
/// `a` and `b` must be distinct valid objects. Returns 0 on invalid inputs.
#[no_mangle]
pub unsafe extern "C" fn inertial_exchange_heat(
    a: *mut ThermalState, b: *mut ThermalState, heat_capacity_a: f32,
    heat_capacity_b: f32, conductance: f32, dt: f32,
) -> i32 {
    if a.is_null() || b.is_null() || a == b { return 0; }
    let mut next_a = *a;
    let mut next_b = *b;
    let values = [next_a.mass, next_b.mass, next_a.temperature, next_b.temperature,
        heat_capacity_a, heat_capacity_b, conductance, dt];
    if values.iter().any(|v| !v.is_finite()) || next_a.mass <= 0.0 || next_b.mass <= 0.0
        || next_a.temperature < 1.0 || next_b.temperature < 1.0 || heat_capacity_a <= 0.0
        || heat_capacity_b <= 0.0 || conductance < 0.0 || dt < 0.0 { return 0; }
    inertial_heat_exchange(&mut next_a, &mut next_b, heat_capacity_a, heat_capacity_b, conductance, dt);
    if !next_a.temperature.is_finite() || !next_b.temperature.is_finite() { return 0; }
    *a = next_a;
    *b = next_b;
    1
}

/// Advances one body. oxygen_available is a budget in kg for this call;
/// callers managing a shared atmosphere must subtract oxygen_consumed.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal(
    state: *mut ThermalState, params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput,
) -> i32 {
    inertial_step_thermal_impl(state, params, environment, dt, output, None, 0.0, None)
}

/// Versioned alternative with an independent radiative background temperature.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_radiative(
    state: *mut ThermalState, params: *const ThermalParams, environment: *const ThermalEnvironment,
    radiative_temperature: f32, surface_area: f32, dt: f32, output: *mut ThermalOutput,
) -> i32 {
    inertial_step_thermal_impl(state, params, environment, dt, output,
        Some((radiative_temperature, surface_area)), 0.0, None)
}

/// Versioned radiative thermal step with external heat supplied as watts.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_radiative_source(
    state: *mut ThermalState, params: *const ThermalParams, environment: *const ThermalEnvironment,
    radiative_temperature: f32, surface_area: f32, external_heat_power_w: f32,
    dt: f32, output: *mut ThermalOutput,
) -> i32 {
    inertial_step_thermal_impl(state, params, environment, dt, output,
        Some((radiative_temperature, surface_area)), external_heat_power_w, None)
}

unsafe fn inertial_step_thermal_impl(
    state: *mut ThermalState, params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput, radiative: Option<(f32, f32)>, external_heat_power_w: f32,
    arrhenius: Option<(f32, f32)>,
) -> i32 {
    if state.is_null() || params.is_null() || environment.is_null() || output.is_null()
        || !dt.is_finite() || !(0.0..=60.0).contains(&dt)
        || !external_heat_power_w.is_finite() || external_heat_power_w < 0.0 { return 0; }
    if radiative.is_some_and(|(t, a)| !t.is_finite() || t < 1.0 || !a.is_finite() || a < 0.0) { return 0; }
    if arrhenius.is_some_and(|(energy, reference)| !energy.is_finite() || energy < 0.0
        || !reference.is_finite() || reference < 1.0) { return 0; }
    let p = &*params;
    let e = &*environment;
    let s = &*state;
    let values = [p.area, p.drag_coefficient, p.heating_coefficient, p.heat_capacity,
        p.heat_transfer, p.emissivity, p.ignition_temperature, p.burn_rate,
        p.oxygen_per_fuel, p.heat_of_combustion, e.air_density, e.air_temperature,
        e.oxygen_available, e.relative_velocity[0], e.relative_velocity[1], e.relative_velocity[2],
        s.mass, s.fuel_mass, s.temperature];
    if values.iter().any(|v| !v.is_finite()) || (s.burning != 0 && s.burning != 1)
        || s.mass <= 0.0 || s.fuel_mass < 0.0
        || s.fuel_mass > s.mass || s.temperature < 1.0 || e.air_temperature < 1.0
        || p.area < 0.0 || p.drag_coefficient < 0.0 || !(0.0..=1.0).contains(&p.heating_coefficient)
        || p.heat_capacity <= 0.0 || p.heat_transfer < 0.0 || !(0.0..=1.0).contains(&p.emissivity)
        || p.ignition_temperature < 1.0 || p.burn_rate < 0.0 || p.oxygen_per_fuel < 0.0
        || p.heat_of_combustion < 0.0 || e.air_density < 0.0 || e.oxygen_available < 0.0 { return 0; }
    let mut next = *s;
    let mut result = ThermalOutput::default();
    if let Some((radiative_temperature, surface_area)) = radiative {
        if let Some((activation_energy, reference_temperature)) = arrhenius {
            inertial_thermal_step_radiative_source_arrhenius_kernel(&mut next, params, environment,
                radiative_temperature, surface_area, external_heat_power_w,
                activation_energy, reference_temperature, dt, &mut result);
        } else if external_heat_power_w > 0.0 {
            inertial_thermal_step_radiative_source_kernel(&mut next, params, environment,
                radiative_temperature, surface_area, external_heat_power_w, dt, &mut result);
        } else {
            inertial_thermal_step_radiative_kernel(&mut next, params, environment,
                radiative_temperature, surface_area, dt, &mut result);
        }
    } else {
        inertial_thermal_step(&mut next, params, environment, dt, &mut result);
    }
    let result_values = [next.mass, next.fuel_mass, next.temperature,
        result.drag_force[0], result.drag_force[1], result.drag_force[2],
        result.aerodynamic_heating, result.combustion_power, result.oxygen_consumed,
        result.fuel_consumed, result.heat_loss];
    if result_values.iter().any(|v| !v.is_finite()) { return 0; }
    *state = next;
    *output = result;
    1
}

// =====================================================================
// ABI СТРУКТУРЫ
//
// Определены здесь ЛОКАЛЬНО (эта DLL не зависит от крейта движка
// alkash3d_rs как от Cargo-зависимости) — контракт между движком и
// плагином это не общий Rust-тип, а совпадение #[repr(C)] layout'а.
// Должны побайтово совпадать с abi.rs/physics_api.rs движка.
// =====================================================================

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PhysicsConfig {
    pub max_bodies: i32,
    pub world_size: f32,
    pub cell_size: f32,
    pub solver_iterations: i32,
    pub use_simd: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PhysicsBody {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub acceleration: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub angular_acceleration: [f32; 3],
    /// Mass in kg. Dynamic bodies require a positive mass.
    pub mass: f32,
    /// Reciprocal mass in 1/kg; must equal `1.0 / mass` for dynamic bodies
    /// and is forced to zero for static bodies.
    pub inv_mass: f32,
    pub restitution: f32,
    pub friction: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub is_static: i32,
    pub is_asleep: i32,
    // ДОБАВЛЕНО (физика автомобиля — вращение кузова): кватернион
    // ориентации (x, y, z, w) — теперь реально интегрируется в
    // rigid_body.f90/kernels_optimized.f90 (см. integrate_orientation).
    // ВАЖНО: этот тип — локальный ABI-контракт (не Cargo-зависимость от
    // движка, см. комментарий в шапке файла про #[repr(C)] layout) —
    // при обновлении этого поля здесь СИММЕТРИЧНО обновить
    // PhysicsBody/аналог в alkash3d-rust/src/plugin/{abi.rs,
    // physics_api.rs} (или там, где ABI физики реально объявлен в
    // движке), иначе поля после orientation в движковой копии будут
    // читаться со сдвигом.
    pub orientation: [f32; 4],
    // ДОБАВЛЕНО (код-ревью: раньше у ВСЕХ тел без исключения был один
    // захардкоженный радиус столкновения `IMPLICIT_RADIUS = 0.5` — кузов
    // машины физически вёл бы себя как шарик 0.5м, заметно меньше
    // видимого кузова, см. подробное обоснование в шапке
    // `alkash3d-rust/src/car_sim.rs`). Теперь радиус — per-body поле,
    // читаемое `narrow_phase.f90` (`radius_sum = body_a%radius +
    // body_b%radius`, было `BODY_RADIUS + BODY_RADIUS`) и моментом
    // инерции тела (см. `to_fortran_body` ниже: `0.4 * mass * radius²`).
    pub radius: f32,
    // ДОБАВЛЕНО (реальная физика машины — box-коллайдер кузова, см.
    // подробный комментарий у `shape_type`/`half_extents` в `rigid_body_c`,
    // kernels/rigid_body.f90): 0 = сфера (используй `radius` выше), 1 =
    // коробка (половинные размеры в `half_extents`, локальные оси). ЭТИ
    // ДВА ПОЛЯ — ПОСЛЕДНИЕ в структуре (та же конвенция "дописывать
    // только в конец", что и у `orientation`/`radius` выше) — СИММЕТРИЧНО
    // обнови `alkash3d-rust/src/plugin/physics_api.rs`.
    pub shape_type: i32,
    pub half_extents: [f32; 3],
}

/// Дискриминанты `PhysicsBody::shape_type` — см. его комментарий. Именованные
/// константы вместо "магических" 0/1 на местах вызова.
pub mod shape_type {
    pub const SPHERE: i32 = 0;
    pub const BOX: i32 = 1;
    // ДОБАВЛЕНО (полноценная физика — capsule-коллайдер, для контроллера
    // персонажа): НЕ добавляет новых полей в `PhysicsBody`/`rigid_body_c` —
    // переиспользует уже существующие `radius` (радиус капсулы, тот же
    // смысл, что у сферы) и `half_extents[0]` (полу-высота ЦИЛИНДРИЧЕСКОЙ
    // части — расстояние от центра тела до центра каждой полусферы-крышки
    // вдоль ЛОКАЛЬНОЙ оси Y тела, `half_extents[1]`/`half_extents[2]` для
    // капсулы не используются). Ось — локальный Y (не X/Z) тем же выбором,
    // что у большинства движков — "стоящий" капсульный персонаж без
    // дополнительного поворота.
    pub const CAPSULE: i32 = 2;
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PhysicsContact {
    pub body_a: i32,
    pub body_b: i32,
    pub normal: [f32; 3],
    pub penetration: f32,
    pub point: [f32; 3],
}

/// ДОБАВЛЕНО (разборка машины на детали — джойнты/constraint API): см.
/// подробное обоснование каждого типа у `JOINT_*` в
/// `src/kernels/rigid_body.f90`. Реэкспорт (а не вторая копия тех же
/// констант) — движковый ABI (`ConstraintDesc::joint_type`,
/// `PhysicsAPI::add_constraint`) и внутренний Fortran-мост
/// (`ffi::FortranConstraint::joint_type`) должны совпадать по значению
/// один-в-один, а держать одно и то же число литералом в двух местах
/// этого же крейта — только повод рассинхронизировать их при следующей
/// правке. С Fortran-стороной (`rigid_body.f90`) синхронизация
/// по-прежнему вручную (bind(c)-параметры не экспортируются как
/// C-символы) — см. комментарий у самого `ffi::joint_type`.
pub use ffi::joint_type;

/// Описание нового соединения для `PhysicsAPI::add_constraint`.
/// `body_a`/`body_b` — СТАБИЛЬНЫЕ handle'ы, возвращённые `add_body`, а не
/// индексы в солвере (индексы двигаются при `remove_body`, см. подробное
/// объяснение в `PhysicsState::update`) — тот же контракт, что уже
/// использует весь остальной API (`get_body`/`remove_body` и т.п.).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConstraintDesc {
    pub body_a: i32,
    pub body_b: i32,
    /// См. `joint_type` выше.
    pub joint_type: i32,
    /// Смещения точки крепления от центра тела в локальных координатах тела.
    pub anchor_a: [f32; 3],
    pub anchor_b: [f32; 3],
    /// Используется JOINT_HINGE/JOINT_SLIDER, игнорируется JOINT_BALL/
    /// JOINT_FIXED. Ось задаётся в мировых координатах при создании,
    /// затем хранится в локальном пространстве тела и поворачивается вместе с ним.
    pub axis_a: [f32; 3],
    pub axis_b: [f32; 3],
    /// Коэффициент коррекции позиционной ошибки от 0 до 1. Значение 1.0
    /// использует стандартный Baumgarte-фактор 0.2 за шаг; меньшие значения
    /// делают соединение мягче, значения выше 1.0 ограничиваются до 1.0.
    pub bias: f32,
    /// Порог суммарного линейного импульса ЗА ШАГ физики, после
    /// превышения которого соединение помечается сломанным. `<= 0` —
    /// неразрушимо.
    pub break_impulse_linear: f32,
    /// То же для углового (скручивающего/изгибающего) импульса.
    pub break_impulse_angular: f32,
}

impl Default for ConstraintDesc {
    fn default() -> Self {
        Self {
            body_a: -1,
            body_b: -1,
            joint_type: joint_type::BALL,
            anchor_a: [0.0; 3],
            anchor_b: [0.0; 3],
            axis_a: [0.0, 1.0, 0.0],
            axis_b: [0.0, 1.0, 0.0],
            bias: 1.0,
            break_impulse_linear: 0.0,
            break_impulse_angular: 0.0,
        }
    }
}

/// ДОБАВЛЕНО (код-ревью — статичный коллайдер-плоскость): раньше у
/// движка не было НИКАКОГО способа физически представить пол/землю,
/// кроме как заставлять игровой код вручную городить плотную сетку
/// статичных сфер (см. `alkash3d-rust/src/bin/main.rs`/`main_car.rs`,
/// `FLOOR_SPHERE_SPACING`/`BARREL_FLOOR_*`). Плоскость — бесконечный
/// полупространственный статичный коллайдер: `normal` (нормированный
/// вектор нормали, "наружу", в сторону, где разрешено находиться телам)
/// + `point` (любая точка на плоскости). Задаётся ОДИН раз при настройке
/// уровня — в отличие от `ConstraintDesc`, нет `remove_plane`/CRUD в этой
/// версии API (плоскости — статичная геометрия уровня, не игровые
/// объекты, которые появляются/исчезают в рантайме).
///
/// ВАЖНО (см. код-ревью план): бесконечная плоскость корректна для ПОЛА
/// (он действительно бесконечен), но НЕ подходит для стен ограниченного
/// размера — плоскость просто рассекает весь мир по своей нормали, без
/// понятия границ. Для стен ограниченной длины в этой версии движка
/// коллайдера нет вообще (нужен отдельный, более сложный тип
/// "ограниченная плоскость/OBB") — используй прежний кинематический
/// AABB-тест на стороне игрового кода (см. `alkash3d-rust/src/car_sim.rs`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlaneDesc {
    pub normal: [f32; 3],
    pub point: [f32; 3],
    pub friction: f32,
    pub restitution: f32,
}

impl Default for PlaneDesc {
    fn default() -> Self {
        Self {
            normal: [0.0, 1.0, 0.0],
            point: [0.0, 0.0, 0.0],
            friction: 0.5,
            restitution: 0.0,
        }
    }
}

/// ДОБАВЛЕНО (полноценная физика — запрос луча против сцены, см.
/// `kernels/raycast.f90`): результат `PhysicsAPI::raycast` — ближайшее
/// пересечение луча с ЛЮБЫМ живым телом (сфера/коробка, с учётом
/// ориентации) или статичной плоскостью. `hit == 0` означает "ничего не
/// найдено в пределах `max_dist`" — остальные поля в этом случае нулевые,
/// на них нельзя полагаться (тот же принцип, что у `ConstraintInfo` с
/// `is_broken=0`/`body_a=body_b=-1` при ненайденном handle'е).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RaycastHit {
    pub hit: i32,
    pub distance: f32,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    /// Стабильный handle тела (см. `add_body`/`remove_body`) — ТОЛЬКО если
    /// `is_plane == 0`, иначе `-1`.
    pub body: i32,
    /// Порядковый номер плоскости (см. `PhysicsAPI::add_plane`) — ТОЛЬКО
    /// если `is_plane != 0`, иначе `-1`.
    pub plane_index: i32,
    pub is_plane: i32,
}

impl Default for RaycastHit {
    fn default() -> Self {
        Self {
            hit: 0,
            distance: 0.0,
            point: [0.0; 3],
            normal: [0.0; 3],
            body: -1,
            plane_index: -1,
            is_plane: 0,
        }
    }
}

/// Текущее состояние соединения, возвращаемое `PhysicsAPI::get_constraint`
/// — для отладочной визуализации и для опроса `is_broken` вручную (в
/// дополнение к событийному списку `get_broken_constraints`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ConstraintInfo {
    pub body_a: i32,
    pub body_b: i32,
    pub joint_type: i32,
    pub is_broken: i32,
    /// Суммарный импульс ПОСЛЕДНЕГО решённого физического шага (см.
    /// обнуление в начале каждого `solve_constraints` в `solver.f90`) —
    /// удобно для HUD/отладки "насколько близко соединение к разрушению",
    /// не только для бинарного `is_broken`.
    pub linear_impulse: [f32; 3],
    pub angular_impulse: [f32; 3],
}

fn default_constraint_info() -> ConstraintInfo {
    ConstraintInfo {
        body_a: -1,
        body_b: -1,
        joint_type: joint_type::BALL,
        is_broken: 0,
        linear_impulse: [0.0; 3],
        angular_impulse: [0.0; 3],
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PhysicsStats {
    pub bodies_count: u32,
    pub active_bodies: u32,
    pub contacts_count: u32,
    pub pairs_count: u32,
    pub broad_phase_time_ms: f32,
    pub narrow_phase_time_ms: f32,
    pub solver_time_ms: f32,
    /// ДОБАВЛЕНО (джойнты/constraint API): живые (не обязательно
    /// решаемые — сломанные тоже считаются, пока их явно не удалили
    /// через `remove_constraint`) соединения плюс сколько из них СЕЙЧАС
    /// в состоянии `is_broken`.
    pub constraints_count: u32,
    pub broken_constraints_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PhysicsAPI {
    pub add_body: extern "C" fn(instance: *mut c_void, body: *const PhysicsBody) -> i32,
    pub remove_body: extern "C" fn(instance: *mut c_void, id: i32),
    pub get_body: extern "C" fn(instance: *mut c_void, id: i32) -> PhysicsBody,
    pub get_bodies_count: extern "C" fn(instance: *mut c_void) -> i32,
    pub update: extern "C" fn(instance: *mut c_void, dt: f32, gravity: f32),
    pub get_contacts: extern "C" fn(instance: *mut c_void) -> *const PhysicsContact,
    pub get_contacts_count: extern "C" fn(instance: *mut c_void) -> i32,
    pub get_pairs: extern "C" fn(instance: *mut c_void) -> *const i32,
    pub get_pairs_count: extern "C" fn(instance: *mut c_void) -> i32,
    pub get_stats: extern "C" fn(instance: *mut c_void) -> PhysicsStats,
    // ДОБАВЛЕНО (разборка машины на детали — джойнты/constraint API):
    // добавлены В КОНЕЦ структуры — тот же принцип "новые поля только
    // дописываются", что уже применяется ко всем #[repr(C)] ABI-типам в
    // этом проекте (см. комментарии у `orientation` в `PhysicsBody`),
    // чтобы не сдвинуть смещения уже существующих полей ни на
    // движковой, ни на плагинной стороне.
    /// Создаёт соединение между двумя УЖЕ существующими телами (по их
    /// handle'ам). Возвращает handle соединения (>= 0) либо `-1`, если
    /// `instance`/`desc` — null, либо один из `body_a`/`body_b` не
    /// существует.
    pub add_constraint: extern "C" fn(instance: *mut c_void, desc: *const ConstraintDesc) -> i32,
    /// Удаляет соединение (в т.ч. уже сломанное) по его handle'у. Не
    /// затрагивает тела — только сам констрейнт.
    pub remove_constraint: extern "C" fn(instance: *mut c_void, id: i32),
    /// Текущее состояние соединения — `is_broken=0`,
    /// `body_a=body_b=-1`, если handle не найден.
    pub get_constraint: extern "C" fn(instance: *mut c_void, id: i32) -> ConstraintInfo,
    /// Handle'ы соединений, СЕЙЧАС ЖЕ (на последнем вызове `update`)
    /// впервые перешедших в состояние `is_broken` — не весь список
    /// когда-либо сломанных, только НОВЫЕ события этого шага (см.
    /// `PhysicsState::update`), чтобы вызывающий код мог один раз
    /// проиграть звук/заспавнить обломок на каждую поломку, а не на
    /// каждый кадр, пока constraint остаётся сломанным.
    ///
    /// ИСПРАВЛЕНО (код-ревью — гонка указатель/длина): раньше указатель и
    /// количество читались ДВУМЯ отдельными вызовами
    /// (`get_broken_constraints` + `get_broken_constraints_count`), то
    /// есть двумя независимыми lock/unlock мьютекса. Если бы
    /// `PhysicsState::update` (который каждый кадр очищает и заново
    /// заполняет `broken_constraints_abi`) хоть раз выполнился на другом
    /// потоке МЕЖДУ этими двумя вызовами, `Vec` мог переаллоцироваться —
    /// указатель стал бы висячим, а count отражал бы уже новое состояние,
    /// и `slice::from_raw_parts` на стороне движка читал бы
    /// освобождённую/чужую память. Теперь `count_out` заполняется ПОД ТЕМ
    /// ЖЕ mutex-локом, что и получение указателя — один атомарный снимок
    /// вместо двух рассинхронизируемых чтений. `get_broken_constraints_count`
    /// оставлен в ABI как есть (в т.ч. для случая, если `count_out` —
    /// null), но новый комбинированный вызов — единственный, которым
    /// теперь пользуется `PhysicsPlugin::get_broken_constraints`.
    pub get_broken_constraints: extern "C" fn(instance: *mut c_void, count_out: *mut i32) -> *const i32,
    pub get_broken_constraints_count: extern "C" fn(instance: *mut c_void) -> i32,
    // ДОБАВЛЕНО (Фаза 1 реальной физики — см. план "фундамент реальной
    // физики"): до этого движок мог только ЧИТАТЬ состояние тела
    // (get_body) или удалить его — не было НИКАКОГО способа повлиять на
    // уже созданное тело, что делало невозможной любую реальную физику
    // вождения (газ/руль/тормоз через силы). Снова строго В КОНЕЦ
    // структуры, тот же append-only принцип, что и у constraint-полей
    // выше.
    /// Копит силу (Н, мировые координаты) в аккумулятор ДО следующего
    /// `update()` — вызывать КАЖДЫЙ кадр, пока сила должна действовать
    /// (аккумулятор обнуляется сразу после интеграции). `force` —
    /// указатель на 3 float. Будит тело. No-op для static/несуществующего
    /// id.
    pub apply_force: extern "C" fn(instance: *mut c_void, id: i32, force: *const f32),
    /// Мгновенно `v += impulse * inv_mass`, в отличие от `apply_force` не
    /// ждёт следующего `update()`. Будит тело. No-op для
    /// static/несуществующего id.
    pub apply_impulse: extern "C" fn(instance: *mut c_void, id: i32, impulse: *const f32),
    /// Прямая перезапись линейной/угловой скорости (телепорт скорости).
    /// Будит тело. No-op для static/несуществующего id.
    pub set_velocity: extern "C" fn(instance: *mut c_void, id: i32, linear: *const f32, angular: *const f32),
    /// Прямая перезапись позиции/ориентации (телепорт). Скорость НЕ
    /// трогает — зови `set_velocity` отдельно, если нужно ещё и
    /// погасить/задать скорость. Кватернион нормализуется защитно на
    /// стороне плагина. Будит тело. No-op для static/несуществующего id.
    pub set_transform: extern "C" fn(instance: *mut c_void, id: i32, position: *const f32, orientation: *const f32),
    // ДОБАВЛЕНО (код-ревью — статичный коллайдер-плоскость, см.
    // `PlaneDesc`): строго В КОНЕЦ структуры, тот же append-only принцип.
    /// Добавляет статичный полупространственный коллайдер (пол и т.п.).
    /// Возвращает `>= 0` (порядковый номер, не handle для удаления — CRUD
    /// не поддерживается, см. `PlaneDesc`) либо `-1`, если `instance`/
    /// `desc` — null, либо `normal` — вырожденный (нулевой) вектор.
    pub add_plane: extern "C" fn(instance: *mut c_void, desc: *const PlaneDesc) -> i32,
    // ДОБАВЛЕНО (реальная физика машины — box-коллайдер + подвеска):
    // строго В КОНЕЦ структуры, тот же append-only принцип, что и у всех
    // полей выше.
    /// Копит момент силы (Н·м, мировые координаты) — та же семантика,
    /// что у `apply_force`, только для угловой составляющей. Будит тело.
    /// No-op для static/несуществующего id.
    pub apply_torque: extern "C" fn(instance: *mut c_void, id: i32, torque: *const f32),
    /// Прикладывает силу в точке `world_point`, а не через центр масс —
    /// рождает и линейное ускорение, и момент (см. `apply_torque` выше).
    /// Ключевая функция для честной подвески (сила пружины/демпфера на
    /// колесе применяется именно в точке колеса, не в центре кузова).
    /// Будит тело. No-op для static/несуществующего id.
    pub apply_force_at_point: extern "C" fn(instance: *mut c_void, id: i32, force: *const f32, world_point: *const f32),
    // ДОБАВЛЕНО (полноценная физика — запрос луча против сцены): строго в
    // конец, тот же append-only принцип, что и у всех предыдущих полей.
    // СИММЕТРИЧНО обнови `alkash3d-rust/src/plugin/physics_api.rs` (тем же
    // полем, в том же порядке) — см. комментарий в шапке того файла.
    /// Ближайшее пересечение луча `origin` + `t * normalize(direction)`,
    /// `t` в `[0, max_dist]`, со ВСЕМИ живыми телами (сфера/коробка) и
    /// статичными плоскостями сцены. `direction` НЕ обязан быть
    /// нормированным заранее — нормируется на стороне плагина.
    /// `exclude_body` — handle тела, которое нужно пропустить (`-1` — не
    /// исключать никого; см. подробное обоснование "почему это нужно" у
    /// `PhysicsState::raycast` в этом файле). См. `RaycastHit` за
    /// подробностями результата.
    pub raycast: extern "C" fn(instance: *mut c_void, origin: *const f32, direction: *const f32, max_dist: f32, exclude_body: i32) -> RaycastHit,
}

#[repr(u32)]
#[derive(Clone, Copy)]
pub enum PluginType {
    Physics = 0,
    LightCulling = 1,
    Audio = 2,
    Scripting = 3,
}

#[repr(C)]
pub struct PluginAPI {
    pub version: u32,
    pub plugin_type: PluginType,
    pub name: *const c_char,
    pub init: extern "C" fn(device_ptr: *mut c_void, config_ptr: *const c_void) -> *mut c_void,
    pub shutdown: extern "C" fn(instance: *mut c_void),
    pub update: extern "C" fn(instance: *mut c_void, dt: f32),
    pub get_physics_api: extern "C" fn(instance: *mut c_void) -> *const c_void,
    pub get_light_api: extern "C" fn(instance: *mut c_void) -> *const c_void,
}

pub const PLUGIN_API_VERSION: u32 = 1;
static PLUGIN_NAME: &[u8] = b"inertial\0";

// =====================================================================
// Мостик PhysicsBody(ABI, без формы) <-> FortranRigidBody(с тензором инерции)
// =====================================================================

// ИСПРАВЛЕНО (код-ревью): раньше был ОДИН глобальный радиус для всех тел
// без исключения — `PhysicsBody::radius` (новое поле, см. его комментарий)
// заменил эту константу везде, где радиус реально на что-то влияет
// (момент инерции ниже, `narrow_phase.f90`). Оставлена как fallback ТОЛЬКО
// для `default_abi_body()` (синтетическое "тело не найдено" — там любое
// значение одинаково безобидно, реального столкновения не будет).
const IMPLICIT_RADIUS: f32 = 0.5;

// ИЗМЕНЕНО (полноценная физика — box-vs-sphere/box-vs-plane перенесены в
// Fortran, см. `narrow_phase_box_sphere`/`box_effective_radius` в
// narrow_phase.f90): раньше здесь жили Rust-реализации этих двух функций
// узкой фазы (плюс кватернионные хелперы `cross3`/`quat_conjugate`/
// `quat_rotate_vector`, нужные только им) — единственное место в крейте,
// где узкая фаза считалась НЕ в Fortran. Убраны целиком, не оставлены как
// мёртвый код — вызывающая сторона (`update`/`resolve_plane_contacts`
// ниже) теперь честно зовёт Fortran-версии через `ffi::`.

/// Диагональный тензор инерции (в ЛОКАЛЬНЫХ осях тела) для используемой
/// геометрии. Тензор хранится в локальных осях; при приложении мирового
/// момента Fortran поворачивает его с учётом ориентации и учитывает
/// гироскопический член ω×(Iω). Временное интегрирование остаётся первого порядка.
fn compute_local_inertia(b: &PhysicsBody) -> ([[f32; 3]; 3], [[f32; 3]; 3]) {
    if b.mass <= 0.0 || b.is_static != 0 {
        return ([[0.0; 3]; 3], [[0.0; 3]; 3]);
    }
    let diag = if b.shape_type == shape_type::BOX {
        // Коробка со сторонами (2*hx, 2*hy, 2*hz): Ixx=m/3*(hy²+hz²) и т.д.
        // (стандартная формула m/12*(полная_сторона²+полная_сторона²) с
        // полной стороной = 2*half_extent).
        let (hx, hy, hz) = (b.half_extents[0], b.half_extents[1], b.half_extents[2]);
        [
            (b.mass / 3.0) * (hy * hy + hz * hz),
            (b.mass / 3.0) * (hx * hx + hz * hz),
            (b.mass / 3.0) * (hx * hx + hy * hy),
        ]
    } else if b.shape_type == shape_type::CAPSULE {
        // Точные главные моменты инерции однородной капсулы: цилиндр
        // высотой 2h плюс два полушария радиуса r. h — полувысота
        // цилиндрической части, ось капсулы совпадает с локальной Y.
        // Формулы получены суммированием вкладов обеих частей с общей
        // плотностью и нормированы на заданную полную массу тела.
        let r = b.radius as f64;
        let h = b.half_extents[0] as f64;
        let volume_factor = 2.0 * r * r * h + (4.0 / 3.0) * r * r * r;
        let m = b.mass as f64;
        let axial = m * (r.powi(4) * h + (8.0 / 15.0) * r.powi(5)) / volume_factor;
        let transverse = m
            * ((2.0 / 3.0) * r * r * h.powi(3)
                + (4.0 / 3.0) * r.powi(3) * h * h
                + 1.5 * r.powi(4) * h
                + (8.0 / 15.0) * r.powi(5))
            / volume_factor;
        [transverse as f32, axial as f32, transverse as f32]
    } else {
        // Сплошная сфера: I = 2/5 * m * r² по всем трём осям (изотропна).
        let i = 0.4 * b.mass * b.radius * b.radius;
        [i, i, i]
    };
    let inertia = [
        [diag[0], 0.0, 0.0],
        [0.0, diag[1], 0.0],
        [0.0, 0.0, diag[2]],
    ];
    let inv_inertia = [
        [if diag[0] > 0.0 { 1.0 / diag[0] } else { 0.0 }, 0.0, 0.0],
        [0.0, if diag[1] > 0.0 { 1.0 / diag[1] } else { 0.0 }, 0.0],
        [0.0, 0.0, if diag[2] > 0.0 { 1.0 / diag[2] } else { 0.0 }],
    ];
    (inertia, inv_inertia)
}

fn to_fortran_body(b: &PhysicsBody) -> FortranRigidBody {
    let (inertia, inv_inertia) = compute_local_inertia(b);

    FortranRigidBody {
        position: b.position,
        velocity: b.velocity,
        acceleration: b.acceleration,
        angular_velocity: b.angular_velocity,
        angular_acceleration: b.angular_acceleration,
        inertia,
        inv_inertia,
        mass: b.mass,
        inv_mass: b.inv_mass,
        restitution: b.restitution,
        friction: b.friction,
        linear_damping: b.linear_damping,
        angular_damping: b.angular_damping,
        is_static: b.is_static,
        is_asleep: b.is_asleep,
        orientation: b.orientation,
        radius: b.radius,
        shape_type: b.shape_type,
        half_extents: b.half_extents,
    }
}

fn validate_physics_body(input: &PhysicsBody) -> Option<PhysicsBody> {
    let vectors: [&[f32]; 7] = [
        &input.position,
        &input.velocity,
        &input.acceleration,
        &input.angular_velocity,
        &input.angular_acceleration,
        &input.orientation,
        &input.half_extents,
    ];
    let scalars = [
        input.mass,
        input.inv_mass,
        input.restitution,
        input.friction,
        input.linear_damping,
        input.angular_damping,
        input.radius,
    ];
    if vectors.iter().any(|v| v.iter().any(|x| !x.is_finite()))
        || scalars.iter().any(|x| !x.is_finite())
        || !(0.0..=1.0).contains(&input.restitution)
        || input.friction < 0.0
        || input.linear_damping < 0.0
        || input.angular_damping < 0.0
        || !matches!(input.shape_type, shape_type::SPHERE | shape_type::BOX | shape_type::CAPSULE)
    {
        return None;
    }

    match input.shape_type {
        shape_type::SPHERE | shape_type::CAPSULE if input.radius <= 0.0 => return None,
        shape_type::BOX if input.half_extents.iter().any(|extent| *extent <= 0.0) => return None,
        shape_type::CAPSULE if input.half_extents[0] < 0.0 => return None,
        _ => {}
    }

    let is_static = input.is_static != 0;
    if !is_static {
        if input.mass <= 0.0 || input.inv_mass <= 0.0
            || (input.mass * input.inv_mass - 1.0).abs() > 1.0e-3
        {
            return None;
        }
    } else if input.mass < 0.0 {
        return None;
    }

    let mut body = *input;
    body.is_static = i32::from(is_static);
    body.is_asleep = i32::from(input.is_asleep != 0);
    body.orientation = normalize_quaternion(input.orientation);
    if is_static {
        // A static collider has zero inverse mass and inertia and cannot
        // carry a stale velocity into contact-point calculations.
        body.inv_mass = 0.0;
        body.velocity = [0.0; 3];
        body.acceleration = [0.0; 3];
        body.angular_velocity = [0.0; 3];
        body.angular_acceleration = [0.0; 3];
        body.is_asleep = 1;
    } else if body.is_asleep != 0 {
        // An explicitly sleeping dynamic body represents a body already at
        // rest. Do not retain motion or acceleration that the integrator will
        // ignore while asleep and then unexpectedly resume on wake.
        body.velocity = [0.0; 3];
        body.angular_velocity = [0.0; 3];
        body.acceleration = [0.0; 3];
        body.angular_acceleration = [0.0; 3];
    }

    if !is_static {
        let (inertia, inverse_inertia) = compute_local_inertia(&body);
        if inertia.iter().flatten().chain(inverse_inertia.iter().flatten())
            .any(|value| !value.is_finite())
            || (0..3).any(|axis| inertia[axis][axis] <= 0.0 || inverse_inertia[axis][axis] <= 0.0)
        {
            return None;
        }
    }
    Some(body)
}

fn to_abi_body(f: &FortranRigidBody) -> PhysicsBody {
    PhysicsBody {
        position: f.position,
        velocity: f.velocity,
        acceleration: f.acceleration,
        angular_velocity: f.angular_velocity,
        angular_acceleration: f.angular_acceleration,
        mass: f.mass,
        inv_mass: f.inv_mass,
        restitution: f.restitution,
        friction: f.friction,
        linear_damping: f.linear_damping,
        angular_damping: f.angular_damping,
        is_static: f.is_static,
        is_asleep: f.is_asleep,
        orientation: f.orientation,
        radius: f.radius,
        shape_type: f.shape_type,
        half_extents: f.half_extents,
    }
}

fn default_abi_body() -> PhysicsBody {
    PhysicsBody {
        position: [0.0; 3],
        velocity: [0.0; 3],
        acceleration: [0.0; 3],
        angular_velocity: [0.0; 3],
        angular_acceleration: [0.0; 3],
        mass: 0.0,
        inv_mass: 0.0,
        restitution: 0.0,
        friction: 0.0,
        linear_damping: 0.0,
        angular_damping: 0.0,
        is_static: 1,
        is_asleep: 1,
        // Единичный кватернион (0,0,0,1) — "без поворота".
        orientation: [0.0, 0.0, 0.0, 1.0],
        radius: IMPLICIT_RADIUS,
        shape_type: shape_type::SPHERE,
        half_extents: [0.0; 3],
    }
}

// =====================================================================
// PhysicsState — реальная логика поверх Fortran-солвера
// =====================================================================

fn normalize_quaternion(q: [f32; 4]) -> [f32; 4] {
    let length = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length > 1.0e-8 && length.is_finite() {
        [q[0] / length, q[1] / length, q[2] / length, q[3] / length]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn quaternion_conjugate(q: [f32; 4]) -> [f32; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

fn quaternion_multiply(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn apply_world_rotation_delta(body: &mut FortranRigidBody, angle: [f32; 3]) {
    let angle_length = dot3(angle, angle).sqrt();
    if !angle_length.is_finite() || angle_length <= 1.0e-8 {
        return;
    }
    let half_angle = 0.5 * angle_length;
    let scale = half_angle.sin() / angle_length;
    let delta = [
        angle[0] * scale,
        angle[1] * scale,
        angle[2] * scale,
        half_angle.cos(),
    ];
    body.orientation = normalize_quaternion(quaternion_multiply(
        delta,
        normalize_quaternion(body.orientation),
    ));
}

/// Predicts orientation with the same exponentially damped angular
/// displacement used by the rigid-body integrator, assuming the current
/// world angular acceleration stays constant during this short CCD query.
fn predict_orientation(
    body: &FortranRigidBody,
    angular_acceleration: [f64; 3],
    time: f64,
) -> [f32; 4] {
    let t = time.max(0.0);
    if t == 0.0 {
        return normalize_quaternion(body.orientation);
    }
    let damping = body.angular_damping.max(0.0) as f64;
    let lambda = damping * t;
    let (velocity_integral, acceleration_integral) = if damping == 0.0 {
        (t, 0.5 * t * t)
    } else if lambda < 1.0e-3 {
        let velocity = t * (1.0 - lambda / 2.0 + lambda.powi(2) / 6.0
            - lambda.powi(3) / 24.0 + lambda.powi(4) / 120.0
            - lambda.powi(5) / 720.0);
        let acceleration = t * t * (0.5 - lambda / 6.0 + lambda.powi(2) / 24.0
            - lambda.powi(3) / 120.0 + lambda.powi(4) / 720.0
            - lambda.powi(5) / 5040.0);
        (velocity, acceleration)
    } else {
        let velocity = -(-lambda).exp_m1() / damping;
        (velocity, (t - velocity) / damping)
    };
    let angle = std::array::from_fn(|axis| {
        (velocity_integral * body.angular_velocity[axis] as f64
            + acceleration_integral * angular_acceleration[axis]) as f32
    });
    let angle_length = dot3(angle, angle).sqrt();
    if !angle_length.is_finite() || angle_length <= 1.0e-8 {
        return normalize_quaternion(body.orientation);
    }
    let half_angle = 0.5 * angle_length;
    let scale = half_angle.sin() / angle_length;
    let delta = [
        angle[0] * scale,
        angle[1] * scale,
        angle[2] * scale,
        half_angle.cos(),
    ];
    normalize_quaternion(quaternion_multiply(delta, normalize_quaternion(body.orientation)))
}

fn rotate_vector_by_quaternion(v: [f32; 3], q: [f32; 4]) -> [f32; 3] {
    let qv = [q[0], q[1], q[2]];
    let t = [
        2.0 * (qv[1] * v[2] - qv[2] * v[1]),
        2.0 * (qv[2] * v[0] - qv[0] * v[2]),
        2.0 * (qv[0] * v[1] - qv[1] * v[0]),
    ];
    [
        v[0] + q[3] * t[0] + qv[1] * t[2] - qv[2] * t[1],
        v[1] + q[3] * t[1] + qv[2] * t[0] - qv[0] * t[2],
        v[2] + q[3] * t[2] + qv[0] * t[1] - qv[1] * t[0],
    ]
}

/// ДОБАВЛЕНО (джойнты/constraint API): одна запись реестра соединений
/// движка. Хранит handle'ы ТЕЛ (не индексы — см. подробное объяснение в
/// `PhysicsState::update`) отдельно от `data` (само описание +
/// последний решённый результат), потому что `data.body_a`/`data.body_b`
/// каждый кадр перезаписываются ТЕКУЩИМИ индексами солвера перед
/// вызовом `solve_constraints` — если бы handle хранился только внутри
/// `data`, он бы каждый кадр затирался этой перезаписью.
struct ConstraintRecord {
    body_a_handle: i32,
    body_b_handle: i32,
    data: FortranConstraint,
}

#[cfg(feature = "physics-profile")]
#[derive(Default)]
struct SphereCcdMetrics {
    swept_candidates: u64,
    advancement_candidates: u64,
    advancement_iterations: u64,
}

pub struct PhysicsState {
    config: PhysicsConfig,
    solver: FortranPhysics,
    next_handle: i32,
    handle_to_index: HashMap<i32, usize>,
    index_to_handle: Vec<i32>,
    contacts_abi: Vec<PhysicsContact>,
    pairs_abi: Vec<i32>,
    stats: PhysicsStats,
    /// ДОБАВЛЕНО (джойнты/constraint API): та же схема handle<->index
    /// индирекции, что уже используется для тел выше (`next_handle`/
    /// `handle_to_index`/`index_to_handle`) — нужна по той же причине:
    /// `remove_constraint` использует `swap_remove` (дёшево, не требует
    /// сдвигать хвост), поэтому "текущий индекс в `constraints`" не
    /// может служить стабильным ID, который движок держит у себя между
    /// кадрами.
    constraints: Vec<ConstraintRecord>,
    next_constraint_handle: i32,
    constraint_handle_to_index: HashMap<i32, usize>,
    constraint_index_to_handle: Vec<i32>,
    /// Handle'ы соединений, впервые сломавшихся НА ЭТОМ вызове `update` —
    /// см. `PhysicsAPI::get_broken_constraints`. Перезаполняется с нуля
    /// в начале каждого `update`, не накапливается между кадрами.
    broken_constraints_abi: Vec<i32>,
    #[cfg(feature = "physics-profile")]
    profile_frames: u32,
    #[cfg(feature = "physics-profile")]
    profile_ccd_time: std::time::Duration,
    #[cfg(feature = "physics-profile")]
    profile_sphere_ccd: SphereCcdMetrics,
    /// ДОБАВЛЕНО (код-ревью — статичный коллайдер-плоскость): статичная
    /// геометрия уровня, задаётся один раз при инициализации (см.
    /// `PlaneDesc`) — никакого handle/индекса-для-удаления, поэтому
    /// просто растущий `Vec`, без схемы handle<->index, которая нужна
    /// телам/констрейнтам ТОЛЬКО из-за `remove_*`.
    planes: Vec<PlaneRecord>,
}

/// Внутреннее (не-ABI) представление одной плоскости — `normal` хранится
/// уже нормированным (валидируется/нормализуется в `add_plane`), чтобы
/// `resolve_plane_contacts` не пересчитывал длину на каждое тело каждый
/// кадр.
#[derive(Debug, Clone, Copy)]
struct PlaneRecord {
    normal: [f32; 3],
    point: [f32; 3],
    friction: f32,
    restitution: f32,
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn linear_motion_coefficients(damping: f32, time: f64) -> (f64, f64, f64) {
    if time <= 0.0 {
        return (1.0, 0.0, 0.0);
    }
    let k = damping.max(0.0) as f64;
    let lambda = k * time;
    let (decay, velocity_integral, acceleration_integral) = if lambda < 1.0e-3 {
        (
            1.0 - lambda + lambda.powi(2) / 2.0 - lambda.powi(3) / 6.0
                + lambda.powi(4) / 24.0 - lambda.powi(5) / 120.0,
            time * (1.0 - lambda / 2.0 + lambda.powi(2) / 6.0 - lambda.powi(3) / 24.0
                + lambda.powi(4) / 120.0 - lambda.powi(5) / 720.0),
            time * time * (0.5 - lambda / 6.0 + lambda.powi(2) / 24.0
                - lambda.powi(3) / 120.0 + lambda.powi(4) / 720.0 - lambda.powi(5) / 5040.0),
        )
    } else {
        let decay = (-lambda).exp();
        let velocity_integral = (1.0 - decay) / k;
        (decay, velocity_integral, (time - velocity_integral) / k)
    };
    (decay, velocity_integral, acceleration_integral)
}

fn linear_motion_position(
    position: [f32; 3],
    velocity: [f32; 3],
    acceleration: [f32; 3],
    damping: f32,
    time: f64,
) -> [f64; 3] {
    let (_, velocity_integral, acceleration_integral) = linear_motion_coefficients(damping, time);
    std::array::from_fn(|axis| {
        position[axis] as f64
            + velocity_integral * velocity[axis] as f64
            + acceleration_integral * acceleration[axis] as f64
    })
}

fn linear_motion_velocity(
    velocity: [f32; 3],
    acceleration: [f32; 3],
    damping: f32,
    time: f64,
) -> [f64; 3] {
    let (decay, velocity_integral, _) = linear_motion_coefficients(damping, time);
    std::array::from_fn(|axis| {
        decay * velocity[axis] as f64 + velocity_integral * acceleration[axis] as f64
    })
}

/// Conservative upper bound on relative linear speed over one CCD interval.
/// Common gravity and shared acceleration cancel for bodies with equal
/// damping, so resting stacks do not trigger costly advancement searches.
/// Different damping rates are bounded by the mean-value limits for exp(-kt)
/// and the damped-acceleration integral; the smaller of the two symmetric
/// bounds is still conservative.
fn relative_motion_speed_bound(
    a: &FortranRigidBody,
    b: &FortranRigidBody,
    acceleration_a: [f64; 3],
    acceleration_b: [f64; 3],
    time: f64,
) -> f64 {
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let relative_velocity = [
        b.velocity[0] as f64 - a.velocity[0] as f64,
        b.velocity[1] as f64 - a.velocity[1] as f64,
        b.velocity[2] as f64 - a.velocity[2] as f64,
    ];
    let relative_acceleration = [
        acceleration_b[0] - acceleration_a[0],
        acceleration_b[1] - acceleration_a[1],
        acceleration_b[2] - acceleration_a[2],
    ];
    let base = length(relative_velocity) + time * length(relative_acceleration);
    let damping_delta = (a.linear_damping.max(0.0) as f64
        - b.linear_damping.max(0.0) as f64).abs();
    if damping_delta == 0.0 {
        return base;
    }
    let correction_using_a = damping_delta * (
        time * length(b.velocity.map(f64::from))
            + 0.5 * time * time * length(acceleration_b)
    );
    let correction_using_b = damping_delta * (
        time * length(a.velocity.map(f64::from))
            + 0.5 * time * time * length(acceleration_a)
    );
    base + correction_using_a.min(correction_using_b)
}

fn linear_motion_sweep_extent(velocity: f32, acceleration: f32, time: f64) -> f64 {
    velocity.abs() as f64 * time + 0.5 * acceleration.abs() as f64 * time * time
}

/// Axis-aligned half-extents for a conservative swept bound. Using the
/// oriented box/capsule bounds at the current pose is much tighter than
/// sweeping their enclosing spheres. Angular motion is covered by a radius
/// expansion capped at the maximum possible point displacement.
fn ccd_swept_shape_half_extents(
    body: &FortranRigidBody,
    angular_acceleration: [f64; 3],
    dt: f64,
) -> [f64; 3] {
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    match body.shape_type {
        shape_type::SPHERE => [body.radius.abs() as f64; 3],
        shape_type::BOX => {
            let q = normalize_quaternion(body.orientation);
            let axes = [
                rotate_vector_by_quaternion([1.0, 0.0, 0.0], q),
                rotate_vector_by_quaternion([0.0, 1.0, 0.0], q),
                rotate_vector_by_quaternion([0.0, 0.0, 1.0], q),
            ];
            let radius = length(body.half_extents.map(|value| value.abs() as f64));
            let angular_travel = length(body.angular_velocity.map(f64::from)) * dt
                + length(angular_acceleration) * dt * dt;
            let rotational_expansion = (radius * angular_travel).min(2.0 * radius);
            std::array::from_fn(|world_axis| {
                (0..3).map(|local_axis| {
                    body.half_extents[local_axis].abs() as f64
                        * axes[local_axis][world_axis].abs() as f64
                }).sum::<f64>() + rotational_expansion
            })
        }
        shape_type::CAPSULE => {
            let q = normalize_quaternion(body.orientation);
            let axis = rotate_vector_by_quaternion([0.0, 1.0, 0.0], q);
            let half_height = body.half_extents[0].abs() as f64;
            let radius = body.radius.abs() as f64;
            let angular_travel = length(body.angular_velocity.map(f64::from)) * dt
                + length(angular_acceleration) * dt * dt;
            let rotational_expansion = (half_height * angular_travel).min(2.0 * half_height);
            std::array::from_fn(|world_axis| {
                radius + half_height * axis[world_axis].abs() as f64 + rotational_expansion
            })
        }
        _ => [0.0; 3],
    }
}

fn closest_point_on_segment3(point: [f32; 3], a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let length_sq = dot3(ab, ab);
    if length_sq <= 1.0e-10 {
        return a;
    }
    let ap = [point[0] - a[0], point[1] - a[1], point[2] - a[2]];
    let t = (dot3(ap, ab) / length_sq).clamp(0.0, 1.0);
    [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t]
}

fn closest_points_segments3(
    p1: [f32; 3], q1: [f32; 3], p2: [f32; 3], q2: [f32; 3],
) -> ([f32; 3], [f32; 3]) {
    let d1 = [q1[0] - p1[0], q1[1] - p1[1], q1[2] - p1[2]];
    let d2 = [q2[0] - p2[0], q2[1] - p2[1], q2[2] - p2[2]];
    let r = [p1[0] - p2[0], p1[1] - p2[1], p1[2] - p2[2]];
    let a = dot3(d1, d1);
    let e = dot3(d2, d2);
    let f = dot3(d2, r);
    let eps = 1.0e-8;
    let (mut s, mut t);
    if a <= eps && e <= eps {
        s = 0.0;
        t = 0.0;
    } else if a <= eps {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = dot3(d1, r);
        if e <= eps {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = dot3(d1, d2);
            let denom = a * e - b * b;
            s = if denom > eps { ((b * f - c * e) / denom).clamp(0.0, 1.0) } else { 0.0 };
            t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
        }
    }
    (
        [p1[0] + d1[0] * s, p1[1] + d1[1] * s, p1[2] + d1[2] * s],
        [p2[0] + d2[0] * t, p2[1] + d2[1] * t, p2[2] + d2[2] * t],
    )
}

fn closest_point_on_box_local3(point: [f32; 3], half_extents: [f32; 3]) -> [f32; 3] {
    [
        point[0].clamp(-half_extents[0], half_extents[0]),
        point[1].clamp(-half_extents[1], half_extents[1]),
        point[2].clamp(-half_extents[2], half_extents[2]),
    ]
}

fn world_inverse_inertia_mul(body: &FortranRigidBody, torque: [f32; 3]) -> [f32; 3] {
    let q = normalize_quaternion(body.orientation);
    let local_torque = rotate_vector_by_quaternion(torque, quaternion_conjugate(q));
    let local_result = [
        body.inv_inertia[0][0] * local_torque[0]
            + body.inv_inertia[0][1] * local_torque[1]
            + body.inv_inertia[0][2] * local_torque[2],
        body.inv_inertia[1][0] * local_torque[0]
            + body.inv_inertia[1][1] * local_torque[1]
            + body.inv_inertia[1][2] * local_torque[2],
        body.inv_inertia[2][0] * local_torque[0]
            + body.inv_inertia[2][1] * local_torque[1]
            + body.inv_inertia[2][2] * local_torque[2],
    ];
    rotate_vector_by_quaternion(local_result, q)
}

impl PhysicsState {
    fn new(config: PhysicsConfig) -> Self {
        let max_bodies = config.max_bodies.max(1) as usize;
        let world_size = if config.world_size > 0.0 { config.world_size } else { 100.0 };
        let cell_size = if config.cell_size > 0.0 { config.cell_size } else { 4.0 };

        Self {
            config,
            solver: FortranPhysics::new(max_bodies, world_size, cell_size),
            next_handle: 0,
            handle_to_index: HashMap::with_capacity(max_bodies),
            index_to_handle: Vec::with_capacity(max_bodies),
            contacts_abi: Vec::new(),
            pairs_abi: Vec::new(),
            stats: PhysicsStats::default(),
            constraints: Vec::new(),
            next_constraint_handle: 0,
            constraint_handle_to_index: HashMap::new(),
            constraint_index_to_handle: Vec::new(),
            broken_constraints_abi: Vec::new(),
            #[cfg(feature = "physics-profile")]
            profile_frames: 0,
            #[cfg(feature = "physics-profile")]
            profile_ccd_time: std::time::Duration::ZERO,
            #[cfg(feature = "physics-profile")]
            profile_sphere_ccd: SphereCcdMetrics::default(),
            planes: Vec::new(),
        }
    }

    /// См. `PlaneDesc`/`PhysicsAPI::add_plane`. `-1` при вырожденной
    /// (нулевой длины) нормали — тот же принцип "отрицательный id —
    /// отказ", что и у `add_constraint`.
    fn add_plane(&mut self, desc: &PlaneDesc) -> i32 {
        if desc.normal.iter().any(|value| !value.is_finite())
            || desc.point.iter().any(|value| !value.is_finite())
            || !desc.friction.is_finite()
            || !desc.restitution.is_finite()
            || desc.friction < 0.0
            || !(0.0..=1.0).contains(&desc.restitution)
        {
            return -1;
        }
        let len_sq = desc.normal[0] * desc.normal[0]
            + desc.normal[1] * desc.normal[1]
            + desc.normal[2] * desc.normal[2];
        if !len_sq.is_finite() || len_sq < 1.0e-8 {
            return -1;
        }
        let inv_len = 1.0 / len_sq.sqrt();
        self.planes.push(PlaneRecord {
            normal: [desc.normal[0] * inv_len, desc.normal[1] * inv_len, desc.normal[2] * inv_len],
            point: desc.point,
            friction: desc.friction,
            restitution: desc.restitution,
        });
        (self.planes.len() - 1) as i32
    }

    /// Разрешает столкновение каждого нестатичного тела с каждой
    /// плоскостью — см. подробное обоснование "почему в Rust, а не в
    /// Fortran" у `PlaneDesc`/в плане код-ревью: плоскость всегда
    /// статична (бесконечная масса), поэтому это односторонняя коррекция
    /// ОДНОГО тела, а не парный impulse-солвер, которым Fortran честно
    /// разрешает sphere-sphere контакты. Тот же порядок вызова, что и
    /// сфера-сфера контакты — ПОСЛЕ constraint'ов, ДО `batch_integrate`
    /// (сначала скорректировать скорость, потом проинтегрировать позицию
    /// этой скорректированной скоростью).
    fn resolve_plane_contacts(&mut self) {
        if self.planes.is_empty() {
            return;
        }
        for body in self.solver.bodies.iter_mut() {
            if body.is_static != 0 {
                continue;
            }
            for plane in &self.planes {
                let rel = [
                    body.position[0] - plane.point[0],
                    body.position[1] - plane.point[1],
                    body.position[2] - plane.point[2],
                ];
                let dist = rel[0] * plane.normal[0] + rel[1] * plane.normal[1] + rel[2] * plane.normal[2];
                // ДОБАВЛЕНО (box-коллайдер кузова — например, машина легла
                // на бок/крышу): для сферы "насколько далеко тело
                // выступает в сторону плоскости" — просто `radius`,
                // одинаково по всем направлениям. Для коробки это ЗАВИСИТ
                // от того, как она повёрнута относительно нормали —
                // честная формула проекции полуразмеров OBB на
                // произвольное направление: сумма |half_extent_i * (мировая
                // ось_i · normal)| по трём локальным осям (стандартный
                // "support function" OBB, точный, а не приближение через
                // перебор 8 углов). При normal=(0,1,0) (плоский пол) и
                // машине строго вертикально это даёт ровно half_extents.y,
                // как и ожидается.
                // ИЗМЕНЕНО (полноценная физика — box-vs-plane перенесён в
                // Fortran, см. `box_effective_radius` в narrow_phase.f90):
                // та же формула ("сумма проекций полуразмеров OBB на
                // normal"), что раньше считалась здесь через
                // `quat_rotate_vector` на Rust-стороне.
                // ДОБАВЛЕНО (capsule-коллайдер): та же идея, что и у box —
                // `capsule_effective_radius` в narrow_phase.f90 точно (не
                // приближённо) даёт опорное расстояние капсулы от её
                // центра вдоль `normal`.
                let effective_radius = if body.shape_type == shape_type::BOX {
                    unsafe {
                        ffi::box_effective_radius(body.orientation.as_ptr(), body.half_extents.as_ptr(), plane.normal.as_ptr())
                    }
                } else if body.shape_type == shape_type::CAPSULE {
                    unsafe {
                        ffi::capsule_effective_radius(body.orientation.as_ptr(), body.half_extents[0], body.radius, plane.normal.as_ptr())
                    }
                } else {
                    body.radius
                };
                let penetration = effective_radius - dist;
                // Небольшой допуск позволяет разрешить импульс в момент
                // касания: swept-проверка ставит тело точно на поверхность,
                // где строгое `penetration <= 0` иначе пропустило бы удар.
                if penetration < -1.0e-4 {
                    continue;
                }

                // Вычисляем смещение точки опоры тела к плоскости. Импульс
                // в этой точке должен менять и поступательную, и угловую
                // скорость; обработка только velocity делала коробки и
                // капсулы невращаемыми при ударе о пол.
                let q = normalize_quaternion(body.orientation);
                let contact_offset = match body.shape_type {
                    shape_type::BOX => {
                        let axes = [
                            rotate_vector_by_quaternion([1.0, 0.0, 0.0], q),
                            rotate_vector_by_quaternion([0.0, 1.0, 0.0], q),
                            rotate_vector_by_quaternion([0.0, 0.0, 1.0], q),
                        ];
                        let mut offset = [0.0; 3];
                        for axis_index in 0..3 {
                            let projection = dot3(axes[axis_index], plane.normal);
                            // Если ось лежит в плоскости контакта, опорная
                            // область — грань/ребро, а не произвольный угол.
                            // Вклад такой оси в центр области равен нулю.
                            let side = if projection > 1.0e-5 {
                                -1.0
                            } else if projection < -1.0e-5 {
                                1.0
                            } else {
                                0.0
                            };
                            for component in 0..3 {
                                offset[component] += axes[axis_index][component]
                                    * body.half_extents[axis_index] * side;
                            }
                        }
                        offset
                    }
                    shape_type::CAPSULE => {
                        let axis_y = rotate_vector_by_quaternion([0.0, 1.0, 0.0], q);
                        let axial_projection = dot3(axis_y, plane.normal);
                        let end_offset = if axial_projection > 1.0e-5 {
                            -body.half_extents[0]
                        } else if axial_projection < -1.0e-5 {
                            body.half_extents[0]
                        } else {
                            0.0
                        };
                        [
                            axis_y[0] * end_offset - plane.normal[0] * body.radius,
                            axis_y[1] * end_offset - plane.normal[1] * body.radius,
                            axis_y[2] * end_offset - plane.normal[2] * body.radius,
                        ]
                    }
                    _ => [
                        -plane.normal[0] * body.radius,
                        -plane.normal[1] * body.radius,
                        -plane.normal[2] * body.radius,
                    ],
                };
                let contact_velocity = [
                    body.velocity[0], body.velocity[1], body.velocity[2],
                ];
                let angular_at_contact = cross3(body.angular_velocity, contact_offset);
                let mut relative_velocity = [
                    contact_velocity[0] + angular_at_contact[0],
                    contact_velocity[1] + angular_at_contact[1],
                    contact_velocity[2] + angular_at_contact[2],
                ];
                let normal_speed = dot3(relative_velocity, plane.normal);
                let mut normal_impulse = 0.0_f32;
                if normal_speed < 0.0 {
                    let angular_term = cross3(
                        world_inverse_inertia_mul(body, cross3(contact_offset, plane.normal)),
                        contact_offset,
                    );
                    let effective_mass = body.inv_mass + dot3(plane.normal, angular_term);
                    if effective_mass > 1.0e-8 {
                        let restitution = if normal_speed < -1.0 {
                            (body.restitution + plane.restitution) * 0.5
                        } else {
                            0.0
                        };
                        normal_impulse = -(1.0 + restitution) * normal_speed / effective_mass;
                        for component in 0..3 {
                            body.velocity[component] += plane.normal[component]
                                * normal_impulse * body.inv_mass;
                        }
                        let angular_impulse = world_inverse_inertia_mul(
                            body,
                            cross3(contact_offset, [
                                plane.normal[0] * normal_impulse,
                                plane.normal[1] * normal_impulse,
                                plane.normal[2] * normal_impulse,
                            ]),
                        );
                        for component in 0..3 {
                            body.angular_velocity[component] += angular_impulse[component];
                        }
                    }
                }

                if normal_impulse > 0.0 {
                    let angular_at_contact = cross3(body.angular_velocity, contact_offset);
                    relative_velocity = [
                        body.velocity[0] + angular_at_contact[0],
                        body.velocity[1] + angular_at_contact[1],
                        body.velocity[2] + angular_at_contact[2],
                    ];
                    let normal_component = dot3(relative_velocity, plane.normal);
                    let tangent = [
                        relative_velocity[0] - plane.normal[0] * normal_component,
                        relative_velocity[1] - plane.normal[1] * normal_component,
                        relative_velocity[2] - plane.normal[2] * normal_component,
                    ];
                    let tangent_speed = dot3(tangent, tangent).sqrt();
                    if tangent_speed > 1.0e-6 {
                        let tangent_direction = [
                            tangent[0] / tangent_speed,
                            tangent[1] / tangent_speed,
                            tangent[2] / tangent_speed,
                        ];
                        let angular_term = cross3(
                            world_inverse_inertia_mul(body, cross3(contact_offset, tangent_direction)),
                            contact_offset,
                        );
                        let effective_mass = body.inv_mass + dot3(tangent_direction, angular_term);
                        if effective_mass > 1.0e-8 {
                            let friction = (body.friction + plane.friction).max(0.0) * 0.5;
                            let tangent_impulse = (tangent_speed / effective_mass)
                                .min(friction * normal_impulse);
                            let impulse = [
                                -tangent_direction[0] * tangent_impulse,
                                -tangent_direction[1] * tangent_impulse,
                                -tangent_direction[2] * tangent_impulse,
                            ];
                            for component in 0..3 {
                                body.velocity[component] += impulse[component] * body.inv_mass;
                            }
                            let angular_impulse = world_inverse_inertia_mul(
                                body,
                                cross3(contact_offset, impulse),
                            );
                            for component in 0..3 {
                                body.angular_velocity[component] += angular_impulse[component];
                            }
                        }
                    }
                }

                // Positional pseudo-impulse keeps the body outside the plane
                // without changing momentum. Use the same point effective
                // mass as the velocity solver so an off-centre support point
                // rotates the body instead of translating it as a whole.
                let correction = (penetration - 0.001).max(0.0) * 0.8;
                if correction > 0.0 {
                    let angular_term = cross3(
                        world_inverse_inertia_mul(
                            body,
                            cross3(contact_offset, plane.normal),
                        ),
                        contact_offset,
                    );
                    let effective_mass = body.inv_mass + dot3(plane.normal, angular_term);
                    if effective_mass > 1.0e-8 {
                        let impulse_magnitude = correction / effective_mass;
                        let impulse = [
                            plane.normal[0] * impulse_magnitude,
                            plane.normal[1] * impulse_magnitude,
                            plane.normal[2] * impulse_magnitude,
                        ];
                        for component in 0..3 {
                            body.position[component] += impulse[component] * body.inv_mass;
                        }
                        let angle = world_inverse_inertia_mul(
                            body,
                            cross3(contact_offset, impulse),
                        );
                        apply_world_rotation_delta(body, angle);
                    }
                }
            }
        }
    }

    /// Ищет первое пересечение динамического тела со статичной плоскостью
    /// внутри шага. Это CCD для геометрии, где TOI вычисляется аналитически;
    /// интегратор затем действительно делит шаг в найденной точке контакта.
    fn earliest_plane_impact(&self, dt: f32, gravity: f32) -> Option<(usize, [f32; 3], f32)> {
        if self.planes.is_empty() || dt <= 0.0 {
            return None;
        }

        let mut earliest = dt;
        let mut hit = None;
        for (index, body) in self.solver.bodies.iter().enumerate() {
            if body.is_static != 0 || body.is_asleep != 0 {
                continue;
            }
            let force = self.solver.force_accum.get(index).copied().unwrap_or([0.0; 3]);
            let acceleration = [
                force[0] * body.inv_mass,
                force[1] * body.inv_mass + gravity,
                force[2] * body.inv_mass,
            ];
            for plane in &self.planes {
                let radius = match body.shape_type {
                    shape_type::BOX => unsafe {
                        ffi::box_effective_radius(
                            body.orientation.as_ptr(), body.half_extents.as_ptr(), plane.normal.as_ptr(),
                        )
                    },
                    shape_type::CAPSULE => unsafe {
                        ffi::capsule_effective_radius(
                            body.orientation.as_ptr(), body.half_extents[0], body.radius,
                            plane.normal.as_ptr(),
                        )
                    },
                    _ => body.radius,
                };
                let rel = [
                    body.position[0] - plane.point[0],
                    body.position[1] - plane.point[1],
                    body.position[2] - plane.point[2],
                ];
                let gap = dot3(rel, plane.normal) - radius;
                if !gap.is_finite() || gap <= 1.0e-5 {
                    continue;
                }
                let normal_velocity = dot3(body.velocity, plane.normal);
                let normal_acceleration = dot3(acceleration, plane.normal);
                let torque = self.solver.torque_accum.get(index).copied().unwrap_or([0.0; 3]);
                let mut angular_acceleration = [0.0_f32; 3];
                if torque.iter().any(|value| *value != 0.0)
                    || body.angular_velocity.iter().any(|value| *value != 0.0)
                {
                    unsafe {
                        ffi::world_torque_acceleration(
                            body,
                            torque.as_ptr(),
                            angular_acceleration.as_mut_ptr(),
                        );
                    }
                }
                let angular_speed = body.angular_velocity.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt();
                let angular_accel_speed = angular_acceleration.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt();
                let rotates_support = body.shape_type != shape_type::SPHERE
                    && (angular_speed + angular_accel_speed * dt as f64) > 1.0e-8;
                if normal_velocity >= 0.0 && normal_acceleration >= 0.0 && !rotates_support {
                    continue;
                }

                // A fixed-orientation plane sweep cannot detect a thin box
                // or capsule rotating through the plane between adaptive
                // substeps. Use conservative advancement with a global
                // bound on center and support-point speed. The support
                // radius is evaluated at the same angular pose the
                // integrator reaches at each candidate time.
                if rotates_support || body.linear_damping > 0.0 {
                    let bound_radius = match body.shape_type {
                        shape_type::BOX => body.half_extents.iter()
                            .map(|value| (*value as f64).powi(2)).sum::<f64>().sqrt(),
                        shape_type::CAPSULE => body.half_extents[0] as f64 + body.radius as f64,
                        _ => body.radius as f64,
                    };
                    let linear_speed_bound = body.velocity.iter()
                        .map(|value| (*value as f64).powi(2)).sum::<f64>().sqrt()
                        + 2.0 * acceleration.iter()
                            .map(|value| (*value as f64).powi(2)).sum::<f64>().sqrt() * dt as f64;
                    let angular_speed_bound = angular_speed + 2.0 * angular_accel_speed * dt as f64;
                    let speed_bound = linear_speed_bound + bound_radius * angular_speed_bound;
                    if !speed_bound.is_finite() || speed_bound <= 1.0e-10 {
                        continue;
                    }

                    let dt64 = dt as f64;
                    let mut time = 0.0_f64;
                    let mut candidate = None;
                    // Near a grazing contact the global angular-speed bound
                    // can be much larger than the normal support-point
                    // speed. Allow enough advances to converge without
                    // replacing the conservative bound with an unsafe local
                    // estimate that could step over a short impact window.
                    for _ in 0..1024 {
                        let mut probe = *body;
                        probe.orientation = predict_orientation(
                            body, angular_acceleration.map(f64::from), time,
                        );
                        let support_radius = match probe.shape_type {
                            shape_type::BOX => unsafe {
                                ffi::box_effective_radius(
                                    probe.orientation.as_ptr(),
                                    probe.half_extents.as_ptr(),
                                    plane.normal.as_ptr(),
                                )
                            },
                            shape_type::CAPSULE => unsafe {
                                ffi::capsule_effective_radius(
                                    probe.orientation.as_ptr(),
                                    probe.half_extents[0],
                                    probe.radius,
                                    plane.normal.as_ptr(),
                                )
                            },
                            _ => probe.radius,
                        };
                        let center = linear_motion_position(
                            body.position, body.velocity, acceleration, body.linear_damping, time,
                        ).map(|value| value as f32);
                        let relative_center = [
                            center[0] - plane.point[0],
                            center[1] - plane.point[1],
                            center[2] - plane.point[2],
                        ];
                        let gap_at_time = dot3(relative_center, plane.normal) - support_radius;
                        if !gap_at_time.is_finite() {
                            break;
                        }
                        if gap_at_time <= 1.0e-5 {
                            if time > 1.0e-7 && time <= dt64 {
                                candidate = Some(time);
                            }
                            break;
                        }
                        let advance = (0.8 * gap_at_time as f64 / speed_bound).max(1.0e-9);
                        time += advance;
                        if time > dt64 {
                            break;
                        }
                    }
                    if let Some(time) = candidate {
                        if time < earliest as f64 {
                            earliest = time as f32;
                            hit = Some((index, plane.normal, earliest));
                        }
                    }
                    continue;
                }

                // With zero damping and fixed support orientation the exact
                // trajectory is ballistic: gap + vn*t + 0.5*an*t² = 0.
                let mut candidate = f64::INFINITY;
                let gap64 = gap as f64;
                let velocity64 = normal_velocity as f64;
                let acceleration64 = 0.5 * normal_acceleration as f64;
                if acceleration64.abs() < 1.0e-10 {
                    if velocity64 < 0.0 {
                        candidate = -gap64 / velocity64;
                    }
                } else {
                    let discriminant = velocity64 * velocity64 - 4.0 * acceleration64 * gap64;
                    if discriminant >= 0.0 {
                        let root = discriminant.sqrt();
                        let roots = [
                            (-velocity64 - root) / (2.0 * acceleration64),
                            (-velocity64 + root) / (2.0 * acceleration64),
                        ];
                        for t in roots {
                            if t > 1.0e-7
                                && t <= dt as f64
                                && velocity64 + 2.0 * acceleration64 * t < 0.0
                            {
                                candidate = candidate.min(t);
                            }
                        }
                    }
                }

                if candidate.is_finite() && candidate < earliest as f64 {
                    earliest = candidate as f32;
                    hit = Some((index, plane.normal, earliest));
                }
            }
        }
        hit
    }

    /// Swept sphere-sphere TOI. Candidate pairs come from swept 3D AABBs
    /// and sweep-and-prune, avoiding an O(n²) scan of the whole world.
    fn earliest_sphere_pair_impact(
        &self,
        dt: f32,
        gravity: f32,
        #[cfg(feature = "physics-profile")] metrics: &mut SphereCcdMetrics,
    ) -> Option<(usize, usize, [f32; 3], f32)> {
        if dt <= 0.0 || self.solver.bodies.len() < 2 {
            return None;
        }
        let body_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let force = self.solver.force_accum.get(index).copied().unwrap_or([0.0; 3]);
            [
                force[0] * body.inv_mass,
                force[1] * body.inv_mass + gravity,
                force[2] * body.inv_mass,
            ]
        };

        // [minX, maxX, minY, maxY, minZ, maxZ, bodyIndex]
        let dt64 = dt as f64;
        let mut sphere_count = 0usize;
        let mut min_diameter = f64::INFINITY;
        let mut max_step_sweep = 0.0_f64;
        for (index, body) in self.solver.bodies.iter().enumerate() {
            if body.shape_type != shape_type::SPHERE {
                continue;
            }
            sphere_count += 1;
            min_diameter = min_diameter.min(2.0 * body.radius as f64);
            if body.is_static == 0 && body.is_asleep == 0 {
                let acceleration = body_acceleration(index);
                let displacement: [f64; 3] = std::array::from_fn(|axis| {
                    linear_motion_sweep_extent(body.velocity[axis], acceleration[axis], dt64)
                });
                max_step_sweep = max_step_sweep.max(
                    (displacement[0] * displacement[0]
                        + displacement[1] * displacement[1]
                        + displacement[2] * displacement[2])
                        .sqrt(),
                );
            }
        }
        // При полном покое CCD не может найти новый контакт. Не сортируем
        // swept AABB в этом частом случае; даже медленное движение проверяем,
        // чтобы не терять касательные столкновения с коротким временем контакта.
        if sphere_count < 2 || max_step_sweep <= 1.0e-12 {
            return None;
        }

        let mut swept = Vec::<([f64; 6], usize)>::new();
        for (index, body) in self.solver.bodies.iter().enumerate() {
            if body.shape_type != shape_type::SPHERE {
                continue;
            }
            let acceleration = body_acceleration(index);
            let mut bounds = [0.0_f64; 6];
            for axis in 0..3 {
                let start = body.position[axis] as f64;
                let extent = linear_motion_sweep_extent(body.velocity[axis], acceleration[axis], dt64);
                let radius = body.radius as f64;
                bounds[axis * 2] = start - extent - radius;
                bounds[axis * 2 + 1] = start + extent + radius;
            }
            swept.push((bounds, index));
        }
        swept.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        if swept.len() < 2 {
            return None;
        }

        let constrained: HashSet<(usize, usize)> = self.constraints.iter()
            .filter(|record| record.data.is_broken == 0)
            .filter_map(|record| {
                let ia = *self.handle_to_index.get(&record.body_a_handle)?;
                let ib = *self.handle_to_index.get(&record.body_b_handle)?;
                Some((ia.min(ib), ia.max(ib)))
            })
            .collect();

        let mut earliest = dt64;
        let mut hit = None;
        for i in 0..swept.len() {
            let (bounds_a, ia) = swept[i];
            let body_a = &self.solver.bodies[ia];
            for &(bounds_b, ib) in swept.iter().skip(i + 1) {
                if bounds_b[0] > bounds_a[1] {
                    break;
                }
                if bounds_a[2] > bounds_b[3] || bounds_b[2] > bounds_a[3]
                    || bounds_a[4] > bounds_b[5] || bounds_b[4] > bounds_a[5]
                {
                    continue;
                }
                #[cfg(feature = "physics-profile")]
                {
                    metrics.swept_candidates += 1;
                }
                let body_b = &self.solver.bodies[ib];
                if (body_a.is_static != 0 && body_b.is_static != 0)
                    || (body_a.is_asleep != 0 && body_b.is_asleep != 0)
                    || constrained.contains(&(ia.min(ib), ia.max(ib)))
                {
                    continue;
                }

                let radius_sum = (body_a.radius + body_b.radius) as f64;
                let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                let acceleration_a = body_acceleration(ia);
                let acceleration_b = body_acceleration(ib);
                let relative_force_acceleration = [
                    acceleration_b[0] as f64 - acceleration_a[0] as f64,
                    acceleration_b[1] as f64 - acceleration_a[1] as f64,
                    acceleration_b[2] as f64 - acceleration_a[2] as f64,
                ];
                let relative_force_acceleration_length = length(relative_force_acceleration);
                let damping_a = body_a.linear_damping.max(0.0) as f64;
                let damping_b = body_b.linear_damping.max(0.0) as f64;
                let at_time = |time: f64| {
                    let position_a = linear_motion_position(
                        body_a.position, body_a.velocity, acceleration_a, body_a.linear_damping, time,
                    );
                    let position_b = linear_motion_position(
                        body_b.position, body_b.velocity, acceleration_b, body_b.linear_damping, time,
                    );
                    std::array::from_fn(|axis| position_b[axis] - position_a[axis])
                };
                let relative_position = at_time(0.0);
                let relative_velocity = [
                    body_b.velocity[0] as f64 - body_a.velocity[0] as f64,
                    body_b.velocity[1] as f64 - body_a.velocity[1] as f64,
                    body_b.velocity[2] as f64 - body_a.velocity[2] as f64,
                ];
                let initial_distance = length(relative_position);
                let initial_separation = initial_distance - radius_sum;
                if initial_separation <= 1.0e-5 {
                    let mut normal = if initial_distance > 1.0e-9 {
                        [
                            (relative_position[0] / initial_distance) as f32,
                            (relative_position[1] / initial_distance) as f32,
                            (relative_position[2] / initial_distance) as f32,
                        ]
                    } else {
                        [1.0_f32, 0.0, 0.0]
                    };
                    let closing_speed = relative_velocity[0] * normal[0] as f64
                        + relative_velocity[1] * normal[1] as f64
                        + relative_velocity[2] * normal[2] as f64;
                    if closing_speed < -1.0e-9 {
                        let distance = length(relative_position).max(1.0e-9);
                        if initial_distance > 1.0e-9 {
                            normal = [
                                (relative_position[0] / distance) as f32,
                                (relative_position[1] / distance) as f32,
                                (relative_position[2] / distance) as f32,
                            ];
                        }
                        return Some((ia, ib, normal, 0.0));
                    }
                    continue;
                }
                let relative_acceleration_bound = |velocity_a: [f64; 3], velocity_b: [f64; 3], remaining: f64| {
                    if damping_a == damping_b {
                        // Equal drag cancels common-mode velocity. Bounding
                        // the relative equation is much tighter than adding
                        // both world-space speeds, while preserving safety.
                        relative_force_acceleration_length
                            + damping_a
                                * (length(std::array::from_fn(|axis| velocity_b[axis] - velocity_a[axis]))
                                    + relative_force_acceleration_length * remaining)
                    } else {
                        relative_force_acceleration_length
                            + damping_a
                                * (length(velocity_a)
                                    + length(acceleration_a.map(f64::from)) * remaining)
                            + damping_b
                                * (length(velocity_b)
                                    + length(acceleration_b.map(f64::from)) * remaining)
                    }
                };
                let initial_radial_speed = (relative_position[0] * relative_velocity[0]
                    + relative_position[1] * relative_velocity[1]
                    + relative_position[2] * relative_velocity[2])
                    / initial_distance.max(1.0e-12);
                let initial_acceleration_bound = relative_acceleration_bound(
                    body_a.velocity.map(f64::from), body_b.velocity.map(f64::from), dt64,
                );
                if initial_radial_speed > initial_acceleration_bound * dt64 {
                    continue;
                }
                #[cfg(feature = "physics-profile")]
                {
                    metrics.advancement_candidates += 1;
                }

                // Conservative advancement bounds only the maximum possible
                // radial closing speed. The old sum of both absolute world
                // speeds was safe but extremely loose for bodies moving
                // together or sliding tangentially, causing dozens of tiny
                // iterations for pairs that could not meet this step.
                let mut time = 0.0_f64;
                let mut candidate = None;
                for _ in 0..48 {
                    #[cfg(feature = "physics-profile")]
                    {
                        metrics.advancement_iterations += 1;
                    }
                    let delta = at_time(time);
                    let distance = length(delta).max(1.0e-12);
                    let separation = distance - radius_sum;
                    if separation <= 1.0e-5 {
                        let velocity_a = linear_motion_velocity(
                            body_a.velocity, acceleration_a, body_a.linear_damping, time,
                        );
                        let velocity_b = linear_motion_velocity(
                            body_b.velocity, acceleration_b, body_b.linear_damping, time,
                        );
                        let derivative: [f64; 3] = std::array::from_fn(|axis| velocity_b[axis] - velocity_a[axis]);
                        let closing_speed = delta[0] * derivative[0]
                            + delta[1] * derivative[1]
                            + delta[2] * derivative[2];
                        if time > 1.0e-7 && closing_speed < 0.0 {
                            candidate = Some((time, delta));
                        }
                        break;
                    }
                    let remaining = dt64 - time;
                    let velocity_a = linear_motion_velocity(
                        body_a.velocity, acceleration_a, body_a.linear_damping, time,
                    );
                    let velocity_b = linear_motion_velocity(
                        body_b.velocity, acceleration_b, body_b.linear_damping, time,
                    );
                    let relative_velocity_now: [f64; 3] =
                        std::array::from_fn(|axis| velocity_b[axis] - velocity_a[axis]);
                    let radial_speed = (delta[0] * relative_velocity_now[0]
                        + delta[1] * relative_velocity_now[1]
                        + delta[2] * relative_velocity_now[2]) / distance;
                    let acceleration_bound = relative_acceleration_bound(velocity_a, velocity_b, remaining);
                    let closing_speed_bound = (acceleration_bound * remaining - radial_speed).max(0.0);
                    if !closing_speed_bound.is_finite() || closing_speed_bound <= 1.0e-9
                        || separation > closing_speed_bound * remaining
                    {
                        break;
                    }
                    let advance = (0.9 * separation / closing_speed_bound).max(1.0e-9);
                    time += advance;
                    if time > dt64 || time >= earliest {
                        break;
                    }
                }
                let Some((toi, delta)) = candidate else { continue };
                if toi >= earliest {
                    continue;
                }
                let distance = length(delta).max(1.0e-9);
                let normal = [
                    (delta[0] / distance) as f32,
                    (delta[1] / distance) as f32,
                    (delta[2] / distance) as f32,
                ];
                earliest = toi;
                hit = Some((ia, ib, normal, toi as f32));
            }
        }
        hit
    }

    /// Swept 15-axis SAT for translating/rotating OBB pairs. Conservative
    /// advancement uses the SAT separation and a bound on linear and angular
    /// point speed, so a short contact interval cannot be skipped.
    fn earliest_box_pair_impact(
        &self,
        dt: f32,
        gravity: f32,
    ) -> Option<(usize, usize, [f32; 3], f32)> {
        if dt <= 0.0 || self.solver.bodies.len() < 2 {
            return None;
        }
        let body_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let force = self.solver.force_accum.get(index).copied().unwrap_or([0.0; 3]);
            [
                force[0] * body.inv_mass,
                force[1] * body.inv_mass + gravity,
                force[2] * body.inv_mass,
            ]
        };
        let angular_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let torque = self.solver.torque_accum.get(index).copied().unwrap_or([0.0; 3]);
            let mut result = [0.0; 3];
            unsafe {
                ffi::world_torque_acceleration(body, torque.as_ptr(), result.as_mut_ptr());
            }
            result
        };
        let dt64 = dt as f64;

        // Swept oriented bounds produce a conservative candidate set. The
        // exact time of contact below comes from OBB separating axes.
        let mut swept = Vec::<([f64; 6], usize)>::new();
        for (index, body) in self.solver.bodies.iter().enumerate() {
            if body.shape_type != shape_type::BOX {
                continue;
            }
            let acceleration = body_acceleration(index);
            let angular_accel = angular_acceleration(index).map(f64::from);
            let shape_extent = ccd_swept_shape_half_extents(body, angular_accel, dt64);
            let mut bounds = [0.0_f64; 6];
            for axis in 0..3 {
                let start = body.position[axis] as f64;
                let extent = linear_motion_sweep_extent(body.velocity[axis], acceleration[axis], dt64);
                bounds[axis * 2] = start - extent - shape_extent[axis];
                bounds[axis * 2 + 1] = start + extent + shape_extent[axis];
            }
            swept.push((bounds, index));
        }
        swept.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        if swept.len() < 2 {
            return None;
        }

        let constrained: HashSet<(usize, usize)> = self.constraints.iter()
            .filter(|record| record.data.is_broken == 0)
            .filter_map(|record| {
                let ia = *self.handle_to_index.get(&record.body_a_handle)?;
                let ib = *self.handle_to_index.get(&record.body_b_handle)?;
                Some((ia.min(ib), ia.max(ib)))
            })
            .collect();
        let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();

        let mut earliest = dt64;
        let mut hit = None;
        for i in 0..swept.len() {
            let (bounds_a, ia) = swept[i];
            let a = &self.solver.bodies[ia];
            for &(bounds_b, ib) in swept.iter().skip(i + 1) {
                if bounds_b[0] > bounds_a[1] {
                    break;
                }
                if bounds_a[2] > bounds_b[3] || bounds_b[2] > bounds_a[3]
                    || bounds_a[4] > bounds_b[5] || bounds_b[4] > bounds_a[5]
                {
                    continue;
                }
                let b = &self.solver.bodies[ib];
                if (a.is_static != 0 && b.is_static != 0)
                    || (a.is_asleep != 0 && b.is_asleep != 0)
                    || constrained.contains(&(ia.min(ib), ia.max(ib)))
                {
                    continue;
                }
                let acceleration_a = body_acceleration(ia).map(f64::from);
                let acceleration_b = body_acceleration(ib).map(f64::from);
                let angular_a = angular_acceleration(ia).map(f64::from);
                let angular_b = angular_acceleration(ib).map(f64::from);
                let relative_at = |time: f64| {
                    let position_a = linear_motion_position(
                        a.position, a.velocity, acceleration_a.map(|v| v as f32), a.linear_damping, time,
                    );
                    let position_b = linear_motion_position(
                        b.position, b.velocity, acceleration_b.map(|v| v as f32), b.linear_damping, time,
                    );
                    std::array::from_fn(|axis| position_b[axis] - position_a[axis])
                };
                let axes_at = |body: &FortranRigidBody, angular_accel: [f64; 3], time: f64| {
                    let q_at = predict_orientation(body, angular_accel, time);
                    [
                        rotate_vector_by_quaternion([1.0, 0.0, 0.0], q_at),
                        rotate_vector_by_quaternion([0.0, 1.0, 0.0], q_at),
                        rotate_vector_by_quaternion([0.0, 0.0, 1.0], q_at),
                    ]
                };
                let axes_for = |aa: [[f32; 3]; 3], ab: [[f32; 3]; 3]| {
                    let mut axes = Vec::<[f32; 3]>::with_capacity(15);
                    axes.extend_from_slice(&aa);
                    axes.extend_from_slice(&ab);
                    for axis_a in aa {
                        for axis_b in ab {
                            let cross = cross3(axis_a, axis_b);
                            let length_sq = dot3(cross, cross);
                            if length_sq > 1.0e-8 {
                                let inv_length = length_sq.sqrt().recip();
                                axes.push([cross[0] * inv_length, cross[1] * inv_length, cross[2] * inv_length]);
                            }
                        }
                    }
                    axes
                };
                let separation_at = |time: f64| -> (f64, [f32; 3]) {
                    let axes_a = axes_at(a, angular_a, time);
                    let axes_b = axes_at(b, angular_b, time);
                    let axes = axes_for(axes_a, axes_b);
                    let center_delta = relative_at(time).map(|v| v as f32);
                    let mut max_gap = f64::NEG_INFINITY;
                    let mut normal = [1.0_f32, 0.0, 0.0];
                    for axis in axes {
                        let radius_a = (0..3).map(|k|
                            a.half_extents[k].abs() * dot3(axis, axes_a[k]).abs()).sum::<f32>();
                        let radius_b = (0..3).map(|k|
                            b.half_extents[k].abs() * dot3(axis, axes_b[k]).abs()).sum::<f32>();
                        let projection = dot3(center_delta, axis);
                        let gap = projection.abs() - radius_a - radius_b;
                        if gap as f64 > max_gap {
                            max_gap = gap as f64;
                            normal = if projection >= 0.0 {
                                axis
                            } else {
                                [-axis[0], -axis[1], -axis[2]]
                            };
                        }
                    }
                    (max_gap, normal)
                };

                let (initial_gap, initial_normal) = separation_at(0.0);
                if initial_gap <= 1.0e-5 {
                    // A pair that starts exactly touching and is already
                    // closing needs a zero-time CCD event. Otherwise the
                    // sweep ignores it and a fast pair can cross before the
                    // discrete contact pass sees overlap. Include angular
                    // point velocity so a rotating box is handled too.
                    {
                        let axes_a = axes_at(a, angular_a, 0.0);
                        let axes_b = axes_at(b, angular_b, 0.0);
                        let support = |body: &FortranRigidBody, axes: [[f32; 3]; 3], direction: [f32; 3]| {
                            let mut point = body.position;
                            for axis in 0..3 {
                                let sign = if dot3(axes[axis], direction) >= 0.0 { 1.0 } else { -1.0 };
                                for component in 0..3 {
                                    point[component] += axes[axis][component]
                                        * body.half_extents[axis] * sign;
                                }
                            }
                            point
                        };
                        let point_a = support(a, axes_a, initial_normal);
                        let point_b = support(b, axes_b, [-initial_normal[0], -initial_normal[1], -initial_normal[2]]);
                        let point = [
                            0.5 * (point_a[0] + point_b[0]),
                            0.5 * (point_a[1] + point_b[1]),
                            0.5 * (point_a[2] + point_b[2]),
                        ];
                        let r_a = [point[0] - a.position[0], point[1] - a.position[1], point[2] - a.position[2]];
                        let r_b = [point[0] - b.position[0], point[1] - b.position[1], point[2] - b.position[2]];
                        let angular_velocity_a = cross3(a.angular_velocity, r_a);
                        let angular_velocity_b = cross3(b.angular_velocity, r_b);
                        let velocity_a = [
                            a.velocity[0] + angular_velocity_a[0],
                            a.velocity[1] + angular_velocity_a[1],
                            a.velocity[2] + angular_velocity_a[2],
                        ];
                        let velocity_b = [
                            b.velocity[0] + angular_velocity_b[0],
                            b.velocity[1] + angular_velocity_b[1],
                            b.velocity[2] + angular_velocity_b[2],
                        ];
                        let closing_speed = dot3(
                            [velocity_b[0] - velocity_a[0], velocity_b[1] - velocity_a[1], velocity_b[2] - velocity_a[2]],
                            initial_normal,
                        );
                        if closing_speed < -1.0e-6 {
                            return Some((ia, ib, initial_normal, 0.0));
                        }
                    }
                    continue;
                }
                let radius_a = a.half_extents.iter().map(|h| (*h as f64).powi(2)).sum::<f64>().sqrt();
                let radius_b = b.half_extents.iter().map(|h| (*h as f64).powi(2)).sum::<f64>().sqrt();
                let omega_a = length(a.angular_velocity.map(f64::from)) + length(angular_a) * dt64;
                let omega_b = length(b.angular_velocity.map(f64::from)) + length(angular_b) * dt64;
                let speed_bound = relative_motion_speed_bound(
                    a, b, acceleration_a, acceleration_b, dt64,
                ) + omega_a * radius_a + omega_b * radius_b;
                if !speed_bound.is_finite() || speed_bound <= 1.0e-9 {
                    continue;
                }

                let mut time = 0.0_f64;
                let mut candidate = None;
                for _ in 0..64 {
                    let (gap, normal) = separation_at(time);
                    if gap <= 1.0e-5 {
                        if time > 1.0e-7 {
                            candidate = Some((time, normal));
                        }
                        break;
                    }
                    time += (0.8 * gap / speed_bound).max(1.0e-9);
                    if time > dt64 || time >= earliest {
                        break;
                    }
                }
                if let Some((toi, normal)) = candidate {
                    if toi < earliest {
                        earliest = toi;
                        hit = Some((ia, ib, normal, toi as f32));
                    }
                }
            }
        }
        hit
    }

    /// Conservative advancement for sphere-OBB pairs. The distance function
    /// uses the closest point on the oriented box, so unlike an enclosing
    /// sphere it cannot report a collision in empty space near a box corner.
    fn earliest_sphere_box_impact(
        &self,
        dt: f32,
        gravity: f32,
    ) -> Option<(usize, usize, [f32; 3], f32)> {
        if dt <= 0.0 || self.solver.bodies.len() < 2 {
            return None;
        }
        let body_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let force = self.solver.force_accum.get(index).copied().unwrap_or([0.0; 3]);
            [
                force[0] * body.inv_mass,
                force[1] * body.inv_mass + gravity,
                force[2] * body.inv_mass,
            ]
        };
        let angular_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let torque = self.solver.torque_accum.get(index).copied().unwrap_or([0.0; 3]);
            let mut result = [0.0; 3];
            unsafe {
                ffi::world_torque_acceleration(body, torque.as_ptr(), result.as_mut_ptr());
            }
            result
        };
        let dt64 = dt as f64;
        let mut swept = Vec::<([f64; 6], usize)>::new();
        for (index, body) in self.solver.bodies.iter().enumerate() {
            let radius = match body.shape_type {
                shape_type::SPHERE => body.radius as f64,
                shape_type::BOX => body.half_extents.iter().map(|h| (*h as f64).powi(2)).sum::<f64>().sqrt(),
                _ => continue,
            };
            let acceleration = body_acceleration(index);
            let mut bounds = [0.0_f64; 6];
            for axis in 0..3 {
                let start = body.position[axis] as f64;
                let extent = linear_motion_sweep_extent(body.velocity[axis], acceleration[axis], dt64);
                bounds[axis * 2] = start - extent - radius;
                bounds[axis * 2 + 1] = start + extent + radius;
            }
            swept.push((bounds, index));
        }
        swept.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        if swept.len() < 2 {
            return None;
        }
        let constrained: HashSet<(usize, usize)> = self.constraints.iter()
            .filter(|record| record.data.is_broken == 0)
            .filter_map(|record| {
                let ia = *self.handle_to_index.get(&record.body_a_handle)?;
                let ib = *self.handle_to_index.get(&record.body_b_handle)?;
                Some((ia.min(ib), ia.max(ib)))
            })
            .collect();
        let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();

        let mut earliest = dt64;
        let mut hit = None;
        for i in 0..swept.len() {
            let (bounds_a, ia) = swept[i];
            let a = &self.solver.bodies[ia];
            for &(bounds_b, ib) in swept.iter().skip(i + 1) {
                if bounds_b[0] > bounds_a[1] {
                    break;
                }
                let b = &self.solver.bodies[ib];
                let is_sphere_box = (a.shape_type == shape_type::SPHERE && b.shape_type == shape_type::BOX)
                    || (a.shape_type == shape_type::BOX && b.shape_type == shape_type::SPHERE);
                if !is_sphere_box
                    || bounds_a[2] > bounds_b[3] || bounds_b[2] > bounds_a[3]
                    || bounds_a[4] > bounds_b[5] || bounds_b[4] > bounds_a[5]
                    || (a.is_static != 0 && b.is_static != 0)
                    || (a.is_asleep != 0 && b.is_asleep != 0)
                    || constrained.contains(&(ia.min(ib), ia.max(ib)))
                {
                    continue;
                }

                let (box_index, sphere_index) = if a.shape_type == shape_type::BOX {
                    (ia, ib)
                } else {
                    (ib, ia)
                };
                let box_body = &self.solver.bodies[box_index];
                let sphere_body = &self.solver.bodies[sphere_index];
                let box_accel = body_acceleration(box_index).map(f64::from);
                let sphere_accel = body_acceleration(sphere_index).map(f64::from);
                let box_alpha = angular_acceleration(box_index).map(f64::from);
                let box_radius = box_body.half_extents.iter().map(|h| (*h as f64).powi(2)).sum::<f64>().sqrt();
                let relative_velocity = [
                    (sphere_body.velocity[0] - box_body.velocity[0]) as f64,
                    (sphere_body.velocity[1] - box_body.velocity[1]) as f64,
                    (sphere_body.velocity[2] - box_body.velocity[2]) as f64,
                ];
                let relative_acceleration = [
                    sphere_accel[0] - box_accel[0],
                    sphere_accel[1] - box_accel[1],
                    sphere_accel[2] - box_accel[2],
                ];
                let sphere_center_at = |time: f64| {
                    let sphere_position = linear_motion_position(
                        sphere_body.position, sphere_body.velocity, sphere_accel.map(|v| v as f32),
                        sphere_body.linear_damping, time,
                    );
                    let box_position = linear_motion_position(
                        box_body.position, box_body.velocity, box_accel.map(|v| v as f32),
                        box_body.linear_damping, time,
                    );
                    std::array::from_fn(|axis| sphere_position[axis] - box_position[axis])
                };
                let separation_at = |time: f64| -> (f64, [f32; 3]) {
                    let q = predict_orientation(box_body, box_alpha, time);
                    let local = rotate_vector_by_quaternion(
                        sphere_center_at(time).map(|v| v as f32),
                        quaternion_conjugate(q),
                    );
                    let closest = [
                        local[0].clamp(-box_body.half_extents[0], box_body.half_extents[0]),
                        local[1].clamp(-box_body.half_extents[1], box_body.half_extents[1]),
                        local[2].clamp(-box_body.half_extents[2], box_body.half_extents[2]),
                    ];
                    let delta = [local[0] - closest[0], local[1] - closest[1], local[2] - closest[2]];
                    let distance = dot3(delta, delta).sqrt();
                    let (gap, local_normal) = if distance > 1.0e-7 {
                        (distance - sphere_body.radius, [delta[0] / distance, delta[1] / distance, delta[2] / distance])
                    } else {
                        let face = [
                            box_body.half_extents[0] - local[0].abs(),
                            box_body.half_extents[1] - local[1].abs(),
                            box_body.half_extents[2] - local[2].abs(),
                        ];
                        let axis = if face[0] <= face[1] && face[0] <= face[2] { 0 }
                            else if face[1] <= face[2] { 1 } else { 2 };
                        let mut normal = [0.0; 3];
                        normal[axis] = if local[axis] < 0.0 { -1.0 } else { 1.0 };
                        (-(face[axis] + sphere_body.radius), normal)
                    };
                    let box_to_sphere = rotate_vector_by_quaternion(local_normal, q);
                    let normal = if ia == box_index {
                        box_to_sphere
                    } else {
                        [-box_to_sphere[0], -box_to_sphere[1], -box_to_sphere[2]]
                    };
                    (gap as f64, normal)
                };

                let (initial_gap, initial_normal) = separation_at(0.0);
                if initial_gap <= 1.0e-5 {
                    // Compare the actual gap a short time later, rather than
                    // relying on centre velocity. This captures angular
                    // closure and deep overlaps that are still worsening.
                    let probe_dt = dt64.min(1.0e-5);
                    if probe_dt > 0.0 && separation_at(probe_dt).0 < initial_gap {
                        return Some((ia, ib, initial_normal, 0.0));
                    }
                    continue;
                }
                let omega_bound = length(box_body.angular_velocity.map(f64::from))
                    + length(box_alpha) * dt64;
                let speed_bound = length(relative_velocity) + 2.0 * length(relative_acceleration) * dt64
                    + omega_bound * box_radius;
                if !speed_bound.is_finite() || speed_bound <= 1.0e-9 {
                    continue;
                }
                let mut time = 0.0_f64;
                let mut candidate = None;
                for _ in 0..64 {
                    let (gap, normal) = separation_at(time);
                    if gap <= 1.0e-5 {
                        if time > 1.0e-7 {
                            candidate = Some((time, normal));
                        }
                        break;
                    }
                    time += (0.8 * gap / speed_bound).max(1.0e-9);
                    if time > dt64 || time >= earliest {
                        break;
                    }
                }
                if let Some((toi, normal)) = candidate {
                    if toi < earliest {
                        earliest = toi;
                        hit = Some((ia, ib, normal, toi as f32));
                    }
                }
            }
        }
        hit
    }

    /// CCD for capsule-capsule, capsule-sphere, and capsule-OBB contacts.
    /// Distance is measured between the capsule centre segment and the other
    /// primitive, then reduced by the capsule radius, matching the narrow
    /// phase's Minkowski-sum model.
    fn earliest_capsule_pair_impact(
        &self,
        dt: f32,
        gravity: f32,
    ) -> Option<(usize, usize, [f32; 3], f32)> {
        if dt <= 0.0 || self.solver.bodies.len() < 2 {
            return None;
        }
        let body_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let force = self.solver.force_accum.get(index).copied().unwrap_or([0.0; 3]);
            [
                force[0] * body.inv_mass,
                force[1] * body.inv_mass + gravity,
                force[2] * body.inv_mass,
            ]
        };
        let angular_acceleration = |index: usize| {
            let body = &self.solver.bodies[index];
            if body.is_static != 0 || body.is_asleep != 0 {
                return [0.0; 3];
            }
            let torque = self.solver.torque_accum.get(index).copied().unwrap_or([0.0; 3]);
            let mut result = [0.0; 3];
            unsafe {
                ffi::world_torque_acceleration(body, torque.as_ptr(), result.as_mut_ptr());
            }
            result
        };
        let dt64 = dt as f64;
        let mut swept = Vec::<([f64; 6], usize)>::new();
        for (index, body) in self.solver.bodies.iter().enumerate() {
            if !matches!(body.shape_type, shape_type::SPHERE | shape_type::BOX | shape_type::CAPSULE) {
                continue;
            }
            let acceleration = body_acceleration(index);
            let angular_accel = angular_acceleration(index).map(f64::from);
            let shape_extent = ccd_swept_shape_half_extents(body, angular_accel, dt64);
            let mut bounds = [0.0_f64; 6];
            for axis in 0..3 {
                let start = body.position[axis] as f64;
                let extent = linear_motion_sweep_extent(body.velocity[axis], acceleration[axis], dt64);
                bounds[axis * 2] = start - extent - shape_extent[axis];
                bounds[axis * 2 + 1] = start + extent + shape_extent[axis];
            }
            swept.push((bounds, index));
        }
        swept.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        if swept.len() < 2 {
            return None;
        }
        let constrained: HashSet<(usize, usize)> = self.constraints.iter()
            .filter(|record| record.data.is_broken == 0)
            .filter_map(|record| {
                let ia = *self.handle_to_index.get(&record.body_a_handle)?;
                let ib = *self.handle_to_index.get(&record.body_b_handle)?;
                Some((ia.min(ib), ia.max(ib)))
            })
            .collect();
        let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();

        let mut earliest = dt64;
        let mut hit = None;
        for i in 0..swept.len() {
            let (bounds_a, ia) = swept[i];
            let a = &self.solver.bodies[ia];
            for &(bounds_b, ib) in swept.iter().skip(i + 1) {
                if bounds_b[0] > bounds_a[1] {
                    break;
                }
                let b = &self.solver.bodies[ib];
                if (a.shape_type != shape_type::CAPSULE && b.shape_type != shape_type::CAPSULE)
                    || bounds_a[2] > bounds_b[3] || bounds_b[2] > bounds_a[3]
                    || bounds_a[4] > bounds_b[5] || bounds_b[4] > bounds_a[5]
                    || (a.is_static != 0 && b.is_static != 0)
                    || (a.is_asleep != 0 && b.is_asleep != 0)
                    || constrained.contains(&(ia.min(ib), ia.max(ib)))
                {
                    continue;
                }

                let accel_a = body_acceleration(ia).map(f64::from);
                let accel_b = body_acceleration(ib).map(f64::from);
                let alpha_a = angular_acceleration(ia).map(f64::from);
                let alpha_b = angular_acceleration(ib).map(f64::from);
                let relative_velocity = [
                    (b.velocity[0] - a.velocity[0]) as f64,
                    (b.velocity[1] - a.velocity[1]) as f64,
                    (b.velocity[2] - a.velocity[2]) as f64,
                ];
                let relative_acceleration = [
                    accel_b[0] - accel_a[0],
                    accel_b[1] - accel_a[1],
                    accel_b[2] - accel_a[2],
                ];
                let orientation_at = |body: &FortranRigidBody, alpha: [f64; 3], time: f64| {
                    predict_orientation(body, alpha, time)
                };
                let position_at = |body: &FortranRigidBody, accel: [f64; 3], time: f64| {
                    linear_motion_position(
                        body.position, body.velocity, accel.map(|v| v as f32), body.linear_damping, time,
                    ).map(|v| v as f32)
                };
                let segment_at = |body: &FortranRigidBody, position: [f32; 3], q: [f32; 4]| {
                    let axis = rotate_vector_by_quaternion([0.0, 1.0, 0.0], q);
                    let h = body.half_extents[0];
                    (
                        [position[0] - axis[0] * h, position[1] - axis[1] * h, position[2] - axis[2] * h],
                        [position[0] + axis[0] * h, position[1] + axis[1] * h, position[2] + axis[2] * h],
                    )
                };

                let separation_at = |time: f64| -> (f64, [f32; 3]) {
                    let pos_a = position_at(a, accel_a, time);
                    let pos_b = position_at(b, accel_b, time);
                    let qa = orientation_at(a, alpha_a, time);
                    let qb = orientation_at(b, alpha_b, time);
                    let delta;
                    let gap;
                    if a.shape_type == shape_type::CAPSULE && b.shape_type == shape_type::CAPSULE {
                        let (a0, a1) = segment_at(a, pos_a, qa);
                        let (b0, b1) = segment_at(b, pos_b, qb);
                        let (ca, cb) = closest_points_segments3(a0, a1, b0, b1);
                        delta = [cb[0] - ca[0], cb[1] - ca[1], cb[2] - ca[2]];
                        gap = dot3(delta, delta).sqrt() - a.radius - b.radius;
                    } else if a.shape_type == shape_type::CAPSULE || b.shape_type == shape_type::CAPSULE {
                        let (cap, other, cap_pos, other_pos, cap_q, other_q, cap_is_a) = if a.shape_type == shape_type::CAPSULE {
                            (a, b, pos_a, pos_b, qa, qb, true)
                        } else {
                            (b, a, pos_b, pos_a, qb, qa, false)
                        };
                        let (p0, p1) = segment_at(cap, cap_pos, cap_q);
                        if other.shape_type == shape_type::SPHERE {
                            let closest = closest_point_on_segment3(other_pos, p0, p1);
                            let cap_to_sphere = [
                                other_pos[0] - closest[0], other_pos[1] - closest[1], other_pos[2] - closest[2],
                            ];
                            delta = if cap_is_a { cap_to_sphere } else { [-cap_to_sphere[0], -cap_to_sphere[1], -cap_to_sphere[2]] };
                            gap = dot3(cap_to_sphere, cap_to_sphere).sqrt() - cap.radius - other.radius;
                        } else {
                            // Capsule to box: minimize segment-to-OBB distance
                            // on the convex one-dimensional segment parameter.
                            let inv_q = quaternion_conjugate(other_q);
                            let distance_sq = |t: f32| {
                                let point = [
                                    p0[0] + (p1[0] - p0[0]) * t,
                                    p0[1] + (p1[1] - p0[1]) * t,
                                    p0[2] + (p1[2] - p0[2]) * t,
                                ];
                                let relative = [point[0] - other_pos[0], point[1] - other_pos[1], point[2] - other_pos[2]];
                                let local = rotate_vector_by_quaternion(relative, inv_q);
                                let closest = closest_point_on_box_local3(local, other.half_extents);
                                let diff = [local[0] - closest[0], local[1] - closest[1], local[2] - closest[2]];
                                dot3(diff, diff)
                            };
                            let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
                            for _ in 0..24 {
                                let m1 = lo + (hi - lo) / 3.0;
                                let m2 = hi - (hi - lo) / 3.0;
                                if distance_sq(m1) < distance_sq(m2) { hi = m2; } else { lo = m1; }
                            }
                            let t = (lo + hi) * 0.5;
                            let cap_point = [
                                p0[0] + (p1[0] - p0[0]) * t,
                                p0[1] + (p1[1] - p0[1]) * t,
                                p0[2] + (p1[2] - p0[2]) * t,
                            ];
                            let relative = [cap_point[0] - other_pos[0], cap_point[1] - other_pos[1], cap_point[2] - other_pos[2]];
                            let local = rotate_vector_by_quaternion(relative, inv_q);
                            let closest = closest_point_on_box_local3(local, other.half_extents);
                            let local_delta = [local[0] - closest[0], local[1] - closest[1], local[2] - closest[2]];
                            let distance = dot3(local_delta, local_delta).sqrt();
                            let box_to_cap_local = if distance > 1.0e-7 {
                                [local_delta[0] / distance, local_delta[1] / distance, local_delta[2] / distance]
                            } else {
                                [0.0, 1.0, 0.0]
                            };
                            let box_to_cap = rotate_vector_by_quaternion(box_to_cap_local, other_q);
                            delta = if cap_is_a { [-box_to_cap[0], -box_to_cap[1], -box_to_cap[2]] } else { box_to_cap };
                            gap = distance - cap.radius;
                        }
                    } else {
                        unreachable!("capsule CCD dispatch requires at least one capsule");
                    }
                    let distance = dot3(delta, delta).sqrt();
                    let normal = if distance > 1.0e-7 {
                        [delta[0] / distance, delta[1] / distance, delta[2] / distance]
                    } else {
                        [1.0, 0.0, 0.0]
                    };
                    (gap as f64, normal)
                };

                let (initial_gap, initial_normal) = separation_at(0.0);
                if initial_gap <= 1.0e-5 {
                    // Capsule endpoints move with body rotation. Probe the
                    // same distance function so a rotating capsule or a
                    // worsening overlap is not judged by centre velocities.
                    let probe_dt = dt64.min(1.0e-5);
                    if probe_dt > 0.0 && separation_at(probe_dt).0 < initial_gap {
                        return Some((ia, ib, initial_normal, 0.0));
                    }
                    continue;
                }
                let bound_radius = |body: &FortranRigidBody| match body.shape_type {
                    shape_type::SPHERE => body.radius as f64,
                    shape_type::BOX => body.half_extents.iter().map(|h| (*h as f64).powi(2)).sum::<f64>().sqrt(),
                    _ => body.half_extents[0].abs() as f64 + body.radius as f64,
                };
                let omega_a = length(a.angular_velocity.map(f64::from)) + length(alpha_a) * dt64;
                let omega_b = length(b.angular_velocity.map(f64::from)) + length(alpha_b) * dt64;
                let speed_bound = length(relative_velocity) + 2.0 * length(relative_acceleration) * dt64
                    + omega_a * bound_radius(a) + omega_b * bound_radius(b);
                if !speed_bound.is_finite() || speed_bound <= 1.0e-9 {
                    continue;
                }
                let mut time = 0.0_f64;
                let mut candidate = None;
                for _ in 0..64 {
                    let (gap, normal) = separation_at(time);
                    if gap <= 1.0e-5 {
                        if time > 1.0e-7 {
                            candidate = Some((time, normal));
                        }
                        break;
                    }
                    time += (0.8 * gap / speed_bound).max(1.0e-9);
                    if time > dt64 || time >= earliest {
                        break;
                    }
                }
                if let Some((toi, normal)) = candidate {
                    if toi < earliest {
                        earliest = toi;
                        hit = Some((ia, ib, normal, toi as f32));
                    }
                }
            }
        }
        hit
    }

    fn accumulate_constraint_impulses(
        &self,
        totals: &mut HashMap<i32, ([f32; 3], [f32; 3])>,
    ) {
        for (index, constraint) in self.constraints.iter().enumerate() {
            if constraint.data.is_broken != 0 {
                continue;
            }
            let handle = self.constraint_index_to_handle[index];
            let total = totals.entry(handle).or_insert(([0.0; 3], [0.0; 3]));
            for axis in 0..3 {
                total.0[axis] += constraint.data.linear_impulse[axis];
                total.1[axis] += constraint.data.angular_impulse[axis];
            }
        }
    }

    /// ДОБАВЛЕНО (полноценная физика — запрос луча против сцены, см.
    /// `kernels/raycast.f90`): честный raycast против ВСЕХ живых тел
    /// (сфер и коробок, с учётом текущей ориентации) и статичных
    /// плоскостей. Нормирует `direction` здесь (не в Fortran), чтобы
    /// `hit.distance` была честной метрической длиной для любого
    /// ненулевого вектора направления, переданного вызывающей стороной —
    /// игровой код не обязан помнить о нормализации сам.
    ///
    /// `exclude_body` — стабильный handle тела, которое нужно пропустить
    /// (например собственный кузов машины при raycast'е подвески вниз —
    /// иначе точка крепления колеса, лежащая на границе/внутри box-
    /// коллайдера кузова, почти всегда даёт "попадание в самого себя" на
    /// нулевой/крошечной дистанции вместо честного попадания в землю) —
    /// `None` — не исключать никого.
    fn raycast(&self, origin: [f32; 3], direction: [f32; 3], max_dist: f32, exclude_body: Option<i32>) -> RaycastHit {
        if origin.iter().chain(direction.iter()).any(|value| !value.is_finite())
            || !max_dist.is_finite() || max_dist <= 0.0
        {
            return RaycastHit::default();
        }
        let len_sq: f64 = direction.iter().map(|component| f64::from(*component).powi(2)).sum();
        let nothing_to_hit = self.solver.bodies.is_empty() && self.planes.is_empty();
        if len_sq <= 0.0 || !len_sq.is_finite() || nothing_to_hit {
            return RaycastHit::default();
        }
        let inv_len = len_sq.sqrt().recip();
        let dir = direction.map(|component| (f64::from(component) * inv_len) as f32);
        // Handle -> индекс в солвере (та же индирекция, что везде — индексы
        // двигаются при `remove_body`, handle'ы стабильны), `-1` если
        // handle не найден (тело уже удалено) ИЛИ исключение не запрошено.
        let exclude_index = exclude_body
            .and_then(|h| self.handle_to_index.get(&h))
            .map(|&idx| idx as i32)
            .unwrap_or(-1);

        // Fortran-сторона ожидает плоские массивы 3×n_planes (см. `plane_c`-
        // подобные параметры `raycast_query` в raycast.f90) — собираем их
        // здесь по требованию, а не храним `self.planes` в этом формате
        // постоянно (текущая форма — `PlaneRecord` — удобнее для
        // `resolve_plane_contacts` выше, которому плоские массивы не нужны).
        let mut plane_normals = Vec::with_capacity(self.planes.len() * 3);
        let mut plane_points = Vec::with_capacity(self.planes.len() * 3);
        for p in &self.planes {
            plane_normals.extend_from_slice(&p.normal);
            plane_points.extend_from_slice(&p.point);
        }

        let mut hit_found: i32 = 0;
        let mut hit_distance: f32 = 0.0;
        let mut hit_point = [0.0f32; 3];
        let mut hit_normal = [0.0f32; 3];
        let mut hit_index: i32 = -1;
        let mut hit_is_plane: i32 = 0;

        unsafe {
            ffi::raycast_query(
                self.solver.bodies.as_ptr(),
                self.solver.bodies.len() as i32,
                plane_normals.as_ptr(),
                plane_points.as_ptr(),
                self.planes.len() as i32,
                origin.as_ptr(),
                dir.as_ptr(),
                max_dist,
                exclude_index,
                &mut hit_found,
                &mut hit_distance,
                hit_point.as_mut_ptr(),
                hit_normal.as_mut_ptr(),
                &mut hit_index,
                &mut hit_is_plane,
            );
        }

        if hit_found == 0 {
            return RaycastHit::default();
        }

        RaycastHit {
            hit: 1,
            distance: hit_distance,
            point: hit_point,
            normal: hit_normal,
            // `hit_index` — 0-based ИНДЕКС В СОЛВЕРЕ (не handle) при
            // попадании в тело — переводим в стабильный handle тем же
            // способом, что `get_body`/`remove_body` (`index_to_handle`),
            // потому что вызывающая сторона (движок) знает тела только по
            // handle'ам, а индексы двигаются при `remove_body` (swap_remove).
            body: if hit_is_plane == 0 {
                self.index_to_handle.get(hit_index as usize).copied().unwrap_or(-1)
            } else {
                -1
            },
            plane_index: if hit_is_plane != 0 { hit_index } else { -1 },
            is_plane: hit_is_plane,
        }
    }

    fn add_body(&mut self, body: &PhysicsBody) -> i32 {
        // ИСПРАВЛЕНО (краш видеодрайвера/зависание, воспроизведено
        // пользователем — 2025 тел вместо запланированных ~150 при
        // `max_bodies: 256`): раньше эта функция НЕ проверяла лимит
        // вообще — `self.solver.bodies` (`Vec<FortranRigidBody>`) просто
        // рос без ограничений, при том что `FortranPhysics::new`
        // выделяет фиксированные Fortran-буферы РОВНО под
        // `config.max_bodies` (см. `cell_pairs: vec![0; max_bodies * 8]`
        // в ffi/mod.rs). `find_pairs_grid` (единственный broad-phase
        // путь, реально используемый из `update()` ниже) сам по себе
        // защищён — динамически ресайзит `cell_pairs`, если пар
        // оказывается больше вместимости — так что прямого
        // переполнения буфера через ЭТОТ путь не было. Но при
        // многократном превышении `max_bodies` (2025 вместо 256, почти
        // в 8 раз) broad-phase на плотной сетке тел даёт квадратично
        // больше пар/контактов КАЖДЫЙ кадр — кадр физики переставал
        // укладываться в разумное время, и Windows TDR (Timeout
        // Detection and Recovery) считал GPU зависшим и перезапускал
        // драйвер. Плюс `max_bodies` — явный, документированный
        // пользователем движка контракт (см. `PhysicsConfig`) — молчаливо
        // игнорировать его всё равно неверно, даже если бы конкретно
        // этот буфер не переполнялся.
        //
        // Теперь — честный отказ при превышении лимита: `-1` (тот же
        // код ошибки, что уже используют другие ветки `api_add_body`
        // ниже, например null instance/body), а не тихий безлимитный
        // рост.
        if self.solver.bodies.len() >= self.config.max_bodies.max(1) as usize {
            return -1;
        }

        let Some(body) = validate_physics_body(body) else {
            return -1;
        };

        let handle = self.next_handle;
        self.next_handle += 1;

        let idx = self.solver.bodies.len();
        self.solver.add_body(to_fortran_body(&body));
        self.index_to_handle.push(handle);
        self.handle_to_index.insert(handle, idx);
        handle
    }

    fn remove_body(&mut self, handle: i32) {
        let Some(idx) = self.handle_to_index.remove(&handle) else {
            return;
        };
        if self.solver.bodies.is_empty() {
            return;
        }
        let last = self.solver.bodies.len() - 1;

        self.solver.bodies.swap_remove(idx);
        self.solver.sleep_timers.swap_remove(idx);
        self.solver.force_accum.swap_remove(idx);
        self.solver.torque_accum.swap_remove(idx);

        if idx != last {
            let moved_handle = self.index_to_handle[last];
            self.index_to_handle[idx] = moved_handle;
            self.handle_to_index.insert(moved_handle, idx);
        }
        self.index_to_handle.pop();
    }

    fn get_body(&self, handle: i32) -> Option<PhysicsBody> {
        let &idx = self.handle_to_index.get(&handle)?;
        Some(to_abi_body(&self.solver.bodies[idx]))
    }

    /// См. `PhysicsAPI::apply_force`. Тихо игнорирует несуществующий
    /// handle (тот же контракт, что `remove_constraint`) — `apply_force`
    /// на уже удалённое/никогда не существовавшее тело физически ничего
    /// не значит, а не ошибка, которую стоит как-то сигнализировать через
    /// этот ABI (в нём и так нет возврата ошибки у этой группы функций).
    fn apply_force(&mut self, handle: i32, force: [f32; 3]) {
        if let Some(&idx) = self.handle_to_index.get(&handle) {
            self.solver.apply_force(idx, force);
        }
    }

    fn apply_impulse(&mut self, handle: i32, impulse: [f32; 3]) {
        if let Some(&idx) = self.handle_to_index.get(&handle) {
            self.solver.apply_impulse(idx, impulse);
        }
    }

    fn apply_torque(&mut self, handle: i32, torque: [f32; 3]) {
        if let Some(&idx) = self.handle_to_index.get(&handle) {
            self.solver.apply_torque(idx, torque);
        }
    }

    fn apply_force_at_point(&mut self, handle: i32, force: [f32; 3], world_point: [f32; 3]) {
        if let Some(&idx) = self.handle_to_index.get(&handle) {
            self.solver.apply_force_at_point(idx, force, world_point);
        }
    }

    fn set_velocity(&mut self, handle: i32, linear: [f32; 3], angular: [f32; 3]) {
        if let Some(&idx) = self.handle_to_index.get(&handle) {
            self.solver.set_velocity(idx, linear, angular);
        }
    }

    fn set_transform(&mut self, handle: i32, position: [f32; 3], orientation: [f32; 4]) {
        if let Some(&idx) = self.handle_to_index.get(&handle) {
            self.solver.set_transform(idx, position, orientation);
        }
    }

    fn bodies_count(&self) -> i32 {
        self.solver.bodies.len() as i32
    }

    /// ДОБАВЛЕНО (джойнты/constraint API): см. `ConstraintRecord` за
    /// объяснением, почему handle'ы тел хранятся отдельно от `data`.
    /// Отказывает (`-1`), если любой из `body_a`/`body_b` не существует —
    /// соединение "в никуда" не может быть создано даже временно (в
    /// отличие от тел, которые могут исчезнуть уже ПОСЛЕ создания
    /// соединения — та ситуация обрабатывается в `update`, см. там).
    ///
    /// ИСПРАВЛЕНО (код-ревью): также отказывает при `body_a == body_b`.
    /// Раньше это не проверялось, а `solver.f90` (solve_point/
    /// solve_hinge_angular/solve_fixed_angular) принимает body_a и body_b
    /// как ДВА ОТДЕЛЬНЫХ `INTENT(INOUT)` фортрановских аргумента без
    /// защиты от алиасинга — если это один и тот же элемент массива тел,
    /// правила Фортрана для алиасированных INTENT(INOUT)-аргументов
    /// нарушаются, как только один из них записывается, и результат
    /// становится неопределённым (зависит от оптимизаций компилятора)
    /// вместо чистого отказа на границе API.
    fn add_constraint(&mut self, desc: &ConstraintDesc) -> i32 {
        let vectors = [&desc.anchor_a, &desc.anchor_b, &desc.axis_a, &desc.axis_b];
        let scalars = [desc.bias, desc.break_impulse_linear, desc.break_impulse_angular];
        if vectors.iter().any(|v| v.iter().any(|x| !x.is_finite()))
            || scalars.iter().any(|x| !x.is_finite())
            || !matches!(desc.joint_type,
                joint_type::BALL | joint_type::HINGE | joint_type::FIXED | joint_type::SLIDER)
        {
            return -1;
        }
        if matches!(desc.joint_type, joint_type::HINGE | joint_type::SLIDER) {
            let axis_norm_sq = desc.axis_a.iter().map(|x| x * x).sum::<f32>();
            if !axis_norm_sq.is_finite() || axis_norm_sq <= 1.0e-12 {
                return -1;
            }
        }
        if desc.joint_type == joint_type::HINGE {
            let axis_norm_sq = desc.axis_b.iter().map(|x| x * x).sum::<f32>();
            if !axis_norm_sq.is_finite() || axis_norm_sq <= 1.0e-12 {
                return -1;
            }
        }
        if desc.body_a == desc.body_b
            || !self.handle_to_index.contains_key(&desc.body_a)
            || !self.handle_to_index.contains_key(&desc.body_b)
        {
            return -1;
        }

        let body_a_index = self.handle_to_index[&desc.body_a];
        let body_b_index = self.handle_to_index[&desc.body_b];
        let orientation_a = normalize_quaternion(self.solver.bodies[body_a_index].orientation);
        let orientation_b = normalize_quaternion(self.solver.bodies[body_b_index].orientation);
        let reference_orientation = normalize_quaternion(quaternion_multiply(
            quaternion_conjugate(orientation_a),
            orientation_b,
        ));
        let mut axis_a = desc.axis_a;
        let mut axis_b = desc.axis_b;
        if matches!(desc.joint_type, joint_type::HINGE | joint_type::SLIDER) {
            axis_a = rotate_vector_by_quaternion(desc.axis_a, quaternion_conjugate(orientation_a));
        }
        if desc.joint_type == joint_type::HINGE {
            axis_b = rotate_vector_by_quaternion(desc.axis_b, quaternion_conjugate(orientation_b));
        }

        let handle = self.next_constraint_handle;
        self.next_constraint_handle += 1;

        let idx = self.constraints.len();
        self.constraints.push(ConstraintRecord {
            body_a_handle: desc.body_a,
            body_b_handle: desc.body_b,
            data: FortranConstraint {
                // Перезаписываются реальными индексами перед каждым
                // `solve_constraints` в `update()` — значения здесь
                // никогда не читаются как индексы.
                body_a: 0,
                body_b: 0,
                joint_type: desc.joint_type,
                anchor_a: desc.anchor_a,
                anchor_b: desc.anchor_b,
                axis_a,
                axis_b,
                reference_orientation,
                bias: desc.bias,
                break_impulse_linear: desc.break_impulse_linear,
                break_impulse_angular: desc.break_impulse_angular,
                linear_impulse: [0.0; 3],
                angular_impulse: [0.0; 3],
                is_broken: 0,
            },
        });
        self.constraint_index_to_handle.push(handle);
        self.constraint_handle_to_index.insert(handle, idx);
        handle
    }

    /// Тот же swap_remove-паттерн, что и `remove_body` выше — см. его
    /// комментарий про то, почему это не портит чужие handle'ы.
    fn remove_constraint(&mut self, handle: i32) {
        let Some(idx) = self.constraint_handle_to_index.remove(&handle) else {
            return;
        };
        if self.constraints.is_empty() {
            return;
        }
        let last = self.constraints.len() - 1;

        self.constraints.swap_remove(idx);

        if idx != last {
            let moved_handle = self.constraint_index_to_handle[last];
            self.constraint_index_to_handle[idx] = moved_handle;
            self.constraint_handle_to_index.insert(moved_handle, idx);
        }
        self.constraint_index_to_handle.pop();
    }

    fn get_constraint(&self, handle: i32) -> Option<ConstraintInfo> {
        let &idx = self.constraint_handle_to_index.get(&handle)?;
        let rec = &self.constraints[idx];
        Some(ConstraintInfo {
            body_a: rec.body_a_handle,
            body_b: rec.body_b_handle,
            joint_type: rec.data.joint_type,
            is_broken: rec.data.is_broken,
            linear_impulse: rec.data.linear_impulse,
            angular_impulse: rec.data.angular_impulse,
        })
    }

    /// Переводит handle'ы тел каждого ЕЩЁ НЕ сломанного соединения в
    /// текущие индексы солвера и решает их все разом через
    /// `FortranPhysics::solve_constraints`. Вызывается из `update()`
    /// СРАЗУ после решения контактов — см. вызов ниже.
    ///
    /// Соединение, чьё тело успело исчезнуть (`remove_body` был вызван
    /// без предварительного `remove_constraint` — например, движок
    /// выгрузил чанк, не думая о соединениях внутри него), физически не
    /// может продолжать существовать — удаляется здесь же, автоматически.
    /// Это НЕ добавляется в `broken_constraints_abi`: пропавшее тело —
    /// рутинная уборка после `remove_body`, а не событие "деталь
    /// оторвалась под нагрузкой", на которое игровой код должен был бы
    /// реагировать звуком/осколками.
    fn solve_and_update_constraints(&mut self, dt: f32) {
        if self.constraints.is_empty() {
            return;
        }

        self.solver.clear_constraints();
        // Индекс в этом Vec == индекс соответствующей записи в буфере
        // `self.solver.constraints`, который сейчас будет решаться —
        // нужен, чтобы после решения скопировать результат обратно в
        // ПРАВИЛЬНУЮ запись `self.constraints` (порядок двух Vec иначе
        // мог бы разойтись, если бы часть констрейнтов пропускалась).
        let mut solved_record_indices: Vec<usize> = Vec::with_capacity(self.constraints.len());
        let mut stale_handles: Vec<i32> = Vec::new();

        for (record_idx, record) in self.constraints.iter().enumerate() {
            if record.data.is_broken != 0 {
                continue;
            }
            let ia = self.handle_to_index.get(&record.body_a_handle).copied();
            let ib = self.handle_to_index.get(&record.body_b_handle).copied();
            match (ia, ib) {
                (Some(ia), Some(ib)) => {
                    let mut c = record.data;
                    c.body_a = ia as i32;
                    c.body_b = ib as i32;
                    // Разрушение проверяется после полного внешнего шага
                    // симуляции. При внутренних подшагах сравнение с
                    // порогом каждого маленького импульса дало бы другой
                    // результат, чем сравнение с суммой импульсов кадра.
                    c.break_impulse_linear = f32::MAX;
                    c.break_impulse_angular = f32::MAX;
                    self.solver.push_constraint(c);
                    solved_record_indices.push(record_idx);
                }
                _ => stale_handles.push(self.constraint_index_to_handle[record_idx]),
            }
        }

        if !solved_record_indices.is_empty() {
            self.solver.solve_constraints(self.config.solver_iterations.max(1), dt);
            for (buffer_idx, &record_idx) in solved_record_indices.iter().enumerate() {
                let solved = self.solver.constraints[buffer_idx];
                self.constraints[record_idx].data.linear_impulse = solved.linear_impulse;
                self.constraints[record_idx].data.angular_impulse = solved.angular_impulse;
            }
        }

        for handle in stale_handles {
            self.remove_constraint(handle);
        }
    }

    fn adaptive_substep_count(&self, dt: f32, gravity: f32) -> usize {
        const MAX_SUBSTEPS: usize = 64;
        let mut min_feature = f64::INFINITY;
        let mut max_body_sweep = 0.0_f64;

        for (index, body) in self.solver.bodies.iter().enumerate() {
            let (feature, bound_radius) = match body.shape_type {
                shape_type::BOX => {
                    let min_half = body.half_extents.iter().copied().fold(f32::INFINITY, f32::min);
                    let radius = body.half_extents.iter().map(|h| (*h as f64).powi(2)).sum::<f64>().sqrt();
                    (2.0 * min_half as f64, radius)
                }
                shape_type::CAPSULE => (
                    2.0 * body.radius as f64,
                    body.half_extents[0] as f64 + body.radius as f64,
                ),
                _ => (2.0 * body.radius as f64, body.radius as f64),
            };
            if feature.is_finite() && feature > 0.0 {
                min_feature = min_feature.min(feature);
            }
            if body.is_static != 0 || body.is_asleep != 0 {
                continue;
            }

            let norm = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            let velocity = body.velocity.map(f64::from);
            let angular_velocity = body.angular_velocity.map(f64::from);
            let force = self.solver.force_accum.get(index).copied().unwrap_or([0.0; 3]);
            let acceleration = [
                force[0] as f64 * body.inv_mass as f64,
                force[1] as f64 * body.inv_mass as f64 + gravity as f64,
                force[2] as f64 * body.inv_mass as f64,
            ];
            let mut angular_acceleration = [0.0_f32; 3];
            let torque = self.solver.torque_accum.get(index).copied().unwrap_or([0.0; 3]);
            if torque.iter().any(|value| *value != 0.0)
                || body.angular_velocity.iter().any(|value| *value != 0.0)
            {
                unsafe {
                    ffi::world_torque_acceleration(
                        body,
                        torque.as_ptr(),
                        angular_acceleration.as_mut_ptr(),
                    );
                }
            }
            let dt64 = dt as f64;
            let linear_sweep = norm(velocity) * dt64 + 0.5 * norm(acceleration) * dt64 * dt64;
            let angular_sweep =
                (norm(angular_velocity) * dt64
                    + 0.5 * norm(angular_acceleration.map(f64::from)) * dt64 * dt64)
                    * bound_radius;
            let sweep = linear_sweep + angular_sweep;
            if !sweep.is_finite() {
                return MAX_SUBSTEPS;
            }
            max_body_sweep = max_body_sweep.max(sweep);
        }

        if !min_feature.is_finite() || min_feature <= 0.0 || max_body_sweep <= 0.0 {
            return 1;
        }
        // Bound relative travel by allowing two bodies to approach each
        // other. Keep each substep below half the smallest collider feature.
        let requested = (4.0 * max_body_sweep / min_feature).ceil();
        if !requested.is_finite() || requested >= MAX_SUBSTEPS as f64 {
            MAX_SUBSTEPS
        } else {
            (requested as usize).max(1)
        }
    }

    fn update(&mut self, dt: f32, gravity: f32) {
        if !dt.is_finite() || dt <= 0.0 || !gravity.is_finite() { return; }
        if self.solver.bodies.is_empty() {
            self.stats = PhysicsStats::default();
            self.contacts_abi.clear();
            self.pairs_abi.clear();
            // ДОБАВЛЕНО (джойнты/constraint API): без тел ни одно
            // соединение не может решаться (все ссылались бы на
            // несуществующие handle'ы) — очищаем список событий поломки
            // этого шага тем же способом, что и contacts_abi/pairs_abi
            // выше, вместо того чтобы оставлять в нём "протухший" список
            // с прошлого кадра, когда тела ещё существовали.
            self.broken_constraints_abi.clear();
            return;
        }

        self.broken_constraints_abi.clear();
        // Shapes cannot be added or removed during this update. Cache their
        // counts once so CCD dispatch does not rescan the entire body array
        // for each shape pairing and each time-of-impact event.
        let (sphere_count, box_count, capsule_count) = self.solver.bodies.iter().fold(
            (0usize, 0usize, 0usize),
            |(spheres, boxes, capsules), body| match body.shape_type {
                shape_type::SPHERE => (spheres + 1, boxes, capsules),
                shape_type::BOX => (spheres, boxes + 1, capsules),
                shape_type::CAPSULE => (spheres, boxes, capsules + 1),
                _ => (spheres, boxes, capsules),
            },
        );
        let substeps = self.adaptive_substep_count(dt, gravity);
        let substep_dt = dt / substeps as f32;
        let mut broad_phase_total = 0.0_f32;
        let mut narrow_phase_total = 0.0_f32;
        let mut solver_total = 0.0_f32;
        #[cfg(feature = "physics-profile")]
        let mut ccd_time = std::time::Duration::ZERO;
        #[cfg(feature = "physics-profile")]
        let mut sphere_ccd_metrics = SphereCcdMetrics::default();
        let mut constraint_impulses: HashMap<i32, ([f32; 3], [f32; 3])> =
            HashMap::with_capacity(self.constraints.len());

        for step in 0..substeps {
            let step_dt = if step + 1 == substeps {
                dt - substep_dt * (substeps - 1) as f32
            } else {
                substep_dt
            };
            let mut remaining = step_dt;
            let mut collision_events = 0;
            loop {
                // Событийный split устраняет ограничение обычного лимита
                // подшагов для быстрых ударов. Ограничиваем число событий на
                // базовый шаг, чтобы почти одновременные касания не зависали.
                #[cfg(feature = "physics-profile")]
                let ccd_start = std::time::Instant::now();
                let (plane_event, pair_event) = if collision_events < 8 {
                    let sphere_event = if sphere_count >= 2 {
                        #[cfg(feature = "physics-profile")]
                        {
                            self.earliest_sphere_pair_impact(remaining, gravity, &mut sphere_ccd_metrics)
                        }
                        #[cfg(not(feature = "physics-profile"))]
                        {
                            self.earliest_sphere_pair_impact(remaining, gravity)
                        }
                    } else {
                        None
                    };
                    let box_event = (box_count >= 2)
                        .then(|| self.earliest_box_pair_impact(remaining, gravity)).flatten();
                    let sphere_box_event = (sphere_count > 0 && box_count > 0)
                        .then(|| self.earliest_sphere_box_impact(remaining, gravity)).flatten();
                    let capsule_event = (capsule_count > 0 && self.solver.bodies.len() > 1)
                        .then(|| self.earliest_capsule_pair_impact(remaining, gravity)).flatten();
                    let pair_event = [sphere_event, box_event, sphere_box_event, capsule_event]
                        .into_iter()
                        .flatten()
                        .min_by(|a, b| a.3.total_cmp(&b.3));
                    (self.earliest_plane_impact(remaining, gravity), pair_event)
                } else {
                    (None, None)
                };
                #[cfg(feature = "physics-profile")]
                {
                    ccd_time += ccd_start.elapsed();
                }

                let pair_is_first = match (plane_event, pair_event) {
                    (Some((_, _, plane_toi)), Some((_, _, _, pair_toi))) => pair_toi < plane_toi,
                    (None, Some(_)) => true,
                    _ => false,
                };
                if pair_is_first {
                    let (body_a, body_b, normal, toi) = pair_event.expect("pair event was selected");
                    if toi > 1.0e-7 {
                        self.update_substep(toi, gravity, false);
                        broad_phase_total += self.stats.broad_phase_time_ms;
                        narrow_phase_total += self.stats.narrow_phase_time_ms;
                        solver_total += self.stats.solver_time_ms;
                        self.accumulate_constraint_impulses(&mut constraint_impulses);
                        remaining = (remaining - toi).max(0.0);
                    }

                    let (inv_mass_a, inv_mass_b) = {
                        let a = &self.solver.bodies[body_a];
                        let b = &self.solver.bodies[body_b];
                        (a.inv_mass, b.inv_mass)
                    };
                    let contact_normal = normal;
                    // TOI уже находится на границе выбранного narrow phase;
                    // небольшое смещение по нормали создаёт надёжный контакт
                    // с учётом округления координат и ориентации.
                    let overlap = 1.0e-4;
                    let inv_mass_sum = inv_mass_a + inv_mass_b;
                    if overlap > 0.0 && inv_mass_sum > 0.0 {
                        for axis in 0..3 {
                            self.solver.bodies[body_a].position[axis] +=
                                contact_normal[axis] * overlap * inv_mass_a / inv_mass_sum;
                            self.solver.bodies[body_b].position[axis] -=
                                contact_normal[axis] * overlap * inv_mass_b / inv_mass_sum;
                        }
                    }
                    collision_events += 1;

                    // A zero-time event has no positive TOI segment in which
                    // to run the discrete contact solver. After the small
                    // inward bias above, solve an epsilon-sized segment now;
                    // otherwise advancing the full remainder could still
                    // tunnel through the pair that triggered the event.
                    if toi <= 1.0e-7 && remaining > 1.0e-7 {
                        let impact_dt = 1.0e-7_f32.min(remaining);
                        self.update_substep(impact_dt, gravity, false);
                        broad_phase_total += self.stats.broad_phase_time_ms;
                        narrow_phase_total += self.stats.narrow_phase_time_ms;
                        solver_total += self.stats.solver_time_ms;
                        self.accumulate_constraint_impulses(&mut constraint_impulses);
                        remaining = (remaining - impact_dt).max(0.0);
                    }

                    if remaining <= 1.0e-7 {
                        // Нужен один контактный проход в самой точке удара,
                        // даже если до конца базового шага времени уже нет.
                        let is_last_segment = step + 1 == substeps;
                        self.update_substep(1.0e-7, gravity, is_last_segment);
                        broad_phase_total += self.stats.broad_phase_time_ms;
                        narrow_phase_total += self.stats.narrow_phase_time_ms;
                        solver_total += self.stats.solver_time_ms;
                        self.accumulate_constraint_impulses(&mut constraint_impulses);
                        break;
                    }
                    continue;
                }

                if let Some((body_index, normal, toi)) = plane_event {
                    if toi > 1.0e-7 {
                        self.update_substep(toi, gravity, false);
                        broad_phase_total += self.stats.broad_phase_time_ms;
                        narrow_phase_total += self.stats.narrow_phase_time_ms;
                        solver_total += self.stats.solver_time_ms;
                        self.accumulate_constraint_impulses(&mut constraint_impulses);
                        remaining = (remaining - toi).max(0.0);
                    }

                    // Ставим поддержку на поверхность с малым допуском внутрь,
                    // чтобы контактный солвер сразу приложил импульс. Смещение
                    // на 0.1 мм меньше positional slop и не создаёт заметного
                    // артефакта положения.
                    if let Some(body) = self.solver.bodies.get_mut(body_index) {
                        for axis in 0..3 {
                            body.position[axis] -= normal[axis] * 1.0e-4;
                        }
                    }
                    self.resolve_plane_contacts();
                    collision_events += 1;

                    if remaining <= 1.0e-7 {
                        // Событие пришлось на самый конец кадра. Всё равно
                        // завершаем учёт накопленных сил этого кадра.
                        if step + 1 == substeps {
                            self.solver.force_accum.fill([0.0; 3]);
                            self.solver.torque_accum.fill([0.0; 3]);
                        }
                        break;
                    }
                    continue;
                }

                if remaining > 0.0 {
                    let is_last_segment = step + 1 == substeps;
                    self.update_substep(remaining, gravity, is_last_segment);
                    broad_phase_total += self.stats.broad_phase_time_ms;
                    narrow_phase_total += self.stats.narrow_phase_time_ms;
                    solver_total += self.stats.solver_time_ms;
                    self.accumulate_constraint_impulses(&mut constraint_impulses);
                }
                break;
            }
        }

        for (index, record) in self.constraints.iter_mut().enumerate() {
            let handle = self.constraint_index_to_handle[index];
            let Some((linear, angular)) = constraint_impulses.get(&handle).copied() else {
                continue;
            };
            record.data.linear_impulse = linear;
            record.data.angular_impulse = angular;
            let linear_broken = record.data.break_impulse_linear > 0.0
                && linear.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt()
                    > record.data.break_impulse_linear as f64;
            let angular_broken = record.data.break_impulse_angular > 0.0
                && angular.iter().map(|v| (*v as f64).powi(2)).sum::<f64>().sqrt()
                    > record.data.break_impulse_angular as f64;
            if record.data.is_broken == 0 && (linear_broken || angular_broken) {
                record.data.is_broken = 1;
                self.broken_constraints_abi.push(handle);
            }
        }
        self.stats.broad_phase_time_ms = broad_phase_total;
        self.stats.narrow_phase_time_ms = narrow_phase_total;
        self.stats.solver_time_ms = solver_total;
        self.stats.broken_constraints_count = self
            .constraints
            .iter()
            .filter(|record| record.data.is_broken != 0)
            .count() as u32;
        #[cfg(feature = "physics-profile")]
        if self.solver.bodies.len() >= 500 {
            self.profile_frames += 1;
            self.profile_ccd_time += ccd_time;
            self.profile_sphere_ccd.swept_candidates += sphere_ccd_metrics.swept_candidates;
            self.profile_sphere_ccd.advancement_candidates += sphere_ccd_metrics.advancement_candidates;
            self.profile_sphere_ccd.advancement_iterations += sphere_ccd_metrics.advancement_iterations;
            if self.profile_frames == 30 {
                eprintln!(
                    "[physics-profile] bodies={} CCD query={:.3} ms/update; sphere candidates/update={:.0}, advance candidates/update={:.0}, advance iters/update={:.0}",
                    self.solver.bodies.len(),
                    self.profile_ccd_time.as_secs_f64() * 1_000.0 / 30.0,
                    self.profile_sphere_ccd.swept_candidates as f64 / 30.0,
                    self.profile_sphere_ccd.advancement_candidates as f64 / 30.0,
                    self.profile_sphere_ccd.advancement_iterations as f64 / 30.0,
                );
                self.profile_frames = 0;
                self.profile_ccd_time = std::time::Duration::ZERO;
                self.profile_sphere_ccd = SphereCcdMetrics::default();
            }
        }
    }

    fn update_substep(&mut self, dt: f32, gravity: f32, clear_force_accumulators: bool) {
        if !dt.is_finite() || dt <= 0.0 || !gravity.is_finite() { return; }
        if self.solver.bodies.is_empty() {
            self.stats = PhysicsStats::default();
            self.contacts_abi.clear();
            self.pairs_abi.clear();
            return;
        }

        let t0 = std::time::Instant::now();
        let raw_pairs: Vec<i32> = self.solver.find_pairs_grid().to_vec();
        let broad_phase_time_ms = t0.elapsed().as_secs_f32() * 1000.0;

        // ДОБАВЛЕНО (джойнты/constraint API, найдено
        // `examples/joint_test.rs::test_fixed_holds_against_gravity`):
        // тела, скреплённые constraint'ом, в реальных сценариях сборки
        // (болт держит деталь ВПЛОТНУЮ к кузову, колесо надето на ступицу
        // и т.п.) почти всегда физически перекрываются своими сферами
        // столкновений. Без этого исключения narrow phase честно находит
        // "проникновение" на КАЖДОМ кадре, а `resolve_contact_simple`
        // (ниже) яростно расталкивает их позиционной коррекцией — которая
        // напрямую воюет с constraint'ом, пытающимся удержать ИМЕННО эту
        // пару вместе в той же самой точке. На практике это проявлялось
        // как взрывной, нефизичный скачок положения в первые же кадры
        // после создания соединения. Стандартное решение (используется
        // практически во всех физических движках с констрейнтами) —
        // отключать контакты между телами одного и того же (не сломанного)
        // соединения; сам констрейнт — единственный источник истины об их
        // взаимном положении, пока он жив.
        //
        // Строится КАЖДЫЙ кадр (а не кэшируется) — множество активных
        // соединений обычно небольшое (десятки-сотни, не тысячи), а
        // индексы тел в солвере двигаются при `remove_body` (`swap_remove`),
        // так что кэш индексов от прошлого кадра всё равно нельзя было бы
        // использовать без пересчёта.
        let mut constrained_pairs: HashSet<(usize, usize)> = HashSet::with_capacity(self.constraints.len());
        for record in &self.constraints {
            if record.data.is_broken != 0 {
                // Сломанное соединение больше не должно подавлять контакты
                // между обломками — наоборот, именно после разрушения им
                // естественно физически столкнуться друг с другом.
                continue;
            }
            if let (Some(&ia), Some(&ib)) = (
                self.handle_to_index.get(&record.body_a_handle),
                self.handle_to_index.get(&record.body_b_handle),
            ) {
                constrained_pairs.insert((ia.min(ib), ia.max(ib)));
            }
        }

        let t1 = std::time::Instant::now();
        self.solver.clear_contacts();
        let mut internal_contacts: Vec<(usize, usize, FortranContact)> = Vec::new();
        for pair in raw_pairs.chunks_exact(2) {
            let ia = pair[0] as usize;
            let ib = pair[1] as usize;
            if ia >= self.solver.bodies.len() || ib >= self.solver.bodies.len() {
                continue;
            }
            if constrained_pairs.contains(&(ia.min(ib), ia.max(ib))) {
                continue;
            }
            // ИСПРАВЛЕНО (найдено по жалобе пользователя на просадки FPS
            // ПОСЛЕ того, как физика реально заработала): плотный опорный
            // "пол" из статических сфер (main.rs — 116 штук с нахлёстом,
            // чтобы не было щелей) взаимно ПЕРЕКРЫВАЕТСЯ соседями по
            // построению — каждая соседняя пара статичных опор физически
            // касается или проникает друг в друга. Broad phase честно
            // находит эти пары каждый кадр (они и правда близко), и без
            // этой проверки для КАЖДОЙ такой пары выполнялся полный GJK
            // (narrow_phase_gjk) и создавался контакт для solve_contacts —
            // то есть десятки-сотни contact-пар статика-статика
            // обрабатывались впустую каждый кадр: solve_contacts всё равно
            // ничего не может сделать с парой из двух тел с inv_mass=0
            // (resolve_contact_simple делит коррекцию по inv_mass, у обеих
            // total_inv_mass=0 — коррекция нулевая), но CPU на broad-phase-
            // совпадение + сам GJK-вызов + добавление в буфер контактов
            // тратится независимо от результата. Статика с статикой
            // физически никогда не должна порождать контакт для солвера —
            // пропускаем пару ДО дорогого narrow phase, а не после.
            if self.solver.bodies[ia].is_static != 0 && self.solver.bodies[ib].is_static != 0 {
                continue;
            }
            if self.solver.bodies[ia].is_asleep != 0
                && self.solver.bodies[ib].is_asleep != 0
            {
                continue;
            }
            // ИСПРАВЛЕНО (полноценная физика — box-vs-box narrow phase, см.
            // `narrow_phase_box_box` в narrow_phase.f90): раньше пара из
            // ДВУХ box-тел не давала контакта вообще (единственное box-тело
            // в сцене было кузовом машины, который с другими box-телами не
            // сталкивался) — теперь честный 15-осевой SAT-тест в Fortran,
            // тот же уровень строгости, что уже есть у sphere-sphere.
            // ИСПРАВЛЕНО (полноценная физика — box-vs-sphere перенесён в
            // Fortran, см. `narrow_phase_box_sphere` в narrow_phase.f90):
            // раньше это (и box-vs-plane в `resolve_plane_contacts` ниже)
            // было единственным местом узкой фазы, считавшимся на
            // Rust-стороне — теперь вся узкая фаза честно в Fortran, эта
            // функция только диспетчеризует по паре shape_type.
            //
            // ДОБАВЛЕНО (capsule-коллайдер): третья форма означает, что
            // "не sphere-sphere и не box-box" больше НЕ значит однозначно
            // "box-sphere" (могло бы быть capsule-что-угодно) — диспетчер
            // теперь явный `match` по обеим формам, а не цепочка if/else с
            // подразумеваемым "всё остальное".
            let sa = self.solver.bodies[ia].shape_type;
            let sb = self.solver.bodies[ib].shape_type;
            let mut contact = FortranContact::default();
            let hit = match (sa, sb) {
                (s, t) if s == shape_type::SPHERE && t == shape_type::SPHERE => unsafe {
                    ffi::narrow_phase_gjk(&self.solver.bodies[ia], &self.solver.bodies[ib], &mut contact)
                },
                (s, t) if s == shape_type::BOX && t == shape_type::BOX => unsafe {
                    ffi::narrow_phase_box_box(&self.solver.bodies[ia], &self.solver.bodies[ib], &mut contact)
                },
                (s, t)
                    if (s == shape_type::BOX && t == shape_type::SPHERE)
                        || (s == shape_type::SPHERE && t == shape_type::BOX) =>
                unsafe { ffi::narrow_phase_box_sphere(&self.solver.bodies[ia], &self.solver.bodies[ib], &mut contact) },
                (s, t) if s == shape_type::CAPSULE && t == shape_type::CAPSULE => unsafe {
                    ffi::narrow_phase_capsule_capsule(&self.solver.bodies[ia], &self.solver.bodies[ib], &mut contact)
                },
                (s, t)
                    if (s == shape_type::CAPSULE && t == shape_type::SPHERE)
                        || (s == shape_type::SPHERE && t == shape_type::CAPSULE) =>
                unsafe { ffi::narrow_phase_capsule_sphere(&self.solver.bodies[ia], &self.solver.bodies[ib], &mut contact) },
                (s, t)
                    if (s == shape_type::CAPSULE && t == shape_type::BOX)
                        || (s == shape_type::BOX && t == shape_type::CAPSULE) =>
                unsafe { ffi::narrow_phase_capsule_box(&self.solver.bodies[ia], &self.solver.bodies[ib], &mut contact) },
                _ => 0,
            };
            if hit != 0 {
                // Sleeping dynamic bodies stay in the broad phase so an
                // impact cannot pass through them. Wake them only after a
                // real narrow-phase contact, before the impulse solver runs.
                if self.solver.bodies[ia].is_asleep != 0
                    && self.solver.bodies[ia].is_static == 0
                {
                    self.solver.bodies[ia].is_asleep = 0;
                    self.solver.sleep_timers[ia] = 0.0;
                }
                if self.solver.bodies[ib].is_asleep != 0
                    && self.solver.bodies[ib].is_static == 0
                {
                    self.solver.bodies[ib].is_asleep = 0;
                    self.solver.sleep_timers[ib] = 0.0;
                }
                contact.body_a = ia as i32;
                contact.body_b = ib as i32;
                internal_contacts.push((ia, ib, contact));
                self.solver.add_contact(contact);
            }
        }
        let narrow_phase_time_ms = t1.elapsed().as_secs_f32() * 1000.0;

        let t2 = std::time::Instant::now();
        if !self.solver.contacts.is_empty() {
            self.solver.solve_contacts_vectorized(self.config.solver_iterations.max(1), dt);
        }

        // ДОБАВЛЕНО (джойнты/constraint API): решается ПОСЛЕ контактов
        // (соединение не должно "спорить" с ещё не разрешённым
        // проникновением тел) и ДО batch_integrate — joints корректируют
        // линейную/угловую СКОРОСТЬ, а не позицию напрямую, поэтому
        // должны успеть отработать до того, как эта скорость будет
        // проинтегрирована в положение/ориентацию тела этим кадром (см.
        // solve_point/solve_hinge_angular/solve_fixed_angular в
        // `solver.f90` — все три пишут только `velocity`/
        // `angular_velocity`, а не `position`/`orientation` напрямую).
        self.solve_and_update_constraints(dt);

        // ДОБАВЛЕНО (код-ревью — статичный коллайдер-плоскость): та же
        // позиция в пайплайне, что и констрейнты выше — после контактов
        // тел друг с другом, до интеграции, чтобы `batch_integrate`
        // сразу использовал уже скорректированную (не "проваливающуюся"
        // сквозь пол) скорость/позицию.
        self.resolve_plane_contacts();

        // `FortranPhysics::batch_integrate` is deliberately serial below
        // 512 bodies to avoid thread startup overhead. Do not query Windows
        // for the processor count in that common path: the result cannot
        // affect the integration strategy and the OS query was showing up
        // in the per-frame solver time as a sporadic multi-millisecond cost.
        const PARALLEL_INTEGRATE_THRESHOLD: usize = 512;
        let num_threads = if self.solver.bodies.len() < PARALLEL_INTEGRATE_THRESHOLD {
            1
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(8)
        };
        self.solver.batch_integrate(dt, gravity, num_threads, clear_force_accumulators);

        self.solver.update_sleep_state(dt, 0.01, 0.5);
        let solver_time_ms = t2.elapsed().as_secs_f32() * 1000.0;

        self.contacts_abi.clear();
        for (ia, ib, c) in &internal_contacts {
            self.contacts_abi.push(PhysicsContact {
                body_a: self.index_to_handle.get(*ia).copied().unwrap_or(-1),
                body_b: self.index_to_handle.get(*ib).copied().unwrap_or(-1),
                normal: c.normal,
                penetration: c.penetration,
                point: c.point,
            });
        }

        self.pairs_abi.clear();
        for pair in raw_pairs.chunks_exact(2) {
            let ia = pair[0] as usize;
            let ib = pair[1] as usize;
            self.pairs_abi.push(self.index_to_handle.get(ia).copied().unwrap_or(-1));
            self.pairs_abi.push(self.index_to_handle.get(ib).copied().unwrap_or(-1));
        }

        let active = self
            .solver
            .bodies
            .iter()
            .filter(|b| b.is_asleep == 0 && b.is_static == 0)
            .count() as u32;

        let broken_count = self.constraints.iter().filter(|r| r.data.is_broken != 0).count() as u32;

        self.stats = PhysicsStats {
            bodies_count: self.solver.bodies.len() as u32,
            active_bodies: active,
            contacts_count: self.contacts_abi.len() as u32,
            pairs_count: (raw_pairs.len() / 2) as u32,
            broad_phase_time_ms,
            narrow_phase_time_ms,
            solver_time_ms,
            constraints_count: self.constraints.len() as u32,
            broken_constraints_count: broken_count,
        };
    }
}

// =====================================================================
// C ABI — экспортируемые функции плагина
// =====================================================================

struct PhysicsInstance {
    state: Mutex<PhysicsState>,
}

/// Atomically advances the thermal state and its associated dynamic body.
/// Returns 2 when all mass was consumed and the physics body was removed.
/// The caller remains responsible for removing its scene object and light.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_body(
    instance: *mut c_void, id: i32, thermal: *mut ThermalState,
    params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput,
) -> i32 {
    inertial_step_thermal_body_v2(instance, id, thermal, params, environment, dt, output,
        std::ptr::null(), std::ptr::null_mut())
}

/// Version 2 adds optional phase-change mass loss while updating the body
/// and inertia under the same lock. Null ablation disables this feature.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_body_v2(
    instance: *mut c_void, id: i32, thermal: *mut ThermalState,
    params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput, ablation: *const AblationParams,
    ablation_output: *mut AblationOutput,
) -> i32 {
    let radiative_temperature = if environment.is_null() { f32::NAN } else { (*environment).air_temperature };
    let surface_area = if params.is_null() { f32::NAN } else { (*params).area };
    inertial_step_thermal_body_v3(instance, id, thermal, params, environment, dt, output,
        ablation, ablation_output, radiative_temperature, surface_area)
}

/// Version 3 separates air temperature (convection) from radiative background.
/// Older thermal exports retain their original layout and use air temperature
/// for both terms.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_body_v3(
    instance: *mut c_void, id: i32, thermal: *mut ThermalState,
    params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput, ablation: *const AblationParams,
    ablation_output: *mut AblationOutput, radiative_temperature: f32, surface_area: f32,
) -> i32 {
    if instance.is_null() || thermal.is_null() || output.is_null() { return 0; }
    if !radiative_temperature.is_finite() || radiative_temperature < 1.0
        || !surface_area.is_finite() || surface_area < 0.0 { return 0; }
    if !ablation.is_null() {
        let p = &*ablation;
        if ablation_output.is_null() || !p.phase_temperature.is_finite() || p.phase_temperature < 1.0
            || !p.latent_heat.is_finite() || p.latent_heat <= 0.0 { return 0; }
    }
    let inst = &*(instance as *const PhysicsInstance);
    let Ok(mut world) = inst.state.lock() else { return 0; };
    let Some(&idx) = world.handle_to_index.get(&id) else { return 0; };
    let body = &world.solver.bodies[idx];
    let is_static = body.is_static != 0;
    if !is_static && (!body.mass.is_finite() || body.mass <= 0.0) { return 0; }
    let mut next = *thermal;
    if !is_static && (next.mass - body.mass).abs() > 1.0e-4 * body.mass.max(1.0) { return 0; }
    let mut result = ThermalOutput::default();
    if inertial_step_thermal_impl(&mut next, params, environment, dt, &mut result,
        Some((radiative_temperature, surface_area)), 0.0, None) == 0 { return 0; }
    let mut ablation_result = AblationOutput::default();
    if !ablation.is_null() && dt > 0.0 && next.mass > 0.0 {
        let before_ablation = next.mass;
        if inertial_ablate(&mut next, (*params).heat_capacity, ablation, &mut ablation_result) == 0 { return 0; }
        for value in &mut result.drag_force { *value *= next.mass / before_ablation; }
    }
    if next.mass > 0.0 {
        if !is_static {
            if next.mass != body.mass { ffi::inertial_update_body_mass(&mut world.solver.bodies[idx], next.mass); }
            if dt > 0.0 { world.solver.apply_force(idx, result.drag_force); }
        }
    } else {
        world.remove_body(id);
    }
    *thermal = next;
    *output = result;
    if !ablation_output.is_null() { *ablation_output = ablation_result; }
    if next.mass <= 0.0 { 2 } else { 1 }
}

/// Synchronize a dynamic collider's mass with an attached thermal material
/// after a phase-transfer step. The caller must update its ThermalState in
/// the same operation; static or missing bodies are rejected.
#[no_mangle]
pub extern "C" fn inertial_set_body_mass(instance: *mut c_void, id: i32, new_mass: f32) -> i32 {
    if instance.is_null() || !new_mass.is_finite() || new_mass <= 0.0 {
        return 0;
    }
    unsafe {
        let instance = &*(instance as *const PhysicsInstance);
        let Ok(mut world) = instance.state.lock() else {
            return 0;
        };
        let Some(&index) = world.handle_to_index.get(&id) else {
            return 0;
        };
        let Some(body) = world.solver.bodies.get_mut(index) else {
            return 0;
        };
        if body.is_static != 0 {
            return 0;
        }
        ffi::inertial_update_body_mass(body, new_mass);
        body.is_asleep = 0;
        world.solver.sleep_timers[index] = 0.0;
    }
    1
}

/// Version 4 also accepts an external heat source in watts. Source energy is
/// integrated with the material's other thermal inputs during each substep.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_body_v4(
    instance: *mut c_void, id: i32, thermal: *mut ThermalState,
    params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput, ablation: *const AblationParams,
    ablation_output: *mut AblationOutput, radiative_temperature: f32,
    surface_area: f32, external_heat_power_w: f32,
) -> i32 {
    if instance.is_null() || thermal.is_null() || output.is_null()
        || !radiative_temperature.is_finite() || radiative_temperature < 1.0
        || !surface_area.is_finite() || surface_area < 0.0
        || !external_heat_power_w.is_finite() || external_heat_power_w < 0.0 { return 0; }
    if !ablation.is_null() {
        let p = &*ablation;
        if ablation_output.is_null() || !p.phase_temperature.is_finite() || p.phase_temperature < 1.0
            || !p.latent_heat.is_finite() || p.latent_heat <= 0.0 { return 0; }
    }
    let inst = &*(instance as *const PhysicsInstance);
    let Ok(mut world) = inst.state.lock() else { return 0; };
    let Some(&idx) = world.handle_to_index.get(&id) else { return 0; };
    let body = &world.solver.bodies[idx];
    let is_static = body.is_static != 0;
    if !is_static && (!body.mass.is_finite() || body.mass <= 0.0) { return 0; }
    let mut next = *thermal;
    if !is_static && (next.mass - body.mass).abs() > 1.0e-4 * body.mass.max(1.0) { return 0; }
    let mut result = ThermalOutput::default();
    if inertial_step_thermal_impl(&mut next, params, environment, dt, &mut result,
        Some((radiative_temperature, surface_area)), external_heat_power_w, None) == 0 { return 0; }
    let mut ablation_result = AblationOutput::default();
    if !ablation.is_null() && dt > 0.0 && next.mass > 0.0 {
        let before_ablation = next.mass;
        if inertial_ablate(&mut next, (*params).heat_capacity, ablation, &mut ablation_result) == 0 { return 0; }
        for value in &mut result.drag_force { *value *= next.mass / before_ablation; }
    }
    if next.mass > 0.0 {
        if !is_static {
            if next.mass != body.mass { ffi::inertial_update_body_mass(&mut world.solver.bodies[idx], next.mass); }
            if dt > 0.0 { world.solver.apply_force(idx, result.drag_force); }
        }
    } else {
        world.remove_body(id);
    }
    *thermal = next;
    *output = result;
    if !ablation_output.is_null() { *ablation_output = ablation_result; }
    if next.mass <= 0.0 { 2 } else { 1 }
}

/// Version 5 evaluates a normalized Arrhenius burn rate at each thermal
/// substep without changing the established ThermalParams C layout.
#[no_mangle]
pub unsafe extern "C" fn inertial_step_thermal_body_v5(
    instance: *mut c_void, id: i32, thermal: *mut ThermalState,
    params: *const ThermalParams, environment: *const ThermalEnvironment,
    dt: f32, output: *mut ThermalOutput, ablation: *const AblationParams,
    ablation_output: *mut AblationOutput, radiative_temperature: f32,
    surface_area: f32, external_heat_power_w: f32,
    activation_energy_j_per_mol: f32, reference_temperature: f32,
) -> i32 {
    if instance.is_null() || thermal.is_null() || params.is_null() || output.is_null()
        || !radiative_temperature.is_finite() || radiative_temperature < 1.0
        || !surface_area.is_finite() || surface_area < 0.0
        || !external_heat_power_w.is_finite() || external_heat_power_w < 0.0
        || !activation_energy_j_per_mol.is_finite() || activation_energy_j_per_mol < 0.0
        || !reference_temperature.is_finite() || reference_temperature < 1.0 { return 0; }
    if !ablation.is_null() {
        let p = &*ablation;
        if ablation_output.is_null() || !p.phase_temperature.is_finite() || p.phase_temperature < 1.0
            || !p.latent_heat.is_finite() || p.latent_heat <= 0.0 { return 0; }
    }
    let inst = &*(instance as *const PhysicsInstance);
    let Ok(mut world) = inst.state.lock() else { return 0; };
    let Some(&idx) = world.handle_to_index.get(&id) else { return 0; };
    let body = &world.solver.bodies[idx];
    let is_static = body.is_static != 0;
    if !is_static && (!body.mass.is_finite() || body.mass <= 0.0) { return 0; }
    let mut next = *thermal;
    if !is_static && (next.mass - body.mass).abs() > 1.0e-4 * body.mass.max(1.0) { return 0; }
    let mut result = ThermalOutput::default();
    if inertial_step_thermal_impl(&mut next, params, environment, dt, &mut result,
        Some((radiative_temperature, surface_area)), external_heat_power_w,
        Some((activation_energy_j_per_mol, reference_temperature))) == 0 { return 0; }
    let mut ablation_result = AblationOutput::default();
    if !ablation.is_null() && dt > 0.0 && next.mass > 0.0 {
        let before_ablation = next.mass;
        if inertial_ablate(&mut next, (*params).heat_capacity, ablation, &mut ablation_result) == 0 { return 0; }
        for value in &mut result.drag_force { *value *= next.mass / before_ablation; }
    }
    if next.mass > 0.0 {
        if !is_static {
            if next.mass != body.mass { ffi::inertial_update_body_mass(&mut world.solver.bodies[idx], next.mass); }
            if dt > 0.0 { world.solver.apply_force(idx, result.drag_force); }
        }
    } else {
        world.remove_body(id);
    }
    *thermal = next;
    *output = result;
    if !ablation_output.is_null() { *ablation_output = ablation_result; }
    if next.mass <= 0.0 { 2 } else { 1 }
}

extern "C" fn physics_init(_device_ptr: *mut c_void, config_ptr: *const c_void) -> *mut c_void {
    let config = if config_ptr.is_null() {
        eprintln!("[INERTIAL] WARNING: init called with null config_ptr, using defaults");
        PhysicsConfig {
            max_bodies: 1000,
            world_size: 100.0,
            cell_size: 4.0,
            solver_iterations: 8,
            use_simd: 1,
        }
    } else {
        unsafe { *(config_ptr as *const PhysicsConfig) }
    };

    let instance = Box::new(PhysicsInstance {
        state: Mutex::new(PhysicsState::new(config)),
    });
    Box::into_raw(instance) as *mut c_void
}

extern "C" fn physics_shutdown(instance: *mut c_void) {
    if instance.is_null() {
        return;
    }
    unsafe {
        drop(Box::from_raw(instance as *mut PhysicsInstance));
    }
}

extern "C" fn physics_plugin_update(instance: *mut c_void, dt: f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    if let Ok(mut state) = inst.state.lock() {
        state.update(dt, -9.81);
    }
}

extern "C" fn physics_get_physics_api(_instance: *mut c_void) -> *const c_void {
    &PHYSICS_API as *const PhysicsAPI as *const c_void
}

extern "C" fn physics_get_light_api(_instance: *mut c_void) -> *const c_void {
    std::ptr::null()
}

extern "C" fn api_add_body(instance: *mut c_void, body: *const PhysicsBody) -> i32 {
    if instance.is_null() || body.is_null() {
        return -1;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let body = unsafe { &*body };
    match inst.state.lock() {
        Ok(mut state) => state.add_body(body),
        Err(_) => -1,
    }
}

extern "C" fn api_remove_body(instance: *mut c_void, id: i32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    if let Ok(mut state) = inst.state.lock() {
        state.remove_body(id);
    }
}

extern "C" fn api_get_body(instance: *mut c_void, id: i32) -> PhysicsBody {
    if instance.is_null() {
        return default_abi_body();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    match inst.state.lock() {
        Ok(state) => state.get_body(id).unwrap_or_else(default_abi_body),
        Err(_) => default_abi_body(),
    }
}

extern "C" fn api_get_bodies_count(instance: *mut c_void) -> i32 {
    if instance.is_null() {
        return 0;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    inst.state.lock().map(|s| s.bodies_count()).unwrap_or(0)
}

extern "C" fn api_update(instance: *mut c_void, dt: f32, gravity: f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    if let Ok(mut state) = inst.state.lock() {
        state.update(dt, gravity);
    }
}

extern "C" fn api_get_contacts(instance: *mut c_void) -> *const PhysicsContact {
    if instance.is_null() {
        return std::ptr::null();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    match inst.state.lock() {
        Ok(state) => state.contacts_abi.as_ptr(),
        Err(_) => std::ptr::null(),
    }
}

extern "C" fn api_get_contacts_count(instance: *mut c_void) -> i32 {
    if instance.is_null() {
        return 0;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    inst.state.lock().map(|s| s.contacts_abi.len() as i32).unwrap_or(0)
}

extern "C" fn api_get_pairs(instance: *mut c_void) -> *const i32 {
    if instance.is_null() {
        return std::ptr::null();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    match inst.state.lock() {
        Ok(state) => state.pairs_abi.as_ptr(),
        Err(_) => std::ptr::null(),
    }
}

extern "C" fn api_get_pairs_count(instance: *mut c_void) -> i32 {
    if instance.is_null() {
        return 0;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    inst.state.lock().map(|s| (s.pairs_abi.len() / 2) as i32).unwrap_or(0)
}

extern "C" fn api_get_stats(instance: *mut c_void) -> PhysicsStats {
    if instance.is_null() {
        return PhysicsStats::default();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    inst.state.lock().map(|s| s.stats).unwrap_or_default()
}

// ДОБАВЛЕНО (джойнты/constraint API): те же null-проверки и
// lock()-паттерн, что и у всех остальных `api_*` выше.

extern "C" fn api_add_constraint(instance: *mut c_void, desc: *const ConstraintDesc) -> i32 {
    if instance.is_null() || desc.is_null() {
        return -1;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let desc = unsafe { &*desc };
    match inst.state.lock() {
        Ok(mut state) => state.add_constraint(desc),
        Err(_) => -1,
    }
}

extern "C" fn api_remove_constraint(instance: *mut c_void, id: i32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    if let Ok(mut state) = inst.state.lock() {
        state.remove_constraint(id);
    }
}

extern "C" fn api_get_constraint(instance: *mut c_void, id: i32) -> ConstraintInfo {
    if instance.is_null() {
        return default_constraint_info();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    match inst.state.lock() {
        Ok(state) => state.get_constraint(id).unwrap_or_else(default_constraint_info),
        Err(_) => default_constraint_info(),
    }
}

extern "C" fn api_get_broken_constraints(instance: *mut c_void, count_out: *mut i32) -> *const i32 {
    if instance.is_null() {
        if !count_out.is_null() {
            unsafe { *count_out = 0 };
        }
        return std::ptr::null();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    match inst.state.lock() {
        // ИСПРАВЛЕНО (код-ревью): count читается из ТОГО ЖЕ `state`, под
        // тем же локом, что и указатель — см. комментарий у поля
        // `get_broken_constraints` в `PhysicsAPI` про гонку, которую это
        // устраняет.
        Ok(state) => {
            if !count_out.is_null() {
                unsafe { *count_out = state.broken_constraints_abi.len() as i32 };
            }
            state.broken_constraints_abi.as_ptr()
        }
        Err(_) => {
            if !count_out.is_null() {
                unsafe { *count_out = 0 };
            }
            std::ptr::null()
        }
    }
}

extern "C" fn api_get_broken_constraints_count(instance: *mut c_void) -> i32 {
    if instance.is_null() {
        return 0;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    inst.state.lock().map(|s| s.broken_constraints_abi.len() as i32).unwrap_or(0)
}

/// Читает 3 float из сырого указателя — тот же паттерн разыменования
/// массива через границу ABI, что уже используют `LightAPI::cull`
/// (`camera_pos: *const f32`) и `ConstraintDesc`/`add_constraint` для
/// `anchor_a`/`axis_a` и т.п. Null-указатель — no-op (нулевой вектор),
/// вызывающая сторона в этом случае ничего не поменяет, но и не крашнёт
/// процесс.
unsafe fn read_vec3(p: *const f32) -> [f32; 3] {
    if p.is_null() {
        return [0.0; 3];
    }
    unsafe { [*p, *p.add(1), *p.add(2)] }
}

unsafe fn read_vec4(p: *const f32) -> [f32; 4] {
    if p.is_null() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    unsafe { [*p, *p.add(1), *p.add(2), *p.add(3)] }
}

extern "C" fn api_apply_force(instance: *mut c_void, id: i32, force: *const f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let force = unsafe { read_vec3(force) };
    if let Ok(mut state) = inst.state.lock() {
        state.apply_force(id, force);
    }
}

extern "C" fn api_apply_impulse(instance: *mut c_void, id: i32, impulse: *const f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let impulse = unsafe { read_vec3(impulse) };
    if let Ok(mut state) = inst.state.lock() {
        state.apply_impulse(id, impulse);
    }
}

extern "C" fn api_apply_torque(instance: *mut c_void, id: i32, torque: *const f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let torque = unsafe { read_vec3(torque) };
    if let Ok(mut state) = inst.state.lock() {
        state.apply_torque(id, torque);
    }
}

extern "C" fn api_apply_force_at_point(instance: *mut c_void, id: i32, force: *const f32, world_point: *const f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let force = unsafe { read_vec3(force) };
    let world_point = unsafe { read_vec3(world_point) };
    if let Ok(mut state) = inst.state.lock() {
        state.apply_force_at_point(id, force, world_point);
    }
}

extern "C" fn api_set_velocity(instance: *mut c_void, id: i32, linear: *const f32, angular: *const f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let linear = unsafe { read_vec3(linear) };
    let angular = unsafe { read_vec3(angular) };
    if let Ok(mut state) = inst.state.lock() {
        state.set_velocity(id, linear, angular);
    }
}

extern "C" fn api_set_transform(instance: *mut c_void, id: i32, position: *const f32, orientation: *const f32) {
    if instance.is_null() {
        return;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let position = unsafe { read_vec3(position) };
    let orientation = unsafe { read_vec4(orientation) };
    if let Ok(mut state) = inst.state.lock() {
        state.set_transform(id, position, orientation);
    }
}

extern "C" fn api_add_plane(instance: *mut c_void, desc: *const PlaneDesc) -> i32 {
    if instance.is_null() || desc.is_null() {
        return -1;
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let desc = unsafe { &*desc };
    match inst.state.lock() {
        Ok(mut state) => state.add_plane(desc),
        Err(_) => -1,
    }
}

extern "C" fn api_raycast(instance: *mut c_void, origin: *const f32, direction: *const f32, max_dist: f32, exclude_body: i32) -> RaycastHit {
    if instance.is_null() || origin.is_null() || direction.is_null() {
        return RaycastHit::default();
    }
    let inst = unsafe { &*(instance as *const PhysicsInstance) };
    let origin = unsafe { read_vec3(origin) };
    let direction = unsafe { read_vec3(direction) };
    let exclude_body = if exclude_body >= 0 { Some(exclude_body) } else { None };
    match inst.state.lock() {
        Ok(state) => state.raycast(origin, direction, max_dist, exclude_body),
        Err(_) => RaycastHit::default(),
    }
}

static PHYSICS_API: PhysicsAPI = PhysicsAPI {
    add_body: api_add_body,
    remove_body: api_remove_body,
    get_body: api_get_body,
    get_bodies_count: api_get_bodies_count,
    update: api_update,
    get_contacts: api_get_contacts,
    get_contacts_count: api_get_contacts_count,
    get_pairs: api_get_pairs,
    get_pairs_count: api_get_pairs_count,
    get_stats: api_get_stats,
    add_constraint: api_add_constraint,
    remove_constraint: api_remove_constraint,
    get_constraint: api_get_constraint,
    get_broken_constraints: api_get_broken_constraints,
    get_broken_constraints_count: api_get_broken_constraints_count,
    apply_force: api_apply_force,
    apply_impulse: api_apply_impulse,
    set_velocity: api_set_velocity,
    set_transform: api_set_transform,
    add_plane: api_add_plane,
    apply_torque: api_apply_torque,
    apply_force_at_point: api_apply_force_at_point,
    raycast: api_raycast,
};

#[no_mangle]
pub extern "C" fn get_plugin_api() -> PluginAPI {
    PluginAPI {
        version: PLUGIN_API_VERSION,
        plugin_type: PluginType::Physics,
        name: PLUGIN_NAME.as_ptr() as *const c_char,
        init: physics_init,
        shutdown: physics_shutdown,
        update: physics_plugin_update,
        get_physics_api: physics_get_physics_api,
        get_light_api: physics_get_light_api,
    }
}

// ДОБАВЛЕНО (разрушения при ударе): шаг деформируемого тела на Fortran. Отдельно от
// таблицы PhysicsAPI: это не твёрдые тела мира, а расчёт одного удара, и другие игры
// его не касаются. Адрес берёт alkash3d_rs::softbody_kernels, сигнатура — softbody.f90.
extern "C" {
    fn softbody_step();
}

#[no_mangle]
pub extern "C" fn inertial_softbody_step() -> *const std::ffi::c_void {
    softbody_step as *const std::ffi::c_void
}

/// Делает один физический шаг газоразрядной лампы в Fortran. Экспорт отдельный,
/// чтобы старый PhysicsAPI не менял размер и уже собранные игры не ломались.
fn valid_discharge_params(p: &DischargeLampParams) -> bool {
    [p.supply_voltage, p.nominal_current, p.gas_pressure, p.volume_l, p.ambient_temperature,
        p.thermal_mass, p.cooling_rate, p.ballast_response, p.ignition_field,
        p.restrike_seconds, p.visible_efficiency, p.flicker_strength]
        .iter().all(|v| v.is_finite())
        && p.supply_voltage >= 0.0 && p.nominal_current >= 0.0
        && p.gas_pressure > 0.0 && p.volume_l > 0.0 && p.ambient_temperature >= 1.0
        && p.thermal_mass > 0.0 && p.cooling_rate >= 0.0 && p.ballast_response >= 0.0
        && p.ignition_field >= 0.0 && p.restrike_seconds >= 0.0
        && (0.0..=1.0).contains(&p.visible_efficiency)
        && (0.0..=1.0).contains(&p.flicker_strength)
        && p.line_rgb.iter().all(|v| v.is_finite() && *v >= 0.0)
}

fn valid_discharge_params_v2(p: &DischargeLampParamsV2) -> bool {
    valid_discharge_params(&p.base) && p.arc_voltage.is_finite() && p.arc_voltage > 0.0
        && p.ballast_efficiency.is_finite() && (0.0..=1.0).contains(&p.ballast_efficiency)
        && p.ballast_efficiency > 0.0
}

fn valid_discharge_state(s: &DischargeLampState) -> bool {
    (s.powered == 0 || s.powered == 1) && (s.ignited == 0 || s.ignited == 1)
        && s.electron_density.is_finite() && (0.0..=1.0).contains(&s.electron_density)
        && s.excitation.iter().all(|v| v.is_finite() && *v >= 0.0)
        && s.gas_temperature.is_finite() && s.gas_temperature >= 1.0
        && s.arc_current.is_finite() && s.arc_current >= 0.0
        && s.ballast_current.is_finite() && s.ballast_current >= 0.0
        && s.restrike_remaining.is_finite() && s.restrike_remaining >= 0.0
        && s.phase.is_finite() && (0.0..std::f32::consts::TAU).contains(&s.phase)
}

fn valid_discharge_output(o: &DischargeLampOutput) -> bool {
    o.rgb.iter().all(|v| v.is_finite() && *v >= 0.0)
        && o.line_power.iter().all(|v| v.is_finite() && *v >= 0.0)
        && [o.visible_intensity, o.radiant_power, o.electrical_power, o.arc_current,
            o.gas_temperature, o.flicker].iter().all(|v| v.is_finite())
        && o.visible_intensity >= 0.0 && o.radiant_power >= 0.0
        && o.electrical_power >= 0.0 && o.arc_current >= 0.0
        && o.gas_temperature >= 1.0 && (o.ignited == 0 || o.ignited == 1)
}

fn valid_sodium_photon_params(p: &SodiumPhotonParams) -> bool {
    p.electron_temperature_ev.is_finite()
        && (0.01..=100.0).contains(&p.electron_temperature_ev)
        && p.electron_density_m3.is_finite()
        && p.electron_density_m3 >= 0.0
        && p.sodium_density_m3.is_finite()
        && p.sodium_density_m3 >= 0.0
        && p.volume_m3.is_finite()
        && p.volume_m3 > 0.0
        && p.escape_probability.is_finite()
        && (0.0..=1.0).contains(&p.escape_probability)
}

/// Convert a caller-supplied sodium partial pressure (Pa) and gas temperature
/// (K) to neutral sodium number density (m^-3) using the ideal gas law.
/// This does not predict sodium vapour pressure or account for Na-Hg mixtures.
#[no_mangle]
pub extern "C" fn inertial_sodium_number_density_from_partial_pressure(
    partial_pressure_pa: f32,
    gas_temperature_k: f32,
    number_density_m3: *mut f32,
) -> i32 {
    if number_density_m3.is_null()
        || !partial_pressure_pa.is_finite()
        || partial_pressure_pa < 0.0
        || !gas_temperature_k.is_finite()
        || gas_temperature_k <= 0.0
    {
        return 0;
    }
    let mut density = 0.0_f32;
    let mut status = 0_i32;
    unsafe {
        ffi::inertial_sodium_number_density_kernel(
            partial_pressure_pa,
            gas_temperature_k,
            &mut density,
            &mut status,
        );
        if status != 1 || !density.is_finite() || density < 0.0 {
            return 0;
        }
        *number_density_m3 = density;
    }
    1
}

/// Pure sodium metal saturation pressure (Pa) from the Alcock correlation.
/// Valid for solid/liquid sodium from 298 to 700 K; it does not model Na-Hg
/// amalgams or extrapolate above the fitted interval.
#[no_mangle]
pub extern "C" fn inertial_sodium_saturation_pressure_pa(
    temperature_k: f32,
    pressure_pa: *mut f32,
) -> i32 {
    if pressure_pa.is_null()
        || !temperature_k.is_finite()
        || !(298.0..=700.0).contains(&temperature_k)
    {
        return 0;
    }
    let mut pressure = 0.0_f32;
    let mut status = 0_i32;
    unsafe {
        ffi::inertial_sodium_saturation_pressure_kernel(
            temperature_k,
            &mut pressure,
            &mut status,
        );
    }
    if status != 1 || !pressure.is_finite() || pressure <= 0.0 {
        return 0;
    }
    unsafe { *pressure_pa = pressure; }
    1
}

/// Evaluate a caller-provided Antoine fit whose normalized form is
/// `log10(P_sat / Pa) = A - B / (T_K + C_K)`. The fit is rejected outside
/// its declared temperature interval; this function does not select data.
#[no_mangle]
pub extern "C" fn inertial_antoine_saturation_pressure_pa(
    a: f32,
    b: f32,
    c_k: f32,
    minimum_temperature_k: f32,
    maximum_temperature_k: f32,
    temperature_k: f32,
    pressure_pa: *mut f32,
) -> i32 {
    if pressure_pa.is_null()
        || !a.is_finite()
        || !b.is_finite()
        || !c_k.is_finite()
        || !minimum_temperature_k.is_finite()
        || !maximum_temperature_k.is_finite()
        || !temperature_k.is_finite()
        || minimum_temperature_k <= 0.0
        || maximum_temperature_k <= minimum_temperature_k
        || !(minimum_temperature_k..=maximum_temperature_k).contains(&temperature_k)
        || temperature_k + c_k <= 0.0
    {
        return 0;
    }
    let mut pressure = 0.0_f32;
    let mut status = 0_i32;
    unsafe {
        ffi::inertial_antoine_saturation_pressure_kernel(
            a,
            b,
            c_k,
            minimum_temperature_k,
            maximum_temperature_k,
            temperature_k,
            &mut pressure,
            &mut status,
        );
        if status != 1 || !pressure.is_finite() || pressure <= 0.0 {
            return 0;
        }
        *pressure_pa = pressure;
    }
    1
}

/// Calculate net liquid/vapour transfer through a gas film. Positive mass
/// evaporates; negative mass condenses. The caller supplies a gas-film mass
/// transfer coefficient (m/s), which is appropriate for continuum gas-side
/// transfer models and must be calibrated or derived for the geometry/flow.
#[no_mangle]
pub extern "C" fn inertial_step_antoine_mass_transfer(
    params: *const AntoineMassTransferParams,
    liquid_temperature_k: f32,
    vapour_temperature_k: f32,
    vapour_partial_pressure_pa: f32,
    liquid_mass_kg: f32,
    vapour_mass_kg: f32,
    dt: f32,
    output: *mut AntoineMassTransferOutput,
) -> i32 {
    if params.is_null()
        || output.is_null()
        || !liquid_temperature_k.is_finite()
        || !vapour_temperature_k.is_finite()
        || !vapour_partial_pressure_pa.is_finite()
        || !liquid_mass_kg.is_finite()
        || !vapour_mass_kg.is_finite()
        || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt)
    {
        return 0;
    }
    unsafe {
        let p = &*params;
        let values = [p.a, p.b, p.c_k, p.minimum_k, p.maximum_k,
            p.molar_mass_kg_mol, p.surface_area_m2,
            p.mass_transfer_coefficient_m_s, p.latent_heat_j_kg];
        if values.iter().any(|v| !v.is_finite())
            || p.minimum_k <= 0.0
            || p.maximum_k <= p.minimum_k
            || !(p.minimum_k..=p.maximum_k).contains(&liquid_temperature_k)
            || liquid_temperature_k + p.c_k <= 0.0
            || vapour_temperature_k <= 0.0
            || vapour_partial_pressure_pa < 0.0
            || liquid_mass_kg < 0.0
            || vapour_mass_kg < 0.0
            || p.molar_mass_kg_mol <= 0.0
            || p.surface_area_m2 < 0.0
            || p.mass_transfer_coefficient_m_s < 0.0
            || p.latent_heat_j_kg < 0.0
        {
            return 0;
        }
        let mut result = AntoineMassTransferOutput::default();
        let mut status = 0;
        ffi::inertial_antoine_mass_transfer_kernel(
            p,
            liquid_temperature_k,
            vapour_temperature_k,
            vapour_partial_pressure_pa,
            liquid_mass_kg,
            vapour_mass_kg,
            dt,
            &mut result,
            &mut status,
        );
        if status != 1
            || !result.saturation_pressure_pa.is_finite()
            || result.saturation_pressure_pa <= 0.0
            || !result.transferred_mass_kg.is_finite()
            || result.transferred_mass_kg > liquid_mass_kg
            || result.transferred_mass_kg < -vapour_mass_kg
            || !result.latent_energy_j.is_finite()
        {
            return 0;
        }
        *output = result;
    }
    1
}

/// Spalding-corrected binary gas-film transfer. The legacy linear transfer
/// export remains available; this variant additionally requires total gas
/// pressure and the carrier-gas molar mass. It rejects boiling conditions.
#[no_mangle]
pub extern "C" fn inertial_step_antoine_mass_transfer_stefan(
    params: *const AntoineMassTransferStefanParams,
    liquid_temperature_k: f32,
    vapour_temperature_k: f32,
    vapour_partial_pressure_pa: f32,
    liquid_mass_kg: f32,
    vapour_mass_kg: f32,
    dt: f32,
    output: *mut AntoineMassTransferOutput,
) -> i32 {
    if params.is_null() || output.is_null()
        || !liquid_temperature_k.is_finite() || !vapour_temperature_k.is_finite()
        || !vapour_partial_pressure_pa.is_finite() || !liquid_mass_kg.is_finite()
        || !vapour_mass_kg.is_finite() || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt)
    {
        return 0;
    }
    unsafe {
        let p = &*params;
        let b = &p.base;
        let values = [b.a, b.b, b.c_k, b.minimum_k, b.maximum_k,
            b.molar_mass_kg_mol, b.surface_area_m2,
            b.mass_transfer_coefficient_m_s, b.latent_heat_j_kg,
            p.total_pressure_pa, p.carrier_molar_mass_kg_mol];
        if values.iter().any(|v| !v.is_finite())
            || b.minimum_k <= 0.0 || b.maximum_k <= b.minimum_k
            || !(b.minimum_k..=b.maximum_k).contains(&liquid_temperature_k)
            || liquid_temperature_k + b.c_k <= 0.0 || vapour_temperature_k <= 0.0
            || vapour_partial_pressure_pa < 0.0 || liquid_mass_kg < 0.0 || vapour_mass_kg < 0.0
            || b.molar_mass_kg_mol <= 0.0 || b.surface_area_m2 < 0.0
            || b.mass_transfer_coefficient_m_s < 0.0 || b.latent_heat_j_kg < 0.0
            || p.total_pressure_pa <= 0.0
            || vapour_partial_pressure_pa > p.total_pressure_pa
            || p.carrier_molar_mass_kg_mol <= 0.0
        {
            return 0;
        }
        let mut result = AntoineMassTransferOutput::default();
        let mut status = 0;
        ffi::inertial_antoine_mass_transfer_stefan_kernel(
            p, liquid_temperature_k, vapour_temperature_k,
            vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg,
            dt, &mut result, &mut status,
        );
        if status != 1 || !result.saturation_pressure_pa.is_finite()
            || result.saturation_pressure_pa <= 0.0
            || result.saturation_pressure_pa >= p.total_pressure_pa
            || !result.transferred_mass_kg.is_finite()
            || result.transferred_mass_kg > liquid_mass_kg
            || result.transferred_mass_kg < -vapour_mass_kg
            || !result.latent_energy_j.is_finite()
        {
            return 0;
        }
        *output = result;
    }
    1
}

fn valid_sodium_photon_state(state: &SodiumPhotonState, params: &SodiumPhotonParams) -> bool {
    state
        .upper_density_m3
        .iter()
        .all(|population| population.is_finite() && *population >= 0.0)
        && state.upper_density_m3.iter().map(|value| *value as f64).sum::<f64>()
            <= params.sodium_density_m3 as f64 * (1.0 + 1.0e-6)
}

fn valid_sodium_photon_output(output: &SodiumPhotonOutput) -> bool {
    output.rgb.iter().all(|value| value.is_finite() && *value >= 0.0)
        && output.line_power_w.iter().all(|value| value.is_finite() && *value >= 0.0)
        && output.photon_rate_s.iter().all(|value| value.is_finite() && *value >= 0.0)
        && output.upper_density_m3.iter().all(|value| value.is_finite() && *value >= 0.0)
        && output.visible_flux_lm.is_finite()
        && output.visible_flux_lm >= 0.0
        && output.radiant_power_w.is_finite()
        && output.radiant_power_w >= 0.0
        && output.electron_energy_loss_w.is_finite()
}

/// Advance a Maxwellian-electron, two-upper-level Na I collisional-radiative
/// model. All densities are m^-3, volume m^3, and electron temperature eV.
#[no_mangle]
pub extern "C" fn inertial_step_sodium_photon_model(
    state: *mut SodiumPhotonState,
    params: *const SodiumPhotonParams,
    dt: f32,
    output: *mut SodiumPhotonOutput,
) -> i32 {
    if state.is_null()
        || params.is_null()
        || output.is_null()
        || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt)
    {
        return 0;
    }
    unsafe {
        let config = &*params;
        let current = &*state;
        if !valid_sodium_photon_params(config) || !valid_sodium_photon_state(current, config) {
            return 0;
        }
        let mut next = *current;
        let mut result = SodiumPhotonOutput::default();
        let mut status = 0;
        ffi::inertial_sodium_photon_step_kernel(&mut next, config, dt, &mut result, &mut status);
        if status != 1
            || !valid_sodium_photon_state(&next, config)
            || !valid_sodium_photon_output(&result)
        {
            return 0;
        }
        *state = next;
        *output = result;
    }
    1
}

/// Advance the sodium D-line model with an externally calculated total
/// non-radiative quenching rate (s^-1). Returns energy transferred to the gas
/// as heat in watts. The existing non-quenched export remains ABI-compatible.
#[no_mangle]
pub extern "C" fn inertial_step_sodium_photon_model_with_quenching(
    state: *mut SodiumPhotonState,
    params: *const SodiumPhotonParams,
    quench_rate_s: f32,
    dt: f32,
    output: *mut SodiumPhotonOutput,
    gas_heating_w: *mut f32,
) -> i32 {
    if state.is_null()
        || params.is_null()
        || output.is_null()
        || gas_heating_w.is_null()
        || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt)
        || !quench_rate_s.is_finite()
        || quench_rate_s < 0.0
    {
        return 0;
    }
    unsafe {
        let config = &*params;
        let current = &*state;
        if !valid_sodium_photon_params(config) || !valid_sodium_photon_state(current, config) {
            return 0;
        }
        let mut next = *current;
        let mut result = SodiumPhotonOutput::default();
        let mut gas_heat = 0.0_f32;
        let mut status = 0;
        ffi::inertial_sodium_photon_step_quenched_kernel(
            &mut next,
            config,
            quench_rate_s,
            dt,
            &mut result,
            &mut gas_heat,
            &mut status,
        );
        if status != 1
            || !valid_sodium_photon_state(&next, config)
            || !valid_sodium_photon_output(&result)
            || !gas_heat.is_finite()
            || gas_heat < 0.0
        {
            return 0;
        }
        *state = next;
        *output = result;
        *gas_heating_w = gas_heat;
    }
    1
}

#[no_mangle]
pub extern "C" fn inertial_reset_sodium_photon_model(state: *mut SodiumPhotonState) -> i32 {
    if state.is_null() {
        return 0;
    }
    unsafe {
        let mut next = SodiumPhotonState::default();
        ffi::inertial_sodium_photon_reset_kernel(&mut next);
        *state = next;
    }
    1
}

#[no_mangle]
pub extern "C" fn inertial_step_discharge_lamp(
    state: *mut DischargeLampState,
    params: *const DischargeLampParams,
    dt: f32,
    output: *mut DischargeLampOutput,
) -> i32 {
    if state.is_null() || params.is_null() || output.is_null() || !dt.is_finite() || !(0.0..=60.0).contains(&dt) { return 0; }
    unsafe {
        let current = &*state;
        let config = &*params;
        if !valid_discharge_state(current) || !valid_discharge_params(config) { return 0; }
        let mut next = *current;
        let mut result = DischargeLampOutput::default();
        ffi::inertial_discharge_lamp_step(&mut next, config, dt, &mut result);
        if !valid_discharge_state(&next) || !valid_discharge_output(&result) { return 0; }
        *state = next;
        *output = result;
    }
    1
}

#[no_mangle]
pub extern "C" fn inertial_reset_discharge_lamp(state: *mut DischargeLampState, params: *const DischargeLampParams) -> i32 {
    if state.is_null() || params.is_null() { return 0; }
    unsafe {
        let config = &*params;
        if !valid_discharge_params(config) { return 0; }
        let mut next = DischargeLampState::default();
        ffi::inertial_discharge_lamp_reset(&mut next, config);
        if !valid_discharge_state(&next) { return 0; }
        *state = next;
    }
    1
}

/// Versioned discharge-lamp entry point with separate supply and arc voltages.
#[no_mangle]
pub extern "C" fn inertial_step_discharge_lamp_v2(
    state: *mut DischargeLampState,
    params: *const DischargeLampParamsV2,
    dt: f32,
    output: *mut DischargeLampOutputV2,
) -> i32 {
    if state.is_null() || params.is_null() || output.is_null()
        || !dt.is_finite() || !(0.0..=60.0).contains(&dt) { return 0; }
    unsafe {
        let config = &*params;
        if !valid_discharge_params_v2(config) || !valid_discharge_state(&*state) { return 0; }
        let mut next = *state;
        let mut result = DischargeLampOutputV2::default();
        ffi::inertial_discharge_lamp_step_v2_kernel(&mut next, config, dt, &mut result);
        if !valid_discharge_state(&next) || !valid_discharge_output(&result.base)
            || !result.input_power_w.is_finite() || result.input_power_w < 0.0
            || !result.ballast_loss_w.is_finite() || result.ballast_loss_w < 0.0 { return 0; }
        *state = next;
        *output = result;
    }
    1
}

#[no_mangle]
pub extern "C" fn inertial_reset_discharge_lamp_v2(
    state: *mut DischargeLampState,
    params: *const DischargeLampParamsV2,
) -> i32 {
    if state.is_null() || params.is_null() { return 0; }
    unsafe {
        let config = &*params;
        if !valid_discharge_params_v2(config) { return 0; }
        let mut next = DischargeLampState::default();
        ffi::inertial_discharge_lamp_reset_v2_kernel(&mut next, config);
        if !valid_discharge_state(&next) { return 0; }
        *state = next;
    }
    1
}

/// Convert three narrow spectral bands to CIE 1931 photopic lumens and linear
/// sRGB. Power is W per band; wavelengths are nm. Output remains unchanged on rejection.
#[no_mangle]
pub unsafe extern "C" fn inertial_spectral_light_output(
    power_w: *const f32,
    wavelength_nm: *const f32,
    output: *mut SpectralLightOutput,
) -> i32 {
    if power_w.is_null() || wavelength_nm.is_null() || output.is_null() { return 0; }
    let power = std::slice::from_raw_parts(power_w, 3);
    let wavelength = std::slice::from_raw_parts(wavelength_nm, 3);
    if power.iter().any(|v| !v.is_finite() || *v < 0.0)
        || wavelength.iter().any(|v| !v.is_finite() || !(360.0..=830.0).contains(v)) { return 0; }
    let mut result = SpectralLightOutput::default();
    ffi::inertial_spectral_light_kernel(power_w, wavelength_nm, &mut result);
    if result.rgb.iter().any(|v| !v.is_finite() || *v < 0.0)
        || !result.luminous_flux_lm.is_finite() || result.luminous_flux_lm < 0.0
        || !result.radiant_power_w.is_finite() || result.radiant_power_w < 0.0 { return 0; }
    *output = result;
    1
}

/// Variable-resolution spectral photometry. Each `power_w[i]` is the
/// integrated radiant watts represented by `wavelength_nm[i]`; values must be
/// finite, nonnegative, and strictly ordered in the visible range.
#[no_mangle]
pub unsafe extern "C" fn inertial_spectral_light_output_n(
    power_w: *const f32,
    wavelength_nm: *const f32,
    count: i32,
    output: *mut SpectralLightOutput,
) -> i32 {
    if power_w.is_null()
        || wavelength_nm.is_null()
        || output.is_null()
        || !(1..=4096).contains(&count)
    {
        return 0;
    }
    let powers = std::slice::from_raw_parts(power_w, count as usize);
    let wavelengths = std::slice::from_raw_parts(wavelength_nm, count as usize);
    if powers.iter().any(|v| !v.is_finite() || *v < 0.0)
        || wavelengths
            .iter()
            .any(|v| !v.is_finite() || !(360.0..=830.0).contains(v))
        || wavelengths.windows(2).any(|w| w[0] >= w[1])
    {
        return 0;
    }
    let mut result = SpectralLightOutput::default();
    ffi::inertial_spectral_light_n_kernel(power_w, wavelength_nm, count, &mut result);
    if result.rgb.iter().any(|v| !v.is_finite() || *v < 0.0)
        || !result.luminous_flux_lm.is_finite()
        || result.luminous_flux_lm < 0.0
        || !result.radiant_power_w.is_finite()
        || result.radiant_power_w < 0.0
    {
        return 0;
    }
    *output = result;
    1
}

fn valid_incandescent_params(p: &IncandescentLampParams) -> bool {
    [p.voltage,p.rated_power,p.ambient_temperature,p.rated_filament_temperature,p.thermal_capacity,
        p.surface_area,p.emissivity,p.convection_htc,p.source_resistance].iter().all(|x| x.is_finite())
        && p.voltage >= 0.0 && p.rated_power > 0.0 && p.ambient_temperature > 0.0
        && p.rated_filament_temperature > p.ambient_temperature && p.thermal_capacity > 0.0
        && p.surface_area >= 0.0 && (0.0..=1.0).contains(&p.emissivity)
        && p.convection_htc >= 0.0 && p.source_resistance >= 0.0
}

fn valid_incandescent_state(s: &IncandescentLampState) -> bool {
    (s.powered == 0 || s.powered == 1)
        && [s.filament_temperature, s.current, s.resistance, s.electrical_power]
            .iter().all(|v| v.is_finite())
        && s.filament_temperature >= 1.0 && s.current >= 0.0
        && s.resistance >= 0.0 && s.electrical_power >= 0.0
}

fn valid_electric_lamp_output(o: &ElectricLampOutput) -> bool {
    o.rgb.iter().all(|v| v.is_finite() && *v >= 0.0)
        && [o.visible_intensity, o.radiant_power, o.electrical_power, o.current, o.temperature,
            o.nonradiative_heat_power]
            .iter().all(|v| v.is_finite() && *v >= 0.0)
}

#[no_mangle]
pub unsafe extern "C" fn inertial_reset_incandescent_lamp(
    state: *mut IncandescentLampState, params: *const IncandescentLampParams,
) -> i32 {
    if state.is_null() || params.is_null() || !valid_incandescent_params(&*params) { return 0; }
    ffi::inertial_incandescent_lamp_reset_kernel(state, params);
    1
}

#[no_mangle]
pub unsafe extern "C" fn inertial_step_incandescent_lamp(
    state: *mut IncandescentLampState, params: *const IncandescentLampParams,
    dt: f32, output: *mut ElectricLampOutput,
) -> i32 {
    if state.is_null() || params.is_null() || output.is_null() || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt) || !valid_incandescent_params(&*params) { return 0; }
    if !valid_incandescent_state(&*state) { return 0; }
    let next = *state;
    let mut result = ElectricLampOutput::default();
    ffi::inertial_incandescent_lamp_step_kernel(&mut *(state), params, dt, &mut result);
    if !valid_incandescent_state(&*state) || !valid_electric_lamp_output(&result) {
        *state = next;
        return 0;
    }
    *output = result;
    1
}

fn valid_led_params(p: &LedLampParams) -> bool {
    [p.supply_voltage,p.drive_current,p.forward_voltage,p.ambient_temperature,p.thermal_capacity,
        p.thermal_resistance,p.radiant_efficiency,p.luminous_efficacy,p.reference_temperature,
        p.flux_temp_coefficient,p.voltage_temp_coefficient].iter().all(|x| x.is_finite())
        && p.rgb.iter().chain(p.rgb_temp_coefficient.iter()).all(|x| x.is_finite())
        && p.supply_voltage >= 0.0 && p.drive_current >= 0.0 && p.forward_voltage > 0.0
        && p.ambient_temperature > 0.0 && p.thermal_capacity > 0.0 && p.thermal_resistance > 0.0
        && (0.0..=1.0).contains(&p.radiant_efficiency)
        && (0.0..=683.0).contains(&p.luminous_efficacy)
        && p.flux_temp_coefficient <= 0.0
        && p.reference_temperature > 0.0 && p.rgb.iter().all(|x| *x >= 0.0)
        && p.rgb.iter().sum::<f32>() > 0.0
}

fn valid_led_state(s: &LedLampState) -> bool {
    (s.powered == 0 || s.powered == 1)
        && [s.junction_temperature, s.current, s.electrical_power]
            .iter().all(|v| v.is_finite())
        && s.junction_temperature >= 1.0 && s.current >= 0.0 && s.electrical_power >= 0.0
}

#[no_mangle]
pub unsafe extern "C" fn inertial_reset_led_lamp(
    state: *mut LedLampState, params: *const LedLampParams,
) -> i32 {
    if state.is_null() || params.is_null() || !valid_led_params(&*params) { return 0; }
    ffi::inertial_led_lamp_reset_kernel(state, params);
    1
}

#[no_mangle]
pub unsafe extern "C" fn inertial_step_led_lamp(
    state: *mut LedLampState, params: *const LedLampParams, dt: f32,
    output: *mut ElectricLampOutput,
) -> i32 {
    if state.is_null() || params.is_null() || output.is_null() || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt) || !valid_led_params(&*params) { return 0; }
    if !valid_led_state(&*state) { return 0; }
    let next = *state;
    let mut result = ElectricLampOutput::default();
    ffi::inertial_led_lamp_step_kernel(&mut *(state), params, dt, &mut result);
    if !valid_led_state(&*state) || !valid_electric_lamp_output(&result) {
        *state = next;
        return 0;
    }
    *output = result;
    1
}

#[cfg(test)]
mod discharge_tests {
    use super::*;

    #[test]
    fn slow_frame_preserves_elapsed_time() {
        let params = DischargeLampParams::default();
        let mut a = DischargeLampState::default();
        let mut out = DischargeLampOutput::default();
        inertial_reset_discharge_lamp(&mut a, &params);
        let mut b = a;
        a.powered = 1;
        b.powered = 1;
        inertial_step_discharge_lamp(&mut a, &params, 0.2, &mut out);
        for _ in 0..20 { inertial_step_discharge_lamp(&mut b, &params, 0.01, &mut out); }
        assert!((a.electron_density - b.electron_density).abs() < 1e-4);
        assert!((a.gas_temperature - b.gas_temperature).abs() < 1e-3);
    }

    #[test]
    fn fortran_discharge_ignites_and_stays_finite() {
        let params = DischargeLampParams::default();
        let mut state = DischargeLampState::default();
        let mut output = DischargeLampOutput::default();
        assert_eq!(inertial_reset_discharge_lamp(&mut state, &params), 1);
        state.powered = 1;
        for _ in 0..600 {
            assert_eq!(inertial_step_discharge_lamp(&mut state, &params, 1.0 / 120.0, &mut output), 1);
            assert!(output.visible_intensity.is_finite());
            assert!(output.gas_temperature.is_finite());
            assert!(output.arc_current.is_finite());
        }
        assert_eq!(output.ignited, 1);
        assert!(output.visible_intensity > 0.0);
        assert!(output.arc_current > 0.0);
        assert!(output.gas_temperature >= params.ambient_temperature);
    }

    #[test]
    fn switching_off_extinguishes_light() {
        let params = DischargeLampParams::default();
        let mut state = DischargeLampState::default();
        let mut output = DischargeLampOutput::default();
        inertial_reset_discharge_lamp(&mut state, &params);
        state.powered = 1;
        for _ in 0..300 { inertial_step_discharge_lamp(&mut state, &params, 1.0 / 120.0, &mut output); }
        state.powered = 0;
        for _ in 0..240 { inertial_step_discharge_lamp(&mut state, &params, 1.0 / 120.0, &mut output); }
        assert_eq!(output.ignited, 0);
        assert!(output.visible_intensity < 0.001);
    }

    #[test]
    fn afterglow_uses_stored_energy() {
        let params = DischargeLampParams::default();
        let mut state = DischargeLampState::default();
        let mut output = DischargeLampOutput::default();
        inertial_reset_discharge_lamp(&mut state, &params);
        state.powered = 1;
        for _ in 0..200 { inertial_step_discharge_lamp(&mut state, &params, 0.01, &mut output); }
        let energy_before: f32 = state.excitation.iter().sum();
        assert!(energy_before > 0.0);
        state.powered = 0;
        inertial_step_discharge_lamp(&mut state, &params, 0.01, &mut output);
        let energy_after: f32 = state.excitation.iter().sum();
        assert_eq!(output.electrical_power, 0.0);
        assert!(output.radiant_power > 0.0);
        assert!((energy_before - energy_after - output.radiant_power * 0.01).abs() < 1e-4);
    }
}

#[cfg(test)]
mod broad_phase_vertical_culling_tests {
    use super::*;

    fn dynamic_sphere(position: [f32; 3]) -> PhysicsBody {
        let mut body = default_abi_body();
        body.position = position;
        body.mass = 1.0;
        body.inv_mass = 1.0;
        body.is_static = 0;
        body.is_asleep = 0;
        body.radius = 0.5;
        body
    }

    #[test]
    fn grid_broad_phase_rejects_vertical_separation_but_keeps_overlap() {
        let mut solver = ffi::FortranPhysics::new(2, 20.0, 1.0);
        solver.add_body(to_fortran_body(&dynamic_sphere([0.0, 0.0, 0.0])));
        solver.add_body(to_fortran_body(&dynamic_sphere([0.0, 4.0, 0.0])));

        assert!(solver.find_pairs_grid().is_empty());

        solver.bodies[1].position[1] = 0.8;
        assert_eq!(solver.find_pairs_grid(), [0, 1]);
    }
}

#[cfg(test)]
mod rigid_body_ccd_tests {
    use super::*;

    fn sphere(position: [f32; 3], velocity: [f32; 3], mass: f32, restitution: f32) -> PhysicsBody {
        let mut body = default_abi_body();
        body.position = position;
        body.velocity = velocity;
        body.mass = mass;
        body.inv_mass = if mass > 0.0 { 1.0 / mass } else { 0.0 };
        body.restitution = restitution;
        body.is_static = i32::from(mass <= 0.0);
        body.is_asleep = i32::from(mass <= 0.0);
        body.friction = 0.0;
        body.radius = 0.5;
        body
    }

    #[test]
    fn raycast_normalizes_extreme_direction_magnitudes_and_rejects_nonfinite_inputs() {
        let mut state = PhysicsState::new(PhysicsConfig {
            max_bodies: 1,
            world_size: 20.0,
            cell_size: 1.0,
            solver_iterations: 4,
            use_simd: 0,
        });
        let mut target = sphere([0.0, 0.0, 0.0], [0.0; 3], 0.0, 0.0);
        target.radius = 0.5;
        let target_id = state.add_body(&target);
        assert!(target_id >= 0);

        let tiny = state.raycast([-5.0, 0.0, 0.0], [1.0e-30, 0.0, 0.0], 10.0, None);
        let huge = state.raycast([-5.0, 0.0, 0.0], [1.0e30, 0.0, 0.0], 10.0, None);
        assert_eq!(tiny.hit, 1);
        assert_eq!(huge.hit, 1);
        assert!((tiny.distance - 4.5).abs() < 1.0e-5);
        assert!((huge.distance - tiny.distance).abs() < 1.0e-5);

        assert_eq!(state.raycast([-5.0, 0.0, 0.0], [f32::NAN, 0.0, 0.0], 10.0, None).hit, 0);
        assert_eq!(state.raycast([-5.0, 0.0, 0.0], [1.0, 0.0, 0.0], f32::INFINITY, None).hit, 0);
        assert_eq!(state.raycast([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], 10.0, None).hit, 0);
    }

    #[test]
    fn raycast_uses_oriented_box_and_capsule_surfaces() {
        let mut box_state = PhysicsState::new(PhysicsConfig {
            max_bodies: 1,
            world_size: 20.0,
            cell_size: 1.0,
            solver_iterations: 4,
            use_simd: 0,
        });
        let mut box_body = sphere([0.0; 3], [0.0; 3], 0.0, 0.0);
        box_body.shape_type = shape_type::BOX;
        box_body.half_extents = [2.0, 0.5, 0.5];
        let half_angle = std::f32::consts::FRAC_PI_4;
        box_body.orientation = [0.0, half_angle.sin(), 0.0, half_angle.cos()];
        assert!(box_state.add_body(&box_body) >= 0);
        let box_hit = box_state.raycast([0.0, 0.0, 5.0], [0.0, 0.0, -4.0], 10.0, None);
        assert_eq!(box_hit.hit, 1);
        assert!((box_hit.distance - 3.0).abs() < 1.0e-5);
        assert!((box_hit.normal[2] - 1.0).abs() < 1.0e-5);

        let mut capsule_state = PhysicsState::new(PhysicsConfig {
            max_bodies: 1,
            world_size: 20.0,
            cell_size: 1.0,
            solver_iterations: 4,
            use_simd: 0,
        });
        let mut capsule = sphere([0.0; 3], [0.0; 3], 0.0, 0.0);
        capsule.shape_type = shape_type::CAPSULE;
        capsule.radius = 0.5;
        capsule.half_extents[0] = 1.0;
        assert!(capsule_state.add_body(&capsule) >= 0);
        let side_hit = capsule_state.raycast([2.0, 0.0, 0.0], [-1.0, 0.0, 0.0], 5.0, None);
        assert_eq!(side_hit.hit, 1);
        assert!((side_hit.distance - 1.5).abs() < 1.0e-5);
        assert!((side_hit.normal[0] - 1.0).abs() < 1.0e-5);
        let inside_hit = capsule_state.raycast([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0, None);
        assert_eq!(inside_hit.hit, 1);
        assert!((inside_hit.distance - 0.5).abs() < 1.0e-5);
    }

    #[test]
    fn fast_sphere_pair_collision_does_not_tunnel_and_conserves_momentum() {
        let mut state = PhysicsState::new(PhysicsConfig {
            max_bodies: 2,
            world_size: 20.0,
            cell_size: 1.0,
            solver_iterations: 16,
            use_simd: 1,
        });
        let left = sphere([-2.0, 0.0, 0.0], [100.0, 0.0, 0.0], 1.0, 0.5);
        let right = sphere([2.0, 0.0, 0.0], [-100.0, 0.0, 0.0], 1.0, 0.5);
        let left_id = state.add_body(&left);
        let right_id = state.add_body(&right);
        assert!(left_id >= 0 && right_id >= 0);

        state.update(0.02, 0.0);

        let left_after = state.get_body(left_id).unwrap();
        let right_after = state.get_body(right_id).unwrap();
        assert!(left_after.velocity[0] < -40.0, "left sphere should rebound, got {:?}", left_after.velocity);
        assert!(right_after.velocity[0] > 40.0, "right sphere should rebound, got {:?}", right_after.velocity);
        let momentum = left_after.mass * left_after.velocity[0]
            + right_after.mass * right_after.velocity[0];
        assert!(momentum.abs() < 1.0e-2, "pair momentum drifted: {momentum}");
        let separation = right_after.position[0] - left_after.position[0];
        assert!(separation >= 0.999, "spheres tunneled or remained overlapped: {separation}");
    }

    #[test]
    fn fast_sphere_plane_collision_does_not_tunnel() {
        let mut state = PhysicsState::new(PhysicsConfig {
            max_bodies: 1,
            world_size: 20.0,
            cell_size: 1.0,
            solver_iterations: 8,
            use_simd: 1,
        });
        assert_eq!(state.add_plane(&PlaneDesc::default()), 0);
        let ball = sphere([0.0, 2.0, 0.0], [0.0, -200.0, 0.0], 1.0, 0.5);
        let ball_id = state.add_body(&ball);
        assert!(ball_id >= 0);

        state.update(0.02, 0.0);

        let after = state.get_body(ball_id).unwrap();
        assert!(after.position[1] > 0.5, "sphere crossed the plane: {:?}", after.position);
        assert!(after.velocity[1] > 40.0, "sphere did not rebound: {:?}", after.velocity);
    }

    #[test]
    fn thin_fast_rotating_box_cannot_sweep_through_a_plane_between_substeps() {
        let mut state = PhysicsState::new(PhysicsConfig {
            max_bodies: 1,
            world_size: 20.0,
            cell_size: 1.0,
            solver_iterations: 8,
            use_simd: 1,
        });
        assert_eq!(state.add_plane(&PlaneDesc::default()), 0);
        let mut blade = sphere([0.0, 0.4999, 0.0], [0.0; 3], 1.0, 0.0);
        let initial_angle = 0.07_f32;
        blade.shape_type = shape_type::BOX;
        blade.half_extents = [0.5, 0.001, 0.001];
        blade.angular_velocity[2] = 620.0;
        blade.orientation = [0.0, 0.0, (initial_angle * 0.5).sin(), (initial_angle * 0.5).cos()];
        let blade_id = state.add_body(&blade);
        assert!(blade_id >= 0);
        assert_eq!(state.solver.bodies[0].shape_type, shape_type::BOX);
        assert_eq!(state.solver.bodies[0].angular_velocity[2], 620.0);
        let support = unsafe { ffi::box_effective_radius(
            state.solver.bodies[0].orientation.as_ptr(),
            state.solver.bodies[0].half_extents.as_ptr(),
            [0.0, 1.0, 0.0].as_ptr(),
        ) };
        assert!(support < 0.1, "unexpected initial support radius: {support}");
        let contact_time = (std::f32::consts::FRAC_PI_2 - initial_angle) / 620.0;
        let mut at_contact = state.solver.bodies[0];
        apply_world_rotation_delta(&mut at_contact, [0.0, 0.0, 620.0 * contact_time]);
        let support_at_contact = unsafe { ffi::box_effective_radius(
            at_contact.orientation.as_ptr(),
            at_contact.half_extents.as_ptr(),
            [0.0, 1.0, 0.0].as_ptr(),
        ) };
        assert!(support_at_contact >= blade.position[1], "computed contact orientation is not contacting: {support_at_contact}");
        assert!(state.earliest_plane_impact(0.01, 0.0).is_some());

        state.update(0.01, 0.0);

        let after = state.get_body(blade_id).unwrap();
        assert!(after.position[1] > 0.500, "rotating box swept through the plane: {:?}, orientation {:?}, omega {:?}", after.position, after.orientation, after.angular_velocity);
        assert!(after.velocity[1] > 0.0, "plane impact did not produce an outward normal impulse: {:?}", after.velocity);
        assert!(after.angular_velocity[2] < blade.angular_velocity[2], "off-center impact did not change spin: {:?}", after.angular_velocity);
    }
}

#[cfg(test)]
mod contact_friction_tests {
    use super::*;

    #[test]
    fn floor_friction_is_limited_by_normal_impulse() {
        let normal = [0.0, 1.0, 0.0];
        let mut velocity = [3.0, -0.2, 4.0];
        unsafe { ffi::plane_contact_velocity(velocity.as_mut_ptr(), normal.as_ptr(), 0.0, 0.5); }
        let speed = (velocity[0]*velocity[0] + velocity[2]*velocity[2]).sqrt();
        assert!((velocity[1]).abs() < 1e-6);
        assert!((speed - 4.9).abs() < 1e-5);
        let before = velocity;
        unsafe { ffi::plane_contact_velocity(velocity.as_mut_ptr(), normal.as_ptr(), 0.0, 0.5); }
        assert_eq!(velocity, before);
    }

    #[test]
    fn diagonal_friction_obeys_coulomb_limit() {
        let mut bodies: [FortranRigidBody; 2] = unsafe { std::mem::zeroed() };
        bodies[0].is_static = 1;
        bodies[0].friction = 0.5;
        bodies[1].inv_mass = 1.0;
        bodies[1].mass = 1.0;
        bodies[1].friction = 0.5;
        bodies[1].velocity = [10.0, -2.0, 10.0];
        let mut contact = FortranContact::default();
        contact.body_a = 0;
        contact.body_b = 1;
        contact.normal = [0.0, 1.0, 0.0];
        unsafe { ffi::solve_contacts_vectorized(bodies.as_mut_ptr(), &mut contact, 1, 8, 0.01); }
        let normal_impulse = bodies[1].velocity[1] + 2.0;
        let fx = bodies[1].velocity[0] - 10.0;
        let fz = bodies[1].velocity[2] - 10.0;
        let tangential_impulse = (fx * fx + fz * fz).sqrt();
        assert!(normal_impulse > 0.0);
        assert!((tangential_impulse - 0.5 * normal_impulse).abs() < 1.0e-4);
        assert!((fx - fz).abs() < 1.0e-4);
        let accumulated_friction = contact.friction_impulse[0].hypot(contact.friction_impulse[1]);
        assert!((accumulated_friction - 0.5 * normal_impulse).abs() < 1.0e-4);
    }

    #[test]
    fn off_center_pair_impulse_conserves_linear_and_angular_momentum() {
        let mut bodies: [FortranRigidBody; 2] = unsafe { std::mem::zeroed() };
        for body in &mut bodies {
            body.mass = 1.0;
            body.inv_mass = 1.0;
            body.orientation = [0.0, 0.0, 0.0, 1.0];
            for axis in 0..3 {
                body.inertia[axis][axis] = 1.0;
                body.inv_inertia[axis][axis] = 1.0;
            }
        }
        bodies[0].position = [-0.5, 0.0, 0.0];
        bodies[0].velocity = [2.0, 0.0, 0.0];
        bodies[1].position = [0.5, 0.0, 0.0];
        let initial_bodies = bodies;

        let angular_momentum_z = |bodies: &[FortranRigidBody; 2]| {
            bodies.iter().map(|body| {
                body.inertia[2][2] * body.angular_velocity[2]
                    + body.mass * (body.position[0] * body.velocity[1]
                        - body.position[1] * body.velocity[0])
            }).sum::<f32>()
        };
        let linear_momentum_x = |bodies: &[FortranRigidBody; 2]| {
            bodies.iter().map(|body| body.mass * body.velocity[0]).sum::<f32>()
        };
        let kinetic_energy = |bodies: &[FortranRigidBody; 2]| {
            bodies.iter().map(|body| {
                0.5 * body.mass * body.velocity.iter().map(|v| v * v).sum::<f32>()
                    + 0.5 * (0..3).map(|axis| {
                        body.inertia[axis][axis] * body.angular_velocity[axis].powi(2)
                    }).sum::<f32>()
            }).sum::<f32>()
        };
        let initial_linear = linear_momentum_x(&bodies);
        let initial_angular = angular_momentum_z(&bodies);
        let initial_energy = kinetic_energy(&bodies);

        let mut contact = FortranContact::default();
        contact.body_a = 0;
        contact.body_b = 1;
        contact.normal = [1.0, 0.0, 0.0];
        contact.point = [0.0, 0.5, 0.0];
        contact.penetration = 0.0;
        unsafe { ffi::solve_contacts_vectorized(bodies.as_mut_ptr(), &mut contact, 1, 8, 0.01); }

        let final_linear = linear_momentum_x(&bodies);
        let final_angular = angular_momentum_z(&bodies);
        let final_energy = kinetic_energy(&bodies);
        assert!((final_linear - initial_linear).abs() < 1.0e-5,
            "linear momentum changed: {initial_linear} -> {final_linear}");
        assert!((final_angular - initial_angular).abs() < 1.0e-5,
            "angular momentum changed: {initial_angular} -> {final_angular}; bodies={bodies:?}");
        assert!(final_energy <= initial_energy + 1.0e-5,
            "zero-restitution contact added kinetic energy: {initial_energy} -> {final_energy}");
        assert!(bodies[0].angular_velocity[2].abs() > 0.01
            && bodies[1].angular_velocity[2].abs() > 0.01,
            "off-center impact must transfer impulse into spin: {:?}",
            bodies.map(|body| body.angular_velocity));

        let mut elastic_bodies = initial_bodies;
        for body in &mut elastic_bodies {
            body.restitution = 1.0;
        }
        let elastic_initial_energy = kinetic_energy(&elastic_bodies);
        let mut elastic_contact = FortranContact::default();
        elastic_contact.body_a = 0;
        elastic_contact.body_b = 1;
        elastic_contact.normal = [1.0, 0.0, 0.0];
        elastic_contact.point = [0.0, 0.5, 0.0];
        unsafe {
            ffi::solve_contacts_vectorized(
                elastic_bodies.as_mut_ptr(), &mut elastic_contact, 1, 8, 0.01,
            );
        }
        let elastic_final_energy = kinetic_energy(&elastic_bodies);
        assert!((elastic_final_energy - elastic_initial_energy).abs() < 1.0e-4,
            "elastic off-center impact changed kinetic energy: {elastic_initial_energy} -> {elastic_final_energy}");
    }

    #[test]
    fn contact_solver_normalizes_valid_normals_and_ignores_zero_normals() {
        let mut bodies: [FortranRigidBody; 2] = unsafe { std::mem::zeroed() };
        bodies[0].is_static = 1;
        bodies[1].inv_mass = 1.0;
        bodies[1].mass = 1.0;
        bodies[1].velocity = [0.0, -2.0, 0.0];
        let mut contact = FortranContact::default();
        contact.body_a = 0;
        contact.body_b = 1;
        contact.normal = [0.0, 5.0, 0.0];
        unsafe { ffi::solve_contacts_vectorized(bodies.as_mut_ptr(), &mut contact, 1, 4, 0.01); }
        assert!((bodies[1].velocity[1]).abs() < 1.0e-5);
        assert_eq!(contact.normal, [0.0, 1.0, 0.0]);

        bodies[1].velocity = [1.0, -2.0, 3.0];
        contact.normal = [0.0; 3];
        let before = bodies[1].velocity;
        unsafe { ffi::solve_contacts_vectorized(bodies.as_mut_ptr(), &mut contact, 1, 4, 0.01); }
        assert_eq!(bodies[1].velocity, before);
    }

    #[test]
    fn multi_contact_solver_reduces_excess_impulse_from_prior_contact() {
        let mut bodies: [FortranRigidBody; 3] = unsafe { std::mem::zeroed() };
        bodies[0].is_static = 1;
        bodies[1].is_static = 1;
        bodies[2].inv_mass = 1.0;
        bodies[2].mass = 1.0;
        bodies[2].velocity = [-2.0, -2.0, 0.0];

        let mut contacts = [FortranContact::default(); 2];
        contacts[0].body_a = 0;
        contacts[0].body_b = 2;
        contacts[0].normal = [0.0, 1.0, 0.0];
        contacts[1].body_a = 1;
        contacts[1].body_b = 2;
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        contacts[1].normal = [diagonal, diagonal, 0.0];

        unsafe {
            ffi::solve_contacts_vectorized(bodies.as_mut_ptr(), contacts.as_mut_ptr(), 2, 32, 0.01);
        }
        assert!(bodies[2].velocity[1] >= -1.0e-4);
        assert!(bodies[2].velocity[0] + bodies[2].velocity[1] >= -1.0e-4);
        assert!(bodies[2].velocity.iter().map(|v| v * v).sum::<f32>() < 1.0e-6);
    }

    #[test]
    fn off_center_penetration_correction_rotates_without_velocity_change() {
        let mut bodies: [FortranRigidBody; 2] = unsafe { std::mem::zeroed() };
        bodies[0].is_static = 1;
        bodies[0].orientation = [0.0, 0.0, 0.0, 1.0];
        bodies[1].mass = 1.0;
        bodies[1].inv_mass = 1.0;
        bodies[1].is_static = 0;
        bodies[1].orientation = [0.0, 0.0, 0.0, 1.0];
        for axis in 0..3 {
            bodies[1].inertia[axis][axis] = 1.0;
            bodies[1].inv_inertia[axis][axis] = 1.0;
        }

        let mut contact = FortranContact::default();
        contact.body_a = 0;
        contact.body_b = 1;
        contact.normal = [0.0, 1.0, 0.0];
        contact.point = [1.0, 0.0, 0.0];
        contact.penetration = 0.105;

        unsafe { ffi::solve_contacts_vectorized(bodies.as_mut_ptr(), &mut contact, 1, 1, 0.01); }
        assert!(bodies[1].position[1] > 0.0);
        assert!(bodies[1].orientation[2] > 0.01);
        assert_eq!(bodies[1].velocity, [0.0; 3]);
        assert_eq!(bodies[1].angular_velocity, [0.0; 3]);
        assert_eq!(bodies[0].orientation, [0.0, 0.0, 0.0, 1.0]);
    }
}

#[cfg(test)]
mod sleep_state_tests {
    use super::*;

    fn dynamic_solver() -> ffi::FortranPhysics {
        let mut body = default_abi_body();
        body.mass = 1.0;
        body.inv_mass = 1.0;
        body.is_static = 0;
        body.is_asleep = 1;
        body.velocity = [0.05, 0.0, 0.0];
        let mut solver = ffi::FortranPhysics::new(1, 10.0, 1.0);
        solver.add_body(to_fortran_body(&body));
        solver
    }

    fn set_near_sleep_threshold(solver: &mut ffi::FortranPhysics) {
        solver.bodies[0].is_asleep = 1;
        solver.sleep_timers[0] = 0.49;
    }

    #[test]
    fn every_external_wake_resets_the_sleep_timer() {
        let mut solver = dynamic_solver();

        set_near_sleep_threshold(&mut solver);
        solver.apply_force(0, [0.01, 0.0, 0.0]);
        assert_eq!(solver.bodies[0].is_asleep, 0);
        assert_eq!(solver.sleep_timers[0], 0.0);
        solver.update_sleep_state(0.01, 0.01, 0.5);
        assert_eq!(solver.bodies[0].is_asleep, 0);

        set_near_sleep_threshold(&mut solver);
        solver.apply_torque(0, [0.0, 0.0, 0.01]);
        assert_eq!(solver.sleep_timers[0], 0.0);

        set_near_sleep_threshold(&mut solver);
        solver.apply_force_at_point(0, [0.01, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(solver.sleep_timers[0], 0.0);

        set_near_sleep_threshold(&mut solver);
        solver.apply_impulse(0, [0.01, 0.0, 0.0]);
        assert_eq!(solver.sleep_timers[0], 0.0);

        set_near_sleep_threshold(&mut solver);
        solver.set_velocity(0, [0.05, 0.0, 0.0], [0.0, 0.0, 0.0]);
        assert_eq!(solver.sleep_timers[0], 0.0);

        set_near_sleep_threshold(&mut solver);
        solver.set_transform(0, [1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(solver.sleep_timers[0], 0.0);
        assert_eq!(solver.bodies[0].is_asleep, 0);
    }

    #[test]
    fn sleeping_clears_subthreshold_motion() {
        let mut body: FortranRigidBody = unsafe { std::mem::zeroed() };
        body.mass = 1.0;
        body.inv_mass = 1.0;
        body.is_static = 0;
        body.velocity = [0.05, 0.0, 0.0];
        body.angular_velocity = [0.0, 0.0, 0.05];
        body.acceleration = [1.0, 0.0, 0.0];
        body.angular_acceleration = [0.0, 1.0, 0.0];
        let mut timer = 0.49_f32;

        unsafe { ffi::update_sleep_state(&mut body, 1, 0.02, 0.01, 0.5, &mut timer); }

        assert_eq!(body.is_asleep, 1);
        assert_eq!(timer, 0.5);
        assert_eq!(body.velocity, [0.0; 3]);
        assert_eq!(body.angular_velocity, [0.0; 3]);
        assert_eq!(body.acceleration, [0.0; 3]);
        assert_eq!(body.angular_acceleration, [0.0; 3]);
    }

    #[test]
    fn thermal_mass_update_resets_sleep_timer() {
        let config = PhysicsConfig {
            max_bodies: 1,
            world_size: 10.0,
            cell_size: 1.0,
            solver_iterations: 8,
            use_simd: 1,
        };
        let instance = physics_init(std::ptr::null_mut(), &config as *const _ as *const c_void);
        assert!(!instance.is_null());

        let mut input = default_abi_body();
        input.mass = 1.0;
        input.inv_mass = 1.0;
        input.is_static = 0;
        let id = api_add_body(instance, &input);
        assert!(id >= 0);

        unsafe {
            let instance_ref = &*(instance as *const PhysicsInstance);
            let mut world = instance_ref.state.lock().unwrap();
            world.solver.bodies[0].is_asleep = 1;
            world.solver.sleep_timers[0] = 0.49;
        }

        assert_eq!(inertial_set_body_mass(instance, id, 2.0), 1);
        unsafe {
            let instance_ref = &*(instance as *const PhysicsInstance);
            let world = instance_ref.state.lock().unwrap();
            assert_eq!(world.solver.bodies[0].is_asleep, 0);
            assert_eq!(world.solver.sleep_timers[0], 0.0);
        }
        physics_shutdown(instance);
    }
}

#[cfg(test)]
mod inertia_rotation_tests {
    use super::*;

    #[test]
    fn accumulated_torque_changes_rotation_and_is_cleared_after_step() {
        let mut body = default_abi_body();
        body.mass = 2.0;
        body.inv_mass = 0.5;
        body.radius = 0.5;
        body.is_static = 0;
        body.is_asleep = 0;

        let mut solver = ffi::FortranPhysics::new(1, 10.0, 1.0);
        solver.add_body(to_fortran_body(&body));
        solver.apply_torque(0, [0.0, 0.0, 3.0]);
        solver.batch_integrate(0.1, 0.0, 1, true);

        // Solid sphere: I = 2/5 m r² = 0.2 kg·m², so α = 15 rad/s².
        assert!((solver.bodies[0].angular_velocity[2] - 1.5).abs() < 1e-5);
        // Constant α=15 rad/s² from rest gives Δθ = 0.5 α dt² = 0.075 rad;
        // the quaternion stores the half-angle.
        assert!((solver.bodies[0].orientation[2] - (0.0375_f32).sin()).abs() < 1e-5);
        assert_eq!(solver.torque_accum[0], [0.0; 3]);

        solver.batch_integrate(0.1, 0.0, 1, true);
        assert!((solver.bodies[0].angular_velocity[2] - 1.5).abs() < 1e-5,
            "a cleared torque must not act again on the next step");
    }

    #[test]
    fn non_finite_force_impulse_and_transform_do_not_poison_body_state() {
        let mut body = default_abi_body();
        body.mass = 1.0;
        body.inv_mass = 1.0;
        body.radius = 0.5;
        body.is_static = 0;
        body.is_asleep = 0;
        body.velocity = [1.0, 2.0, 3.0];

        let mut solver = ffi::FortranPhysics::new(1, 10.0, 1.0);
        solver.add_body(to_fortran_body(&body));
        solver.apply_force(0, [f32::NAN, 1.0, 0.0]);
        solver.apply_torque(0, [f32::INFINITY, 0.0, 0.0]);
        solver.apply_impulse(0, [f32::NAN, 0.0, 0.0]);
        solver.set_transform(0, [f32::INFINITY, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);

        assert_eq!(solver.force_accum[0], [0.0; 3]);
        assert_eq!(solver.torque_accum[0], [0.0; 3]);
        assert_eq!(solver.bodies[0].velocity, [1.0, 2.0, 3.0]);
        assert_eq!(solver.bodies[0].position, [0.0; 3]);

        solver.apply_force(0, [f32::MAX, 0.0, 0.0]);
        solver.apply_force(0, [f32::MAX, 0.0, 0.0]);
        solver.apply_torque(0, [0.0, 0.0, f32::MAX]);
        solver.apply_torque(0, [0.0, 0.0, f32::MAX]);
        assert_eq!(solver.force_accum[0], [f32::MAX, 0.0, 0.0]);
        assert_eq!(solver.torque_accum[0], [0.0, 0.0, f32::MAX]);
        assert!(solver.bodies[0].velocity.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn off_center_overlap_correction_rotates_box_using_inertia() {
        let fixed = default_abi_body();
        let mut box_body = default_abi_body();
        box_body.mass = 1.0;
        box_body.inv_mass = 1.0;
        box_body.is_static = 0;
        box_body.is_asleep = 0;
        box_body.shape_type = shape_type::BOX;
        box_body.half_extents = [0.5; 3];

        let mut solver = ffi::FortranPhysics::new(2, 10.0, 1.0);
        solver.add_body(to_fortran_body(&fixed));
        solver.add_body(to_fortran_body(&box_body));
        let mut contact = FortranContact::default();
        contact.body_a = 0;
        contact.body_b = 1;
        contact.normal = [0.0, 1.0, 0.0];
        contact.penetration = 0.1;
        contact.point = [0.5, 0.0, 0.0];
        solver.add_contact(contact);

        solver.solve_contacts(1);

        assert!(solver.bodies[1].position[1] > 0.0);
        assert!(solver.bodies[1].position[1] < 0.05,
            "rotational effective mass should reduce centre translation: {:?}",
            solver.bodies[1].position);
        assert!(solver.bodies[1].orientation[2] > 0.01,
            "an off-centre overlap should rotate the box: {:?}",
            solver.bodies[1].orientation);
        assert_eq!(solver.bodies[1].velocity, [0.0; 3],
            "positional correction must not inject real linear velocity");
        assert_eq!(solver.bodies[1].angular_velocity, [0.0; 3],
            "positional correction must not inject real angular velocity");
    }

    #[test]
    fn box_face_contact_point_stays_inside_overlap_patch() {
        let mut fixed = default_abi_body();
        fixed.shape_type = shape_type::BOX;
        fixed.half_extents = [0.1, 0.1, 0.1];

        let mut moving = default_abi_body();
        moving.mass = 1.0;
        moving.inv_mass = 1.0;
        moving.is_static = 0;
        moving.is_asleep = 0;
        moving.shape_type = shape_type::BOX;
        moving.half_extents = [1.0, 0.1, 1.0];
        moving.position = [0.9, 0.19, 0.0];

        let fixed = to_fortran_body(&fixed);
        let moving = to_fortran_body(&moving);
        let mut contact = FortranContact::default();
        let hit = unsafe {
            ffi::narrow_phase_box_box(&fixed, &moving, &mut contact)
        };

        assert_eq!(hit, 1);
        assert!(contact.point[0] >= -0.1 - 1e-5 && contact.point[0] <= 0.1 + 1e-5,
            "contact must lie on the shared patch, got {:?}", contact.point);
        assert!(contact.point[1] > 0.09 && contact.point[1] < 0.1);
        assert!(contact.point[2] >= -0.1 - 1e-5 && contact.point[2] <= 0.1 + 1e-5);
    }

    #[test]
    fn tilted_box_plane_correction_rotates_without_changing_velocity() {
        let config = PhysicsConfig {
            max_bodies: 1,
            world_size: 20.0,
            cell_size: 2.0,
            solver_iterations: 1,
            use_simd: 0,
        };
        let mut state = PhysicsState::new(config);
        let half_angle = 15.0_f32.to_radians();
        let mut body = default_abi_body();
        body.mass = 10.0;
        body.inv_mass = 0.1;
        body.is_static = 0;
        body.is_asleep = 0;
        body.shape_type = shape_type::BOX;
        body.half_extents = [0.5; 3];
        body.orientation = [0.0, 0.0, half_angle.sin(), half_angle.cos()];
        body.position = [0.0, 0.5830127, 0.0];
        assert!(state.add_body(&body) >= 0);
        assert!(state.add_plane(&PlaneDesc::default()) >= 0);

        state.resolve_plane_contacts();

        let corrected = &state.solver.bodies[0];
        assert!(corrected.position[1] > body.position[1]);
        assert!(corrected.position[1] - body.position[1] < 0.0792,
            "rotational effective mass should reduce centre translation");
        assert!(corrected.orientation[2] < body.orientation[2] - 0.01,
            "an off-centre plane contact should rotate the box toward flat");
        assert_eq!(corrected.velocity, [0.0; 3]);
        assert_eq!(corrected.angular_velocity, [0.0; 3]);
    }

    #[test]
    fn capsule_inside_box_uses_shallowest_full_shape_exit() {
        let mut box_body = default_abi_body();
        box_body.shape_type = shape_type::BOX;
        box_body.half_extents = [1.0; 3];

        let half_angle = 15.0_f32.to_radians();
        let mut capsule = default_abi_body();
        capsule.mass = 1.0;
        capsule.inv_mass = 1.0;
        capsule.is_static = 0;
        capsule.is_asleep = 0;
        capsule.shape_type = shape_type::CAPSULE;
        capsule.radius = 0.1;
        capsule.half_extents[0] = 0.5;
        capsule.orientation = [0.0, 0.0, half_angle.sin(), half_angle.cos()];

        let box_body = to_fortran_body(&box_body);
        let capsule = to_fortran_body(&capsule);
        let mut contact = FortranContact::default();
        let hit = unsafe {
            ffi::narrow_phase_capsule_box(&box_body, &capsule, &mut contact)
        };

        assert_eq!(hit, 1);
        assert!(contact.normal[2] > 0.999,
            "shortest full-shape escape is through +Z, got {:?}", contact.normal);
        assert!((contact.penetration - 1.1).abs() < 1.0e-4,
            "unexpected minimum translation distance: {}", contact.penetration);
    }

    #[test]
    fn damping_is_nonnegative_and_consistent_across_steps() {
        let mut body = default_abi_body();
        body.mass = 1.0; body.inv_mass = 1.0; body.is_static = 0; body.is_asleep = 0;
        body.velocity = [10.0, 0.0, 0.0]; body.angular_velocity = [0.0, 0.0, 4.0];
        body.linear_damping = 2.0; body.angular_damping = 2.0;
        let initial = to_fortran_body(&body);
        let mut full = initial; let mut split = initial;
        unsafe {
            ffi::batch_integrate(&mut full, 1, 1.0, 0.0, 1, 1);
            ffi::batch_integrate(&mut split, 1, 0.5, 0.0, 1, 1);
            ffi::batch_integrate(&mut split, 1, 0.5, 0.0, 1, 1);
        }
        assert!(full.velocity[0] > 0.0 && full.angular_velocity[2] > 0.0);
        assert!((full.velocity[0] - split.velocity[0]).abs() < 1e-5);
        assert!((full.angular_velocity[2] - split.angular_velocity[2]).abs() < 1e-5);
    }

    #[test]
    fn constant_angular_velocity_uses_exact_axis_angle_step() {
        let mut body = default_abi_body();
        body.mass = 1.0;
        body.inv_mass = 1.0;
        body.is_static = 0;
        body.is_asleep = 0;
        body.angular_velocity = [0.0, 0.0, 2.0];
        let mut full = to_fortran_body(&body);
        let mut split = full;

        unsafe {
            ffi::batch_integrate(&mut full, 1, 0.5, 0.0, 1, 1);
            ffi::batch_integrate(&mut split, 1, 0.25, 0.0, 1, 1);
            ffi::batch_integrate(&mut split, 1, 0.25, 0.0, 1, 1);
        }

        let expected = [0.0, 0.0, (0.5_f32).sin(), (0.5_f32).cos()];
        for i in 0..4 {
            assert!((full.orientation[i] - expected[i]).abs() < 1.0e-6,
                "constant angular speed should rotate exactly by 1 radian: q={:?}", full.orientation);
            assert!((full.orientation[i] - split.orientation[i]).abs() < 1.0e-6,
                "splitting a constant-speed rotation changed its result: full={:?}, split={:?}",
                full.orientation, split.orientation);
        }
    }

    #[test]
    fn gyroscopic_acceleration_matches_euler_equation() {
        let mut body = default_abi_body();
        body.mass = 12.0; body.inv_mass = 1.0 / 12.0; body.is_static = 0; body.is_asleep = 0;
        body.shape_type = shape_type::BOX; body.half_extents = [1.0, 2.0, 3.0];
        body.orientation = [0.0, 0.0, 0.0, 1.0];
        body.angular_velocity = [1.0, 2.0, 3.0];
        let f = to_fortran_body(&body);
        let torque = [0.0_f32; 3]; let mut acceleration = [0.0; 3];
        unsafe { ffi::world_torque_acceleration(&f, torque.as_ptr(), acceleration.as_mut_ptr()); }
        assert!((acceleration[0] - 120.0 / 52.0).abs() < 1e-5, "alpha={:?}", acceleration);
        assert!((acceleration[1] + 96.0 / 40.0).abs() < 1e-5, "alpha={:?}", acceleration);
        assert!((acceleration[2] - 24.0 / 20.0).abs() < 1e-5, "alpha={:?}", acceleration);
        let energy_rate = 52.0*acceleration[0] + 80.0*acceleration[1] + 60.0*acceleration[2];
        assert!(energy_rate.abs() < 1e-3);
    }

    #[test]
    fn rotated_asymmetric_body_uses_world_inertia() {
        let mut body = default_abi_body();
        body.mass = 12.0; body.inv_mass = 1.0 / 12.0; body.is_static = 0; body.is_asleep = 0;
        body.shape_type = shape_type::BOX; body.half_extents = [1.0, 2.0, 3.0];
        body.orientation = [0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2];
        let f = to_fortran_body(&body);
        let torque = [1.0_f32, 0.0, 0.0];
        let mut acceleration = [0.0; 3];
        unsafe { ffi::world_torque_acceleration(&f, torque.as_ptr(), acceleration.as_mut_ptr()); }
        // Local Y rotates onto world X; Iyy = m/3*(hx²+hz²) = 40.
        assert!((acceleration[0] - 0.025).abs() < 1e-6, "alpha={:?}", acceleration);
        assert!(acceleration[1].abs() < 1e-6 && acceleration[2].abs() < 1e-6);
    }

    #[test]
    fn torque_free_asymmetric_rotation_tracks_energy_and_world_momentum() {
        let mut abi = default_abi_body();
        abi.mass = 1.0;
        abi.inv_mass = 1.0;
        abi.is_static = 0;
        abi.is_asleep = 0;
        abi.shape_type = shape_type::BOX;
        abi.half_extents = [0.2, 0.4, 0.6];
        abi.orientation = [0.0, 0.0, 0.0, 1.0];
        abi.angular_velocity = [1.0, 2.0, 3.0];
        let mut body = to_fortran_body(&abi);
        let torque = [0.0_f32; 3];
        let angular_momentum = |body: &FortranRigidBody| {
            let q = normalize_quaternion(body.orientation);
            let local_omega = rotate_vector_by_quaternion(
                body.angular_velocity,
                quaternion_conjugate(q),
            );
            let local_momentum = [
                body.inertia[0][0] * local_omega[0],
                body.inertia[1][1] * local_omega[1],
                body.inertia[2][2] * local_omega[2],
            ];
            rotate_vector_by_quaternion(local_momentum, q)
        };
        let energy = |body: &FortranRigidBody| {
            let momentum = angular_momentum(body);
            0.5 * (0..3)
                .map(|axis| body.angular_velocity[axis] * momentum[axis])
                .sum::<f32>()
        };

        let initial_momentum = angular_momentum(&body);
        let initial_energy = energy(&body);
        let dt = 1.0_f32 / 240.0;
        for _ in 0..(5.0 / dt) as usize {
            let mut acceleration = [0.0_f32; 3];
            unsafe {
                ffi::world_torque_acceleration(
                    &body,
                    torque.as_ptr(),
                    acceleration.as_mut_ptr(),
                );
            }
            body.angular_acceleration = acceleration;
            unsafe { ffi::batch_integrate(&mut body, 1, dt, 0.0, 1, 1); }
        }

        let final_momentum = angular_momentum(&body);
        let momentum_error = (0..3)
            .map(|axis| (final_momentum[axis] - initial_momentum[axis]).powi(2))
            .sum::<f32>()
            .sqrt()
            / initial_momentum.iter().map(|value| value * value).sum::<f32>().sqrt();
        let energy_error = (energy(&body) - initial_energy).abs() / initial_energy;
        eprintln!(
            "torque-free asymmetric top over 5 s: momentum drift={momentum_error:.6}, energy drift={energy_error:.6}"
        );
        assert!(momentum_error < 0.02, "world angular momentum drift: {momentum_error}");
        assert!(energy_error < 0.02, "rotational energy drift: {energy_error}");
    }
}

#[cfg(test)]
mod reaction_tests {
    use super::*;

    fn mechanism() -> ReactionParams {
        ReactionParams { species_count: 3,
            molar_mass: [1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            reactants: [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            products: [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            volume: 1.0, rate_coefficient: 0.5, activation_energy: 0.0,
            reaction_heat: 100.0, heat_capacity: 10.0 }
    }

    #[test]
    fn adaptive_solver_tracks_fast_decay_and_rejects_budget_exhaustion_atomically() {
        let mut reaction = mechanism();
        reaction.species_count = 2;
        reaction.molar_mass = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.reactants = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.products = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.rate_coefficient = 100.0; reaction.reaction_heat = 0.0;
        let mut comp = ReactionComposition { element_count: 1, atoms: [0.0; 32] };
        comp.atoms[0] = 1.0; comp.atoms[4] = 1.0;
        let mut state = ReactionState { moles: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], temperature: 300.0 };
        let mut out = [ReactionOutput::default()];
        let mut report = ReactionSolveStats::default();
        let options = ReactionSolveOptions { relative_tolerance: 1e-3, absolute_moles: 1e-8,
            absolute_temperature: 1e-3, max_steps: 100_000 };
        assert_eq!(unsafe { inertial_step_reaction_network_adaptive(&mut state, &reaction, 1, &comp, 0.1,
            &options, out.as_mut_ptr(), &mut report) }, 1);
        assert!(report.accepted_steps > 0);
        assert!((state.moles[0] - (-10.0_f32).exp()).abs() < 1e-5);
        assert!((state.moles[0] + state.moles[1] - 1.0).abs() < 1e-5);
        let previous = state; out[0].extent = 77.0;
        let limited = ReactionSolveOptions { max_steps: 1, ..options };
        assert_eq!(unsafe { inertial_step_reaction_network_adaptive(&mut state, &reaction, 1, &comp, 0.1,
            &limited, out.as_mut_ptr(), &mut report) }, 0);
        assert_eq!(state.moles, previous.moles);
        assert_eq!(out[0].extent, 77.0);
        assert_eq!(report.status, 0);
    }

    #[test]
    fn adaptive_solver_refines_even_if_both_trials_hit_the_reactant_cap() {
        let mut reaction = mechanism();
        reaction.molar_mass = [1.0, 1.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.rate_coefficient = 1000.0; reaction.reaction_heat = 0.0;
        let mut composition = ReactionComposition { element_count: 1, atoms: [0.0; 32] };
        composition.atoms[0] = 1.0; composition.atoms[4] = 1.0; composition.atoms[8] = 2.0;
        let mut state = ReactionState { moles: [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], temperature: 300.0 };
        let mut output = [ReactionOutput::default()];
        let mut stats = ReactionSolveStats::default();
        let options = ReactionSolveOptions { relative_tolerance: 1e-3, absolute_moles: 1e-8,
            absolute_temperature: 1e-3, max_steps: 100_000 };
        assert_eq!(unsafe { inertial_step_reaction_network_adaptive(&mut state, &reaction, 1, &composition,
            0.01, &options, output.as_mut_ptr(), &mut stats) }, 1);
        assert!(stats.rejected_steps > 0);
        assert!((state.moles[0] - 1.0 / 11.0).abs() < 0.003);
        assert!((state.moles[0] + state.moles[2] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn very_fast_first_order_reaction_preserves_mass_and_heat() {
        let mut reaction = mechanism();
        reaction.species_count = 2;
        reaction.molar_mass = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.reactants = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.products = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        reaction.rate_coefficient = 1e8;
        let mut composition = ReactionComposition { element_count: 1, atoms: [0.0; 32] };
        composition.atoms[0] = 1.0; composition.atoms[4] = 1.0;
        let mut state = ReactionState { moles: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], temperature: 300.0 };
        let mut output = [ReactionOutput::default()];
        let mut stats = ReactionSolveStats::default();
        let options = ReactionSolveOptions { relative_tolerance: 1e-3, absolute_moles: 1e-8,
            absolute_temperature: 1e-3, max_steps: 2000 };
        assert_eq!(unsafe { inertial_step_reaction_network_adaptive(&mut state, &reaction, 1, &composition,
            1.0, &options, output.as_mut_ptr(), &mut stats) }, 1);
        assert!(stats.accepted_steps <= 110 && stats.rejected_steps == 0);
        assert!(state.moles[0] < 1e-6 && (state.moles[1] - 1.0).abs() < 1e-6);
        assert!((state.temperature - 310.0).abs() < 1e-4);
        assert!((output[0].heat_released - 100.0).abs() < 1e-4);
    }

    #[test]
    fn network_tracks_sequential_reactions_and_elements() {
        let mut first = mechanism();
        first.molar_mass = [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        first.reactants = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        first.products = [0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        first.reaction_heat = 10.0;
        let mut second = first;
        second.reactants = first.products;
        second.products = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        second.reaction_heat = 20.0;
        let mut comp = ReactionComposition { element_count: 1, atoms: [0.0; 32] };
        for i in 0..3 { comp.atoms[i * 4] = 1.0; }
        let reactions = [first, second];
        let mut state = ReactionState { moles: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], temperature: 300.0 };
        let mut out = [ReactionOutput::default(); 2];
        assert_eq!(unsafe { inertial_step_reaction_network(&mut state, reactions.as_ptr(), 2, &comp, 1.0, out.as_mut_ptr()) }, 1);
        assert!(state.moles[0] > 0.0 && state.moles[1] > 0.0 && state.moles[2] > 0.0);
        assert!((state.moles[0] + state.moles[1] + state.moles[2] - 1.0).abs() < 1e-5);
        assert!((state.temperature - 300.0 - (out[0].heat_released + out[1].heat_released) / 10.0).abs() < 1e-3);
        let previous = state;
        comp.element_count = 2; comp.atoms[4] = 0.0; comp.atoms[5] = 1.0;
        assert_eq!(unsafe { inertial_step_reaction_network(&mut state, reactions.as_ptr(), 2, &comp, 1.0, out.as_mut_ptr()) }, 0);
        assert_eq!(state.moles, previous.moles);
        assert_eq!(state.temperature, previous.temperature);
    }

    #[test]
    fn reaction_conserves_mass_and_transfers_energy() {
        let p = mechanism();
        let mut s = ReactionState { moles: [2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], temperature: 300.0 };
        let mut o = ReactionOutput::default();
        assert_eq!(unsafe { inertial_step_reaction(&mut s, &p, 1.0, &mut o) }, 1);
        assert!(o.extent > 0.0 && o.extent <= 1.0);
        assert!((s.moles[0] + 2.0 * s.moles[1] + 3.0 * s.moles[2] - 4.0).abs() < 1e-5);
        assert!((o.heat_released - o.extent * 100.0).abs() < 1e-3);
        assert!((s.temperature - (300.0 + o.heat_released / 10.0)).abs() < 1e-3);
    }

    #[test]
    fn unbalanced_mechanism_does_not_mutate_state() {
        let mut p = mechanism(); p.molar_mass[2] = 4.0;
        let mut s = ReactionState { moles: [1.0; 8], temperature: 300.0 };
        let mut o = ReactionOutput { extent: 123.0, heat_released: 456.0 };
        assert_eq!(unsafe { inertial_step_reaction(&mut s, &p, 0.1, &mut o) }, 0);
        assert_eq!(s.moles, [1.0; 8]);
        assert_eq!(s.temperature, 300.0);
        assert_eq!(o.extent, 123.0);
    }

    #[test]
    fn endothermic_reaction_cannot_cross_temperature_floor() {
        let mut p = mechanism(); p.reaction_heat = -1000.0; p.rate_coefficient = 100.0;
        let mut s = ReactionState { moles: [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], temperature: 2.0 };
        let mut o = ReactionOutput::default();
        assert_eq!(unsafe { inertial_step_reaction(&mut s, &p, 1.0, &mut o) }, 1);
        assert!(s.temperature >= 1.0 && s.temperature < 1.001);
        assert!((o.extent - 0.01).abs() < 1e-5);
        assert!((s.moles[0] + 2.0*s.moles[1] + 3.0*s.moles[2] - 3.0).abs() < 1e-5);
    }
}

#[cfg(test)]
mod thermal_tests {
    use super::*;

    #[test]
    fn static_collider_has_thermal_mass_and_stays_fixed() {
        let cfg = PhysicsConfig { max_bodies: 4, world_size: 20.0, cell_size: 2.0, solver_iterations: 1, use_simd: 0 };
        let instance = physics_init(std::ptr::null_mut(), &cfg as *const _ as *const c_void);
        let mut body = default_abi_body();
        body.mass = 0.0; body.inv_mass = 0.0; body.is_static = 1; body.radius = 0.5;
        let id = api_add_body(instance, &body);
        assert!(id >= 0);
        let p = ThermalParams { heat_capacity: 1000.0, ignition_temperature: 400.0,
            burn_rate: 0.5, oxygen_per_fuel: 1.0, heat_of_combustion: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_temperature: 300.0, oxygen_available: 1.0, ..Default::default() };
        let mut s = ThermalState { mass: 1.0, fuel_mass: 1.0, temperature: 500.0, burning: 0 };
        let mut out = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal_body(instance, id, &mut s, &p, &e, 0.1, &mut out) }, 1);
        assert!(s.mass < 1.0 && s.mass > 0.0);
        assert_eq!(api_get_body(instance, id).is_static, 1);
        assert_eq!(api_get_body(instance, id).mass, 0.0);
        assert_eq!(api_get_body(instance, id).velocity, [0.0; 3]);
        assert_eq!(unsafe { inertial_step_thermal_body(instance, id, &mut s, &p, &e, 2.0, &mut out) }, 2);
        assert_eq!(api_get_bodies_count(instance), 0);
        physics_shutdown(instance);
    }

    #[test]
    fn radiative_exchange_heats_cold_body_and_conserves_energy() {
        let mut hot = ThermalState { mass: 1.0, temperature: 1000.0, ..Default::default() };
        let mut cold = ThermalState { mass: 1.0, temperature: 300.0, ..Default::default() };
        assert_eq!(unsafe { inertial_exchange_radiation(&mut hot, &mut cold, 1000.0, 1000.0, 0.1, 0.001) }, 1);
        let received_joules = (cold.temperature - 300.0) * 1000.0;
        assert!(hot.temperature < 1000.0 && cold.temperature > 300.0);
        assert!((hot.temperature + cold.temperature - 1300.0).abs() < 0.001);
        let predicted_joules = 5.6703744e-8_f64 * 0.1 * (1000.0_f64.powi(4) - 300.0_f64.powi(4)) * 0.001;
        assert!((received_joules as f64 - predicted_joules).abs() < 0.1);
        assert_eq!(unsafe { inertial_exchange_radiation(&mut hot, &mut cold, 1000.0, 1000.0, -1.0, 1.0) }, 0);
    }

    #[test]
    fn radiative_network_is_order_independent_and_conserves_energy() {
        let capacities = [500.0_f64, 3_000.0, 1_000.0];
        let initial = [1_200.0_f64, 300.0, 700.0];
        let body_a = [0_i32, 0, 1];
        let body_b = [1_i32, 2, 2];
        let areas = [0.08_f64, 0.2, 0.01];
        let mut forward = initial;
        let mut reverse = initial;
        let mut fine_steps = initial;
        let mut reverse_a = body_a;
        let mut reverse_b = body_b;
        let mut reverse_areas = areas;
        reverse_a.reverse();
        reverse_b.reverse();
        reverse_areas.reverse();

        assert_eq!(unsafe { inertial_exchange_radiation_network(
            forward.as_mut_ptr(), capacities.as_ptr(), 3, body_a.as_ptr(), body_b.as_ptr(),
            areas.as_ptr(), 3, 1.0,
        ) }, 1);
        assert_eq!(unsafe { inertial_exchange_radiation_network(
            reverse.as_mut_ptr(), capacities.as_ptr(), 3, reverse_a.as_ptr(), reverse_b.as_ptr(),
            reverse_areas.as_ptr(), 3, 1.0,
        ) }, 1);
        for _ in 0..100 {
            assert_eq!(unsafe { inertial_exchange_radiation_network(
                fine_steps.as_mut_ptr(), capacities.as_ptr(), 3, body_a.as_ptr(), body_b.as_ptr(),
                areas.as_ptr(), 3, 0.01,
            ) }, 1);
        }
        let initial_energy: f64 = initial.iter().zip(capacities)
            .map(|(temperature, capacity)| temperature * capacity).sum();
        let final_energy: f64 = forward.iter().zip(capacities)
            .map(|(temperature, capacity)| temperature * capacity).sum();
        assert!((final_energy - initial_energy).abs() < 1.0e-8);
        for index in 0..3 {
            assert!((forward[index] - reverse[index]).abs() < 1.0e-8,
                "link order changed body {index}: {} vs {}", forward[index], reverse[index]);
            assert!((forward[index] - fine_steps[index]).abs() < 0.02,
                "network integration did not converge for body {index}: {} vs {}",
                forward[index], fine_steps[index]);
        }
        assert!(forward[0] < initial[0]);
        assert!(forward[1] > initial[1]);
        assert!(forward[2] > initial[2]);

        let before_invalid = forward;
        let invalid_a = [0_i32];
        let invalid_b = [3_i32];
        let invalid_area = [1.0_f64];
        assert_eq!(unsafe { inertial_exchange_radiation_network(
            forward.as_mut_ptr(), capacities.as_ptr(), 3, invalid_a.as_ptr(),
            invalid_b.as_ptr(), invalid_area.as_ptr(), 1, 0.1,
        ) }, 0);
        assert_eq!(forward, before_invalid);
    }

    #[test]
    fn shared_oxygen_allocation_is_fair_and_bounded() {
        let requests = [1.0_f32, 3.0, 0.0];
        let mut allocations = [0.0_f32; 3];
        assert_eq!(unsafe { inertial_allocate_oxygen(requests.as_ptr(), 3, 2.0, allocations.as_mut_ptr()) }, 1);
        assert!(allocations.iter().sum::<f32>() <= 2.0);
        assert!((allocations[0] - 0.5).abs() < 1e-5);
        assert!((allocations[1] - 1.5).abs() < 1e-5);
        assert_eq!(allocations[2], 0.0);
        assert_eq!(unsafe { inertial_allocate_oxygen(requests.as_ptr(), 3, -1.0, allocations.as_mut_ptr()) }, 0);
    }

    #[test]
    fn ablation_uses_only_excess_heat_and_limits_mass() {
        let p = AblationParams { phase_temperature: 400.0, latent_heat: 1000.0 };
        let mut s = ThermalState { mass: 2.0, fuel_mass: 1.0, temperature: 500.0, burning: 1 };
        let mut out = AblationOutput::default();
        assert_eq!(unsafe { inertial_ablate(&mut s, 1.0, &p, &mut out) }, 1);
        assert!((out.mass_lost - 0.2).abs() < 1e-6);
        assert!((out.latent_energy - 200.0).abs() < 1e-4);
        assert!((s.mass - 1.8).abs() < 1e-6);
        assert!((s.fuel_mass - 0.9).abs() < 1e-6);
        assert_eq!(s.temperature, 400.0);
        assert_eq!(out.residual_energy, 0.0);
        let mut consumed = ThermalState { mass: 1.0, fuel_mass: 0.0, temperature: 5000.0, burning: 0 };
        assert_eq!(unsafe { inertial_ablate(&mut consumed, 1.0, &p, &mut out) }, 1);
        assert_eq!(consumed.mass, 0.0);
        assert_eq!(out.mass_lost, 1.0);
        assert!((out.residual_energy - 3600.0).abs() < 0.1);
    }

    #[test]
    fn ablation_updates_rigid_body_mass_and_inertia_atomically() {
        let cfg = PhysicsConfig { max_bodies: 4, world_size: 20.0, cell_size: 2.0, solver_iterations: 1, use_simd: 0 };
        let instance = physics_init(std::ptr::null_mut(), &cfg as *const _ as *const c_void);
        let mut body = default_abi_body();
        body.mass = 2.0; body.inv_mass = 0.5; body.is_static = 0; body.radius = 0.5;
        let id = api_add_body(instance, &body);
        let mut s = ThermalState { mass: 2.0, fuel_mass: 0.0, temperature: 500.0, burning: 0 };
        let p = ThermalParams { heat_capacity: 1.0, ignition_temperature: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_temperature: 500.0, ..Default::default() };
        let abl = AblationParams { phase_temperature: 400.0, latent_heat: 1000.0 };
        let mut out = ThermalOutput::default(); let mut aout = AblationOutput::default();
        assert_eq!(unsafe { inertial_step_thermal_body_v2(instance, id, &mut s, &p, &e, 0.01, &mut out, &abl, &mut aout) }, 1);
        assert!((s.mass - 1.8).abs() < 1e-5);
        assert!((api_get_body(instance, id).mass - s.mass).abs() < 1e-6);
        assert!((aout.mass_lost - 0.2).abs() < 1e-5);
        physics_shutdown(instance);
    }

    #[test]
    fn atmosphere_density_falls_by_e_per_scale_height() {
        let p = AtmosphereProfile { reference_density: 1.0, reference_altitude: 100.0,
            scale_height: 8000.0, temperature: 280.0 };
        let mut density = -1.0;
        assert_eq!(unsafe { inertial_sample_atmosphere(&p, 100.0, &mut density) }, 1);
        assert!((density - 1.0).abs() < 1e-6);
        assert_eq!(unsafe { inertial_sample_atmosphere(&p, 8100.0, &mut density) }, 1);
        assert!((density - (-1.0_f32).exp()).abs() < 1e-6);
        let invalid = AtmosphereProfile { scale_height: 0.0, ..p };
        let previous = density;
        assert_eq!(unsafe { inertial_sample_atmosphere(&invalid, 0.0, &mut density) }, 0);
        assert_eq!(density, previous);
    }

    #[test]
    fn us_standard_atmosphere_matches_reference_layers() {
        let sample = |altitude_m: f32| {
            let mut state = StandardAtmosphereState::default();
            assert_eq!(unsafe { inertial_us_standard_atmosphere(altitude_m, &mut state) }, 1);
            state
        };

        let sea_level = sample(0.0);
        assert!((sea_level.temperature - 288.15).abs() < 1.0e-3);
        assert!((sea_level.pressure - 101_325.0).abs() < 0.1);
        assert!((sea_level.density - 1.225).abs() < 1.0e-4);

        // Geometric height corresponding to 11 km geopotential altitude.
        let tropopause = sample(11_019.07);
        assert!((tropopause.temperature - 216.65).abs() < 1.0e-2);
        assert!((tropopause.pressure - 22_632.1).abs() < 1.0);
        assert!((tropopause.density - 0.36391).abs() < 2.0e-4);

        // 86 km boundary values from the species-based upper-atmosphere table.
        let mesopause = sample(86_000.0);
        assert!((mesopause.temperature - 186.8673).abs() < 1.0e-2);
        assert!((mesopause.pressure - 0.373392).abs() < 2.0e-4);
        assert!((mesopause.density - 6.95791e-6).abs() < 2.0e-9);
    }

    #[test]
    fn conduction_conserves_energy_and_approaches_equilibrium() {
        let mut a = ThermalState { mass: 2.0, temperature: 600.0, ..Default::default() };
        let mut b = ThermalState { mass: 1.0, temperature: 300.0, ..Default::default() };
        let energy_before = 200.0*a.temperature + 200.0*b.temperature;
        assert_eq!(unsafe { inertial_exchange_heat(&mut a, &mut b, 100.0, 200.0, 100.0, 100.0) }, 1);
        let energy_after = 200.0*a.temperature + 200.0*b.temperature;
        assert!((energy_before - energy_after).abs() < 0.1);
        assert!((a.temperature - 450.0).abs() < 1e-3);
        assert!((b.temperature - 450.0).abs() < 1e-3);
    }

    #[test]
    fn invalid_or_overflowing_inputs_do_not_mutate_state() {
        let mut p = ThermalParams { heat_capacity: 1000.0, ignition_temperature: 400.0,
            drag_coefficient: 1.0, area: 1.0, ..Default::default() };
        let mut e = ThermalEnvironment { air_temperature: 300.0, air_density: 1.0,
            relative_velocity: [1.0; 3], ..Default::default() };
        let mut s = ThermalState { mass: 10.0, fuel_mass: 1.0, temperature: 300.0, burning: 0 };
        let mut o = ThermalOutput { fuel_consumed: 123.0, ..Default::default() };
        p.heat_capacity = -1.0;
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 0.01, &mut o) }, 0);
        assert_eq!(s.temperature, 300.0);
        assert_eq!(o.fuel_consumed, 123.0);
        p.heat_capacity = 1000.0;
        e.relative_velocity = [f32::MAX, 0.0, 0.0];
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 0.01, &mut o) }, 0);
        assert_eq!(s.temperature, 300.0);
        assert_eq!(o.fuel_consumed, 123.0);
    }

    #[test]
    fn thermal_body_updates_mass_and_rejects_invalid_handle() {
        let cfg = PhysicsConfig { max_bodies: 4, world_size: 20.0, cell_size: 2.0, solver_iterations: 1, use_simd: 0 };
        let instance = physics_init(std::ptr::null_mut(), &cfg as *const _ as *const c_void);
        assert!(!instance.is_null());
        let mut body = default_abi_body();
        body.mass = 10.0; body.inv_mass = 0.1; body.is_static = 0; body.radius = 0.5;
        let id = api_add_body(instance, &body);
        assert!(id >= 0);
        let p = ThermalParams { heat_capacity: 1000.0, ignition_temperature: 400.0,
            burn_rate: 2.0, oxygen_per_fuel: 2.0, heat_of_combustion: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_temperature: 300.0, oxygen_available: 0.1, ..Default::default() };
        let mut s = ThermalState { mass: 10.0, fuel_mass: 1.0, temperature: 500.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal_body(instance, -1, &mut s, &p, &e, 0.1, &mut o) }, 0);
        assert_eq!(s.mass, 10.0);
        assert_eq!(unsafe { inertial_step_thermal_body(instance, id, &mut s, &p, &e, 0.1, &mut o) }, 1);
        let updated = api_get_body(instance, id);
        assert!((updated.mass - s.mass).abs() < 1e-5);
        assert!((updated.inv_mass - 1.0 / s.mass).abs() < 1e-5);
        let world = unsafe { &*(instance as *const PhysicsInstance) }.state.lock().unwrap();
        let internal = &world.solver.bodies[*world.handle_to_index.get(&id).unwrap()];
        let expected_inertia = 0.4 * s.mass * 0.5 * 0.5;
        assert!((internal.inertia[0][0] - expected_inertia).abs() < 1e-5);
        assert!((internal.inv_inertia[0][0] - 1.0 / expected_inertia).abs() < 1e-5);
        drop(world);
        physics_shutdown(instance);
    }

    #[test]
    fn fully_consumed_thermal_body_is_removed() {
        let cfg = PhysicsConfig { max_bodies: 4, world_size: 20.0, cell_size: 2.0, solver_iterations: 1, use_simd: 0 };
        let instance = physics_init(std::ptr::null_mut(), &cfg as *const _ as *const c_void);
        let mut body = default_abi_body();
        body.mass = 1.0; body.inv_mass = 1.0; body.is_static = 0; body.radius = 0.5;
        let id = api_add_body(instance, &body);
        let p = ThermalParams { heat_capacity: 1000.0, ignition_temperature: 400.0,
            burn_rate: 100.0, oxygen_per_fuel: 1.0, heat_of_combustion: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_temperature: 300.0, oxygen_available: 1.0, ..Default::default() };
        let mut s = ThermalState { mass: 1.0, fuel_mass: 1.0, temperature: 500.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal_body(instance, id, &mut s, &p, &e, 0.01, &mut o) }, 2);
        assert_eq!(api_get_bodies_count(instance), 0);
        physics_shutdown(instance);
    }

    #[test]
    fn drag_opposes_motion_and_heats_body() {
        let p = ThermalParams { area: 1.0, drag_coefficient: 1.0, heating_coefficient: 0.1,
            heat_capacity: 1000.0, ignition_temperature: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_density: 1.0, air_temperature: 300.0,
            relative_velocity: [100.0, 0.0, 0.0], ..Default::default() };
        let mut s = ThermalState { mass: 10.0, fuel_mass: 0.0, temperature: 300.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 0.1, &mut o) }, 1);
        assert!((o.drag_force[0] + 3333.3333).abs() < 0.1);
        assert!((o.aerodynamic_heating - 27777.777).abs() < 0.1);
        assert!((s.temperature - 300.2778).abs() < 0.01);
    }

    #[test]
    fn drag_impulse_does_not_reverse_relative_velocity() {
        let p = ThermalParams { area: 10.0, drag_coefficient: 2.0, heating_coefficient: 1.0,
            heat_capacity: 1000.0, ignition_temperature: 10000.0, ..Default::default() };
        let e = ThermalEnvironment { air_density: 2.0, air_temperature: 300.0,
            relative_velocity: [100.0, 0.0, 0.0], ..Default::default() };
        let mut s = ThermalState { mass: 1.0, fuel_mass: 0.0, temperature: 300.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 1.0, &mut o) }, 1);
        let final_speed = 100.0 + o.drag_force[0] / s.mass;
        assert!(final_speed >= 0.0 && final_speed < 100.0);
        let lost_energy = 0.5 * (100.0_f32.powi(2) - final_speed.powi(2));
        assert!((o.aerodynamic_heating - lost_energy).abs() < 0.1);
    }

    #[test]
    fn drag_remains_bounded_when_body_loses_mass() {
        let p = ThermalParams { area: 10.0, drag_coefficient: 2.0, heating_coefficient: 0.0,
            heat_capacity: 1000.0, ignition_temperature: 400.0, burn_rate: 0.5,
            oxygen_per_fuel: 1.0, heat_of_combustion: 0.0, ..Default::default() };
        let e = ThermalEnvironment { air_density: 2.0, air_temperature: 300.0, oxygen_available: 1.0,
            relative_velocity: [100.0, 0.0, 0.0] };
        let mut s = ThermalState { mass: 1.0, fuel_mass: 0.5, temperature: 500.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 1.0, &mut o) }, 1);
        assert!(s.mass < 0.51 && s.mass > 0.49);
        let final_speed = 100.0 + o.drag_force[0] / s.mass;
        assert!(final_speed >= 0.0 && final_speed < 1.0);
    }

    #[test]
    fn combustion_respects_oxygen_and_mass_budget() {
        let p = ThermalParams { heat_capacity: 1000.0, ignition_temperature: 400.0,
            burn_rate: 2.0, oxygen_per_fuel: 2.0, heat_of_combustion: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_temperature: 300.0, oxygen_available: 0.1, ..Default::default() };
        let mut s = ThermalState { mass: 10.0, fuel_mass: 1.0, temperature: 500.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 0.1, &mut o) }, 1);
        assert!((o.fuel_consumed - 0.05).abs() < 1e-5);
        assert!((o.oxygen_consumed - 0.1).abs() < 1e-5);
        assert!((s.mass - 9.95).abs() < 1e-4);
        assert_eq!(s.burning, 0);
    }

    #[test]
    fn fully_consumed_body_does_not_overheat_from_zero_mass() {
        let p = ThermalParams { heat_capacity: 1000.0, ignition_temperature: 400.0,
            burn_rate: 100.0, oxygen_per_fuel: 1.0, heat_of_combustion: 1000.0, ..Default::default() };
        let e = ThermalEnvironment { air_temperature: 300.0, oxygen_available: 1.0, ..Default::default() };
        let mut s = ThermalState { mass: 1.0, fuel_mass: 1.0, temperature: 500.0, burning: 0 };
        let mut o = ThermalOutput::default();
        assert_eq!(unsafe { inertial_step_thermal(&mut s, &p, &e, 0.01, &mut o) }, 1);
        assert_eq!(s.mass, 0.0);
        assert_eq!(s.burning, 0);
        // The step uses the mean mass while the body burns down from 1 kg to
        // zero, so 1 kJ released into 0.5 kg at 1 kJ/(kg K) raises it by 2 K.
        assert!((s.temperature - 502.0).abs() < 0.001);
    }
}

#[cfg(test)]
mod thermal_nox_tests {
    use super::{inertial_step_thermal_nox, ThermalNoxParams, ThermalNoxState};

    fn params(residence: f64) -> ThermalNoxParams {
        ThermalNoxParams {
            other_gas_moles: 1.0,
            temperature_k: 1800.0,
            pressure_pa: 101_325.0,
            log_o2_dissociation_kp: -10.0,
            hot_residence_time_s: residence,
        }
    }

    fn initial_state() -> ThermalNoxState {
        ThermalNoxState {
            nitrogen_moles: 0.78,
            oxygen_moles: 0.21,
            nitric_oxide_moles: 0.0,
        }
    }

    fn advance(state: &mut ThermalNoxState, p: &ThermalNoxParams) -> i32 {
        unsafe { inertial_step_thermal_nox(state, p) }
    }

    #[test]
    fn formation_conserves_nitrogen_oxygen_and_total_moles() {
        let mut state = initial_state();
        let initial_nitrogen_atoms = 2.0 * state.nitrogen_moles + state.nitric_oxide_moles;
        let initial_oxygen_atoms = 2.0 * state.oxygen_moles + state.nitric_oxide_moles;
        let initial_reactive_moles = state.nitrogen_moles + state.oxygen_moles + state.nitric_oxide_moles;

        assert_eq!(advance(&mut state, &params(0.01)), 1);
        assert!(state.nitric_oxide_moles > 0.0, "hot residence should form thermal NO");
        assert!(state.nitrogen_moles >= 0.0 && state.oxygen_moles >= 0.0);
        assert!((2.0 * state.nitrogen_moles + state.nitric_oxide_moles - initial_nitrogen_atoms).abs() < 1e-12);
        assert!((2.0 * state.oxygen_moles + state.nitric_oxide_moles - initial_oxygen_atoms).abs() < 1e-12);
        assert!((state.nitrogen_moles + state.oxygen_moles + state.nitric_oxide_moles - initial_reactive_moles).abs() < 1e-12);
    }

    #[test]
    fn splitting_residence_time_preserves_result() {
        let mut one_step = initial_state();
        let mut split = initial_state();
        assert_eq!(advance(&mut one_step, &params(0.01)), 1);
        for _ in 0..10 {
            assert_eq!(advance(&mut split, &params(0.001)), 1);
        }
        assert!((one_step.nitrogen_moles - split.nitrogen_moles).abs() < 1e-10);
        assert!((one_step.oxygen_moles - split.oxygen_moles).abs() < 1e-10);
        assert!((one_step.nitric_oxide_moles - split.nitric_oxide_moles).abs() < 1e-10);
    }

    #[test]
    fn zero_residence_is_a_successful_noop_and_invalid_input_is_atomic() {
        let mut state = initial_state();
        let unchanged = state;
        assert_eq!(advance(&mut state, &params(0.0)), 1);
        assert_eq!(state.nitrogen_moles, unchanged.nitrogen_moles);
        assert_eq!(state.oxygen_moles, unchanged.oxygen_moles);
        assert_eq!(state.nitric_oxide_moles, unchanged.nitric_oxide_moles);

        let mut invalid = params(0.01);
        invalid.temperature_k = 400.0;
        assert_eq!(advance(&mut state, &invalid), 0);
        assert_eq!(state.nitrogen_moles, unchanged.nitrogen_moles);
        assert_eq!(state.oxygen_moles, unchanged.oxygen_moles);
        assert_eq!(state.nitric_oxide_moles, unchanged.nitric_oxide_moles);
    }
}


