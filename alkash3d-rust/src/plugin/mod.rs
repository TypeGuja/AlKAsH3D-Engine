// src/plugin/mod.rs
mod abi;
mod light_api;
mod manager;
mod physics_api;
mod scripting_api;

pub use abi::*;
pub use light_api::*;
pub use manager::*;
pub use physics_api::*;
pub use scripting_api::*;

// Вспомогательные структуры для плагинов
use crate::plugin::manager::PluginManager;
use std::ffi::c_void;

/// Finite-residence thermal-NOx state mirrored by `inertial`'s C ABI.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ThermalNoxState {
    pub nitrogen_moles: f64,
    pub oxygen_moles: f64,
    pub nitric_oxide_moles: f64,
}

/// Lean extended-Zeldovich inputs. The engine supplies NASA9's logarithmic Kp.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ThermalNoxParams {
    pub other_gas_moles: f64,
    pub temperature_k: f64,
    pub pressure_pa: f64,
    pub log_o2_dissociation_kp: f64,
    pub hot_residence_time_s: f64,
}

/// Input for Inertial's Fortran octane/air cycle material balance.
/// Masses are kg; exhaust state uses K and Pa.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OctaneCombustionInput {
    pub fuel_mass_kg: f64,
    pub dry_air_mass_kg: f64,
    pub combustion_fraction: f64,
    pub exhaust_temperature_k: f64,
    pub exhaust_pressure_pa: f64,
}

/// Exhaust species order: CO2, H2O(v), O2, N2, Ar, unburned C8H18.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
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

/// Те же C-структуры, что в Inertial. Одна лампа хранит состояние между
/// кадрами, а FirstFires получает уже рассчитанный спектр и яркость.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DischargeLampState {
    pub powered: i32,
    pub ignited: i32,
    pub electron_density: f32,
    pub excitation: [f32; 3],
    pub gas_temperature: f32,
    pub arc_current: f32,
    pub ballast_current: f32,
    pub restrike_remaining: f32,
    pub phase: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
/// C-compatible lumped discharge model. SI units: pressure atm, volume L,
/// temperatures K, thermal capacity J/K, cooling W/K, and rates 1/s.
/// Electrical power is supply_voltage × arc_current, deposited in the lamp
/// thermal node; ballast losses and arc-tube voltage are not separate inputs.
pub struct DischargeLampParams {
    pub supply_voltage: f32,
    pub nominal_current: f32,
    pub gas_pressure: f32,
    pub volume_l: f32,
    pub ambient_temperature: f32,
    pub thermal_mass: f32,
    pub cooling_rate: f32,
    pub ballast_response: f32,
    pub ignition_field: f32,
    pub restrike_seconds: f32,
    pub visible_efficiency: f32,
    pub flicker_strength: f32,
    pub line_rgb: [f32; 9],
}

impl Default for DischargeLampParams {
    fn default() -> Self {
        Self {
            supply_voltage: 230.0,
            nominal_current: 0.43,
            gas_pressure: 1.0,
            volume_l: 0.8,
            ambient_temperature: 293.15,
            thermal_mass: 35.0,
            cooling_rate: 0.75,
            ballast_response: 9.0,
            ignition_field: 170.0,
            restrike_seconds: 0.12,
            visible_efficiency: 0.24,
            flicker_strength: 0.025,
            line_rgb: [0.25, 0.35, 1.0, 0.35, 0.80, 1.0, 0.90, 0.95, 1.0],
        }
    }
}

/// Versioned lamp parameters with explicit arc voltage and ballast efficiency.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct DischargeLampParamsV2 {
    pub base: DischargeLampParams,
    pub arc_voltage: f32,
    pub ballast_efficiency: f32,
}

impl Default for DischargeLampParamsV2 {
    fn default() -> Self {
        Self { base: DischargeLampParams::default(), arc_voltage: 90.0, ballast_efficiency: 0.90 }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DischargeLampOutput {
    pub rgb: [f32; 3],
    pub line_power: [f32; 3],
    pub visible_intensity: f32,
    pub radiant_power: f32,
    pub electrical_power: f32,
    pub arc_current: f32,
    pub gas_temperature: f32,
    pub flicker: f32,
    pub ignited: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct DischargeLampOutputV2 {
    pub base: DischargeLampOutput,
    pub input_power_w: f32,
    pub ballast_loss_w: f32,
}

/// C ABI state for neutral-sodium 3p upper levels; populations are m^-3.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SodiumPhotonState {
    pub upper_density_m3: [f32; 2],
}
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SodiumPhotonParams {
    pub electron_temperature_ev: f32,
    pub electron_density_m3: f32,
    pub sodium_density_m3: f32,
    pub volume_m3: f32,
    pub escape_probability: f32,
}
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SodiumPhotonOutput {
    pub rgb: [f32; 3],
    /// W per line, order D1 (589.592 nm), D2 (588.995 nm).
    pub line_power_w: [f32; 2],
    /// Escaping photons per second, in the same D1/D2 order.
    pub photon_rate_s: [f32; 2],
    pub upper_density_m3: [f32; 2],
    pub visible_flux_lm: f32,
    pub radiant_power_w: f32,
    /// Net energy transferred from electrons into atomic excitation, W.
    pub electron_energy_loss_w: f32,
}
/// Antoine coefficients are normalized to `log10(P_sat / Pa) = A -
/// B/(T_K+C_K)`. `mass_transfer_coefficient_m_s` is the gas-film coefficient.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AntoineMassTransferParams {
    pub a: f32,
    pub b: f32,
    pub c_k: f32,
    pub minimum_k: f32,
    pub maximum_k: f32,
    pub molar_mass_kg_mol: f32,
    pub surface_area_m2: f32,
    pub mass_transfer_coefficient_m_s: f32,
    pub latent_heat_j_kg: f32,
}

/// Extended binary-gas transfer inputs for the Spalding/Stefan correction.
/// The legacy `AntoineMassTransferParams` ABI remains unchanged.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AntoineMassTransferStefanParams {
    pub base: AntoineMassTransferParams,
    pub total_pressure_pa: f32,
    pub carrier_molar_mass_kg_mol: f32,
}

impl AntoineMassTransferParams {
    /// Estimate mass-specific latent heat from the local Antoine pressure
    /// slope using the ideal-vapour Clausius–Clapeyron relation. This is
    /// thermodynamically consistent with the configured fit, but neglects
    /// liquid molar volume and inherits the fit's error near its limits.
    pub fn latent_heat_from_antoine_j_kg(
        &self,
        temperature_k: f32,
    ) -> Result<f32, &'static str> {
        let temperature = f64::from(temperature_k);
        let denominator = temperature + f64::from(self.c_k);
        let molar_mass = f64::from(self.molar_mass_kg_mol);
        let b = f64::from(self.b);
        if !temperature.is_finite() || !self.minimum_k.is_finite() || !self.maximum_k.is_finite()
            || temperature < f64::from(self.minimum_k)
            || temperature > f64::from(self.maximum_k)
            || !denominator.is_finite() || denominator <= 0.0
            || !b.is_finite() || b <= 0.0
            || !molar_mass.is_finite() || molar_mass <= 0.0
        {
            return Err("Antoine latent-heat temperature or coefficients are invalid");
        }
        const GAS_CONSTANT_J_PER_MOL_K: f64 = 8.314_462_618_153_24;
        let molar_heat = GAS_CONSTANT_J_PER_MOL_K
            * std::f64::consts::LN_10
            * b
            * (temperature / denominator).powi(2);
        let specific_heat = molar_heat / molar_mass;
        if !specific_heat.is_finite() || specific_heat <= 0.0 || specific_heat > f32::MAX as f64 {
            return Err("Antoine latent-heat result is outside the supported range");
        }
        Ok(specific_heat as f32)
    }

    /// NIST Antoine fit for water over 255.9–373.0 K. The NIST pressure is
    /// in bar; `a` is shifted to the engine's Pa convention. The supplied
    /// latent heat is used when the engine source is in constant mode.
    pub fn water(
        surface_area_m2: f32,
        mass_transfer_coefficient_m_s: f32,
        latent_heat_j_kg: f32,
    ) -> Result<Self, &'static str> {
        if !surface_area_m2.is_finite() || surface_area_m2 <= 0.0
            || !mass_transfer_coefficient_m_s.is_finite()
            || mass_transfer_coefficient_m_s < 0.0
            || !latent_heat_j_kg.is_finite() || latent_heat_j_kg <= 0.0
        {
            return Err("water transfer area, film coefficient, or latent heat is invalid");
        }
        Ok(Self {
            // log10(P_bar) = 4.6543 - 1435.264 / (T_K - 64.848);
            // 1 bar = 1e5 Pa, so add 5 to A.
            a: 9.6543,
            b: 1435.264,
            c_k: -64.848,
            minimum_k: 255.9,
            maximum_k: 373.0,
            molar_mass_kg_mol: 0.018_015_28,
            surface_area_m2,
            mass_transfer_coefficient_m_s,
            latent_heat_j_kg,
        })
    }

    /// NIST Antoine fit for pure ethanol over 273.0–351.70 K. The NIST
    /// pressure is in bar; `a` is shifted to the engine's Pa convention. The
    /// supplied latent heat is used when the engine source is in constant mode.
    pub fn ethanol(
        surface_area_m2: f32,
        mass_transfer_coefficient_m_s: f32,
        latent_heat_j_kg: f32,
    ) -> Result<Self, &'static str> {
        if !surface_area_m2.is_finite() || surface_area_m2 <= 0.0
            || !mass_transfer_coefficient_m_s.is_finite()
            || mass_transfer_coefficient_m_s < 0.0
            || !latent_heat_j_kg.is_finite() || latent_heat_j_kg <= 0.0
        {
            return Err("ethanol transfer area, film coefficient, or latent heat is invalid");
        }
        Ok(Self {
            // log10(P_bar) = 5.37229 - 1670.409 / (T_K - 40.191);
            // 1 bar = 1e5 Pa, so add 5 to A.
            a: 10.372_29,
            b: 1670.409,
            c_k: -40.191,
            minimum_k: 273.0,
            maximum_k: 351.70,
            molar_mass_kg_mol: 0.046_068_44,
            surface_area_m2,
            mass_transfer_coefficient_m_s,
            latent_heat_j_kg,
        })
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct AntoineMassTransferOutput {
    pub saturation_pressure_pa: f32,
    /// Positive evaporates; negative condenses.
    pub transferred_mass_kg: f32,
    /// Signed latent energy. The low-level kernel reports configured mass
    /// times vaporization enthalpy; the coupled fixed-volume body method
    /// returns the internal-energy phase change instead.
    pub latent_energy_j: f32,
}
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct SpectralLightOutput {
    pub rgb: [f32; 3],
    pub luminous_flux_lm: f32,
    pub radiant_power_w: f32,
}
type SpectralPhotometry =
    unsafe extern "C" fn(*const f32, *const f32, *mut SpectralLightOutput) -> i32;
type SpectralPhotometrySamples =
    unsafe extern "C" fn(*const f32, *const f32, i32, *mut SpectralLightOutput) -> i32;

/// Narrow-line spectrum supplied as wavelengths and relative radiant powers.
#[derive(Debug, Clone, Copy)]
pub struct DischargeLineProfile {
    pub wavelength_nm: [f32; 3],
    pub power_fraction: [f32; 3],
}

impl DischargeLineProfile {
    /// Neutral sodium D2/D1 doublet; relative weights follow the NIST Na I
    /// persistent-line intensity ratio. Pressure broadening is not included.
    pub const fn sodium_d_doublet() -> Self {
        Self {
            wavelength_nm: [588.995, 589.592, 589.592],
            power_fraction: [2.0 / 3.0, 1.0 / 3.0, 0.0],
        }
    }
}

/// Discretized measured emission spectrum. Each fraction is the integrated
/// radiant-power share represented by its wavelength sample or bin.
#[derive(Debug, Clone)]
pub struct SampledLampSpectrum {
    wavelength_nm: Vec<f32>,
    power_fraction: Vec<f32>,
    rgb: [f32; 3],
    luminous_efficacy_lm_per_w: f32,
}

impl SampledLampSpectrum {
    pub fn new(
        physics: &PhysicsPlugin,
        wavelength_nm: Vec<f32>,
        power_fraction: Vec<f32>,
    ) -> Result<Self, &'static str> {
        if wavelength_nm.is_empty()
            || wavelength_nm.len() > 4096
            || wavelength_nm.len() != power_fraction.len()
            || wavelength_nm
                .iter()
                .any(|wavelength| !wavelength.is_finite() || !(360.0..=830.0).contains(wavelength))
            || wavelength_nm.windows(2).any(|pair| pair[0] >= pair[1])
            || power_fraction
                .iter()
                .any(|fraction| !fraction.is_finite() || *fraction < 0.0)
        {
            return Err("spectrum needs 1..4096 ordered visible wavelengths and matching nonnegative powers");
        }
        let sum = power_fraction.iter().map(|v| *v as f64).sum::<f64>();
        if !sum.is_finite() || sum <= 0.0 {
            return Err("spectrum radiant-power fractions must have a positive finite sum");
        }
        let power_fraction: Vec<f32> = power_fraction
            .into_iter()
            .map(|fraction| (fraction as f64 / sum) as f32)
            .collect();
        let photometry = physics.spectral_light_output_samples(&power_fraction, &wavelength_nm)?;
        Ok(Self {
            wavelength_nm,
            power_fraction,
            rgb: photometry.rgb,
            luminous_efficacy_lm_per_w: photometry.luminous_flux_lm,
        })
    }

    pub fn wavelength_nm(&self) -> &[f32] {
        &self.wavelength_nm
    }

    pub fn power_fraction(&self) -> &[f32] {
        &self.power_fraction
    }
}

/// Cold-to-hot emission profile for lamps whose spectrum changes while they
/// warm up (for example, a high-pressure sodium arc tube). The two endpoint
/// spectra should come from measurements of the same lamp at the configured
/// temperatures. Between them, XYZ radiant contributions are blended by gas
/// temperature; this is an interpolation model, not a plasma solver.
#[derive(Debug, Clone)]
pub struct TemperatureBlendedLampSpectrum {
    cold: SampledLampSpectrum,
    hot: SampledLampSpectrum,
    cold_temperature_k: f32,
    hot_temperature_k: f32,
}

impl TemperatureBlendedLampSpectrum {
    pub fn new(
        cold: SampledLampSpectrum,
        hot: SampledLampSpectrum,
        cold_temperature_k: f32,
        hot_temperature_k: f32,
    ) -> Result<Self, &'static str> {
        if !cold_temperature_k.is_finite()
            || !hot_temperature_k.is_finite()
            || cold_temperature_k <= 0.0
            || hot_temperature_k <= cold_temperature_k
        {
            return Err("spectrum transition temperatures must be finite, positive, and increasing");
        }
        Ok(Self { cold, hot, cold_temperature_k, hot_temperature_k })
    }

    fn at_temperature(&self, temperature_k: f32) -> ( [f32; 3], f32 ) {
        let t = ((temperature_k - self.cold_temperature_k)
            / (self.hot_temperature_k - self.cold_temperature_k))
            .clamp(0.0, 1.0);
        blend_spectral_photometry(&self.cold, &self.hot, t)
    }
}

/// Mix two normalized linear-sRGB chromaticities in XYZ using their measured
/// photopic efficacy to recover the relative Y scale per radiant watt.
fn blend_spectral_photometry(
    cold: &SampledLampSpectrum,
    hot: &SampledLampSpectrum,
    hot_fraction: f32,
) -> ([f32; 3], f32) {
    fn to_scaled_xyz(spectrum: &SampledLampSpectrum) -> [f64; 3] {
        let [r, g, b] = spectrum.rgb.map(f64::from);
        let mut xyz = [
            0.4124 * r + 0.3576 * g + 0.1805 * b,
            0.2126 * r + 0.7152 * g + 0.0722 * b,
            0.0193 * r + 0.1192 * g + 0.9505 * b,
        ];
        let target_y = f64::from(spectrum.luminous_efficacy_lm_per_w) / 683.0;
        let scale = target_y / xyz[1].max(1.0e-20);
        xyz.iter_mut().for_each(|v| *v *= scale);
        xyz
    }

    let f = f64::from(hot_fraction.clamp(0.0, 1.0));
    let cold_xyz = to_scaled_xyz(cold);
    let hot_xyz = to_scaled_xyz(hot);
    let xyz = std::array::from_fn::<_, 3, _>(|i| cold_xyz[i] * (1.0 - f) + hot_xyz[i] * f);
    let rgb = [
        3.2406 * xyz[0] - 1.5372 * xyz[1] - 0.4986 * xyz[2],
        -0.9689 * xyz[0] + 1.8758 * xyz[1] + 0.0415 * xyz[2],
        0.0557 * xyz[0] - 0.2040 * xyz[1] + 1.0570 * xyz[2],
    ];
    let rgb = rgb.map(|v| v.max(0.0));
    let sum = rgb.iter().sum::<f64>();
    let efficacy = (683.0 * xyz[1]).clamp(0.0, 683.0) as f32;
    if sum > 1.0e-20 {
        (rgb.map(|v| (v / sum) as f32), efficacy)
    } else {
        ([0.0; 3], 0.0)
    }
}
type ApplyElectricLampOutput = extern "C" fn(*mut c_void, u32, *const ElectricLampOutput) -> i32;

/// C ABI-compatible state for a tungsten filament lamp. Temperatures are K.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct IncandescentLampState {
    pub powered: i32,
    pub filament_temperature: f32,
    pub current: f32,
    pub resistance: f32,
    pub electrical_power: f32,
}
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct IncandescentLampParams {
    pub voltage: f32,
    pub rated_power: f32,
    pub ambient_temperature: f32,
    pub rated_filament_temperature: f32,
    pub thermal_capacity: f32,
    pub surface_area: f32,
    pub emissivity: f32,
    pub convection_htc: f32,
    pub source_resistance: f32,
}
impl Default for IncandescentLampParams {
    fn default() -> Self {
        Self {
            voltage: 230.0,
            rated_power: 60.0,
            ambient_temperature: 293.15,
            rated_filament_temperature: 2800.0,
            thermal_capacity: 0.01,
            surface_area: 5.0e-5,
            emissivity: 0.34,
            convection_htc: 0.0,
            source_resistance: 0.5,
        }
    }
}
/// C ABI-compatible state and parameters for a constant-current LED.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct LedLampState {
    pub powered: i32,
    pub junction_temperature: f32,
    pub current: f32,
    pub electrical_power: f32,
}
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct LedLampParams {
    pub supply_voltage: f32,
    pub drive_current: f32,
    pub forward_voltage: f32,
    pub ambient_temperature: f32,
    pub thermal_capacity: f32,
    pub thermal_resistance: f32,
    pub radiant_efficiency: f32,
    pub luminous_efficacy: f32,
    pub reference_temperature: f32,
    pub flux_temp_coefficient: f32,
    pub voltage_temp_coefficient: f32,
    pub rgb: [f32; 3],
    pub rgb_temp_coefficient: [f32; 3],
}
impl Default for LedLampParams {
    fn default() -> Self {
        Self {
            supply_voltage: 12.0,
            drive_current: 0.35,
            forward_voltage: 3.0,
            ambient_temperature: 293.15,
            thermal_capacity: 0.03,
            thermal_resistance: 20.0,
            radiant_efficiency: 0.35,
            luminous_efficacy: 300.0,
            reference_temperature: 298.15,
            flux_temp_coefficient: -0.0015,
            voltage_temp_coefficient: -0.002,
            rgb: [1.0, 1.0, 1.0],
            rgb_temp_coefficient: [0.0002, 0.0002, -0.001],
        }
    }
}
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ElectricLampOutput {
    pub rgb: [f32; 3],
    pub visible_intensity: f32,
    pub radiant_power: f32,
    pub electrical_power: f32,
    pub current: f32,
    pub temperature: f32,
    /// Non-radiative heat transferred to surrounding air or package (W).
    pub nonradiative_heat_power: f32,
}
type StepIncandescentLamp = unsafe extern "C" fn(
    *mut IncandescentLampState,
    *const IncandescentLampParams,
    f32,
    *mut ElectricLampOutput,
) -> i32;
type ResetIncandescentLamp =
    unsafe extern "C" fn(*mut IncandescentLampState, *const IncandescentLampParams) -> i32;
type StepLedLamp = unsafe extern "C" fn(
    *mut LedLampState,
    *const LedLampParams,
    f32,
    *mut ElectricLampOutput,
) -> i32;
type ResetLedLamp = unsafe extern "C" fn(*mut LedLampState, *const LedLampParams) -> i32;

type StepDischargeLamp = extern "C" fn(
    *mut DischargeLampState,
    *const DischargeLampParams,
    f32,
    *mut DischargeLampOutput,
) -> i32;
type ResetDischargeLamp = extern "C" fn(*mut DischargeLampState, *const DischargeLampParams) -> i32;
type StepDischargeLampV2 = extern "C" fn(*mut DischargeLampState, *const DischargeLampParamsV2, f32, *mut DischargeLampOutputV2) -> i32;
type ResetDischargeLampV2 = extern "C" fn(*mut DischargeLampState, *const DischargeLampParamsV2) -> i32;
type StepSodiumPhotonModel = extern "C" fn(
    *mut SodiumPhotonState,
    *const SodiumPhotonParams,
    f32,
    *mut SodiumPhotonOutput,
) -> i32;
type StepSodiumPhotonModelWithQuenching = extern "C" fn(
    *mut SodiumPhotonState,
    *const SodiumPhotonParams,
    f32,
    f32,
    *mut SodiumPhotonOutput,
    *mut f32,
) -> i32;
type ResetSodiumPhotonModel = extern "C" fn(*mut SodiumPhotonState) -> i32;
type SodiumNumberDensityFromPressure = extern "C" fn(f32, f32, *mut f32) -> i32;
type SodiumSaturationPressure = extern "C" fn(f32, *mut f32) -> i32;
type AntoineSaturationPressure = extern "C" fn(f32, f32, f32, f32, f32, f32, *mut f32) -> i32;
type SetPhysicsBodyMass = extern "C" fn(*mut c_void, i32, f32) -> i32;
type StepAntoineMassTransfer = extern "C" fn(
    *const AntoineMassTransferParams,
    f32,
    f32,
    f32,
    f32,
    f32,
    f32,
    *mut AntoineMassTransferOutput,
) -> i32;
type StepAntoineMassTransferStefan = extern "C" fn(
    *const AntoineMassTransferStefanParams,
    f32, f32, f32, f32, f32, f32,
    *mut AntoineMassTransferOutput,
) -> i32;
type ApplyDischargeOutput = extern "C" fn(*mut c_void, u32, *const DischargeLampOutput) -> i32;

/// ABI of Inertial's parameter-driven thermal model; temperatures are kelvin.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalParams {
    pub area: f32,
    pub drag_coefficient: f32,
    pub heating_coefficient: f32,
    pub heat_capacity: f32,
    pub heat_transfer: f32,
    pub emissivity: f32,
    pub ignition_temperature: f32,
    pub burn_rate: f32,
    pub oxygen_per_fuel: f32,
    pub heat_of_combustion: f32,
}

/// Common fuels for the lumped thermal combustion model. These provide
/// stoichiometric oxygen demand and lower heating value; burn-rate, ignition
/// and heat-transfer parameters still depend on material and geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuelKind {
    Hydrogen,
    Methane,
    Propane,
    Ethanol,
    Gasoline,
    DryWood,
    Carbon,
}

#[derive(Debug, Clone, Copy)]
struct FuelFormula {
    carbon: f64,
    hydrogen: f64,
    oxygen: f64,
    lower_heating_value_j_per_kg: f64,
    gas_phase: bool,
}

impl FuelFormula {
    fn molar_mass_kg_per_mol(self) -> f64 {
        0.012_011 * self.carbon + 0.001_008 * self.hydrogen + 0.015_999 * self.oxygen
    }

    fn stoichiometric_oxygen_moles(self) -> f64 {
        self.carbon + 0.25 * self.hydrogen - 0.5 * self.oxygen
    }
}

impl FuelKind {
    fn formula(self) -> FuelFormula {
        let (carbon, hydrogen, oxygen, lower_heating_value_j_per_kg, gas_phase) = match self {
            Self::Hydrogen => (0.0, 2.0, 0.0, 120.0e6, true),
            Self::Methane => (1.0, 4.0, 0.0, 50.0e6, true),
            Self::Propane => (3.0, 8.0, 0.0, 46.4e6, true),
            Self::Ethanol => (2.0, 6.0, 1.0, 26.8e6, false),
            Self::Gasoline => (8.0, 18.0, 0.0, 43.0e6, false),
            Self::DryWood => (1.0, 1.44, 0.66, 15.0e6, false),
            Self::Carbon => (1.0, 0.0, 0.0, 32.8e6, false),
        };
        FuelFormula {
            carbon,
            hydrogen,
            oxygen,
            lower_heating_value_j_per_kg,
            gas_phase,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FuelProperties {
    pub oxygen_per_fuel: f32,
    pub lower_heating_value: f32,
}

impl FuelKind {
    pub fn properties(self) -> FuelProperties {
        let formula = self.formula();
        FuelProperties {
            oxygen_per_fuel: (0.031_998 * formula.stoichiometric_oxygen_moles()
                / formula.molar_mass_kg_per_mol()) as f32,
            lower_heating_value: formula.lower_heating_value_j_per_kg as f32,
        }
    }
}

impl ThermalParams {
    /// Set the oxygen requirement and lower heating value for a fuel.
    pub fn set_fuel(&mut self, fuel: FuelKind) {
        let p = fuel.properties();
        self.oxygen_per_fuel = p.oxygen_per_fuel;
        self.heat_of_combustion = p.lower_heating_value;
    }
}

fn fixed_volume_reaction_heat(enthalpy_release_j: f64, delta_gas_moles: f64) -> f32 {
    const GAS_CONSTANT_J_PER_MOL_K: f64 = 8.314_462_618_153_24;
    const REFERENCE_TEMPERATURE_K: f64 = 298.15;
    (enthalpy_release_j + delta_gas_moles * GAS_CONSTANT_J_PER_MOL_K * REFERENCE_TEMPERATURE_K)
        as f32
}

// NIST standard formation enthalpies at 298.15 K, in J/mol. Carbon and O2
// are in their reference states, so these constants also define char and CO
// oxidation without a second, independently rounded heat value.
const FORMATION_ENTHALPY_CO_J_PER_MOL: f64 = -110_530.0;
const FORMATION_ENTHALPY_CO2_J_PER_MOL: f64 = -393_510.0;
const FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL: f64 = -241_826.0;
const FORMATION_ENTHALPY_WATER_LIQUID_J_PER_MOL: f64 = -285_830.0;
const CO_OXIDATION_ENTHALPY_J_PER_MOL: f64 =
    FORMATION_ENTHALPY_CO_J_PER_MOL - FORMATION_ENTHALPY_CO2_J_PER_MOL;

/// Builds a mass- and element-balanced global complete-oxidation reaction for
/// a fuel. The lower-heating-value estimate is converted to fixed-volume
/// internal-energy release at 298.15 K using the ideal-gas mole change. The
/// supplied Arrhenius values must be calibrated; this is not a flame mechanism.
pub fn complete_combustion_reaction(
    fuel: FuelKind,
    volume: f32,
    heat_capacity: f32,
    rate_coefficient: f32,
    activation_energy: f32,
) -> Result<(crate::ReactionParams, crate::ReactionComposition), &'static str> {
    if !volume.is_finite()
        || volume <= 0.0
        || !heat_capacity.is_finite()
        || heat_capacity <= 0.0
        || !rate_coefficient.is_finite()
        || rate_coefficient < 0.0
        || !activation_energy.is_finite()
        || activation_energy < 0.0
    {
        return Err("combustion cell parameters are invalid or non-finite");
    }
    // Approximate formulas are only used for fuels without a single pure
    // molecular composition (gasoline and dry wood).
    let formula = fuel.formula();
    let (carbon, hydrogen, oxygen) = (formula.carbon, formula.hydrogen, formula.oxygen);
    let lhv = formula.lower_heating_value_j_per_kg;
    let fuel_mass = formula.molar_mass_kg_per_mol();
    let oxygen_moles = formula.stoichiometric_oxygen_moles();
    if fuel_mass <= 0.0 || oxygen_moles < 0.0 {
        return Err("invalid complete-combustion formula");
    }
    let product_water = hydrogen * 0.5;
    let fuel_gas_moles = if formula.gas_phase { 1.0 } else { 0.0 };
    let delta_gas_moles = carbon + product_water - oxygen_moles - fuel_gas_moles;
    let reaction_heat = fixed_volume_reaction_heat((lhv * fuel_mass) as f64, delta_gas_moles);
    if !reaction_heat.is_finite() || reaction_heat < 0.0 {
        return Err("fuel energy is invalid for the fixed-volume reaction model");
    }
    let params = crate::ReactionParams {
        species_count: 4,
        molar_mass: [
            fuel_mass as f32, 0.031_998, 0.044_009, 0.018_015, 0.0, 0.0, 0.0, 0.0,
        ],
        reactants: [1.0, oxygen_moles as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, carbon as f32, product_water as f32, 0.0, 0.0, 0.0, 0.0],
        volume,
        rate_coefficient,
        activation_energy,
        reaction_heat,
        heat_capacity,
    };
    let mut atoms = [0.0; 32];
    atoms[0..4].copy_from_slice(&[carbon as f32, hydrogen as f32, oxygen as f32, 0.0]);
    atoms[4..8].copy_from_slice(&[0.0, 0.0, 2.0, 0.0]);
    atoms[8..12].copy_from_slice(&[1.0, 0.0, 2.0, 0.0]);
    atoms[12..16].copy_from_slice(&[0.0, 2.0, 1.0, 0.0]);
    let composition = crate::ReactionComposition {
        element_count: 3,
        atoms,
    };
    Ok((params, composition))
}

/// Builds balanced complete, CO-producing, and CO-afterburning channels.
/// Species order is `[fuel, O2, CO, CO2, H2O]`; the returned composition uses
/// element order `[C, H, O]`. All three Arrhenius rates must be calibrated for
/// the intended mechanism. Reaction energies are converted from lower heating
/// values to fixed-volume internal-energy release at 298.15 K. This does not
/// predict equilibrium or soot yield.
pub fn fuel_oxidation_channels(
    fuel: FuelKind,
    volume: f32,
    heat_capacity: f32,
    complete_rate: f32,
    complete_activation_energy: f32,
    co_rate: f32,
    co_activation_energy: f32,
    co_burn_rate: f32,
    co_burn_activation_energy: f32,
) -> Result<(Vec<crate::ReactionParams>, crate::ReactionComposition), &'static str> {
    let values = [
        volume,
        heat_capacity,
        complete_rate,
        complete_activation_energy,
        co_rate,
        co_activation_energy,
        co_burn_rate,
        co_burn_activation_energy,
    ];
    if values.iter().any(|v| !v.is_finite())
        || volume <= 0.0
        || heat_capacity <= 0.0
        || complete_rate < 0.0
        || complete_activation_energy < 0.0
        || co_rate < 0.0
        || co_activation_energy < 0.0
        || co_burn_rate < 0.0
        || co_burn_activation_energy < 0.0
    {
        return Err("combustion channel parameters are invalid or non-finite");
    }
    let formula = fuel.formula();
    let (carbon, hydrogen, fuel_oxygen) = (formula.carbon, formula.hydrogen, formula.oxygen);
    let lhv = formula.lower_heating_value_j_per_kg;
    let fuel_mass = formula.molar_mass_kg_per_mol();
    let complete_o2 = formula.stoichiometric_oxygen_moles();
    let co_o2 = carbon * 0.5 + hydrogen * 0.25 - fuel_oxygen * 0.5;
    if fuel_mass <= 0.0 || complete_o2 < 0.0 || co_o2 < 0.0 {
        return Err("invalid complete-combustion formula");
    }
    let molar_mass = [
        fuel_mass as f32, 0.031_998, 0.028_010, 0.044_009, 0.018_015, 0.0, 0.0, 0.0,
    ];
    let water = hydrogen * 0.5;
    let fuel_gas_moles = if formula.gas_phase { 1.0 } else { 0.0 };
    let complete_delta_gas_moles = carbon + water - complete_o2 - fuel_gas_moles;
    let complete_heat = fixed_volume_reaction_heat(
        (lhv * fuel_mass) as f64,
        complete_delta_gas_moles,
    );
    if !complete_heat.is_finite() || complete_heat < 0.0 {
        return Err("fuel energy is invalid for the fixed-volume reaction model");
    }
    let mut reactions = vec![crate::ReactionParams {
        species_count: 5,
        molar_mass,
        reactants: [1.0, complete_o2 as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, carbon as f32, water as f32, 0.0, 0.0, 0.0],
        volume,
        rate_coefficient: complete_rate,
        activation_energy: complete_activation_energy,
        reaction_heat: complete_heat,
        heat_capacity,
    }];
    if carbon > 0.0 {
        // This path leaves about 283 kJ/mol of oxidation energy in CO instead
        // of releasing it as CO2 in the same step.
        let co_delta_gas_moles = carbon + water - co_o2 - fuel_gas_moles;
        let co_channel_heat = fixed_volume_reaction_heat(
            (lhv * fuel_mass - carbon * CO_OXIDATION_ENTHALPY_J_PER_MOL) as f64,
            co_delta_gas_moles,
        );
        if !co_channel_heat.is_finite() || co_channel_heat < 0.0 {
            return Err("CO-producing channel has negative heat release");
        }
        // CO oxidation uses the same standard formation enthalpies as the
        // partial-oxidation channel above: ΔH = 282.98 kJ/mol at 298.15 K.
        // Keeping one value makes the two-step path sum exactly to the
        // configured complete-oxidation LHV (apart from f32 rounding).
        reactions.push(crate::ReactionParams {
            species_count: 5,
            molar_mass,
            reactants: [1.0, co_o2 as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            products: [0.0, 0.0, carbon as f32, 0.0, water as f32, 0.0, 0.0, 0.0],
            volume,
            rate_coefficient: co_rate,
            activation_energy: co_activation_energy,
            reaction_heat: co_channel_heat,
            heat_capacity,
        });
        // CO can continue oxidizing after leaving a fuel-rich region.
        reactions.push(crate::ReactionParams {
            species_count: 5,
            molar_mass,
            reactants: [0.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            products: [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
            volume,
            rate_coefficient: co_burn_rate,
            activation_energy: co_burn_activation_energy,
            reaction_heat: fixed_volume_reaction_heat(CO_OXIDATION_ENTHALPY_J_PER_MOL, -0.5),
            heat_capacity,
        });
    }
    let mut atoms = [0.0; 32];
    atoms[0..4].copy_from_slice(&[carbon as f32, hydrogen as f32, fuel_oxygen as f32, 0.0]);
    atoms[4..8].copy_from_slice(&[0.0, 0.0, 2.0, 0.0]);
    atoms[8..12].copy_from_slice(&[0.0, 0.0, 1.0, 0.0]);
    atoms[12..16].copy_from_slice(&[1.0, 0.0, 2.0, 0.0]);
    atoms[16..20].copy_from_slice(&[0.0, 2.0, 1.0, 0.0]);
    let composition = crate::ReactionComposition {
        element_count: 3,
        atoms,
    };
    Ok((reactions, composition))
}

/// Builds a six-species combustion mechanism with a caller-selected soot
/// yield. Species are `[fuel, O2, CO, CO2, H2O, soot]`. The soot-forming
/// pathway is available for carbonaceous fuels other than elemental carbon;
/// soot can then oxidize to CO2 when oxygen is available. Kinetic rates remain
/// caller-calibrated and this global mechanism does not predict soot yield.
pub fn fuel_oxidation_channels_with_soot(
    fuel: FuelKind,
    volume: f32,
    heat_capacity: f32,
    soot_carbon_fraction: f32,
    complete_rate: f32,
    complete_activation_energy: f32,
    soot_path_rate: f32,
    soot_path_activation_energy: f32,
    co_burn_rate: f32,
    co_burn_activation_energy: f32,
    soot_burn_rate: f32,
    soot_burn_activation_energy: f32,
) -> Result<(Vec<crate::ReactionParams>, crate::ReactionComposition), &'static str> {
    let values = [
        volume, heat_capacity, soot_carbon_fraction, complete_rate,
        complete_activation_energy, soot_path_rate, soot_path_activation_energy,
        co_burn_rate, co_burn_activation_energy, soot_burn_rate,
        soot_burn_activation_energy,
    ];
    if values.iter().any(|v| !v.is_finite())
        || volume <= 0.0 || heat_capacity <= 0.0
        || !(0.0..=1.0).contains(&soot_carbon_fraction)
        || complete_rate < 0.0 || complete_activation_energy < 0.0
        || soot_path_rate < 0.0 || soot_path_activation_energy < 0.0
        || co_burn_rate < 0.0 || co_burn_activation_energy < 0.0
        || soot_burn_rate < 0.0 || soot_burn_activation_energy < 0.0
    {
        return Err("soot combustion parameters are invalid or non-finite");
    }
    let formula = fuel.formula();
    let (carbon, hydrogen, fuel_oxygen) = (formula.carbon, formula.hydrogen, formula.oxygen);
    let lhv = formula.lower_heating_value_j_per_kg;
    if carbon <= 0.0 || fuel == FuelKind::Carbon {
        return Err("soot formation requires a carbonaceous molecular or pseudo-fuel");
    }
    let fuel_mass = formula.molar_mass_kg_per_mol();
    let water = hydrogen * 0.5;
    let complete_o2 = formula.stoichiometric_oxygen_moles();
    let soot = carbon * soot_carbon_fraction as f64;
    let co = carbon - soot;
    let soot_path_o2 = co * 0.5 + hydrogen * 0.25 - fuel_oxygen * 0.5;
    if fuel_mass <= 0.0 || complete_o2 < 0.0 || soot_path_o2 < 0.0 {
        return Err("invalid soot combustion formula");
    }

    // Derive an effective fuel formation enthalpy from its configured LHV,
    // then compute the partial-oxidation heat from product formation
    // enthalpies. NIST standard gas values at 298.15 K are used here.
    let complete_product_h = carbon * FORMATION_ENTHALPY_CO2_J_PER_MOL
        + water * FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL;
    let effective_fuel_h = complete_product_h + lhv * fuel_mass;
    let soot_path_product_h =
        co * FORMATION_ENTHALPY_CO_J_PER_MOL + water * FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL;
    let soot_path_energy = effective_fuel_h - soot_path_product_h;
    let fuel_gas_moles = if formula.gas_phase { 1.0 } else { 0.0 };
    let complete_delta_gas = carbon + water - complete_o2 - fuel_gas_moles;
    let soot_delta_gas = co + water - soot_path_o2 - fuel_gas_moles;
    let molar_mass = [
        fuel_mass as f32, 0.031_998, 0.028_010, 0.044_009, 0.018_015, 0.012_011, 0.0, 0.0,
    ];
    let mut reactions = vec![crate::ReactionParams {
        species_count: 6,
        molar_mass,
        reactants: [1.0, complete_o2 as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, carbon as f32, water as f32, 0.0, 0.0, 0.0],
        volume, rate_coefficient: complete_rate,
        activation_energy: complete_activation_energy,
        reaction_heat: fixed_volume_reaction_heat((lhv * fuel_mass) as f64, complete_delta_gas),
        heat_capacity,
    }];
    let soot_path_heat = fixed_volume_reaction_heat(soot_path_energy, soot_delta_gas);
    if !soot_path_heat.is_finite() {
        return Err("soot-forming channel has invalid reaction energy");
    }
    reactions.push(crate::ReactionParams {
        species_count: 6,
        molar_mass,
        reactants: [1.0, soot_path_o2 as f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, co as f32, 0.0, water as f32, soot as f32, 0.0, 0.0],
        volume, rate_coefficient: soot_path_rate,
        activation_energy: soot_path_activation_energy,
        reaction_heat: soot_path_heat,
        heat_capacity,
    });
    reactions.push(crate::ReactionParams {
        species_count: 6,
        molar_mass,
        reactants: [0.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
        volume, rate_coefficient: co_burn_rate,
        activation_energy: co_burn_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(CO_OXIDATION_ENTHALPY_J_PER_MOL, -0.5),
        heat_capacity,
    });
    reactions.push(crate::ReactionParams {
        species_count: 6,
        molar_mass,
        reactants: [0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
        volume, rate_coefficient: soot_burn_rate,
        activation_energy: soot_burn_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(-FORMATION_ENTHALPY_CO2_J_PER_MOL, 0.0),
        heat_capacity,
    });

    let mut atoms = [0.0; 32];
    atoms[0..4].copy_from_slice(&[carbon as f32, hydrogen as f32, fuel_oxygen as f32, 0.0]);
    atoms[4..8].copy_from_slice(&[0.0, 0.0, 2.0, 0.0]);
    atoms[8..12].copy_from_slice(&[1.0, 0.0, 1.0, 0.0]);
    atoms[12..16].copy_from_slice(&[1.0, 0.0, 2.0, 0.0]);
    atoms[16..20].copy_from_slice(&[0.0, 2.0, 1.0, 0.0]);
    atoms[20..24].copy_from_slice(&[1.0, 0.0, 0.0, 0.0]);
    Ok((reactions, crate::ReactionComposition { element_count: 3, atoms }))
}

/// Adjusts reactions built with liquid-fuel reference enthalpy so slot 0 can
/// represent fuel vapor. Use the same molar vaporization enthalpy as the
/// liquid-vapor source. The fixed-volume correction includes both that phase
/// enthalpy and the extra gas reactant at 298.15 K.
pub fn phase_correct_fuel_reactions_for_vapor(
    fuel: FuelKind,
    vaporization_enthalpy_j_per_mol: f64,
    reactions: &mut [crate::ReactionParams],
) -> Result<(), &'static str> {
    if !matches!(fuel, FuelKind::Ethanol | FuelKind::Gasoline) {
        return Err("vapor reaction correction supports volatile liquid ethanol or gasoline only");
    }
    if !vaporization_enthalpy_j_per_mol.is_finite() || vaporization_enthalpy_j_per_mol <= 0.0 {
        return Err("vaporization enthalpy must be finite and positive");
    }
    let formula = fuel.formula();
    let fuel_molar_mass = formula.molar_mass_kg_per_mol() as f32;
    let correction_per_mol = vaporization_enthalpy_j_per_mol
        - 8.314_462_618_153_24 * 298.15;
    let mut corrected_heats = Vec::with_capacity(reactions.len());
    let mut found_fuel_path = false;
    for reaction in reactions.iter() {
        if reaction.species_count < 1 || reaction.species_count as usize > reaction.reactants.len()
            || !reaction.molar_mass[0].is_finite()
            || (reaction.molar_mass[0] - fuel_molar_mass).abs() > fuel_molar_mass * 1.0e-5
        {
            return Err("reaction species slot 0 does not match the selected fuel");
        }
        let coefficient = reaction.reactants[0];
        if !coefficient.is_finite() || coefficient < 0.0 || !reaction.reaction_heat.is_finite() {
            return Err("reaction fuel coefficient or heat is invalid");
        }
        let heat = if coefficient > 0.0 {
            found_fuel_path = true;
            reaction.reaction_heat as f64 + coefficient as f64 * correction_per_mol
        } else {
            reaction.reaction_heat as f64
        };
        if !heat.is_finite() || heat.abs() > f32::MAX as f64 {
            return Err("vapor-corrected reaction heat is outside the supported range");
        }
        corrected_heats.push(heat as f32);
    }
    if !found_fuel_path {
        return Err("reaction set has no fuel-consuming pathway");
    }
    for (reaction, heat) in reactions.iter_mut().zip(corrected_heats) {
        reaction.reaction_heat = heat;
    }
    Ok(())
}

/// Complete-oxidation reaction for vapor supplied by a liquid-vapor source.
pub fn complete_combustion_reaction_for_vapor(
    fuel: FuelKind,
    vaporization_enthalpy_j_per_mol: f64,
    volume: f32,
    heat_capacity: f32,
    rate_coefficient: f32,
    activation_energy: f32,
) -> Result<(crate::ReactionParams, crate::ReactionComposition), &'static str> {
    let (mut reaction, composition) = complete_combustion_reaction(
        fuel, volume, heat_capacity, rate_coefficient, activation_energy,
    )?;
    phase_correct_fuel_reactions_for_vapor(
        fuel, vaporization_enthalpy_j_per_mol, std::slice::from_mut(&mut reaction),
    )?;
    Ok((reaction, composition))
}

/// CO and complete-oxidation channels for vapor supplied by a liquid-vapor source.
pub fn fuel_oxidation_channels_for_vapor(
    fuel: FuelKind,
    vaporization_enthalpy_j_per_mol: f64,
    volume: f32,
    heat_capacity: f32,
    complete_rate: f32,
    complete_activation_energy: f32,
    co_rate: f32,
    co_activation_energy: f32,
    co_burn_rate: f32,
    co_burn_activation_energy: f32,
) -> Result<(Vec<crate::ReactionParams>, crate::ReactionComposition), &'static str> {
    let (mut reactions, composition) = fuel_oxidation_channels(
        fuel, volume, heat_capacity, complete_rate, complete_activation_energy,
        co_rate, co_activation_energy, co_burn_rate, co_burn_activation_energy,
    )?;
    phase_correct_fuel_reactions_for_vapor(fuel, vaporization_enthalpy_j_per_mol, &mut reactions)?;
    Ok((reactions, composition))
}

/// Soot, CO and complete-oxidation channels for vapor supplied by a
/// liquid-vapor source.
pub fn fuel_oxidation_channels_with_soot_for_vapor(
    fuel: FuelKind,
    vaporization_enthalpy_j_per_mol: f64,
    volume: f32,
    heat_capacity: f32,
    soot_carbon_fraction: f32,
    complete_rate: f32,
    complete_activation_energy: f32,
    soot_path_rate: f32,
    soot_path_activation_energy: f32,
    co_burn_rate: f32,
    co_burn_activation_energy: f32,
    soot_burn_rate: f32,
    soot_burn_activation_energy: f32,
) -> Result<(Vec<crate::ReactionParams>, crate::ReactionComposition), &'static str> {
    let (mut reactions, composition) = fuel_oxidation_channels_with_soot(
        fuel, volume, heat_capacity, soot_carbon_fraction, complete_rate,
        complete_activation_energy, soot_path_rate, soot_path_activation_energy,
        co_burn_rate, co_burn_activation_energy, soot_burn_rate, soot_burn_activation_energy,
    )?;
    phase_correct_fuel_reactions_for_vapor(fuel, vaporization_enthalpy_j_per_mol, &mut reactions)?;
    Ok((reactions, composition))
}

/// Caller-calibrated inputs for the lumped dry-wood decomposition mechanism.
/// `pyrolysis_rate` is the Arrhenius pre-exponential factor A; for the default
/// first-order solid-fuel law its units are s⁻¹. Other rate-coefficient units
/// depend on reaction orders and use mol/m³ concentrations.
#[derive(Clone, Copy, Debug)]
pub struct DryWoodPyrolysisParams {
    pub volume: f32,
    pub heat_capacity: f32,
    /// Fraction of the wood's carbon atoms retained as solid char.
    pub char_carbon_fraction: f32,
    /// Endothermic dry-wood decomposition enthalpy per mole of CH1.44O0.66 at 298.15 K.
    pub pyrolysis_enthalpy_j_per_mol: f32,
    pub pyrolysis_rate: f32,
    pub pyrolysis_activation_energy: f32,
    pub volatile_complete_rate: f32,
    pub volatile_complete_activation_energy: f32,
    pub volatile_co_rate: f32,
    pub volatile_co_activation_energy: f32,
    pub co_burn_rate: f32,
    pub co_burn_activation_energy: f32,
    pub char_burn_rate: f32,
    pub char_burn_activation_energy: f32,
}

/// Convert a dry-wood char yield by mass into the char-carbon fraction used
/// by `DryWoodPyrolysisParams`. `yield_mass_fraction` is kg of char per kg of
/// initial dry wood. The conversion uses the CH1.44O0.66 pseudo-formula and
/// assumes char is pure carbon.
pub fn dry_wood_char_carbon_fraction_from_mass_yield(
    yield_mass_fraction: f32,
) -> Result<f32, &'static str> {
    let formula = FuelKind::DryWood.formula();
    let wood_molar_mass = formula.molar_mass_kg_per_mol();
    const CARBON_MOLAR_MASS: f64 = 0.012_011;
    if !yield_mass_fraction.is_finite() || yield_mass_fraction < 0.0 {
        return Err("dry-wood char mass yield must be finite and nonnegative");
    }
    let carbon_fraction = yield_mass_fraction as f64 * wood_molar_mass / CARBON_MOLAR_MASS;
    if carbon_fraction > 1.0 {
        return Err("char mass yield exceeds the total carbon available in dry wood");
    }
    Ok(carbon_fraction as f32)
}

/// Convert wood moisture reported on a dry-mass basis to the wet-basis
/// fraction accepted by `wood_pyrolysis_network`. Dry-basis moisture is
/// kilograms of water per kilogram of oven-dry wood; wet-basis moisture is
/// kilograms of water per kilogram of the combined wet sample.
pub fn wood_moisture_wet_basis_from_dry_basis(
    dry_basis_kg_water_per_kg_dry_wood: f32,
) -> Result<f32, &'static str> {
    if !dry_basis_kg_water_per_kg_dry_wood.is_finite()
        || !(0.0..=9.0).contains(&dry_basis_kg_water_per_kg_dry_wood)
    {
        return Err("dry-basis wood moisture must be finite and between 0 and 9 kg/kg");
    }
    Ok(dry_basis_kg_water_per_kg_dry_wood / (1.0 + dry_basis_kg_water_per_kg_dry_wood))
}

/// Backward-compatible dry-wood variant of `wood_pyrolysis_network`.
pub fn dry_wood_pyrolysis_network(
    p: DryWoodPyrolysisParams,
) -> Result<(Vec<crate::ReactionParams>, crate::ReactionComposition), &'static str> {
    wood_pyrolysis_network(p, 0.0)
}

/// Builds a balanced decomposition and oxidation network for wood with the
/// dry pseudo-formula CH1.44O0.66 and optional moisture. `moisture_mass_fraction`
/// is water mass divided by total wet-wood mass (wet-basis fraction, 0..0.9).
/// Species order is `[solid wood, volatile mix, O2, CO, CO2, H2O, char, N2]`.
/// One mole of dry-wood pseudo-species plus its water inventory produces one
/// mole of dry volatiles, char, and water vapour. Moisture's latent heat is
/// added to the first reaction's heat demand. Rates, char yield and dry-wood
/// pyrolysis enthalpy must be calibrated; tar, ash and flame fronts are not
/// modeled.
pub fn wood_pyrolysis_network(
    p: DryWoodPyrolysisParams,
    moisture_mass_fraction: f32,
) -> Result<(Vec<crate::ReactionParams>, crate::ReactionComposition), &'static str> {
    let values = [
        p.volume, p.heat_capacity, moisture_mass_fraction, p.char_carbon_fraction,
        p.pyrolysis_enthalpy_j_per_mol, p.pyrolysis_rate,
        p.pyrolysis_activation_energy, p.volatile_complete_rate,
        p.volatile_complete_activation_energy, p.volatile_co_rate,
        p.volatile_co_activation_energy, p.co_burn_rate,
        p.co_burn_activation_energy, p.char_burn_rate,
        p.char_burn_activation_energy,
    ];
    if values.iter().any(|v| !v.is_finite())
        || p.volume <= 0.0 || p.heat_capacity <= 0.0
        || !(0.0..=0.9).contains(&moisture_mass_fraction)
        || !(0.0..=1.0).contains(&p.char_carbon_fraction)
        || p.pyrolysis_enthalpy_j_per_mol < 0.0
        || p.pyrolysis_rate < 0.0 || p.pyrolysis_activation_energy < 0.0
        || p.volatile_complete_rate < 0.0 || p.volatile_complete_activation_energy < 0.0
        || p.volatile_co_rate < 0.0 || p.volatile_co_activation_energy < 0.0
        || p.co_burn_rate < 0.0 || p.co_burn_activation_energy < 0.0
        || p.char_burn_rate < 0.0 || p.char_burn_activation_energy < 0.0
    {
        return Err("dry-wood pyrolysis parameters are invalid or non-finite");
    }

    let formula = FuelKind::DryWood.formula();
    let (carbon_atoms, hydrogen_atoms, oxygen_atoms) =
        (formula.carbon, formula.hydrogen, formula.oxygen);
    let wood_lhv_j_per_kg = formula.lower_heating_value_j_per_kg;
    const WATER_MOLAR_MASS: f64 = 0.018_015;
    const MOLAR_MASS_C: f64 = 0.012_011;

    let char_c = carbon_atoms * p.char_carbon_fraction as f64;
    let volatile_c = carbon_atoms - char_c;
    let dry_wood_mass = formula.molar_mass_kg_per_mol();
    let moisture_ratio = moisture_mass_fraction as f64 / (1.0 - moisture_mass_fraction as f64);
    let moisture_moles = moisture_ratio * dry_wood_mass / WATER_MOLAR_MASS;
    let wet_wood_mass = dry_wood_mass + moisture_moles * WATER_MOLAR_MASS;
    let char_mass = char_c * MOLAR_MASS_C;
    let volatile_mass = dry_wood_mass - char_mass;
    let water = hydrogen_atoms * 0.5;
    let oxygen_complete = volatile_c + hydrogen_atoms * 0.25 - oxygen_atoms * 0.5;
    let oxygen_co = volatile_c * 0.5 + hydrogen_atoms * 0.25 - oxygen_atoms * 0.5;
    if volatile_mass <= 0.0 || oxygen_complete < 0.0 || oxygen_co < 0.0 {
        return Err("dry-wood decomposition produced an invalid volatile formula");
    }

    // Infer the pseudo-wood formation enthalpy from its configured LHV, then
    // add the decomposition enthalpy to obtain the volatile pseudo-species.
    let wood_product_enthalpy = carbon_atoms * FORMATION_ENTHALPY_CO2_J_PER_MOL
        + water * FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL;
    let wood_formation_enthalpy = wood_product_enthalpy + wood_lhv_j_per_kg * dry_wood_mass;
    let volatile_formation_enthalpy =
        wood_formation_enthalpy + p.pyrolysis_enthalpy_j_per_mol as f64;
    let complete_product_enthalpy = volatile_c * FORMATION_ENTHALPY_CO2_J_PER_MOL
        + water * FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL;
    let co_product_enthalpy = volatile_c * FORMATION_ENTHALPY_CO_J_PER_MOL
        + water * FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL;
    let complete_heat_h = volatile_formation_enthalpy - complete_product_enthalpy;
    let co_heat_h = volatile_formation_enthalpy - co_product_enthalpy;
    let moisture_vaporization_enthalpy =
        FORMATION_ENTHALPY_WATER_VAPOR_J_PER_MOL - FORMATION_ENTHALPY_WATER_LIQUID_J_PER_MOL;
    let total_pyrolysis_enthalpy = p.pyrolysis_enthalpy_j_per_mol as f64
        + moisture_moles * moisture_vaporization_enthalpy;
    let volatile_mass_f32 = volatile_mass as f32;
    let molar_mass = [
        wet_wood_mass as f32, volatile_mass_f32, 0.031_998, 0.028_010,
        0.044_009, 0.018_015, MOLAR_MASS_C as f32, 0.028_014,
    ];
    let complete_delta_gas = volatile_c + water - oxygen_complete - 1.0;
    let co_delta_gas = volatile_c + water - oxygen_co - 1.0;
    let mut reactions = vec![crate::ReactionParams {
        species_count: 8,
        molar_mass,
        reactants: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            moisture_moles as f32,
            char_c as f32,
            0.0,
        ],
        volume: p.volume,
        rate_coefficient: p.pyrolysis_rate,
        activation_energy: p.pyrolysis_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(-total_pyrolysis_enthalpy, 1.0 + moisture_moles),
        heat_capacity: p.heat_capacity,
    }, crate::ReactionParams {
        species_count: 8,
        molar_mass,
        reactants: [0.0, 1.0, oxygen_complete as f32, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, 0.0, volatile_c as f32, water as f32, 0.0, 0.0],
        volume: p.volume,
        rate_coefficient: p.volatile_complete_rate,
        activation_energy: p.volatile_complete_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(complete_heat_h, complete_delta_gas),
        heat_capacity: p.heat_capacity,
    }, crate::ReactionParams {
        species_count: 8,
        molar_mass,
        reactants: [0.0, 1.0, oxygen_co as f32, 0.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, volatile_c as f32, 0.0, water as f32, 0.0, 0.0],
        volume: p.volume,
        rate_coefficient: p.volatile_co_rate,
        activation_energy: p.volatile_co_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(co_heat_h, co_delta_gas),
        heat_capacity: p.heat_capacity,
    }, crate::ReactionParams {
        species_count: 8,
        molar_mass,
        reactants: [0.0, 0.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.0],
        products: [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
        volume: p.volume,
        rate_coefficient: p.co_burn_rate,
        activation_energy: p.co_burn_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(CO_OXIDATION_ENTHALPY_J_PER_MOL, -0.5),
        heat_capacity: p.heat_capacity,
    }, crate::ReactionParams {
        species_count: 8,
        molar_mass,
        reactants: [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        products: [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
        volume: p.volume,
        rate_coefficient: p.char_burn_rate,
        activation_energy: p.char_burn_activation_energy,
        reaction_heat: fixed_volume_reaction_heat(-FORMATION_ENTHALPY_CO2_J_PER_MOL, 0.0),
        heat_capacity: p.heat_capacity,
    }];
    if reactions.iter().any(|r| !r.reaction_heat.is_finite()) {
        return Err("dry-wood reaction energy exceeds the supported range");
    }

    let mut atoms = [0.0; 32];
    atoms[0..4].copy_from_slice(&[
        carbon_atoms as f32,
        (hydrogen_atoms + 2.0 * moisture_moles) as f32,
        (oxygen_atoms + moisture_moles) as f32,
        0.0,
    ]);
    atoms[4..8].copy_from_slice(&[
        volatile_c as f32, hydrogen_atoms as f32, oxygen_atoms as f32, 0.0,
    ]);
    atoms[8..12].copy_from_slice(&[0.0, 0.0, 2.0, 0.0]);
    atoms[12..16].copy_from_slice(&[1.0, 0.0, 1.0, 0.0]);
    atoms[16..20].copy_from_slice(&[1.0, 0.0, 2.0, 0.0]);
    atoms[20..24].copy_from_slice(&[0.0, 2.0, 1.0, 0.0]);
    atoms[24..28].copy_from_slice(&[1.0, 0.0, 0.0, 0.0]);
    atoms[28..32].copy_from_slice(&[0.0, 0.0, 0.0, 2.0]);
    Ok((reactions, crate::ReactionComposition { element_count: 4, atoms }))
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalEnvironment {
    pub air_density: f32,
    pub air_temperature: f32,
    pub oxygen_available: f32,
    pub relative_velocity: [f32; 3],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalState {
    pub mass: f32,
    pub fuel_mass: f32,
    pub temperature: f32,
    pub burning: i32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ThermalOutput {
    pub drag_force: [f32; 3],
    pub aerodynamic_heating: f32,
    pub combustion_power: f32,
    pub oxygen_consumed: f32,
    pub fuel_consumed: f32,
    pub heat_loss: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AblationParams {
    pub phase_temperature: f32,
    pub latent_heat: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AblationOutput {
    pub mass_lost: f32,
    pub latent_energy: f32,
    pub residual_energy: f32,
}
/// Generic reaction mechanism. Keep this layout in sync with Inertial.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionParams {
    pub species_count: i32,
    pub molar_mass: [f32; 8],
    pub reactants: [f32; 8],
    pub products: [f32; 8],
    pub volume: f32,
    pub rate_coefficient: f32,
    pub activation_energy: f32,
    pub reaction_heat: f32,
    pub heat_capacity: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionState {
    pub moles: [f32; 8],
    pub temperature: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionOutput {
    pub extent: f32,
    pub heat_released: f32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ReactionComposition {
    pub element_count: i32,
    pub atoms: [f32; 32],
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ReactionSolveOptions {
    pub relative_tolerance: f32,
    pub absolute_moles: f32,
    pub absolute_temperature: f32,
    pub max_steps: i32,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReactionSolveStats {
    pub accepted_steps: i32,
    pub rejected_steps: i32,
    pub status: i32,
}
#[derive(Clone, Copy, Debug)]
pub enum ReactionSolveError {
    Unavailable,
    Rejected(ReactionSolveStats),
}

/// Exact constant-conductance exchange between two lumped thermal nodes.
fn exchange_reaction_cell_heat(
    cell: &mut ReactionState,
    cell_capacity: f32,
    body: &mut ThermalState,
    body_specific_heat: f32,
    conductance: f32,
    dt: f32,
) -> bool {
    if dt <= 0.0 || conductance <= 0.0 {
        return true;
    }
    let cell_c = cell_capacity as f64;
    let body_c = (body.mass as f64) * (body_specific_heat as f64);
    let exponent = (conductance as f64) * (1.0 / cell_c + 1.0 / body_c) * (dt as f64);
    let fraction = -(-exponent).exp_m1();
    let transfer = (cell.temperature as f64 - body.temperature as f64)
        * (cell_c * body_c / (cell_c + body_c))
        * fraction;
    let cell_temp = cell.temperature as f64 - transfer / cell_c;
    let body_temp = body.temperature as f64 + transfer / body_c;
    if !cell_temp.is_finite() || !body_temp.is_finite() || cell_temp < 1.0 || body_temp < 1.0 {
        return false;
    }
    cell.temperature = cell_temp as f32;
    body.temperature = body_temp as f32;
    true
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AtmosphereProfile {
    pub reference_density: f32,
    pub reference_altitude: f32,
    pub scale_height: f32,
    pub temperature: f32,
}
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
type StepThermalBody = unsafe extern "C" fn(
    *mut c_void,
    i32,
    *mut ThermalState,
    *const ThermalParams,
    *const ThermalEnvironment,
    f32,
    *mut ThermalOutput,
) -> i32;
type StepThermalBodyV2 = unsafe extern "C" fn(
    *mut c_void,
    i32,
    *mut ThermalState,
    *const ThermalParams,
    *const ThermalEnvironment,
    f32,
    *mut ThermalOutput,
    *const AblationParams,
    *mut AblationOutput,
) -> i32;
type StepThermalBodyV3 = unsafe extern "C" fn(
    *mut c_void,
    i32,
    *mut ThermalState,
    *const ThermalParams,
    *const ThermalEnvironment,
    f32,
    *mut ThermalOutput,
    *const AblationParams,
    *mut AblationOutput,
    f32,
    f32,
) -> i32;
type StepThermalBodyV4 = unsafe extern "C" fn(
    *mut c_void,
    i32,
    *mut ThermalState,
    *const ThermalParams,
    *const ThermalEnvironment,
    f32,
    *mut ThermalOutput,
    *const AblationParams,
    *mut AblationOutput,
    f32,
    f32,
    f32,
) -> i32;
type StepThermalBodyV5 = unsafe extern "C" fn(
    *mut c_void, i32, *mut ThermalState, *const ThermalParams, *const ThermalEnvironment,
    f32, *mut ThermalOutput, *const AblationParams, *mut AblationOutput,
    f32, f32, f32, f32, f32,
) -> i32;
type ExchangeHeat =
    unsafe extern "C" fn(*mut ThermalState, *mut ThermalState, f32, f32, f32, f32) -> i32;
type ExchangeRadiation =
    unsafe extern "C" fn(*mut ThermalState, *mut ThermalState, f32, f32, f32, f32) -> i32;
type ExchangeRadiationNetwork = unsafe extern "C" fn(
    *mut f64, *const f64, i32, *const i32, *const i32, *const f64, i32, f64,
) -> i32;
type SampleAtmosphere = unsafe extern "C" fn(*const AtmosphereProfile, f32, *mut f32) -> i32;
type SampleStandardAtmosphere = unsafe extern "C" fn(f32, *mut StandardAtmosphereState) -> i32;
type AllocateOxygen = unsafe extern "C" fn(*const f32, i32, f32, *mut f32) -> i32;
type StepReaction = unsafe extern "C" fn(
    *mut ReactionState,
    *const ReactionParams,
    f32,
    *mut ReactionOutput,
) -> i32;
type StepReactionNetwork = unsafe extern "C" fn(
    *mut ReactionState,
    *const ReactionParams,
    i32,
    *const ReactionComposition,
    f32,
    *mut ReactionOutput,
) -> i32;
type StepReactionNetworkAdaptive = unsafe extern "C" fn(
    *mut ReactionState,
    *const ReactionParams,
    i32,
    *const ReactionComposition,
    f32,
    *const ReactionSolveOptions,
    *mut ReactionOutput,
    *mut ReactionSolveStats,
) -> i32;
type StepReactionNetworkAdaptiveWithOrders = unsafe extern "C" fn(
    *mut ReactionState,
    *const ReactionParams,
    *const f32,
    i32,
    *const ReactionComposition,
    f32,
    *const ReactionSolveOptions,
    *mut ReactionOutput,
    *mut ReactionSolveStats,
) -> i32;
type StepThermalNox = unsafe extern "C" fn(*mut ThermalNoxState, *const ThermalNoxParams) -> i32;
type StepOctaneCombustion = unsafe extern "C" fn(
    *const OctaneCombustionInput,
    *mut OctaneCombustionOutput,
) -> i32;
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FlameLight {
    pub position: [f32; 3],
    pub color: [f32; 3],
    pub combustion_power: f32,
    pub intensity_per_watt: f32,
    pub range: f32,
    pub cast_shadows: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct RadiationNetworkLink {
    pub body_a: i32,
    pub body_b: i32,
    pub effective_area_m2: f64,
}

type PrepareFlameLight = extern "C" fn(FlameLight) -> GPULight;

pub struct PhysicsPlugin {
    pub api: PhysicsAPI,
    pub instance: *mut c_void,
    manager: PluginManager,
    discharge_step: Option<StepDischargeLamp>,
    discharge_reset: Option<ResetDischargeLamp>,
    discharge_step_v2: Option<StepDischargeLampV2>,
    discharge_reset_v2: Option<ResetDischargeLampV2>,
    sodium_photon_step: Option<StepSodiumPhotonModel>,
    sodium_photon_step_with_quenching: Option<StepSodiumPhotonModelWithQuenching>,
    sodium_photon_reset: Option<ResetSodiumPhotonModel>,
    sodium_number_density_from_pressure: Option<SodiumNumberDensityFromPressure>,
    sodium_saturation_pressure: Option<SodiumSaturationPressure>,
    antoine_saturation_pressure: Option<AntoineSaturationPressure>,
    antoine_mass_transfer: Option<StepAntoineMassTransfer>,
    antoine_mass_transfer_stefan: Option<StepAntoineMassTransferStefan>,
    set_physics_body_mass: Option<SetPhysicsBodyMass>,
    incandescent_step: Option<StepIncandescentLamp>,
    incandescent_reset: Option<ResetIncandescentLamp>,
    led_step: Option<StepLedLamp>,
    led_reset: Option<ResetLedLamp>,
    thermal_step: Option<StepThermalBody>,
    thermal_step_v2: Option<StepThermalBodyV2>,
    thermal_step_v3: Option<StepThermalBodyV3>,
    thermal_step_v4: Option<StepThermalBodyV4>,
    thermal_step_v5: Option<StepThermalBodyV5>,
    exchange_heat: Option<ExchangeHeat>,
    exchange_radiation: Option<ExchangeRadiation>,
    exchange_radiation_network: Option<ExchangeRadiationNetwork>,
    sample_atmosphere: Option<SampleAtmosphere>,
    sample_standard_atmosphere: Option<SampleStandardAtmosphere>,
    allocate_oxygen: Option<AllocateOxygen>,
    reaction_step: Option<StepReaction>,
    reaction_network_step: Option<StepReactionNetwork>,
    reaction_adaptive_step: Option<StepReactionNetworkAdaptive>,
    reaction_adaptive_orders_step: Option<StepReactionNetworkAdaptiveWithOrders>,
    thermal_nox_step: Option<StepThermalNox>,
    octane_combustion: Option<StepOctaneCombustion>,
    spectral_photometry: Option<SpectralPhotometry>,
    spectral_photometry_samples: Option<SpectralPhotometrySamples>,
}

impl PhysicsPlugin {
    /// Whether this Inertial build exports the Fortran C8H18 exhaust balance.
    pub fn has_octane_combustion_model(&self) -> bool {
        self.octane_combustion.is_some()
    }

    /// Calculate products for one octane/air charge. The returned mixture
    /// assumes complete oxidation of the requested fraction, limited by O2;
    /// it is not the engine's full rich-burn/equilibrium/NOx calculation.
    pub fn combust_octane(
        &self,
        input: &OctaneCombustionInput,
    ) -> Result<OctaneCombustionOutput, &'static str> {
        let step = self.octane_combustion
            .ok_or("Inertial octane-combustion model is unavailable")?;
        let mut output = OctaneCombustionOutput::default();
        if unsafe { step(input, &mut output) } == 0 {
            return Err("Inertial rejected octane combustion input or balance");
        }
        if output.species_moles.iter().any(|value| !value.is_finite() || *value < 0.0)
            || [output.burned_fuel_mass_kg, output.oxygen_consumed_kg,
                output.heat_released_j, output.exhaust_mass_kg, output.exhaust_moles,
                output.ideal_exhaust_volume_m3, output.excess_air_ratio,
                output.mass_balance_error_kg]
                .iter().any(|value| !value.is_finite())
        {
            return Err("Inertial returned an invalid octane exhaust result");
        }
        Ok(output)
    }

    /// Whether the loaded Inertial library exports the finite-residence NOx kernel.
    pub fn has_thermal_nox_model(&self) -> bool {
        self.thermal_nox_step.is_some()
    }

    /// Calculate lean engine-out thermal NO over a bounded hot-gas residence
    /// time. Nitrogen and oxygen atom inventories are conserved by Inertial.
    pub fn step_thermal_nox(
        &self,
        state: &mut ThermalNoxState,
        params: &ThermalNoxParams,
    ) -> Result<(), &'static str> {
        let step = self.thermal_nox_step.ok_or("Inertial thermal-NOx model is unavailable")?;
        let mut next = *state;
        if unsafe { step(&mut next, params) } == 0 {
            return Err("Inertial rejected the thermal-NOx state or parameters");
        }
        if [next.nitrogen_moles, next.oxygen_moles, next.nitric_oxide_moles]
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err("Inertial returned an invalid thermal-NOx state");
        }
        *state = next;
        Ok(())
    }

    pub fn reset_incandescent_lamp(
        &self,
        state: &mut IncandescentLampState,
        params: &IncandescentLampParams,
    ) -> Result<(), &'static str> {
        let reset = self
            .incandescent_reset
            .ok_or("Inertial incandescent lamp model is unavailable")?;
        if unsafe { reset(state, params) } == 0 {
            return Err("Inertial rejected incandescent lamp parameters");
        }
        Ok(())
    }

    pub fn step_incandescent_lamp(
        &self,
        state: &mut IncandescentLampState,
        params: &IncandescentLampParams,
        dt: f32,
    ) -> Result<ElectricLampOutput, &'static str> {
        let step = self
            .incandescent_step
            .ok_or("Inertial incandescent lamp model is unavailable")?;
        let mut output = ElectricLampOutput::default();
        if unsafe { step(state, params, dt, &mut output) } == 0 {
            return Err("Inertial rejected incandescent lamp state or parameters");
        }
        Ok(output)
    }

    pub fn reset_led_lamp(
        &self,
        state: &mut LedLampState,
        params: &LedLampParams,
    ) -> Result<(), &'static str> {
        let reset = self
            .led_reset
            .ok_or("Inertial LED lamp model is unavailable")?;
        if unsafe { reset(state, params) } == 0 {
            return Err("Inertial rejected LED lamp parameters");
        }
        Ok(())
    }

    pub fn step_led_lamp(
        &self,
        state: &mut LedLampState,
        params: &LedLampParams,
        dt: f32,
    ) -> Result<ElectricLampOutput, &'static str> {
        let step = self
            .led_step
            .ok_or("Inertial LED lamp model is unavailable")?;
        let mut output = ElectricLampOutput::default();
        if unsafe { step(state, params, dt, &mut output) } == 0 {
            return Err("Inertial rejected LED lamp state or parameters");
        }
        Ok(output)
    }

    /// Convert narrow spectral-line radiant powers (W) at wavelengths (nm)
    /// into CIE photopic lumens and linear sRGB chromaticity.
    pub fn spectral_light_output(
        &self,
        power_w: &[f32; 3],
        wavelength_nm: &[f32; 3],
    ) -> Result<SpectralLightOutput, &'static str> {
        let convert = self
            .spectral_photometry
            .ok_or("Inertial spectral photometry is unavailable")?;
        let mut output = SpectralLightOutput::default();
        if unsafe { convert(power_w.as_ptr(), wavelength_nm.as_ptr(), &mut output) } == 0 {
            return Err("Inertial rejected spectral power or wavelength");
        }
        Ok(output)
    }

    /// Convert an arbitrary-resolution set of integrated spectral powers to
    /// CIE photopic lumens and linear sRGB chromaticity.
    pub fn spectral_light_output_samples(
        &self,
        power_w: &[f32],
        wavelength_nm: &[f32],
    ) -> Result<SpectralLightOutput, &'static str> {
        let convert = self
            .spectral_photometry_samples
            .ok_or("Inertial sampled-spectrum photometry is unavailable")?;
        if power_w.is_empty() || power_w.len() != wavelength_nm.len() || power_w.len() > 4096 {
            return Err("spectral power and wavelength arrays must have equal lengths from 1 to 4096");
        }
        let count = i32::try_from(power_w.len())
            .map_err(|_| "spectral sample count does not fit the ABI")?;
        let mut output = SpectralLightOutput::default();
        if unsafe {
            convert(
                power_w.as_ptr(),
                wavelength_nm.as_ptr(),
                count,
                &mut output,
            )
        } == 0
        {
            return Err("Inertial rejected sampled spectral power or wavelength");
        }
        Ok(output)
    }

    /// Whether this loaded Inertial DLL supports dynamic thermal bodies.
    pub fn supports_thermal_bodies(&self) -> bool {
        self.thermal_step.is_some() || self.thermal_step_v2.is_some() || self.thermal_step_v3.is_some()
    }

    pub fn supports_external_thermal_power(&self) -> bool {
        self.thermal_step_v4.is_some()
    }

    pub fn supports_heat_exchange(&self) -> bool {
        self.exchange_heat.is_some()
    }
    pub fn supports_thermal_radiation(&self) -> bool {
        self.exchange_radiation.is_some()
    }
    pub fn supports_thermal_radiation_network(&self) -> bool {
        self.exchange_radiation_network.is_some()
    }
    pub fn supports_ablation(&self) -> bool {
        self.thermal_step_v2.is_some()
    }
    pub fn supports_shared_oxygen(&self) -> bool {
        self.allocate_oxygen.is_some()
    }

    pub fn supports_liquid_vapor_transfer(&self) -> bool {
        self.antoine_mass_transfer.is_some() && self.set_physics_body_mass.is_some()
    }

    pub fn supports_stefan_liquid_vapor_transfer(&self) -> bool {
        self.antoine_mass_transfer_stefan.is_some() && self.set_physics_body_mass.is_some()
    }

    /// Run a separately configured well-mixed reaction cell. This legacy
    /// single-reaction call checks total mass only; use
    /// `step_reaction_with_composition` to also check elemental balance. It is
    /// not automatically coupled to the thermal body's legacy combustion model.
    pub fn step_reaction(
        &self,
        state: &mut ReactionState,
        params: &ReactionParams,
        dt: f32,
    ) -> Result<ReactionOutput, &'static str> {
        let step = self
            .reaction_step
            .ok_or("Inertial chemical kinetics is unavailable")?;
        let mut output = ReactionOutput::default();
        if unsafe { step(state, params, dt, &mut output) } == 0 {
            return Err("Inertial rejected the reaction state or mechanism");
        }
        Ok(output)
    }

    /// Run one well-mixed reaction after validating its atom balance against
    /// the supplied species composition. `composition` must list every
    /// conserved element present in the participating species.
    pub fn step_reaction_with_composition(
        &self,
        state: &mut ReactionState,
        params: &ReactionParams,
        composition: &ReactionComposition,
        dt: f32,
    ) -> Result<ReactionOutput, &'static str> {
        let mut outputs = self.step_reaction_network(
            state,
            std::slice::from_ref(params),
            composition,
            dt,
        )?;
        outputs.pop().ok_or("Inertial returned no reaction output")
    }

    /// Advances a validated small reaction network in a shared cell.
    /// This remains independent of the legacy thermal combustion model.
    pub fn step_reaction_network(
        &self,
        state: &mut ReactionState,
        reactions: &[ReactionParams],
        composition: &ReactionComposition,
        dt: f32,
    ) -> Result<Vec<ReactionOutput>, &'static str> {
        let step = self
            .reaction_network_step
            .ok_or("Inertial reaction network is unavailable")?;
        let count = i32::try_from(reactions.len()).map_err(|_| "too many reactions")?;
        let mut output = vec![ReactionOutput::default(); reactions.len()];
        if unsafe {
            step(
                state,
                reactions.as_ptr(),
                count,
                composition,
                dt,
                output.as_mut_ptr(),
            )
        } == 0
        {
            return Err("Inertial rejected the reaction network or state");
        }
        Ok(output)
    }

    /// Error-controlled network step. A rejected step leaves the cell unchanged.
    pub fn step_reaction_network_adaptive(
        &self,
        state: &mut ReactionState,
        reactions: &[ReactionParams],
        composition: &ReactionComposition,
        dt: f32,
        options: &ReactionSolveOptions,
    ) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
        let step = self
            .reaction_adaptive_step
            .ok_or(ReactionSolveError::Unavailable)?;
        let count = i32::try_from(reactions.len())
            .map_err(|_| ReactionSolveError::Rejected(ReactionSolveStats::default()))?;
        let mut output = vec![ReactionOutput::default(); reactions.len()];
        let mut stats = ReactionSolveStats::default();
        if unsafe {
            step(
                state,
                reactions.as_ptr(),
                count,
                composition,
                dt,
                options,
                output.as_mut_ptr(),
                &mut stats,
            )
        } == 0
        {
            return Err(ReactionSolveError::Rejected(stats));
        }
        Ok((output, stats))
    }

    /// Error-controlled reaction step with empirical kinetic orders separate
    /// from stoichiometric coefficients. Orders are one eight-slot array per
    /// reaction, in the same species order as `ReactionParams`.
    pub fn step_reaction_network_adaptive_with_orders(
        &self,
        state: &mut ReactionState,
        reactions: &[ReactionParams],
        kinetic_orders: &[[f32; 8]],
        composition: &ReactionComposition,
        dt: f32,
        options: &ReactionSolveOptions,
    ) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
        let count = i32::try_from(reactions.len())
            .map_err(|_| ReactionSolveError::Rejected(ReactionSolveStats::default()))?;
        if reactions.is_empty() || reactions.len() != kinetic_orders.len() {
            return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
        }
        let Some(step) = self.reaction_adaptive_orders_step else {
            // Preserve compatibility with older Inertial DLLs when the caller
            // requested exactly the legacy stoichiometric mass-action law.
            if reactions
                .iter()
                .zip(kinetic_orders)
                .all(|(reaction, orders)| reaction.reactants == *orders)
            {
                return self.step_reaction_network_adaptive(
                    state,
                    reactions,
                    composition,
                    dt,
                    options,
                );
            }
            return Err(ReactionSolveError::Unavailable);
        };
        let mut output = vec![ReactionOutput::default(); reactions.len()];
        let mut stats = ReactionSolveStats::default();
        if unsafe {
            step(
                state,
                reactions.as_ptr(),
                kinetic_orders.as_ptr().cast::<f32>(),
                count,
                composition,
                dt,
                options,
                output.as_mut_ptr(),
                &mut stats,
            )
        } == 0
        {
            return Err(ReactionSolveError::Rejected(stats));
        }
        Ok((output, stats))
    }

    /// Advances a well-mixed reaction cell and exchanges its sensible heat
    /// with one lumped solid body. The cell's reaction heat capacity is the
    /// gas/cell capacity; `body_specific_heat` is J/(kg K), and conductance
    /// is W/K. Both states are committed only if every chemistry step works.
    /// Use this path instead of also applying the same reaction heat through
    /// the legacy fuel-burning model.
    pub fn step_reaction_network_with_body_heat_transfer(
        &self,
        state: &mut ReactionState,
        reactions: &[ReactionParams],
        composition: &ReactionComposition,
        body: &mut ThermalState,
        body_specific_heat: f32,
        conductance: f32,
        dt: f32,
        options: &ReactionSolveOptions,
    ) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
        self.step_reaction_network_with_body_heat_transfer_and_orders(
            state,
            reactions,
            None,
            composition,
            body,
            body_specific_heat,
            conductance,
            dt,
            options,
        )
    }

    /// Same coupled reaction/solid step with caller-defined kinetic orders.
    /// `None` retains the legacy stoichiometric-order law.
    pub fn step_reaction_network_with_body_heat_transfer_and_orders(
        &self,
        state: &mut ReactionState,
        reactions: &[ReactionParams],
        kinetic_orders: Option<&[[f32; 8]]>,
        composition: &ReactionComposition,
        body: &mut ThermalState,
        body_specific_heat: f32,
        conductance: f32,
        dt: f32,
        options: &ReactionSolveOptions,
    ) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
        let invalid = || ReactionSolveError::Rejected(ReactionSolveStats::default());
        if reactions.is_empty()
            || kinetic_orders.is_some_and(|orders| orders.len() != reactions.len())
            || !dt.is_finite()
            || dt < 0.0
            || !body.mass.is_finite()
            || body.mass <= 0.0
            || !body.temperature.is_finite()
            || body.temperature < 1.0
            || !body_specific_heat.is_finite()
            || body_specific_heat <= 0.0
            || !conductance.is_finite()
            || conductance < 0.0
            || !state.temperature.is_finite()
            || state.temperature < 1.0
            || options.max_steps <= 0
            || (dt / 0.01).ceil() > options.max_steps as f32
        {
            return Err(invalid());
        }
        let cell_capacity = reactions[0].heat_capacity;
        if !cell_capacity.is_finite()
            || cell_capacity <= 0.0
            || reactions.iter().any(|r| {
                !r.heat_capacity.is_finite()
                    || (r.heat_capacity - cell_capacity).abs() > cell_capacity.abs() * 1.0e-6
            })
        {
            return Err(invalid());
        }

        let mut next_cell = *state;
        let mut next_body = *body;
        let mut total_outputs = vec![ReactionOutput::default(); reactions.len()];
        let mut total_stats = ReactionSolveStats {
            status: 1,
            ..ReactionSolveStats::default()
        };
        let mut elapsed = 0.0f32;
        while elapsed < dt {
            let step = (dt - elapsed).min(0.01);
            if !exchange_reaction_cell_heat(
                &mut next_cell,
                cell_capacity,
                &mut next_body,
                body_specific_heat,
                conductance,
                step * 0.5,
            ) {
                return Err(invalid());
            }
            let (outputs, stats) = if let Some(orders) = kinetic_orders {
                self.step_reaction_network_adaptive_with_orders(
                    &mut next_cell,
                    reactions,
                    orders,
                    composition,
                    step,
                    options,
                )?
            } else {
                self.step_reaction_network_adaptive(
                    &mut next_cell,
                    reactions,
                    composition,
                    step,
                    options,
                )?
            };
            for (total, part) in total_outputs.iter_mut().zip(outputs) {
                total.extent += part.extent;
                total.heat_released += part.heat_released;
            }
            total_stats.accepted_steps = total_stats
                .accepted_steps
                .saturating_add(stats.accepted_steps);
            total_stats.rejected_steps = total_stats
                .rejected_steps
                .saturating_add(stats.rejected_steps);
            if !exchange_reaction_cell_heat(
                &mut next_cell,
                cell_capacity,
                &mut next_body,
                body_specific_heat,
                conductance,
                step * 0.5,
            ) {
                return Err(invalid());
            }
            total_stats.status = 1;
            elapsed += step;
        }

        *state = next_cell;
        *body = next_body;
        Ok((total_outputs, total_stats))
    }

    pub fn allocate_oxygen(
        &self,
        requests: &[f32],
        available: f32,
    ) -> Result<Vec<f32>, &'static str> {
        let allocate = self
            .allocate_oxygen
            .ok_or("Inertial oxygen allocator is unavailable")?;
        let count = i32::try_from(requests.len()).map_err(|_| "too many oxygen requests")?;
        let mut allocations = vec![0.0; requests.len()];
        if unsafe {
            allocate(
                requests.as_ptr(),
                count,
                available,
                allocations.as_mut_ptr(),
            )
        } == 0
        {
            return Err("Inertial rejected oxygen budget");
        }
        Ok(allocations)
    }

    pub fn sample_atmosphere(
        &self,
        profile: &AtmosphereProfile,
        altitude: f32,
    ) -> Result<f32, &'static str> {
        let sample = self
            .sample_atmosphere
            .ok_or("Inertial atmosphere model is unavailable")?;
        let mut density = 0.0;
        if unsafe { sample(profile, altitude, &mut density) } == 0 {
            return Err("invalid atmosphere profile or altitude");
        }
        Ok(density)
    }

    /// Samples the U.S. Standard Atmosphere 1976 and its species-based upper
    /// extension. Input altitude is geometric metres above mean sea level.
    /// A zero speed of sound marks rarefied/vacuum conditions where continuum
    /// acoustics is undefined; it does not make the sample invalid.
    pub fn sample_standard_atmosphere(
        &self,
        altitude: f32,
    ) -> Result<StandardAtmosphereState, &'static str> {
        let sample = self
            .sample_standard_atmosphere
            .ok_or("Inertial standard atmosphere model is unavailable")?;
        let mut output = StandardAtmosphereState::default();
        if unsafe { sample(altitude, &mut output) } == 0 {
            return Err("invalid altitude or standard-atmosphere sample");
        }
        Ok(output)
    }

    pub fn load(path: &str, config: PhysicsConfig) -> Result<Self, String> {
        let mut manager = PluginManager::new();
        let config_ptr = &config as *const PhysicsConfig as *const c_void;
        manager.load_plugin(path, std::ptr::null_mut(), config_ptr)?;

        let api = manager.get_physics_api().ok_or("No physics API")?;

        // Получаем instance через PluginManager
        let instance = manager
            .get_physics_instance()
            .ok_or("No physics instance")?;
        let discharge_step = manager.get_physics_export(b"inertial_step_discharge_lamp\0");
        let discharge_reset = manager.get_physics_export(b"inertial_reset_discharge_lamp\0");
        let discharge_step_v2 = manager.get_physics_export(b"inertial_step_discharge_lamp_v2\0");
        let discharge_reset_v2 = manager.get_physics_export(b"inertial_reset_discharge_lamp_v2\0");
        let sodium_photon_step = manager.get_physics_export(b"inertial_step_sodium_photon_model\0");
        let sodium_photon_step_with_quenching = manager
            .get_physics_export(b"inertial_step_sodium_photon_model_with_quenching\0");
        let sodium_photon_reset = manager.get_physics_export(b"inertial_reset_sodium_photon_model\0");
        let sodium_number_density_from_pressure = manager
            .get_physics_export(b"inertial_sodium_number_density_from_partial_pressure\0");
        let sodium_saturation_pressure =
            manager.get_physics_export(b"inertial_sodium_saturation_pressure_pa\0");
        let antoine_saturation_pressure =
            manager.get_physics_export(b"inertial_antoine_saturation_pressure_pa\0");
        let antoine_mass_transfer =
            manager.get_physics_export(b"inertial_step_antoine_mass_transfer\0");
        let antoine_mass_transfer_stefan = manager
            .get_physics_export(b"inertial_step_antoine_mass_transfer_stefan\0");
        let set_physics_body_mass = manager.get_physics_export(b"inertial_set_body_mass\0");
        let incandescent_step = manager.get_physics_export(b"inertial_step_incandescent_lamp\0");
        let incandescent_reset = manager.get_physics_export(b"inertial_reset_incandescent_lamp\0");
        let led_step = manager.get_physics_export(b"inertial_step_led_lamp\0");
        let led_reset = manager.get_physics_export(b"inertial_reset_led_lamp\0");
        let thermal_step = manager.get_physics_export(b"inertial_step_thermal_body\0");
        let thermal_step_v2 = manager.get_physics_export(b"inertial_step_thermal_body_v2\0");
        let thermal_step_v3 = manager.get_physics_export(b"inertial_step_thermal_body_v3\0");
        let thermal_step_v4 = manager.get_physics_export(b"inertial_step_thermal_body_v4\0");
        let thermal_step_v5 = manager.get_physics_export(b"inertial_step_thermal_body_v5\0");
        let exchange_heat = manager.get_physics_export(b"inertial_exchange_heat\0");
        let exchange_radiation = manager.get_physics_export(b"inertial_exchange_radiation\0");
        let exchange_radiation_network =
            manager.get_physics_export(b"inertial_exchange_radiation_network\0");
        let sample_atmosphere = manager.get_physics_export(b"inertial_sample_atmosphere\0");
        let sample_standard_atmosphere =
            manager.get_physics_export(b"inertial_us_standard_atmosphere\0");
        let allocate_oxygen = manager.get_physics_export(b"inertial_allocate_oxygen\0");
        let reaction_step = manager.get_physics_export(b"inertial_step_reaction\0");
        let reaction_network_step = manager.get_physics_export(b"inertial_step_reaction_network\0");
        let reaction_adaptive_step =
            manager.get_physics_export(b"inertial_step_reaction_network_adaptive\0");
        let reaction_adaptive_orders_step =
            manager.get_physics_export(b"inertial_step_reaction_network_adaptive_with_orders\0");
        let thermal_nox_step = manager.get_physics_export(b"inertial_step_thermal_nox\0");
        let octane_combustion = manager.get_physics_export(b"inertial_combust_octane\0");
        let spectral_photometry = manager.get_physics_export(b"inertial_spectral_light_output\0");
        let spectral_photometry_samples =
            manager.get_physics_export(b"inertial_spectral_light_output_n\0");

        Ok(Self {
            api: *api,
            instance,
            manager,
            discharge_step,
            discharge_reset,
            discharge_step_v2,
            discharge_reset_v2,
            sodium_photon_step,
            sodium_photon_step_with_quenching,
            sodium_photon_reset,
            sodium_number_density_from_pressure,
            sodium_saturation_pressure,
            antoine_saturation_pressure,
            antoine_mass_transfer,
            antoine_mass_transfer_stefan,
            set_physics_body_mass,
            incandescent_step,
            incandescent_reset,
            led_step,
            led_reset,
            thermal_step,
            thermal_step_v2,
            thermal_step_v3,
            thermal_step_v4,
            thermal_step_v5,
            exchange_heat,
            exchange_radiation,
            exchange_radiation_network,
            sample_atmosphere,
            sample_standard_atmosphere,
            allocate_oxygen,
            reaction_step,
            reaction_network_step,
            reaction_adaptive_step,
            reaction_adaptive_orders_step,
            thermal_nox_step,
            octane_combustion,
            spectral_photometry,
            spectral_photometry_samples,
        })
    }

    pub fn update(&mut self, dt: f32, gravity: f32) {
        (self.api.update)(self.instance, dt, gravity);
    }

    /// Explicit conductive exchange between two thermal states; conductance
    /// is W/K and must come from the chosen contact/material model.
    pub fn exchange_heat(
        &self,
        a: &mut ThermalState,
        b: &mut ThermalState,
        capacity_a: f32,
        capacity_b: f32,
        conductance: f32,
        dt: f32,
    ) -> Result<(), &'static str> {
        let exchange = self
            .exchange_heat
            .ok_or("Inertial heat exchange is unavailable")?;
        if unsafe { exchange(a, b, capacity_a, capacity_b, conductance, dt) } == 0 {
            return Err("Inertial rejected heat exchange parameters");
        }
        Ok(())
    }

    pub fn exchange_radiation(
        &self,
        a: &mut ThermalState,
        b: &mut ThermalState,
        capacity_a: f32,
        capacity_b: f32,
        effective_area: f32,
        dt: f32,
    ) -> Result<(), &'static str> {
        let exchange = self
            .exchange_radiation
            .ok_or("Inertial radiative exchange is unavailable")?;
        if unsafe { exchange(a, b, capacity_a, capacity_b, effective_area, dt) } == 0 {
            return Err("Inertial rejected radiative exchange parameters");
        }
        Ok(())
    }

    pub fn exchange_radiation_network(
        &self,
        temperatures_k: &mut [f64],
        heat_capacities_j_k: &[f64],
        links: &[RadiationNetworkLink],
        dt_s: f64,
    ) -> Result<(), &'static str> {
        let exchange = self.exchange_radiation_network
            .ok_or("Inertial radiative network solver is unavailable")?;
        if temperatures_k.is_empty() || temperatures_k.len() != heat_capacities_j_k.len()
            || temperatures_k.len() > i32::MAX as usize || links.len() > i32::MAX as usize
            || !dt_s.is_finite() || !(0.0..=60.0).contains(&dt_s)
            || temperatures_k.iter().any(|t| !t.is_finite() || *t < 1.0)
            || heat_capacities_j_k.iter().any(|c| !c.is_finite() || *c <= 0.0)
            || links.iter().any(|link| link.body_a < 0 || link.body_b < 0
                || link.body_a as usize >= temperatures_k.len()
                || link.body_b as usize >= temperatures_k.len()
                || link.body_a == link.body_b
                || !link.effective_area_m2.is_finite() || link.effective_area_m2 < 0.0)
        {
            return Err("radiative network needs valid temperatures, capacities, links, and time");
        }
        let body_a: Vec<i32> = links.iter().map(|link| link.body_a).collect();
        let body_b: Vec<i32> = links.iter().map(|link| link.body_b).collect();
        let areas: Vec<f64> = links.iter().map(|link| link.effective_area_m2).collect();
        if unsafe { exchange(temperatures_k.as_mut_ptr(), heat_capacities_j_k.as_ptr(),
            temperatures_k.len() as i32, body_a.as_ptr(), body_b.as_ptr(), areas.as_ptr(),
            links.len() as i32, dt_s) } == 0
        {
            return Err("Inertial rejected radiative network state");
        }
        Ok(())
    }

    /// Advances a body and returns `(output, consumed)`; `consumed`
    /// means the physics body was removed and its scene representation must
    /// also be cleaned up. Dynamic body masses must initially match. A static
    /// body's positive thermal mass is separate from its immovable collider.
    /// Subtract oxygen_consumed from the caller's shared atmosphere.
    pub fn step_thermal_body(
        &mut self,
        body_id: i32,
        state: &mut ThermalState,
        params: &ThermalParams,
        environment: &ThermalEnvironment,
        dt: f32,
    ) -> Result<(ThermalOutput, bool), &'static str> {
        let step = self
            .thermal_step
            .ok_or("Inertial thermal kernel is unavailable")?;
        let mut output = ThermalOutput::default();
        let status = unsafe {
            step(
                self.instance,
                body_id,
                state,
                params,
                environment,
                dt,
                &mut output,
            )
        };
        if status == 0 {
            return Err("Inertial rejected the body or thermal parameters");
        }
        Ok((output, status == 2))
    }

    pub fn step_thermal_body_with_ablation(
        &mut self,
        body_id: i32,
        state: &mut ThermalState,
        params: &ThermalParams,
        environment: &ThermalEnvironment,
        ablation: &AblationParams,
        dt: f32,
    ) -> Result<(ThermalOutput, AblationOutput, bool), &'static str> {
        let step = self
            .thermal_step_v2
            .ok_or("Inertial ablation model is unavailable")?;
        let mut output = ThermalOutput::default();
        let mut ablation_output = AblationOutput::default();
        let status = unsafe {
            step(
                self.instance,
                body_id,
                state,
                params,
                environment,
                dt,
                &mut output,
                ablation,
                &mut ablation_output,
            )
        };
        if status == 0 {
            return Err("Inertial rejected the body or ablation parameters");
        }
        Ok((output, ablation_output, status == 2))
    }

    /// Advances a body with separate air and radiative-background temperatures.
    /// Older DLLs remain usable when both temperatures are equal.
    pub fn step_thermal_body_with_radiative_ambient(
        &mut self,
        body_id: i32,
        state: &mut ThermalState,
        params: &ThermalParams,
        environment: &ThermalEnvironment,
        radiative_temperature: f32,
        surface_area: f32,
        ablation: Option<&AblationParams>,
        dt: f32,
    ) -> Result<(ThermalOutput, AblationOutput, bool), &'static str> {
        self.step_thermal_body_with_radiative_ambient_and_power(
            body_id, state, params, environment, radiative_temperature, surface_area,
            ablation, 0.0, dt,
        )
    }

    /// Advances the thermal body with an additional external heat source in watts.
    pub fn step_thermal_body_with_radiative_ambient_and_power(
        &mut self,
        body_id: i32,
        state: &mut ThermalState,
        params: &ThermalParams,
        environment: &ThermalEnvironment,
        radiative_temperature: f32,
        surface_area: f32,
        ablation: Option<&AblationParams>,
        external_heat_power_w: f32,
        dt: f32,
    ) -> Result<(ThermalOutput, AblationOutput, bool), &'static str> {
        if !radiative_temperature.is_finite() || radiative_temperature < 1.0 {
            return Err("radiative background temperature must be finite and at least 1 K");
        }
        if !surface_area.is_finite() || surface_area < 0.0 {
            return Err("thermal surface area must be finite and nonnegative");
        }
        if !external_heat_power_w.is_finite() || external_heat_power_w < 0.0 {
            return Err("external heat power must be finite and nonnegative");
        }
        if external_heat_power_w > 0.0 {
            let step = self.thermal_step_v4
                .ok_or("loaded Inertial DLL does not support external thermal power")?;
            let mut output = ThermalOutput::default();
            let mut ablation_output = AblationOutput::default();
            let ablation_ptr = ablation.map_or(std::ptr::null(), |value| value as *const AblationParams);
            let status = unsafe {
                step(self.instance, body_id, state, params, environment, dt, &mut output,
                    ablation_ptr, &mut ablation_output, radiative_temperature, surface_area,
                    external_heat_power_w)
            };
            if status == 0 {
                return Err("Inertial rejected external heat input or body state");
            }
            return Ok((output, ablation_output, status == 2));
        }
        let Some(step) = self.thermal_step_v3 else {
            if (radiative_temperature - environment.air_temperature).abs() > 1.0e-4
                || (surface_area - params.area).abs() > 1.0e-4
            {
                return Err("loaded Inertial DLL does not support separate radiative temperature or surface area");
            }
            return if let Some(ablation) = ablation {
                self.step_thermal_body_with_ablation(
                    body_id,
                    state,
                    params,
                    environment,
                    ablation,
                    dt,
                )
            } else {
                self.step_thermal_body(body_id, state, params, environment, dt)
                    .map(|(output, consumed)| (output, AblationOutput::default(), consumed))
            };
        };
        let mut output = ThermalOutput::default();
        let mut ablation_output = AblationOutput::default();
        let ablation_ptr =
            ablation.map_or(std::ptr::null(), |value| value as *const AblationParams);
        let status = unsafe {
            step(
                self.instance,
                body_id,
                state,
                params,
                environment,
                dt,
                &mut output,
                ablation_ptr,
                &mut ablation_output,
                radiative_temperature,
                surface_area,
            )
        };
        if status == 0 {
            return Err("Inertial rejected the body or environment");
        }
        Ok((output, ablation_output, status == 2))
    }

    /// Version 5 keeps the legacy parameter layout and evaluates optional
    /// Arrhenius combustion inside each thermal substep.
    pub fn step_thermal_body_with_radiative_ambient_and_power_arrhenius(
        &mut self,
        body_id: i32,
        state: &mut ThermalState,
        params: &ThermalParams,
        environment: &ThermalEnvironment,
        radiative_temperature: f32,
        surface_area: f32,
        ablation: Option<&AblationParams>,
        external_heat_power_w: f32,
        activation_energy_j_per_mol: Option<f32>,
        reference_temperature: f32,
        dt: f32,
    ) -> Result<(ThermalOutput, AblationOutput, bool), &'static str> {
        let Some(activation_energy) = activation_energy_j_per_mol else {
            return self.step_thermal_body_with_radiative_ambient_and_power(
                body_id, state, params, environment, radiative_temperature, surface_area,
                ablation, external_heat_power_w, dt,
            );
        };
        if activation_energy == 0.0 {
            return self.step_thermal_body_with_radiative_ambient_and_power(
                body_id, state, params, environment, radiative_temperature, surface_area,
                ablation, external_heat_power_w, dt,
            );
        }
        if !activation_energy.is_finite() || activation_energy < 0.0
            || !reference_temperature.is_finite() || reference_temperature < 1.0
        {
            return Err("Arrhenius activation energy and reference temperature are invalid");
        }
        let Some(step) = self.thermal_step_v5 else {
            // Keep older Inertial DLLs usable; their legacy kernel can only
            // accept one rate for the whole engine update.
            const R: f64 = 8.314_462_618_153_24;
            let reference = f64::from(reference_temperature.max(1.0));
            let temperature = f64::from(state.temperature.max(1.0));
            let exponent = (f64::from(activation_energy) / R)
                * (1.0 / reference - 1.0 / temperature);
            let mut approximate_params = *params;
            approximate_params.burn_rate = (f64::from(params.burn_rate)
                * exponent.clamp(-80.0, 80.0).exp())
                .min(f64::from(f32::MAX)) as f32;
            return self.step_thermal_body_with_radiative_ambient_and_power(
                body_id, state, &approximate_params, environment, radiative_temperature,
                surface_area, ablation, external_heat_power_w, dt,
            );
        };
        let mut output = ThermalOutput::default();
        let mut ablation_output = AblationOutput::default();
        let ablation_ptr = ablation.map_or(std::ptr::null(), |value| value as *const AblationParams);
        let status = unsafe {
            step(self.instance, body_id, state, params, environment, dt, &mut output,
                ablation_ptr, &mut ablation_output, radiative_temperature, surface_area,
                external_heat_power_w, activation_energy, reference_temperature)
        };
        if status == 0 {
            return Err("Inertial rejected Arrhenius thermal input or body state");
        }
        Ok((output, ablation_output, status == 2))
    }

    fn reset_discharge_lamp(
        &self,
        state: &mut DischargeLampState,
        params: &DischargeLampParams,
    ) -> bool {
        self.discharge_reset
            .map(|f| f(state, params) != 0)
            .unwrap_or(false)
    }

    fn step_discharge_lamp(
        &self,
        state: &mut DischargeLampState,
        params: &DischargeLampParams,
        dt: f32,
        output: &mut DischargeLampOutput,
    ) -> bool {
        self.discharge_step
            .map(|f| f(state, params, dt, output) != 0)
            .unwrap_or(false)
    }

    fn reset_discharge_lamp_v2(
        &self,
        state: &mut DischargeLampState,
        params: &DischargeLampParamsV2,
    ) -> bool {
        self.discharge_reset_v2
            .map(|f| f(state, params) != 0)
            .unwrap_or(false)
    }

    fn step_discharge_lamp_v2(
        &self,
        state: &mut DischargeLampState,
        params: &DischargeLampParamsV2,
        dt: f32,
        output: &mut DischargeLampOutputV2,
    ) -> bool {
        self.discharge_step_v2
            .map(|f| f(state, params, dt, output) != 0)
            .unwrap_or(false)
    }

    pub fn reset_sodium_photon_model(
        &self,
        state: &mut SodiumPhotonState,
    ) -> Result<(), &'static str> {
        let reset = self
            .sodium_photon_reset
            .ok_or("Inertial sodium photon model is unavailable")?;
        if reset(state) == 0 {
            return Err("Inertial rejected sodium photon state");
        }
        Ok(())
    }

    /// Convert sodium partial pressure (Pa) and gas temperature (K) to neutral
    /// sodium number density (m^-3). Pressure remains caller-supplied.
    pub fn sodium_number_density_from_partial_pressure(
        &self,
        partial_pressure_pa: f32,
        gas_temperature_k: f32,
    ) -> Result<f32, &'static str> {
        if !partial_pressure_pa.is_finite() || partial_pressure_pa < 0.0
            || !gas_temperature_k.is_finite() || gas_temperature_k <= 0.0
        {
            return Err("Sodium partial pressure must be nonnegative and temperature must be positive");
        }
        let convert = self.sodium_number_density_from_pressure
            .ok_or("Inertial sodium density conversion is unavailable")?;
        let mut density = 0.0_f32;
        if convert(partial_pressure_pa, gas_temperature_k, &mut density) == 0
            || !density.is_finite() || density < 0.0
        {
            return Err("Inertial rejected sodium pressure or temperature");
        }
        Ok(density)
    }

    /// Pure-metal sodium saturation pressure from the Alcock correlation.
    /// The supported interval is 298–700 K and excludes Na-Hg amalgams.
    pub fn sodium_saturation_pressure_pa(
        &self,
        metal_temperature_k: f32,
    ) -> Result<f32, &'static str> {
        if !metal_temperature_k.is_finite() || !(298.0..=700.0).contains(&metal_temperature_k) {
            return Err("pure sodium saturation fit is valid only from 298 to 700 K");
        }
        let evaluate = self
            .sodium_saturation_pressure
            .ok_or("Inertial sodium saturation fit is unavailable")?;
        let mut pressure = 0.0_f32;
        if evaluate(metal_temperature_k, &mut pressure) == 0
            || !pressure.is_finite()
            || pressure <= 0.0
        {
            return Err("Inertial rejected sodium saturation temperature");
        }
        Ok(pressure)
    }

    /// Evaluate a substance's fitted saturation pressure in Pa. Coefficients
    /// use `log10(P_sat / Pa) = A - B / (T_K + C_K)` and are valid only across
    /// the declared interval. Supply coefficients converted from a data source.
    pub fn antoine_saturation_pressure_pa(
        &self,
        a: f32,
        b: f32,
        c_k: f32,
        minimum_temperature_k: f32,
        maximum_temperature_k: f32,
        temperature_k: f32,
    ) -> Result<f32, &'static str> {
        if !a.is_finite() || !b.is_finite() || !c_k.is_finite()
            || !minimum_temperature_k.is_finite() || !maximum_temperature_k.is_finite()
            || !temperature_k.is_finite() || minimum_temperature_k <= 0.0
            || maximum_temperature_k <= minimum_temperature_k
            || !(minimum_temperature_k..=maximum_temperature_k).contains(&temperature_k)
            || temperature_k + c_k <= 0.0
        {
            return Err("Antoine coefficients or temperature range are invalid");
        }
        let evaluate = self.antoine_saturation_pressure
            .ok_or("Inertial Antoine pressure calculation is unavailable")?;
        let mut pressure = 0.0_f32;
        if evaluate(a, b, c_k, minimum_temperature_k, maximum_temperature_k,
            temperature_k, &mut pressure) == 0 || !pressure.is_finite() || pressure <= 0.0
        {
            return Err("Inertial rejected Antoine coefficients or pressure range");
        }
        Ok(pressure)
    }

    /// Calculate net gas-film-limited evaporation or condensation over `dt`.
    /// Gas-film coefficient units are m/s; all other quantities use SI.
    pub fn step_antoine_mass_transfer(
        &self,
        params: &AntoineMassTransferParams,
        liquid_temperature_k: f32,
        vapour_temperature_k: f32,
        vapour_partial_pressure_pa: f32,
        liquid_mass_kg: f32,
        vapour_mass_kg: f32,
        dt: f32,
    ) -> Result<AntoineMassTransferOutput, &'static str> {
        let p = params;
        let values = [p.a, p.b, p.c_k, p.minimum_k, p.maximum_k,
            p.molar_mass_kg_mol, p.surface_area_m2,
            p.mass_transfer_coefficient_m_s, p.latent_heat_j_kg,
            liquid_temperature_k, vapour_temperature_k, vapour_partial_pressure_pa,
            liquid_mass_kg, vapour_mass_kg, dt];
        if values.iter().any(|v| !v.is_finite()) || p.minimum_k <= 0.0
            || p.maximum_k <= p.minimum_k
            || !(p.minimum_k..=p.maximum_k).contains(&liquid_temperature_k)
            || liquid_temperature_k + p.c_k <= 0.0 || vapour_temperature_k <= 0.0
            || vapour_partial_pressure_pa < 0.0 || liquid_mass_kg < 0.0
            || vapour_mass_kg < 0.0 || !(0.0..=60.0).contains(&dt)
            || p.molar_mass_kg_mol <= 0.0 || p.surface_area_m2 < 0.0
            || p.mass_transfer_coefficient_m_s < 0.0 || p.latent_heat_j_kg < 0.0
        {
            return Err("Antoine mass-transfer inputs are invalid or outside the fit range");
        }
        let step = self.antoine_mass_transfer
            .ok_or("Inertial Antoine mass-transfer model is unavailable")?;
        let mut output = AntoineMassTransferOutput::default();
        if step(p, liquid_temperature_k, vapour_temperature_k,
            vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, dt,
            &mut output) == 0
            || !output.saturation_pressure_pa.is_finite()
            || output.saturation_pressure_pa <= 0.0
            || !output.transferred_mass_kg.is_finite()
            || output.transferred_mass_kg > liquid_mass_kg
            || output.transferred_mass_kg < -vapour_mass_kg
            || !output.latent_energy_j.is_finite()
        {
            return Err("Inertial rejected Antoine mass-transfer state");
        }
        Ok(output)
    }

    /// Calculate Spalding-corrected evaporation/condensation in a binary gas
    /// film. Saturation pressure at or above total pressure is rejected; this
    /// model does not simulate boiling.
    pub fn step_antoine_mass_transfer_stefan(
        &self,
        params: &AntoineMassTransferStefanParams,
        liquid_temperature_k: f32,
        vapour_temperature_k: f32,
        vapour_partial_pressure_pa: f32,
        liquid_mass_kg: f32,
        vapour_mass_kg: f32,
        dt: f32,
    ) -> Result<AntoineMassTransferOutput, &'static str> {
        let p = params;
        let b = &p.base;
        let values = [b.a, b.b, b.c_k, b.minimum_k, b.maximum_k,
            b.molar_mass_kg_mol, b.surface_area_m2,
            b.mass_transfer_coefficient_m_s, b.latent_heat_j_kg,
            p.total_pressure_pa, p.carrier_molar_mass_kg_mol,
            liquid_temperature_k, vapour_temperature_k, vapour_partial_pressure_pa,
            liquid_mass_kg, vapour_mass_kg, dt];
        if values.iter().any(|v| !v.is_finite()) || b.minimum_k <= 0.0
            || b.maximum_k <= b.minimum_k
            || !(b.minimum_k..=b.maximum_k).contains(&liquid_temperature_k)
            || liquid_temperature_k + b.c_k <= 0.0 || vapour_temperature_k <= 0.0
            || vapour_partial_pressure_pa < 0.0 || vapour_partial_pressure_pa > p.total_pressure_pa
            || liquid_mass_kg < 0.0 || vapour_mass_kg < 0.0 || !(0.0..=60.0).contains(&dt)
            || b.molar_mass_kg_mol <= 0.0 || b.surface_area_m2 < 0.0
            || b.mass_transfer_coefficient_m_s < 0.0 || b.latent_heat_j_kg < 0.0
            || p.total_pressure_pa <= 0.0 || p.carrier_molar_mass_kg_mol <= 0.0
        {
            return Err("Spalding transfer inputs are invalid or outside the fit/pressure range");
        }
        let step = self.antoine_mass_transfer_stefan
            .ok_or("Inertial Spalding mass-transfer model is unavailable")?;
        let mut output = AntoineMassTransferOutput::default();
        if step(p, liquid_temperature_k, vapour_temperature_k,
            vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, dt,
            &mut output) == 0
            || !output.saturation_pressure_pa.is_finite()
            || output.saturation_pressure_pa <= 0.0
            || output.saturation_pressure_pa >= p.total_pressure_pa
            || !output.transferred_mass_kg.is_finite()
            || output.transferred_mass_kg > liquid_mass_kg
            || output.transferred_mass_kg < -vapour_mass_kg
            || !output.latent_energy_j.is_finite()
        {
            return Err("Inertial rejected Spalding transfer or boiling-limit state");
        }
        Ok(output)
    }

    /// Update a dynamic physics body's mass after the attached material state
    /// has been changed by a conservative phase transfer.
    pub fn set_body_mass(&self, body_id: i32, mass_kg: f32) -> Result<(), &'static str> {
        if !mass_kg.is_finite() || mass_kg <= 0.0 {
            return Err("physics body mass must be finite and positive");
        }
        let set_mass = self.set_physics_body_mass
            .ok_or("Inertial body-mass update export is unavailable")?;
        if set_mass(self.instance, body_id, mass_kg) == 0 {
            return Err("Inertial rejected the body-mass update");
        }
        Ok(())
    }

    pub fn step_sodium_photon_model(
        &self,
        state: &mut SodiumPhotonState,
        params: &SodiumPhotonParams,
        dt: f32,
    ) -> Result<SodiumPhotonOutput, &'static str> {
        let step = self
            .sodium_photon_step
            .ok_or("Inertial sodium photon model is unavailable")?;
        let mut output = SodiumPhotonOutput::default();
        if step(state, params, dt, &mut output) == 0 {
            return Err("Inertial rejected sodium photon state or parameters");
        }
        Ok(output)
    }

    /// Add a caller-computed total collisional quenching rate (s^-1). The
    /// returned second value is non-radiative energy transferred to gas (W).
    pub fn step_sodium_photon_model_with_quenching(
        &self,
        state: &mut SodiumPhotonState,
        params: &SodiumPhotonParams,
        quench_rate_s: f32,
        dt: f32,
    ) -> Result<(SodiumPhotonOutput, f32), &'static str> {
        if !quench_rate_s.is_finite() || quench_rate_s < 0.0 {
            return Err("Sodium quenching rate must be finite and nonnegative");
        }
        if quench_rate_s == 0.0 {
            return Ok((self.step_sodium_photon_model(state, params, dt)?, 0.0));
        }
        let step = self
            .sodium_photon_step_with_quenching
            .ok_or("Inertial sodium quenching model is unavailable")?;
        let mut output = SodiumPhotonOutput::default();
        let mut gas_heating_w = 0.0;
        if step(state, params, quench_rate_s, dt, &mut output, &mut gas_heating_w) == 0 {
            return Err("Inertial rejected quenched sodium photon state or parameters");
        }
        Ok((output, gas_heating_w))
    }

    pub fn add_body(&mut self, body: &PhysicsBody) -> i32 {
        (self.api.add_body)(self.instance, body)
    }

    /// ДОБАВЛЕНО (Задача #16 плана — физика и коллизии): обёртка над
    /// `PhysicsAPI::get_body`, уже присутствовавшим в ABI (см.
    /// physics_api.rs) с самой первой версии, но раньше не имевшим
    /// соответствующего метода в безопасной обёртке — ничего в движке его
    /// ни разу не вызывало. Нужен для синхронизации видимой геометрии с
    /// результатом текущего кадра физики (см.
    /// `AlkashEngine::sync_physics_transforms` в engine/mod.rs) — только
    /// через `get_body` движок узнаёт, куда РЕАЛЬНО переместил тело
    /// физический солвер (интегрирование + разрешение столкновений), а не
    /// куда оно было бы без учёта коллизий.
    pub fn get_body(&self, id: i32) -> PhysicsBody {
        (self.api.get_body)(self.instance, id)
    }

    /// ДОБАВЛЕНО (объединённая сцена — физика из .alworld): обёртка над
    /// `PhysicsAPI::remove_body`, тоже присутствовавшим в ABI с самой
    /// первой версии (см. `plugin/physics_api.rs`), но раньше без
    /// безопасной обёртки — до этого момента ни один физический объект,
    /// однажды созданный через `add_body`, не мог быть удалён из плагина
    /// иначе как полной перезагрузкой DLL. Нужен, чтобы
    /// `AlkashEngine::unload_chunk` мог убрать физическое тело объекта
    /// при выгрузке его чанка (см. `ChunkRuntimeState::spawned_physics_bodies`)
    /// — без этого метода тела выгруженных чанков продолжали бы жить в
    /// плагине навсегда, накапливаясь при активном стриминге открытого
    /// мира.
    pub fn remove_body(&mut self, id: i32) {
        (self.api.remove_body)(self.instance, id);
    }

    pub fn get_contacts(&self) -> &[PhysicsContact] {
        unsafe {
            let ptr = (self.api.get_contacts)(self.instance);
            let count = (self.api.get_contacts_count)(self.instance);
            if count > 0 && !ptr.is_null() {
                std::slice::from_raw_parts(ptr, count as usize)
            } else {
                &[]
            }
        }
    }

    /// ДОБАВЛЕНО (диагностика — жалоба пользователя "всё равно ФПС не
    /// радует" ПОСЛЕ фиксов стриминга/hot-reload/culling): обёртка над
    /// `PhysicsAPI::get_stats`, присутствовавшим в ABI плагина с самого
    /// начала (см. `plugin/physics_api.rs`), но раньше без безопасной
    /// обёртки — ничего в движке его ни разу не вызывало, статистика
    /// (broad/narrow phase/solver время, число тел/контактов/пар)
    /// реально считалась внутри `alkash3d-inertial` каждый кадр, но
    /// никогда не покидала плагин. Нужна, чтобы РЕАЛЬНО измерить, где
    /// именно уходит время в кадре, вместо дальнейших догадок по коду.
    pub fn get_stats(&self) -> PhysicsStats {
        (self.api.get_stats)(self.instance)
    }

    /// ДОБАВЛЕНО (разборка машины на детали — джойнты/constraint API):
    /// обёртка над `PhysicsAPI::add_constraint` — создаёт соединение
    /// (шар/петля/сварка/ползун, см. `ConstraintDesc::joint_type`/
    /// `joint_type` в physics_api.rs) между двумя УЖЕ существующими
    /// телами. `None`, если плагин отказал (один из `body_a`/`body_b`
    /// не существует) — тот же принцип "отрицательный id — ошибка,
    /// превращаем в `Option`", что уже применяет
    /// `AlkashEngine::add_physics_body` в `engine/physics_bridge.rs` для
    /// `add_body`.
    pub fn add_constraint(&mut self, desc: &ConstraintDesc) -> Option<i32> {
        let id = (self.api.add_constraint)(self.instance, desc);
        if id >= 0 {
            Some(id)
        } else {
            None
        }
    }

    /// ДОБАВЛЕНО (код-ревью — статичный коллайдер-плоскость): та же
    /// обёртка "отрицательный id → `None`", что `add_constraint` выше.
    /// См. `PlaneDesc` за объяснением, почему это только для пола.
    pub fn add_plane(&mut self, desc: &PlaneDesc) -> Option<i32> {
        let id = (self.api.add_plane)(self.instance, desc);
        if id >= 0 {
            Some(id)
        } else {
            None
        }
    }

    /// Удаляет соединение (в т.ч. уже сломанное) по его handle'у — не
    /// затрагивает сами тела.
    pub fn remove_constraint(&mut self, id: i32) {
        (self.api.remove_constraint)(self.instance, id);
    }

    pub fn get_constraint(&self, id: i32) -> ConstraintInfo {
        (self.api.get_constraint)(self.instance, id)
    }

    /// Handle'ы соединений, впервые сломавшихся на ПОСЛЕДНЕМ `update()`
    /// физики — см. подробное объяснение "почему только новые события, а
    /// не весь список сломанных" у `PhysicsAPI::get_broken_constraints`.
    /// Игровой код (например `AlkashEngine`) читает этот список раз за
    /// кадр, чтобы один раз проиграть звук/заспавнить обломок на каждую
    /// поломку.
    pub fn get_broken_constraints(&self) -> &[i32] {
        unsafe {
            // ИСПРАВЛЕНО (код-ревью — гонка указатель/длина): раньше
            // указатель и count читались ДВУМЯ отдельными FFI-вызовами
            // (двумя независимыми lock/unlock мьютекса плагина), что
            // могло дать висячий указатель при пересекающемся `update()`
            // на другом потоке. Теперь один вызов `get_broken_constraints`
            // отдаёт оба значения под одним локом — см. комментарий у
            // этого поля в `physics_api.rs`.
            let mut count: i32 = 0;
            let ptr = (self.api.get_broken_constraints)(self.instance, &mut count);
            if count > 0 && !ptr.is_null() {
                std::slice::from_raw_parts(ptr, count as usize)
            } else {
                &[]
            }
        }
    }

    /// ДОБАВЛЕНО (Фаза 1 реальной физики — см. план "фундамент реальной
    /// физики"): копит силу (Н, мировые координаты) в аккумулятор плагина
    /// ДО следующего `update()` — зови КАЖДЫЙ кадр, пока сила должна
    /// действовать (газ, сопротивление воздуха и т.п.), аккумулятор
    /// обнуляется сразу после интеграции этого кадра. Будит тело, no-op
    /// для static/несуществующего id.
    pub fn apply_force(&mut self, id: i32, force: [f32; 3]) {
        (self.api.apply_force)(self.instance, id, force.as_ptr());
    }

    /// Мгновенно `v += impulse * inv_mass`, в отличие от `apply_force` не
    /// ждёт следующего `update()`.
    pub fn apply_impulse(&mut self, id: i32, impulse: [f32; 3]) {
        (self.api.apply_impulse)(self.instance, id, impulse.as_ptr());
    }

    /// Прямая перезапись линейной/угловой скорости тела (телепорт
    /// скорости).
    pub fn set_velocity(&mut self, id: i32, linear: [f32; 3], angular: [f32; 3]) {
        (self.api.set_velocity)(self.instance, id, linear.as_ptr(), angular.as_ptr());
    }

    /// Прямая перезапись позиции/ориентации тела (телепорт) — скорость НЕ
    /// трогает, зови `set_velocity` отдельно, если нужно ещё и
    /// погасить/задать скорость при телепорте.
    pub fn set_transform(&mut self, id: i32, position: [f32; 3], orientation: [f32; 4]) {
        (self.api.set_transform)(self.instance, id, position.as_ptr(), orientation.as_ptr());
    }

    /// ДОБАВЛЕНО (реальная физика машины — подвеска): копит момент силы
    /// (Н·м) — та же семантика, что у `apply_force`, только угловая.
    pub fn apply_torque(&mut self, id: i32, torque: [f32; 3]) {
        (self.api.apply_torque)(self.instance, id, torque.as_ptr());
    }

    /// Прикладывает силу в точке `world_point` (не через центр масс) —
    /// рождает и линейное ускорение, и момент. Ключевая функция для
    /// честной подвески (сила пружины/демпфера на колесе).
    pub fn apply_force_at_point(&mut self, id: i32, force: [f32; 3], world_point: [f32; 3]) {
        (self.api.apply_force_at_point)(self.instance, id, force.as_ptr(), world_point.as_ptr());
    }

    /// ДОБАВЛЕНО (полноценная физика — запрос луча против сцены): обёртка
    /// над `PhysicsAPI::raycast` — превращает `RaycastHit::hit == 0` в
    /// `None`, тот же принцип, что уже применяют `add_constraint`/
    /// `add_plane` для отрицательного id. `direction` не обязан быть
    /// нормированным — плагин нормирует его сам. `exclude_body` — handle
    /// тела, которое нужно пропустить (см. `RaycastHit`/`PhysicsAPI::raycast`
    /// за подробным обоснованием — как правило, это собственное тело
    /// вызывающего, например кузов машины при raycast'е её подвески).
    pub fn raycast(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max_dist: f32,
        exclude_body: Option<i32>,
    ) -> Option<RaycastHit> {
        let hit = (self.api.raycast)(
            self.instance,
            origin.as_ptr(),
            direction.as_ptr(),
            max_dist,
            exclude_body.unwrap_or(-1),
        );
        if hit.hit != 0 {
            Some(hit)
        } else {
            None
        }
    }
}

pub struct LightPlugin {
    pub api: LightAPI,
    pub instance: *mut c_void,
    manager: PluginManager,
    apply_discharge_output: Option<ApplyDischargeOutput>,
    apply_electric_lamp_output: Option<ApplyElectricLampOutput>,
    prepare_flame_light: Option<PrepareFlameLight>,
}

impl LightPlugin {
    /// Whether the loaded FirstFires DLL can build a flame light.
    pub fn supports_flame_light(&self) -> bool {
        self.prepare_flame_light.is_some()
    }

    pub fn load(path: &str, device_ptr: *mut c_void, config: LightConfig) -> Result<Self, String> {
        let mut manager = PluginManager::new();
        let config_ptr = &config as *const LightConfig as *const c_void;
        manager.load_plugin(path, device_ptr, config_ptr)?;

        let api = manager.get_light_api().ok_or("No light API")?;
        let instance = manager.get_light_instance().ok_or("No light instance")?;
        let apply_discharge_output =
            manager.get_light_export(b"firstfires_apply_discharge_output\0");
        let apply_electric_lamp_output =
            manager.get_light_export(b"firstfires_apply_electric_lamp_output\0");
        let prepare_flame_light = manager.get_light_export(b"firstfires_flame_light\0");

        Ok(Self {
            api: *api,
            instance,
            manager,
            apply_discharge_output,
            apply_electric_lamp_output,
            prepare_flame_light,
        })
    }

    pub fn add_light(&mut self, light: &GPULight) -> u32 {
        (self.api.add_light)(self.instance, light)
    }

    /// Updates an existing point light using a caller-calibrated fire power.
    pub fn update_flame_light(&mut self, id: u32, flame: FlameLight) -> Result<(), &'static str> {
        let prepare = self
            .prepare_flame_light
            .ok_or("FirstFires flame light is unavailable")?;
        self.update_light(id, &prepare(flame));
        Ok(())
    }

    fn apply_discharge_output(&mut self, id: u32, output: &DischargeLampOutput) -> bool {
        self.apply_discharge_output
            .map(|f| f(self.instance, id, output) != 0)
            .unwrap_or(false)
    }

    pub fn apply_electric_lamp_output(
        &mut self,
        id: u32,
        output: &ElectricLampOutput,
    ) -> Result<(), &'static str> {
        let apply = self
            .apply_electric_lamp_output
            .ok_or("FirstFires electric lamp output is unavailable")?;
        if apply(self.instance, id, output) == 0 {
            return Err("FirstFires rejected electric lamp output");
        }
        Ok(())
    }

    /// Освободить слот лампы: `id` достанется следующему `add_light`.
    pub fn remove_light(&mut self, id: u32) {
        (self.api.remove_light)(self.instance, id);
    }

    /// ДОБАВЛЕНО (Фаза 7 плана по реализму/фонарям — день/ночь и
    /// мерцание): обёртка над `LightAPI::update_light`, которая уже была
    /// в ABI плагина (см. `plugin/light_api.rs`) с самой первой версии, но
    /// раньше не имела соответствующего метода в безопасной обёртке
    /// `LightPlugin` — ничего в движке её ни разу не вызывало, потому что
    /// раньше свет один раз добавлялся (`add_light`) и больше никогда не
    /// менялся. Мерцание и включение/выключение по времени суток (см.
    /// `AlkashEngine::update_day_night` в engine/mod.rs) требуют менять
    /// intensity/enabled уже добавленного света КАЖДЫЙ кадр — без этого
    /// метода это было бы невозможно без изменения ABI плагина.
    pub fn update_light(&mut self, id: u32, light: &GPULight) {
        (self.api.update_light)(self.instance, id, light);
    }

    pub fn cull(&mut self, camera_pos: [f32; 3], view_proj: &[f32; 16], dt: f32) {
        (self.api.cull)(self.instance, camera_pos.as_ptr(), view_proj.as_ptr(), dt);
    }

    pub fn get_gpu_lights(&self) -> &[GPULight] {
        unsafe {
            let ptr = (self.api.get_gpu_lights)(self.instance);
            let count = (self.api.get_gpu_lights_count)(self.instance);
            if count > 0 && !ptr.is_null() {
                std::slice::from_raw_parts(ptr, count as usize)
            } else {
                &[]
            }
        }
    }

    // ДОБАВЛЕНО (Фаза 3 плана по реализму/фонарям): доступ к
    // пространственной сетке, которую FirstFires уже строит внутри
    // `cull()` (см. LightState::cull в alkash3d-FirstFires/src/lib.rs) —
    // используется, чтобы пиксельный шейдер проверял только фонари своей
    // ячейки, а не перебирал ВЕСЬ видимый список на каждый пиксель (см.
    // render_frame/compile_default_shaders в engine/mod.rs).

    pub fn get_grid_cells(&self) -> &[LightGridCell] {
        unsafe {
            let ptr = (self.api.get_light_grid_cells)(self.instance);
            let count = (self.api.get_grid_cells_count)(self.instance);
            if count > 0 && !ptr.is_null() {
                std::slice::from_raw_parts(ptr, count as usize)
            } else {
                &[]
            }
        }
    }

    pub fn get_grid_entries(&self) -> &[LightGridEntry] {
        unsafe {
            let ptr = (self.api.get_light_grid_entries)(self.instance);
            let count = (self.api.get_grid_entries_count)(self.instance);
            if count > 0 && !ptr.is_null() {
                std::slice::from_raw_parts(ptr, count as usize)
            } else {
                &[]
            }
        }
    }

    pub fn get_grid_params(&self) -> LightGridParams {
        (self.api.get_grid_params)(self.instance)
    }
}

/// Связка одного физического разряда с одним источником света FirstFires.
/// Игровой код создаёт её после `add_light`, выставляет `state.powered`, а
/// затем вызывает `step` раз в кадр. Если одна из DLL старая и не содержит
/// новых экспортов, метод вернёт `false`, а не упадёт.
pub struct DischargeLamp {
    pub light_id: u32,
    pub state: DischargeLampState,
    pub params: DischargeLampParams,
    pub output: DischargeLampOutput,
    /// Optional resolved line profile for CIE-based color and luminous flux.
    pub spectrum: Option<DischargeLineProfile>,
}

impl DischargeLamp {
    pub fn new(light_id: u32, params: DischargeLampParams) -> Self {
        Self {
            light_id,
            state: DischargeLampState::default(),
            params,
            output: DischargeLampOutput::default(),
            spectrum: None,
        }
    }

    pub fn with_spectrum(mut self, spectrum: DischargeLineProfile) -> Self {
        self.spectrum = Some(spectrum);
        self
    }

    pub fn reset(&mut self, physics: &PhysicsPlugin) -> bool {
        physics.reset_discharge_lamp(&mut self.state, &self.params)
    }

    pub fn step(&mut self, physics: &PhysicsPlugin, lights: &mut LightPlugin, dt: f32) -> bool {
        let mut next_state = self.state;
        let mut next_output = self.output;
        if !physics.step_discharge_lamp(&mut next_state, &self.params, dt, &mut next_output) {
            return false;
        }
        if let Some(spectrum) = self.spectrum {
            let fraction_sum: f32 = spectrum.power_fraction.iter().sum();
            if !fraction_sum.is_finite()
                || fraction_sum <= 0.0
                || spectrum
                    .power_fraction
                    .iter()
                    .any(|v| !v.is_finite() || *v < 0.0 || *v > 1.0)
            {
                return false;
            }
            let powers = spectrum
                .power_fraction
                .map(|fraction| next_output.radiant_power * fraction / fraction_sum);
            let Ok(photometry) = physics.spectral_light_output(&powers, &spectrum.wavelength_nm)
            else {
                return false;
            };
            next_output.rgb = photometry.rgb;
            next_output.visible_intensity = photometry.luminous_flux_lm;
        }
        if !lights.apply_discharge_output(self.light_id, &next_output) {
            return false;
        }
        self.state = next_state;
        self.output = next_output;
        true
    }

    /// Advance the lamp and replace its three-band color approximation with
    /// photometry from a measured or otherwise caller-supplied spectrum.
    pub fn step_with_sampled_spectrum(
        &mut self,
        physics: &PhysicsPlugin,
        lights: &mut LightPlugin,
        dt: f32,
        spectrum: &SampledLampSpectrum,
    ) -> bool {
        let mut next_state = self.state;
        let mut next_output = self.output;
        if !physics.step_discharge_lamp(&mut next_state, &self.params, dt, &mut next_output) {
            return false;
        }
        next_output.rgb = spectrum.rgb;
        next_output.visible_intensity =
            spectrum.luminous_efficacy_lm_per_w * next_output.radiant_power;
        if !lights.apply_discharge_output(self.light_id, &next_output) {
            return false;
        }
        self.state = next_state;
        self.output = next_output;
        true
    }

    /// Advance the lamp and blend measured cold/hot emission profiles using
    /// the modeled gas temperature. This changes the emitted color and
    /// photopic output together while preserving the lamp kernel's radiant
    /// power and stored excitation energy.
    pub fn step_with_temperature_spectrum(
        &mut self,
        physics: &PhysicsPlugin,
        lights: &mut LightPlugin,
        dt: f32,
        spectrum: &TemperatureBlendedLampSpectrum,
    ) -> bool {
        let mut next_state = self.state;
        let mut next_output = self.output;
        if !physics.step_discharge_lamp(&mut next_state, &self.params, dt, &mut next_output) {
            return false;
        }
        let (rgb, efficacy) = spectrum.at_temperature(next_output.gas_temperature);
        next_output.rgb = rgb;
        next_output.visible_intensity = efficacy * next_output.radiant_power;
        if !lights.apply_discharge_output(self.light_id, &next_output) {
            return false;
        }
        self.state = next_state;
        self.output = next_output;
        true
    }

}

/// Sodium D-line source driven by electron-impact excitation and spontaneous
/// photon emission in Inertial's Fortran collisional-radiative kernel.
pub struct SodiumPhotonLamp {
    pub light_id: u32,
    pub state: SodiumPhotonState,
    pub params: SodiumPhotonParams,
    /// Sum of collider density × quenching coefficient for all gas partners.
    /// Set only from measured or otherwise validated gas-specific data.
    pub quench_rate_s: f32,
    /// Non-radiative energy deposited into the gas by quenching, in watts.
    pub gas_heating_w: f32,
    pub output: SodiumPhotonOutput,
    pending_gas_heat_j: f64,
}

impl SodiumPhotonLamp {
    pub fn new(light_id: u32, params: SodiumPhotonParams) -> Self {
        Self {
            light_id,
            state: SodiumPhotonState::default(),
            params,
            quench_rate_s: 0.0,
            gas_heating_w: 0.0,
            output: SodiumPhotonOutput::default(),
            pending_gas_heat_j: 0.0,
        }
    }

    pub fn reset(&mut self, physics: &PhysicsPlugin) -> Result<(), &'static str> {
        physics.reset_sodium_photon_model(&mut self.state)?;
        self.output = SodiumPhotonOutput::default();
        self.gas_heating_w = 0.0;
        self.pending_gas_heat_j = 0.0;
        Ok(())
    }

    /// Set neutral sodium density from a known sodium partial pressure (Pa)
    /// and gas temperature (K). This does not estimate vapour pressure.
    pub fn set_sodium_partial_pressure(
        &mut self,
        physics: &PhysicsPlugin,
        partial_pressure_pa: f32,
        gas_temperature_k: f32,
    ) -> Result<f32, &'static str> {
        let density = physics.sodium_number_density_from_partial_pressure(
            partial_pressure_pa,
            gas_temperature_k,
        )?;
        self.params.sodium_density_m3 = density;
        Ok(density)
    }

    /// Set neutral sodium density from equilibrium above pure metal at the
    /// lamp's cold-spot temperature. The fit is limited to 298–700 K and is
    /// suitable for a pure-sodium reservoir model, not a Na-Hg amalgam.
    /// Returns `(saturation_pressure_pa, neutral_density_m3)`.
    pub fn set_sodium_density_from_pure_sodium_saturation(
        &mut self,
        physics: &PhysicsPlugin,
        cold_spot_temperature_k: f32,
        vapour_gas_temperature_k: f32,
    ) -> Result<(f32, f32), &'static str> {
        let pressure = physics.sodium_saturation_pressure_pa(cold_spot_temperature_k)?;
        let density = self.set_sodium_partial_pressure(
            physics,
            pressure,
            vapour_gas_temperature_k,
        )?;
        Ok((pressure, density))
    }

    pub fn step(
        &mut self,
        physics: &PhysicsPlugin,
        lights: &mut LightPlugin,
        dt: f32,
    ) -> Result<SodiumPhotonOutput, &'static str> {
        let mut next_state = self.state;
        let (output, gas_heating_w) = physics.step_sodium_photon_model_with_quenching(
            &mut next_state,
            &self.params,
            self.quench_rate_s,
            dt,
        )?;
        let pending_gas_heat_j = self.pending_gas_heat_j + f64::from(gas_heating_w) * f64::from(dt);
        if !pending_gas_heat_j.is_finite() || pending_gas_heat_j < 0.0 {
            return Err("Sodium lamp gas heat accumulation is invalid");
        }
        let light_output = DischargeLampOutput {
            rgb: output.rgb,
            line_power: [output.line_power_w[0], output.line_power_w[1], 0.0],
            visible_intensity: output.visible_flux_lm,
            radiant_power: output.radiant_power_w,
            // This atomic model has no ballast/circuit model. Electron energy
            // transferred into excitation is not the lamp's electrical input.
            electrical_power: 0.0,
            arc_current: 0.0,
            // Bulk gas temperature is not solved by SodiumPhotonLamp.
            gas_temperature: 0.0,
            flicker: 1.0,
            ignited: i32::from(self.params.electron_density_m3 > 0.0
                && self.params.sodium_density_m3 > 0.0),
        };
        if !lights.apply_discharge_output(self.light_id, &light_output) {
            return Err("FirstFires rejected sodium D-line light output");
        }
        self.state = next_state;
        self.output = output;
        self.gas_heating_w = gas_heating_w;
        self.pending_gas_heat_j = pending_gas_heat_j;
        Ok(output)
    }

    /// Transfer accumulated collisional-quenching energy into a registered
    /// thermal body. A successful call consumes the queued joules exactly once.
    pub fn queue_gas_heat(
        &mut self,
        engine: &mut crate::engine::AlkashEngine,
        thermal_body_id: i32,
    ) -> Result<(), &'static str> {
        if !self.pending_gas_heat_j.is_finite() || self.pending_gas_heat_j < 0.0 {
            return Err("Sodium lamp pending gas heat is invalid");
        }
        engine.queue_thermal_energy_j(thermal_body_id, self.pending_gas_heat_j)?;
        self.pending_gas_heat_j = 0.0;
        Ok(())
    }
}

/// Versioned discharge lamp with explicit mains and arc voltages. `output`
/// reports total input power and ballast losses separately from arc power.
pub struct DischargeLampV2 {
    pub light_id: u32,
    pub state: DischargeLampState,
    pub params: DischargeLampParamsV2,
    pub output: DischargeLampOutputV2,
    pending_ballast_heat_j: f64,
}

impl DischargeLampV2 {
    pub fn new(light_id: u32, params: DischargeLampParamsV2) -> Self {
        Self { light_id, state: DischargeLampState::default(), params,
            output: DischargeLampOutputV2::default(), pending_ballast_heat_j: 0.0 }
    }

    pub fn reset(&mut self, physics: &PhysicsPlugin) -> bool {
        let mut next_state = self.state;
        if !physics.reset_discharge_lamp_v2(&mut next_state, &self.params) { return false; }
        self.state = next_state;
        self.output = DischargeLampOutputV2::default();
        self.pending_ballast_heat_j = 0.0;
        true
    }

    pub fn step(&mut self, physics: &PhysicsPlugin, lights: &mut LightPlugin, dt: f32) -> bool {
        let mut next_state = self.state;
        let mut next_output = self.output;
        if !physics.step_discharge_lamp_v2(&mut next_state, &self.params, dt, &mut next_output) {
            return false;
        }
        let pending_heat = self.pending_ballast_heat_j
            + f64::from(next_output.ballast_loss_w) * f64::from(dt);
        if !pending_heat.is_finite() { return false; }
        if !lights.apply_discharge_output(self.light_id, &next_output.base) { return false; }
        self.state = next_state;
        self.output = next_output;
        self.pending_ballast_heat_j = pending_heat;
        true
    }

    /// Transfer accumulated ballast loss to a registered thermal body.
    /// Successful calls consume the pending energy, preventing duplicate heat.
    pub fn queue_ballast_heat(
        &mut self,
        engine: &mut crate::engine::AlkashEngine,
        thermal_body_id: i32,
    ) -> Result<(), &'static str> {
        if !self.pending_ballast_heat_j.is_finite() || self.pending_ballast_heat_j < 0.0 {
            return Err("discharge ballast heat step is invalid");
        }
        engine.queue_thermal_energy_j(thermal_body_id, self.pending_ballast_heat_j)?;
        self.pending_ballast_heat_j = 0.0;
        Ok(())
    }
}

/// One stateful tungsten source connected to a FirstFires light.
pub struct IncandescentLamp {
    pub light_id: u32,
    pub state: IncandescentLampState,
    pub params: IncandescentLampParams,
    pub output: ElectricLampOutput,
    pending_heat_j: f64,
}

impl IncandescentLamp {
    pub fn new(light_id: u32, params: IncandescentLampParams) -> Self {
        Self {
            light_id,
            state: IncandescentLampState::default(),
            params,
            output: ElectricLampOutput::default(),
            pending_heat_j: 0.0,
        }
    }
    pub fn reset(&mut self, physics: &PhysicsPlugin) -> Result<(), &'static str> {
        physics.reset_incandescent_lamp(&mut self.state, &self.params)?;
        self.output = ElectricLampOutput::default();
        self.pending_heat_j = 0.0;
        Ok(())
    }
    pub fn step(
        &mut self,
        physics: &PhysicsPlugin,
        lights: &mut LightPlugin,
        dt: f32,
    ) -> Result<(), &'static str> {
        let mut next_state = self.state;
        let next_output = physics.step_incandescent_lamp(&mut next_state, &self.params, dt)?;
        let pending_heat = self.pending_heat_j
            + f64::from(next_output.nonradiative_heat_power) * f64::from(dt);
        if !pending_heat.is_finite() || pending_heat < 0.0 {
            return Err("incandescent lamp heat accumulation is invalid");
        }
        lights.apply_electric_lamp_output(self.light_id, &next_output)?;
        self.state = next_state;
        self.output = next_output;
        self.pending_heat_j = pending_heat;
        Ok(())
    }

    /// Transfer accumulated convective heat to a registered thermal body.
    /// A successful call consumes the pending energy, preventing duplicates.
    pub fn queue_heat(
        &mut self,
        engine: &mut crate::engine::AlkashEngine,
        thermal_body_id: i32,
    ) -> Result<(), &'static str> {
        if !self.pending_heat_j.is_finite() || self.pending_heat_j < 0.0 {
            return Err("incandescent lamp pending heat is invalid");
        }
        engine.queue_thermal_energy_j(thermal_body_id, self.pending_heat_j)?;
        self.pending_heat_j = 0.0;
        Ok(())
    }
}

/// One constant-current LED connected to a FirstFires light.
pub struct LedLamp {
    pub light_id: u32,
    pub state: LedLampState,
    pub params: LedLampParams,
    pub output: ElectricLampOutput,
    pending_heat_j: f64,
}

impl LedLamp {
    pub fn new(light_id: u32, params: LedLampParams) -> Self {
        Self {
            light_id,
            state: LedLampState::default(),
            params,
            output: ElectricLampOutput::default(),
            pending_heat_j: 0.0,
        }
    }
    pub fn reset(&mut self, physics: &PhysicsPlugin) -> Result<(), &'static str> {
        physics.reset_led_lamp(&mut self.state, &self.params)?;
        self.output = ElectricLampOutput::default();
        self.pending_heat_j = 0.0;
        Ok(())
    }
    pub fn step(
        &mut self,
        physics: &PhysicsPlugin,
        lights: &mut LightPlugin,
        dt: f32,
    ) -> Result<(), &'static str> {
        let mut next_state = self.state;
        let next_output = physics.step_led_lamp(&mut next_state, &self.params, dt)?;
        let pending_heat = self.pending_heat_j
            + f64::from(next_output.nonradiative_heat_power) * f64::from(dt);
        if !pending_heat.is_finite() || pending_heat < 0.0 {
            return Err("LED heat accumulation is invalid");
        }
        lights.apply_electric_lamp_output(self.light_id, &next_output)?;
        self.state = next_state;
        self.output = next_output;
        self.pending_heat_j = pending_heat;
        Ok(())
    }

    /// Transfer accumulated package heat to a registered thermal body.
    /// A successful call consumes the pending energy, preventing duplicates.
    pub fn queue_heat(
        &mut self,
        engine: &mut crate::engine::AlkashEngine,
        thermal_body_id: i32,
    ) -> Result<(), &'static str> {
        if !self.pending_heat_j.is_finite() || self.pending_heat_j < 0.0 {
            return Err("LED pending heat is invalid");
        }
        engine.queue_thermal_energy_j(thermal_body_id, self.pending_heat_j)?;
        self.pending_heat_j = 0.0;
        Ok(())
    }

    /// Advance the LED and calculate its color and lumens from a caller's
    /// measured spectrum instead of the parameter RGB approximation.
    pub fn step_with_sampled_spectrum(
        &mut self,
        physics: &PhysicsPlugin,
        lights: &mut LightPlugin,
        dt: f32,
        spectrum: &SampledLampSpectrum,
    ) -> Result<(), &'static str> {
        let mut next_state = self.state;
        let mut next_output = physics.step_led_lamp(&mut next_state, &self.params, dt)?;
        next_output.rgb = spectrum.rgb;
        next_output.visible_intensity =
            spectrum.luminous_efficacy_lm_per_w * next_output.radiant_power;
        let pending_heat = self.pending_heat_j
            + f64::from(next_output.nonradiative_heat_power) * f64::from(dt);
        if !pending_heat.is_finite() || pending_heat < 0.0 {
            return Err("LED heat accumulation is invalid");
        }
        lights.apply_electric_lamp_output(self.light_id, &next_output)?;
        self.state = next_state;
        self.output = next_output;
        self.pending_heat_j = pending_heat;
        Ok(())
    }
}

/// ДОБАВЛЕНО (скриптинг, этап 1 — нативные C++/Rust плагины): безопасная
/// обёртка над одной загруженной скриптовой DLL — тот же паттерн, что и
/// `PhysicsPlugin`/`LightPlugin` выше (собственный `PluginManager`,
/// `api`/`instance`, кэшированные из первого `get_scripting_api`/
/// `get_scripting_instance` после загрузки).
///
/// Отличие от Physics/Light: `AlkashEngine` держит НЕСКОЛЬКО
/// `ScriptingPlugin` одновременно (по одному на каждую РАЗНУЮ загруженную
/// DLL — см. `native_script_plugins: HashMap<String, ScriptingPlugin>` в
/// engine/mod.rs), а не один статический экземпляр. Одна и та же
/// `ScriptingPlugin` (одна DLL) может при этом обслуживать НЕСКОЛЬКО
/// прикреплённых сущностей через `create_script`/`script_id`.
pub struct ScriptingPlugin {
    pub api: ScriptingAPI,
    pub instance: *mut c_void,
    manager: PluginManager,
}

impl ScriptingPlugin {
    /// Грузит DLL по `path` и конфигурирует её через `config`. В отличие
    /// от Physics/Light, `device_ptr` скриптам на этом этапе не передаётся
    /// (`std::ptr::null_mut()`) — нативным скриптам первого этапа (движение
    /// сущности + события) прямой доступ к D3D12-устройству не нужен;
    /// расширить сигнатуру, если будущий скрипт всё же захочет рисовать
    /// сам (например debug-визуализация) — тогда это будет ломающее
    /// изменение ABI, требующее поднять PLUGIN_API_VERSION.
    pub fn load(path: &str, config: ScriptConfig) -> Result<Self, String> {
        let mut manager = PluginManager::new();
        let config_ptr = &config as *const ScriptConfig as *const c_void;
        manager.load_plugin(path, std::ptr::null_mut(), config_ptr)?;

        let api = manager.get_scripting_api(path).ok_or("No scripting API")?;
        let instance = manager
            .get_scripting_instance(path)
            .ok_or("No scripting instance")?;

        Ok(Self {
            api: *api,
            instance,
            manager,
        })
    }

    /// Прикрепляет логику этой DLL к сущности `entity_id` (уже
    /// упакованный, см. `ScriptEvent` в scripting_api.rs) — возвращает
    /// script_id для последующих `update_script`/`dispatch_event`/
    /// `destroy_script`, либо `None`, если плагин отказал (например
    /// `u32::MAX` — превышен `max_scripts` из `ScriptConfig`).
    pub fn create_script(&mut self, entity_id: u64) -> Option<u32> {
        let id = (self.api.create_script)(self.instance, entity_id);
        if id == u32::MAX {
            None
        } else {
            Some(id)
        }
    }

    /// ДОБАВЛЕНО (скриптинг, вторая волна — Lua как универсальный
    /// DLL-плагин): вариант `create_script` с указанием пути к конкретному
    /// .lua-файлу (см. `ScriptingAPI::create_script_with_source` в
    /// scripting_api.rs) — нужен, потому что одна alkash3d-luascript.dll
    /// обслуживает МНОГО разных .lua-скриптов, в отличие от Native
    /// (alkash3d-examplescript), где вся логика зашита в саму DLL и
    /// обычного `create_script` достаточно. `source_path` конвертируется
    /// в null-terminated C-строку здесь же — плагин не обязан удерживать
    /// указатель дольше самого вызова.
    pub fn create_script_with_source(&mut self, entity_id: u64, source_path: &str) -> Option<u32> {
        let c_path = match std::ffi::CString::new(source_path) {
            Ok(s) => s,
            Err(_) => return None, // путь содержит NUL-байт — некорректные данные
        };
        let id = (self.api.create_script_with_source)(self.instance, entity_id, c_path.as_ptr());
        if id == u32::MAX {
            None
        } else {
            Some(id)
        }
    }

    pub fn destroy_script(&mut self, script_id: u32) {
        (self.api.destroy_script)(self.instance, script_id);
    }

    /// Заполненный движком `ctx` передаётся по `&mut` — плагин пишет
    /// результат обратно в те же поля (`out_position`/`out_rotation`/
    /// `position_changed`), вызывающая сторона (`AlkashEngine::update`)
    /// сама решает, применять ли их к `Transform`.
    pub fn update_script(&mut self, script_id: u32, ctx: &mut ScriptContext) {
        (self.api.update_script)(self.instance, script_id, ctx as *mut ScriptContext);
    }

    pub fn dispatch_event(&mut self, script_id: u32, event: &ScriptEvent) {
        (self.api.dispatch_event)(self.instance, script_id, event as *const ScriptEvent);
    }

    pub fn get_active_scripts_count(&self) -> u32 {
        (self.api.get_active_scripts_count)(self.instance)
    }
}
