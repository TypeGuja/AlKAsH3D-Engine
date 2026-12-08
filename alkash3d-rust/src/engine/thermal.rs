//! Opt-in thermal components connecting Inertial and FirstFires to the scene.
use super::{AlkashEngine, ExhaustGasMoles};
use crate::plugin::{
    AblationOutput, AblationParams, AntoineMassTransferOutput, AntoineMassTransferParams,
    AntoineMassTransferStefanParams,
    AtmosphereProfile, FlameLight, PhysicsPlugin,
    ReactionComposition, ReactionOutput, ReactionParams, ReactionSolveError, ReactionSolveOptions,
    RadiationNetworkLink, ReactionSolveStats, ReactionState, ThermalEnvironment, ThermalOutput, ThermalParams,
    ThermalState,
};
use crate::math::{Quat, Vec3};
use crate::scene::EntityId;

pub const STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION: f32 = 0.2314;
pub const STANDARD_DRY_AIR_NITROGEN_TO_OXYGEN_MASS_RATIO: f32 = 3.2637;
pub const STANDARD_DRY_AIR_ARGON_TO_OXYGEN_MASS_RATIO: f32 = 0.05567;
const REACTION_REFERENCE_TEMPERATURE_K: f64 = 298.15;
const UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K: f64 = 8.314_462_618_153_24;
/// NASA Glenn gas standard state used by the bundled NASA9 thermochemistry.
pub const NASA9_GAS_STANDARD_PRESSURE_PA: f64 = 100_000.0;

/// Common gas species with built-in NASA Glenn thermodynamic fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nasa9Gas {
    Hydrogen,
    Methane,
    CarbonMonoxide,
    CarbonDioxide,
    WaterVapor,
    Nitrogen,
    Oxygen,
    Argon,
    AtomicHydrogen,
    AtomicOxygen,
    Hydroxyl,
    NitricOxide,
    NitrogenDioxide,
    MethylRadical,
    FormylRadical,
    Hydroperoxyl,
    HydrogenPeroxide,
}

/// Low-pressure Arrhenius limit and collider efficiencies for a falloff
/// reaction. The reaction's `ReactionParams` supplies its high-pressure
/// Arrhenius limit; optional Troe or SRI parameters broaden the Lindemann curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nasa9LindemannFalloff {
    pub low_pressure_pre_exponential: f32,
    pub low_pressure_temperature_exponent: f32,
    pub low_pressure_activation_energy_j_per_mol: f32,
    pub collider_efficiencies: [f32; 8],
    /// Optional Troe broadening parameters. Mutually exclusive with `sri`.
    pub troe: Option<Nasa9TroeParameters>,
    /// Optional SRI broadening parameters. Mutually exclusive with `troe`.
    pub sri: Option<Nasa9SriParameters>,
}

/// Troe falloff broadening parameters. Temperatures are in kelvin; `T2 = None`
/// omits the final exponential term in `Fcent`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nasa9TroeParameters {
    pub alpha: f32,
    pub temperature_3_k: f32,
    pub temperature_1_k: f32,
    pub temperature_2_k: Option<f32>,
}

/// SRI falloff broadening parameters `(a, b, c, d, e)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nasa9SriParameters {
    pub a: f32,
    pub b_k: f32,
    pub c_k: f32,
    pub d: f32,
    pub e: f32,
}

/// Rate-law modifiers for one forward reaction. `temperature_exponent` is
/// the `b` term in `A * T^b * exp(-Ea / RT)`. A reaction can use either
/// third-body efficiencies or falloff data, but not both.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Nasa9ReactionRateModel {
    pub temperature_exponent: f32,
    pub third_body_efficiencies: Option<[f32; 8]>,
    pub falloff: Option<Nasa9LindemannFalloff>,
}

impl Nasa9Gas {
    fn molar_mass_and_atoms(self) -> (f32, [f32; 4]) {
        // Element order is C, H, O, N. Argon is inert and is checked through
        // total mass balance because ReactionComposition has four elements.
        match self {
            Self::Hydrogen => (0.002_016, [0.0, 2.0, 0.0, 0.0]),
            Self::Methane => (0.016_043, [1.0, 4.0, 0.0, 0.0]),
            Self::CarbonMonoxide => (0.028_010, [1.0, 0.0, 1.0, 0.0]),
            Self::CarbonDioxide => (0.044_009, [1.0, 0.0, 2.0, 0.0]),
            Self::WaterVapor => (0.018_015, [0.0, 2.0, 1.0, 0.0]),
            Self::Nitrogen => (0.028_014, [0.0, 0.0, 0.0, 2.0]),
            Self::Oxygen => (0.031_998, [0.0, 0.0, 2.0, 0.0]),
            Self::Argon => (0.039_948, [0.0; 4]),
            Self::AtomicHydrogen => (0.001_008, [0.0, 1.0, 0.0, 0.0]),
            Self::AtomicOxygen => (0.015_999, [0.0, 0.0, 1.0, 0.0]),
            Self::Hydroxyl => (0.017_007, [0.0, 1.0, 1.0, 0.0]),
            Self::NitricOxide => (0.030_006, [0.0, 0.0, 1.0, 1.0]),
            Self::NitrogenDioxide => (0.046_005, [0.0, 0.0, 2.0, 1.0]),
            Self::MethylRadical => (0.015_035, [1.0, 3.0, 0.0, 0.0]),
            Self::FormylRadical => (0.029_018, [1.0, 1.0, 1.0, 0.0]),
            Self::Hydroperoxyl => (0.033_006, [0.0, 1.0, 2.0, 0.0]),
            Self::HydrogenPeroxide => (0.034_014, [0.0, 2.0, 2.0, 0.0]),
        }
    }
}

/// NASA Glenn nine-coefficient thermodynamics for one species over two
/// temperature intervals. Each coefficient row is `[a1..a7, b1, b2]` from
/// the NASA Glenn CEA data format; entropy `b2` is retained for direct import.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nasa9Thermo {
    pub minimum_temperature_k: f64,
    pub midpoint_temperature_k: f64,
    pub maximum_temperature_k: f64,
    pub low_temperature_coefficients: [f64; 9],
    pub high_temperature_coefficients: [f64; 9],
}

impl Nasa9Thermo {
    /// Return a NASA Glenn gas fit spanning 200–6000 K, split at 1000 K.
    /// Coefficients are from the NASA Glenn ThermoBuild database. The unused
    /// eighth heat-capacity coefficient in its fixed-width output is zero and
    /// omitted here; each row stores `[a1..a7, b1, b2]`.
    pub fn from_common_gas(gas: Nasa9Gas) -> Self {
        let (low_temperature_coefficients, high_temperature_coefficients) = match gas {
            Nasa9Gas::Hydrogen => (
                [
                    4.078323210e4,
                    -8.009186040e2,
                    8.214702010,
                    -1.269714457e-2,
                    1.753605076e-5,
                    -1.202860270e-8,
                    3.368093490e-12,
                    2.682484665e3,
                    -3.043788844e1,
                ],
                [
                    5.608128010e5,
                    -8.371504740e2,
                    2.975364532,
                    1.252249124e-3,
                    -3.740716190e-7,
                    5.936625200e-11,
                    -3.606994100e-15,
                    5.339824410e3,
                    -2.202774769,
                ],
            ),
            Nasa9Gas::Methane => (
                [
                    -1.766850998e5,
                    2.786181020e3,
                    -1.202577850e1,
                    3.917619290e-2,
                    -3.619054430e-5,
                    2.026853043e-8,
                    -4.976705490e-12,
                    -2.331314360e4,
                    8.904322750e1,
                ],
                [
                    3.730042760e6,
                    -1.383501485e4,
                    2.049107091e1,
                    -1.961974759e-3,
                    4.727313040e-7,
                    -3.728814690e-11,
                    1.623737207e-15,
                    7.532066910e4,
                    -1.219124889e2,
                ],
            ),
            Nasa9Gas::CarbonMonoxide => (
                [
                    1.489045326e4,
                    -2.922285939e2,
                    5.724527170,
                    -8.176235030e-3,
                    1.456903469e-5,
                    -1.087746302e-8,
                    3.027941827e-12,
                    -1.303131878e4,
                    -7.859241350,
                ],
                [
                    4.619197250e5,
                    -1.944704863e3,
                    5.916714180,
                    -5.664282830e-4,
                    1.398814540e-7,
                    -1.787680361e-11,
                    9.620935570e-16,
                    -2.466261084e3,
                    -1.387413108e1,
                ],
            ),
            Nasa9Gas::CarbonDioxide => (
                [
                    4.943650540e4,
                    -6.264116010e2,
                    5.301725240,
                    2.503813816e-3,
                    -2.127308728e-7,
                    -7.689988780e-10,
                    2.849677801e-13,
                    -4.528198460e4,
                    -7.048279440,
                ],
                [
                    1.176962419e5,
                    -1.788791477e3,
                    8.291523190,
                    -9.223156780e-5,
                    4.863676880e-9,
                    -1.891053312e-12,
                    6.330036590e-16,
                    -3.908350590e4,
                    -2.652669281e1,
                ],
            ),
            Nasa9Gas::WaterVapor => (
                [
                    -3.947960830e4,
                    5.755731020e2,
                    9.317826530e-1,
                    7.222712860e-3,
                    -7.342557370e-6,
                    4.955043490e-9,
                    -1.336933246e-12,
                    -3.303974310e4,
                    1.724205775e1,
                ],
                [
                    1.034972096e6,
                    -2.412698562e3,
                    4.646110780,
                    2.291998307e-3,
                    -6.836830480e-7,
                    9.426468930e-11,
                    -4.822380530e-15,
                    -1.384286509e4,
                    -7.978148510,
                ],
            ),
            Nasa9Gas::Nitrogen => (
                [
                    2.210371497e4,
                    -3.818461820e2,
                    6.082738360,
                    -8.530914410e-3,
                    1.384646189e-5,
                    -9.625793620e-9,
                    2.519705809e-12,
                    7.108460860e2,
                    -1.076003744e1,
                ],
                [
                    5.877124060e5,
                    -2.239249073e3,
                    6.066949220,
                    -6.139685500e-4,
                    1.491806679e-7,
                    -1.923105485e-11,
                    1.061954386e-15,
                    1.283210415e4,
                    -1.586640027e1,
                ],
            ),
            Nasa9Gas::Oxygen => (
                [
                    -3.425563420e4,
                    4.847000970e2,
                    1.119010961,
                    4.293889240e-3,
                    -6.836300520e-7,
                    -2.023372700e-9,
                    1.039040018e-12,
                    -3.391454870e3,
                    1.849699470e1,
                ],
                [
                    -1.037939022e6,
                    2.344830282e3,
                    1.819732036,
                    1.267847582e-3,
                    -2.188067988e-7,
                    2.053719572e-11,
                    -8.193467050e-16,
                    -1.689010929e4,
                    1.738716506e1,
                ],
            ),
            Nasa9Gas::Argon => (
                [
                    0.0,
                    0.0,
                    2.5,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    -7.453750000e2,
                    4.379674910,
                ],
                [
                    2.010538475e1,
                    -5.992661070e-2,
                    2.500069401,
                    -3.992141160e-8,
                    1.205272140e-11,
                    -1.819015576e-15,
                    1.078576636e-19,
                    -7.449939610e2,
                    4.379180110,
                ],
            ),
            Nasa9Gas::AtomicHydrogen => (
                [
                    0.0,
                    0.0,
                    2.5,
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                    2.547370801e4,
                    -4.466828530e-1,
                ],
                [
                    6.078774250e1,
                    -1.819354417e-1,
                    2.500211817,
                    -1.226512864e-7,
                    3.732876330e-11,
                    -5.687744560e-15,
                    3.410210197e-19,
                    2.547486398e4,
                    -4.481917770e-1,
                ],
            ),
            Nasa9Gas::AtomicOxygen => (
                [
                    -7.953611300e3,
                    1.607177787e2,
                    1.966226438,
                    1.013670310e-3,
                    -1.110415423e-6,
                    6.517507500e-10,
                    -1.584779251e-13,
                    2.840362437e4,
                    8.404241820,
                ],
                [
                    2.619020262e5,
                    -7.298722030e2,
                    3.317177270,
                    -4.281334360e-4,
                    1.036104594e-7,
                    -9.438304330e-12,
                    2.725038297e-16,
                    3.392428060e4,
                    -6.679585350e-1,
                ],
            ),
            Nasa9Gas::Hydroxyl => (
                [
                    -1.998858990e3,
                    9.300136160e1,
                    3.050854229,
                    1.529529288e-3,
                    -3.157890998e-6,
                    3.315446180e-9,
                    -1.138762683e-12,
                    2.991214235e3,
                    4.674110790,
                ],
                [
                    1.017393379e6,
                    -2.509957276e3,
                    5.116547860,
                    1.305299930e-4,
                    -8.284322260e-8,
                    2.006475941e-11,
                    -1.556993656e-15,
                    2.019640206e4,
                    -1.101282337e1,
                ],
            ),
            Nasa9Gas::NitricOxide => (
                [
                    -1.143916503e4,
                    1.536467592e2,
                    3.431468730,
                    -2.668592368e-3,
                    8.481399120e-6,
                    -7.685111050e-9,
                    2.386797655e-12,
                    9.098214410e3,
                    6.728725490,
                ],
                [
                    2.239018716e5,
                    -1.289651623e3,
                    5.433936030,
                    -3.656034900e-4,
                    9.880966450e-8,
                    -1.416076856e-11,
                    9.380184620e-16,
                    1.750317656e4,
                    -8.501669090,
                ],
            ),
            Nasa9Gas::NitrogenDioxide => (
                [
                    -5.642038780e4,
                    9.633085720e2,
                    -2.434510974,
                    1.927760886e-2,
                    -1.874559328e-5,
                    9.145497730e-9,
                    -1.777647635e-12,
                    -1.547925037e3,
                    4.067851210e1,
                ],
                [
                    7.213001570e5,
                    -3.832615200e3,
                    1.113963285e1,
                    -2.238062246e-3,
                    6.547723430e-7,
                    -7.611335900e-11,
                    3.328361050e-15,
                    2.502497403e4,
                    -4.305130040e1,
                ],
            ),
            Nasa9Gas::MethylRadical => (
                [
                    -2.876188806e4,
                    5.093268660e2,
                    2.002143949e-1,
                    1.363605829e-2,
                    -1.433989346e-5,
                    1.013556725e-8,
                    -3.027331936e-12,
                    1.408271825e4,
                    2.022772791e1,
                ],
                [
                    2.760802663e6,
                    -9.336531170e3,
                    1.487729606e1,
                    -1.439429774e-3,
                    2.444477951e-7,
                    -2.224555778e-11,
                    8.395065760e-16,
                    7.481809480e4,
                    -7.919682400e1,
                ],
            ),
            Nasa9Gas::FormylRadical => (
                [
                    -1.189851887e4,
                    2.151536111e2,
                    2.730224028,
                    1.806516108e-3,
                    4.984300570e-6,
                    -5.814567920e-9,
                    1.869689894e-12,
                    2.905755640e3,
                    1.136772540e1,
                ],
                [
                    6.949606120e5,
                    -3.656223380e3,
                    9.604731170,
                    -1.117129278e-3,
                    2.875328019e-7,
                    -3.626247740e-11,
                    1.808329595e-15,
                    2.543704440e4,
                    -3.582473720e1,
                ],
            ),
            Nasa9Gas::Hydroperoxyl => (
                [
                    -7.598882540e4,
                    1.329383918e3,
                    -4.677388240,
                    2.508308202e-2,
                    -3.006551588e-5,
                    1.895600056e-8,
                    -4.828567390e-12,
                    -5.873350960e3,
                    5.193602140e1,
                ],
                [
                    -1.810669724e6,
                    4.963192030e3,
                    -1.039498992,
                    4.560148530e-3,
                    -1.061859447e-6,
                    1.144567878e-10,
                    -4.763064160e-15,
                    -3.200817190e4,
                    4.066850920e1,
                ],
            ),
            Nasa9Gas::HydrogenPeroxide => (
                [
                    -9.279533580e4,
                    1.564748385e3,
                    -5.976460140,
                    3.270744520e-2,
                    -3.932193260e-5,
                    2.509255235e-8,
                    -6.465045290e-12,
                    -2.494004728e4,
                    5.877174180e1,
                ],
                [
                    1.489428027e6,
                    -5.170821780e3,
                    1.128204970e1,
                    -8.042397790e-5,
                    -1.818383769e-8,
                    6.947265590e-12,
                    -4.827831900e-16,
                    1.418251038e4,
                    -4.650855660e1,
                ],
            ),
        };
        Self {
            minimum_temperature_k: 200.0,
            midpoint_temperature_k: 1000.0,
            maximum_temperature_k: 6000.0,
            low_temperature_coefficients,
            high_temperature_coefficients,
        }
    }

    pub fn new(
        minimum_temperature_k: f64,
        midpoint_temperature_k: f64,
        maximum_temperature_k: f64,
        low_temperature_coefficients: [f64; 9],
        high_temperature_coefficients: [f64; 9],
    ) -> Result<Self, &'static str> {
        let model = Self {
            minimum_temperature_k,
            midpoint_temperature_k,
            maximum_temperature_k,
            low_temperature_coefficients,
            high_temperature_coefficients,
        };
        if !model.is_valid() {
            return Err("NASA thermochemistry needs finite coefficients and a range covering 298.15 K with positive Cv");
        }
        Ok(model)
    }

    pub fn is_valid(&self) -> bool {
        let minimum_temperature_k = self.minimum_temperature_k;
        let midpoint_temperature_k = self.midpoint_temperature_k;
        let maximum_temperature_k = self.maximum_temperature_k;
        if !minimum_temperature_k.is_finite()
            || !midpoint_temperature_k.is_finite()
            || !maximum_temperature_k.is_finite()
            || minimum_temperature_k <= 0.0
            || minimum_temperature_k >= REACTION_REFERENCE_TEMPERATURE_K
            || midpoint_temperature_k <= minimum_temperature_k
            || maximum_temperature_k <= midpoint_temperature_k
            || maximum_temperature_k <= REACTION_REFERENCE_TEMPERATURE_K
            || self
                .low_temperature_coefficients
                .iter()
                .chain(self.high_temperature_coefficients.iter())
                .any(|value| !value.is_finite())
        {
            return false;
        }
        let midpoint = self.midpoint_temperature_k;
        let low = &self.low_temperature_coefficients;
        let high = &self.high_temperature_coefficients;
        let cp_at = |a: &[f64; 9]| {
            UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K
                * (a[0] / midpoint.powi(2)
                    + a[1] / midpoint
                    + a[2]
                    + a[3] * midpoint
                    + a[4] * midpoint.powi(2)
                    + a[5] * midpoint.powi(3)
                    + a[6] * midpoint.powi(4))
        };
        let h_at = |a: &[f64; 9]| {
            let h_over_rt = -a[0] / midpoint.powi(2)
                + a[1] * midpoint.ln() / midpoint
                + a[2]
                + a[3] * midpoint / 2.0
                + a[4] * midpoint.powi(2) / 3.0
                + a[5] * midpoint.powi(3) / 4.0
                + a[6] * midpoint.powi(4) / 5.0
                + a[7] / midpoint;
            UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * midpoint * h_over_rt
        };
        let cp_low = cp_at(low);
        let cp_high = cp_at(high);
        let h_jump = (h_at(high) - h_at(low)).abs();
        // NASA interval fits are constructed to join continuously. Allow
        // small rounding differences in imported tables, but reject a fit
        // whose midpoint would create an artificial energy or capacity step.
        if !cp_low.is_finite()
            || !cp_high.is_finite()
            || (cp_high - cp_low).abs() > cp_low.abs().max(cp_high.abs()).max(1.0) * 0.05
            || !h_jump.is_finite()
            || h_jump > 100.0
        {
            return false;
        }
        for (interval_minimum, interval_maximum) in [
            (minimum_temperature_k, midpoint_temperature_k),
            (midpoint_temperature_k, maximum_temperature_k),
        ] {
            for sample in 0..=128 {
                let t = interval_minimum
                    + (interval_maximum - interval_minimum) * sample as f64 / 128.0;
                if self.cv(t).map_or(true, |cv| !cv.is_finite() || cv <= 0.0) {
                    return false;
                }
            }
        }
        true
    }

    fn coefficients_at(&self, temperature_k: f64) -> Option<&[f64; 9]> {
        if !temperature_k.is_finite()
            || temperature_k < self.minimum_temperature_k
            || temperature_k > self.maximum_temperature_k
        {
            return None;
        }
        Some(if temperature_k <= self.midpoint_temperature_k {
            &self.low_temperature_coefficients
        } else {
            &self.high_temperature_coefficients
        })
    }

    pub fn cp(&self, temperature_k: f64) -> Option<f64> {
        let a = self.coefficients_at(temperature_k)?;
        let t = temperature_k;
        let cp_over_r = a[0] / t.powi(2)
            + a[1] / t
            + a[2]
            + a[3] * t
            + a[4] * t.powi(2)
            + a[5] * t.powi(3)
            + a[6] * t.powi(4);
        Some(UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * cp_over_r)
    }

    pub fn cv(&self, temperature_k: f64) -> Option<f64> {
        Some(self.cp(temperature_k)? - UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K)
    }

    fn enthalpy(&self, temperature_k: f64) -> Option<f64> {
        let a = self.coefficients_at(temperature_k)?;
        let t = temperature_k;
        let h_over_rt = -a[0] / t.powi(2)
            + a[1] * t.ln() / t
            + a[2]
            + a[3] * t / 2.0
            + a[4] * t.powi(2) / 3.0
            + a[5] * t.powi(3) / 4.0
            + a[6] * t.powi(4) / 5.0
            + a[7] / t;
        Some(UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * t * h_over_rt)
    }

    pub fn sensible_enthalpy(&self, temperature_k: f64) -> Option<f64> {
        Some(self.enthalpy(temperature_k)? - self.enthalpy(REACTION_REFERENCE_TEMPERATURE_K)?)
    }

    pub fn sensible_internal_energy(&self, temperature_k: f64) -> Option<f64> {
        let reference = self.enthalpy(REACTION_REFERENCE_TEMPERATURE_K)?
            - UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * REACTION_REFERENCE_TEMPERATURE_K;
        let current =
            self.enthalpy(temperature_k)? - UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k;
        Some(current - reference)
    }

    /// Standard-state enthalpy including formation enthalpy, in J/mol.
    pub fn standard_enthalpy_j_per_mol(&self) -> Option<f64> {
        self.enthalpy(REACTION_REFERENCE_TEMPERATURE_K)
    }

    /// Standard-state internal energy including formation energy, in J/mol.
    /// NASA gas profiles use the ideal-gas relation `u = h - R T`.
    pub fn standard_internal_energy_j_per_mol(&self) -> Option<f64> {
        Some(
            self.standard_enthalpy_j_per_mol()?
                - UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * REACTION_REFERENCE_TEMPERATURE_K,
        )
    }

    /// Ideal-gas standard entropy at the specified temperature, in J/(mol K).
    pub fn standard_entropy_j_per_mol_k(&self, temperature_k: f64) -> Option<f64> {
        let a = self.coefficients_at(temperature_k)?;
        let t = temperature_k;
        let s_over_r = -a[0] / (2.0 * t.powi(2)) - a[1] / t + a[2] * t.ln()
            + a[3] * t
            + a[4] * t.powi(2) / 2.0
            + a[5] * t.powi(3) / 3.0
            + a[6] * t.powi(4) / 4.0
            + a[8];
        Some(UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * s_over_r)
    }

    /// Ideal-gas standard Gibbs energy at the specified temperature, in J/mol.
    pub fn standard_gibbs_energy_j_per_mol(&self, temperature_k: f64) -> Option<f64> {
        Some(self.enthalpy(temperature_k)?
            - temperature_k * self.standard_entropy_j_per_mol_k(temperature_k)?)
    }
}

/// Calculate fixed-volume reaction heat (`-ΔU`) at 298.15 K from NASA9 gas
/// profiles. All species with a nonzero reactant or product coefficient must
/// have a profile; condensed fuels and solids need a separate thermochemical
/// reference and are deliberately rejected by this helper.
pub fn nasa9_gas_reaction_heat(
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    reactants: &[f32; 8],
    products: &[f32; 8],
) -> Result<f32, &'static str> {
    if !(1..=8).contains(&species_count)
        || reactants
            .iter()
            .chain(products.iter())
            .any(|coefficient| !coefficient.is_finite() || *coefficient < 0.0)
        || (species_count..8)
            .any(|index| reactants[index] != 0.0 || products[index] != 0.0)
    {
        return Err("NASA9 gas reaction stoichiometry is invalid");
    }
    let mut delta_internal_energy = 0.0_f64;
    for index in 0..species_count {
        let delta_moles = products[index] as f64 - reactants[index] as f64;
        if delta_moles == 0.0 {
            continue;
        }
        let Some(thermo) = species_thermo[index] else {
            return Err("NASA9 reaction heat requires thermochemistry for every participating gas");
        };
        if !thermo.is_valid() {
            return Err("NASA9 gas thermochemistry is invalid");
        }
        let Some(internal_energy) = thermo.standard_internal_energy_j_per_mol() else {
            return Err("NASA9 gas thermochemistry does not cover 298.15 K");
        };
        if !internal_energy.is_finite() {
            return Err("NASA9 standard internal energy is non-finite");
        }
        delta_internal_energy += delta_moles * internal_energy;
    }
    let heat_release = -delta_internal_energy;
    if !heat_release.is_finite() || heat_release.abs() > f32::MAX as f64 {
        return Err("NASA9 gas reaction heat exceeds the supported range");
    }
    Ok(heat_release as f32)
}

/// Logarithm of dimensionless ideal-gas `Kp` for a NASA9 gas reaction at `T`.
/// Use the logarithmic value directly for stability. The reversible network
/// helper uses this to derive reverse rates; the generic solver remains caller-driven.
pub fn nasa9_gas_log_equilibrium_kp(
    temperature_k: f64,
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    reactants: &[f32; 8],
    products: &[f32; 8],
) -> Result<f64, &'static str> {
    if !temperature_k.is_finite()
        || !(1..=8).contains(&species_count)
        || reactants
            .iter()
            .chain(products.iter())
            .any(|coefficient| !coefficient.is_finite() || *coefficient < 0.0)
        || (species_count..8)
            .any(|index| reactants[index] != 0.0 || products[index] != 0.0)
    {
        return Err("NASA9 equilibrium inputs are invalid");
    }
    let mut delta_gibbs = 0.0_f64;
    for index in 0..species_count {
        let delta_moles = products[index] as f64 - reactants[index] as f64;
        if delta_moles == 0.0 {
            continue;
        }
        let Some(thermo) = species_thermo[index] else {
            return Err("NASA9 equilibrium requires thermochemistry for every participating gas");
        };
        let bounds_valid = thermo.minimum_temperature_k.is_finite()
            && thermo.midpoint_temperature_k.is_finite()
            && thermo.maximum_temperature_k.is_finite()
            && thermo.minimum_temperature_k < REACTION_REFERENCE_TEMPERATURE_K
            && thermo.minimum_temperature_k < thermo.midpoint_temperature_k
            && thermo.midpoint_temperature_k < thermo.maximum_temperature_k
            && temperature_k >= thermo.minimum_temperature_k
            && temperature_k <= thermo.maximum_temperature_k;
        if !bounds_valid
            || thermo
                .low_temperature_coefficients
                .iter()
                .chain(thermo.high_temperature_coefficients.iter())
                .any(|coefficient| !coefficient.is_finite())
            || thermo.cv(temperature_k).map_or(true, |cv| cv <= 0.0)
        {
            return Err("NASA9 gas thermochemistry is invalid at the requested temperature");
        }
        let Some(gibbs) = thermo.standard_gibbs_energy_j_per_mol(temperature_k) else {
            return Err("NASA9 gas thermochemistry does not cover the requested temperature");
        };
        if !gibbs.is_finite() {
            return Err("NASA9 standard Gibbs energy is non-finite");
        }
        delta_gibbs += delta_moles * gibbs;
    }
    let log_kp = -delta_gibbs
        / (UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k);
    if log_kp.is_finite() {
        Ok(log_kp)
    } else {
        Err("NASA9 equilibrium constant is non-finite")
    }
}

/// Temperature-correct the fixed-volume reaction heat using NASA9 sensible
/// internal energies. `reaction_heat_at_reference` is `-ΔU` at 298.15 K.
pub fn nasa9_gas_reaction_heat_at_temperature(
    temperature_k: f64,
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    reactants: &[f32; 8],
    products: &[f32; 8],
    reaction_heat_at_reference: f32,
) -> Result<f32, &'static str> {
    if !temperature_k.is_finite()
        || !(1..=8).contains(&species_count)
        || !reaction_heat_at_reference.is_finite()
        || reactants
            .iter()
            .chain(products.iter())
            .any(|coefficient| !coefficient.is_finite() || *coefficient < 0.0)
        || (species_count..8)
            .any(|index| reactants[index] != 0.0 || products[index] != 0.0)
    {
        return Err("NASA9 reaction heat inputs are invalid");
    }
    let mut delta_sensible_internal_energy = 0.0_f64;
    for index in 0..species_count {
        let delta_moles = products[index] as f64 - reactants[index] as f64;
        if delta_moles == 0.0 {
            continue;
        }
        let Some(thermo) = species_thermo[index] else {
            return Err("NASA9 reaction heat requires thermochemistry for every participating gas");
        };
        if thermo.minimum_temperature_k >= REACTION_REFERENCE_TEMPERATURE_K
            || temperature_k < thermo.minimum_temperature_k
            || temperature_k > thermo.maximum_temperature_k
            || thermo.cv(temperature_k).map_or(true, |cv| cv <= 0.0)
        {
            return Err("NASA9 gas thermochemistry does not cover a valid temperature range");
        }
        let Some(sensible_u) = thermo.sensible_internal_energy(temperature_k) else {
            return Err("NASA9 gas sensible energy is unavailable at this temperature");
        };
        if !sensible_u.is_finite() {
            return Err("NASA9 sensible internal energy is non-finite");
        }
        delta_sensible_internal_energy += delta_moles * sensible_u;
    }
    let heat = reaction_heat_at_reference as f64 - delta_sensible_internal_energy;
    if !heat.is_finite() || heat.abs() > f32::MAX as f64 {
        return Err("temperature-corrected reaction heat exceeds the supported range");
    }
    Ok(heat as f32)
}

/// Instantaneous reverse mass-action coefficient derived from a forward
/// Arrhenius law and NASA9 equilibrium thermochemistry. This assumes forward
/// and reverse reaction orders equal their stoichiometric coefficients.
/// Returned `k_reverse(T)` is a rate coefficient at this temperature, not an
/// Arrhenius pre-exponential factor; use zero activation energy for the
/// reverse channel during this short solver step.
pub fn nasa9_gas_reverse_rate_coefficient(
    temperature_k: f64,
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    reactants: &[f32; 8],
    products: &[f32; 8],
    forward_pre_exponential: f64,
    forward_activation_energy_j_per_mol: f64,
) -> Result<f32, &'static str> {
    if !forward_pre_exponential.is_finite()
        || forward_pre_exponential < 0.0
        || !forward_activation_energy_j_per_mol.is_finite()
        || forward_activation_energy_j_per_mol < 0.0
    {
        return Err("forward Arrhenius parameters are invalid");
    }
    if forward_pre_exponential == 0.0 {
        return Ok(0.0);
    }
    let log_kp = nasa9_gas_log_equilibrium_kp(
        temperature_k,
        species_count,
        species_thermo,
        reactants,
        products,
    )?;
    let delta_gas_moles: f64 = (0..species_count)
        .map(|index| products[index] as f64 - reactants[index] as f64)
        .sum();
    let standard_concentration = NASA9_GAS_STANDARD_PRESSURE_PA
        / (UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k);
    let log_kc = log_kp + delta_gas_moles * standard_concentration.ln();
    let log_forward_rate = forward_pre_exponential.ln()
        - forward_activation_energy_j_per_mol
            / (UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k);
    let log_reverse_rate = log_forward_rate - log_kc;
    let min_positive_f32 = f32::from_bits(1) as f64;
    if !log_reverse_rate.is_finite() || log_reverse_rate > (f32::MAX as f64).ln() {
        return Err("reverse reaction rate exceeds the supported range");
    }
    if log_reverse_rate < min_positive_f32.ln() {
        return Ok(0.0);
    }
    Ok(log_reverse_rate.exp() as f32)
}

fn nasa9_gas_mixture_sensible_energy(
    state: &ReactionState,
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    wall_heat_capacity: f64,
    temperature_k: f64,
) -> Option<f64> {
    let mut energy = wall_heat_capacity * (temperature_k - REACTION_REFERENCE_TEMPERATURE_K);
    if !energy.is_finite() {
        return None;
    }
    for index in 0..species_count {
        let moles = state.moles[index] as f64;
        if !moles.is_finite() || moles < 0.0 {
            return None;
        }
        let thermo = species_thermo[index]?;
        let sensible_u = thermo.sensible_internal_energy(temperature_k)?;
        if !sensible_u.is_finite() {
            return None;
        }
        energy += moles * sensible_u;
    }
    energy.is_finite().then_some(energy)
}

fn nasa9_gas_mixture_heat_capacity(
    state: &ReactionState,
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    wall_heat_capacity: f64,
    temperature_k: f64,
) -> Option<f64> {
    let mut capacity = wall_heat_capacity;
    for index in 0..species_count {
        let moles = state.moles[index] as f64;
        if !moles.is_finite() || moles < 0.0 {
            return None;
        }
        let cv = species_thermo[index]?.cv(temperature_k)?;
        if !cv.is_finite() || cv <= 0.0 {
            return None;
        }
        capacity += moles * cv;
    }
    (capacity.is_finite() && capacity > 0.0).then_some(capacity)
}

fn nasa9_gas_mixture_temperature_for_energy(
    state: &ReactionState,
    species_count: usize,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    wall_heat_capacity: f64,
    target_energy_j: f64,
) -> Option<f64> {
    if !target_energy_j.is_finite() || !(1..=8).contains(&species_count) {
        return None;
    }
    let mut lower = 1.0_f64;
    let mut upper = f64::MAX.min(100_000.0);
    for thermo in species_thermo[..species_count].iter().flatten() {
        lower = lower.max(thermo.minimum_temperature_k);
        upper = upper.min(thermo.maximum_temperature_k);
    }
    if species_thermo[..species_count].iter().any(Option::is_none)
        || !lower.is_finite()
        || !upper.is_finite()
        || lower >= upper
    {
        return None;
    }
    let energy_at = |temperature_k| {
        nasa9_gas_mixture_sensible_energy(
            state,
            species_count,
            species_thermo,
            wall_heat_capacity,
            temperature_k,
        )
    };
    let low_energy = energy_at(lower)?;
    let high_energy = energy_at(upper)?;
    if target_energy_j < low_energy || target_energy_j > high_energy {
        return None;
    }
    for _ in 0..80 {
        let middle = 0.5 * (lower + upper);
        if energy_at(middle)? < target_energy_j {
            lower = middle;
        } else {
            upper = middle;
        }
    }
    Some(0.5 * (lower + upper))
}

fn nasa9_troe_falloff_factor(
    temperature_k: f64,
    log_reduced_pressure: f64,
    troe: Nasa9TroeParameters,
) -> Option<f64> {
    let alpha = f64::from(troe.alpha);
    let t3 = f64::from(troe.temperature_3_k);
    let t1 = f64::from(troe.temperature_1_k);
    let t2 = troe.temperature_2_k.map(f64::from);
    if !alpha.is_finite()
        || !(0.0..=1.0).contains(&alpha)
        || !t3.is_finite()
        || t3 <= 0.0
        || !t1.is_finite()
        || t1 <= 0.0
        || t2.is_some_and(|value| !value.is_finite() || value <= 0.0)
        || !temperature_k.is_finite()
        || temperature_k <= 0.0
        || !log_reduced_pressure.is_finite()
    {
        return None;
    }
    let mut f_cent = (1.0 - alpha) * (-temperature_k / t3).exp()
        + alpha * (-temperature_k / t1).exp();
    if let Some(t2) = t2 {
        f_cent += (-t2 / temperature_k).exp();
    }
    if !f_cent.is_finite() || f_cent <= 0.0 {
        return None;
    }
    let log_f_cent = f_cent.log10();
    let c = -0.4 - 0.67 * log_f_cent;
    let n = 0.75 - 1.27 * log_f_cent;
    let x = log_reduced_pressure / std::f64::consts::LN_10 + c;
    let denominator = n - 0.14 * x;
    // This singular point is the limiting case |f1| -> infinity, for which
    // log10(F) -> 0 and the broadening factor tends to one.
    let log_f = if denominator.abs() <= f64::EPSILON * x.abs().max(1.0) {
        0.0
    } else {
        log_f_cent / (1.0 + (x / denominator).powi(2))
    };
    let factor = 10.0_f64.powf(log_f);
    (factor.is_finite() && factor > 0.0).then_some(factor)
}

fn nasa9_sri_falloff_factor(
    temperature_k: f64,
    log_reduced_pressure: f64,
    sri: Nasa9SriParameters,
) -> Option<f64> {
    let a = f64::from(sri.a);
    let b_k = f64::from(sri.b_k);
    let c_k = f64::from(sri.c_k);
    let d = f64::from(sri.d);
    let e = f64::from(sri.e);
    if !a.is_finite()
        || a < 0.0
        || !b_k.is_finite()
        || !c_k.is_finite()
        || c_k <= 0.0
        || !d.is_finite()
        || d <= 0.0
        || !e.is_finite()
        || !temperature_k.is_finite()
        || temperature_k <= 0.0
        || !log_reduced_pressure.is_finite()
    {
        return None;
    }
    let base = a * (-b_k / temperature_k).exp() + (-temperature_k / c_k).exp();
    if !base.is_finite() || base <= 0.0 {
        return None;
    }
    let log_pr = log_reduced_pressure / std::f64::consts::LN_10;
    let exponent = 1.0 / (1.0 + log_pr * log_pr);
    let log_factor = d.ln() + exponent * base.ln() + e * temperature_k.ln();
    let factor = log_factor.exp();
    (factor.is_finite() && factor > 0.0).then_some(factor)
}

fn nasa9_modified_arrhenius_rate(
    pre_exponential: f32,
    temperature_exponent: f32,
    activation_energy_j_per_mol: f32,
    temperature_k: f64,
) -> f64 {
    if pre_exponential == 0.0 {
        return 0.0;
    }
    (f64::from(pre_exponential).ln()
        + f64::from(temperature_exponent) * temperature_k.ln()
        - f64::from(activation_energy_j_per_mol)
            / (UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k))
        .exp()
}

/// Advance a reversible ideal-gas network using paired irreversible solver
/// channels. Each input reaction is a forward direction; the generated
/// reverse direction uses NASA9 equilibrium and mass-action orders. Rates and
/// reaction heats are refreshed every 0.01 s or less. Only gas species with
/// NASA9 profiles are supported, and no custom kinetic orders are accepted.
pub fn step_nasa9_reversible_gas_network(
    physics: &PhysicsPlugin,
    state: &mut ReactionState,
    forward_reactions: &[ReactionParams],
    composition: &ReactionComposition,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    dt: f32,
    options: &ReactionSolveOptions,
) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
    step_nasa9_reversible_gas_network_impl(
        physics,
        state,
        forward_reactions,
        composition,
        species_thermo,
        None,
        dt,
        options,
    )
}

/// As `step_nasa9_reversible_gas_network`, with optional third-body
/// efficiencies for each forward reaction. Each `Some(row)` multiplies the
/// forward and reverse mass-action rates by `[M] = sum(row[i] * c[i])`.
/// Coefficients then use third-body rate units (one extra concentration order).
/// This is the low-pressure three-body form; falloff and pressure-dependent
/// rate laws are not included. `None` keeps the reaction elementary.
pub fn step_nasa9_reversible_gas_network_with_third_body_efficiencies(
    physics: &PhysicsPlugin,
    state: &mut ReactionState,
    forward_reactions: &[ReactionParams],
    composition: &ReactionComposition,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    third_body_efficiencies: &[Option<[f32; 8]>],
    dt: f32,
    options: &ReactionSolveOptions,
) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
    let rate_models: Vec<_> = third_body_efficiencies
        .iter()
        .copied()
        .map(|third_body_efficiencies| Nasa9ReactionRateModel {
            third_body_efficiencies,
            ..Nasa9ReactionRateModel::default()
        })
        .collect();
    step_nasa9_reversible_gas_network_impl(
        physics,
        state,
        forward_reactions,
        composition,
        species_thermo,
        Some(&rate_models),
        dt,
        options,
    )
}

/// As `step_nasa9_reversible_gas_network`, with optional falloff data for each
/// forward reaction. Each `Some` supplies the low-pressure Arrhenius limit and
/// collider efficiencies; the reaction's own Arrhenius parameters are the
/// high-pressure limit. Optional Troe broadening is supported; SRI and
/// pressure-dependent multi-path fits are not included.
pub fn step_nasa9_reversible_gas_network_with_lindemann_falloff(
    physics: &PhysicsPlugin,
    state: &mut ReactionState,
    forward_reactions: &[ReactionParams],
    composition: &ReactionComposition,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    falloff: &[Option<Nasa9LindemannFalloff>],
    dt: f32,
    options: &ReactionSolveOptions,
) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
    let rate_models: Vec<_> = falloff
        .iter()
        .copied()
        .map(|falloff| Nasa9ReactionRateModel {
            falloff,
            ..Nasa9ReactionRateModel::default()
        })
        .collect();
    step_nasa9_reversible_gas_network_impl(
        physics,
        state,
        forward_reactions,
        composition,
        species_thermo,
        Some(&rate_models),
        dt,
        options,
    )
}

/// Advance the network using modified Arrhenius exponents and optional
/// third-body or Lindemann/Troe parameters for each reaction.
pub fn step_nasa9_reversible_gas_network_with_rate_models(
    physics: &PhysicsPlugin,
    state: &mut ReactionState,
    forward_reactions: &[ReactionParams],
    composition: &ReactionComposition,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    rate_models: &[Nasa9ReactionRateModel],
    dt: f32,
    options: &ReactionSolveOptions,
) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
    step_nasa9_reversible_gas_network_impl(
        physics,
        state,
        forward_reactions,
        composition,
        species_thermo,
        Some(rate_models),
        dt,
        options,
    )
}

fn step_nasa9_reversible_gas_network_impl(
    physics: &PhysicsPlugin,
    state: &mut ReactionState,
    forward_reactions: &[ReactionParams],
    composition: &ReactionComposition,
    species_thermo: &[Option<Nasa9Thermo>; 8],
    rate_models: Option<&[Nasa9ReactionRateModel]>,
    dt: f32,
    options: &ReactionSolveOptions,
) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
    let rejected = || ReactionSolveError::Rejected(ReactionSolveStats::default());
    if forward_reactions.is_empty()
        || forward_reactions.len() > 8
        || !dt.is_finite()
        || !(0.0..=60.0).contains(&dt)
        || !state.temperature.is_finite()
        || state.temperature < 1.0
        || options.max_steps <= 0
    {
        return Err(rejected());
    }
    let species_count = forward_reactions[0].species_count as usize;
    let wall_heat_capacity = forward_reactions[0].heat_capacity as f64;
    let reference_volume = forward_reactions[0].volume;
    if !(1..=8).contains(&species_count) {
        return Err(rejected());
    }
    if !wall_heat_capacity.is_finite()
        || wall_heat_capacity <= 0.0
        || species_thermo[..species_count].iter().any(Option::is_none)
        || rate_models.is_some_and(|rows| {
            rows.len() != forward_reactions.len()
                || rows.iter().any(|model| {
                    !model.temperature_exponent.is_finite()
                        || (model.third_body_efficiencies.is_some() && model.falloff.is_some())
                        || model.third_body_efficiencies.is_some_and(|efficiencies| {
                            efficiencies.iter().enumerate().any(|(index, value)| {
                                !value.is_finite()
                                    || *value < 0.0
                                    || (index >= species_count && *value != 0.0)
                            })
                        })
                        || model.falloff.is_some_and(|parameters| {
                            !parameters.low_pressure_pre_exponential.is_finite()
                                || parameters.low_pressure_pre_exponential < 0.0
                                || !parameters.low_pressure_temperature_exponent.is_finite()
                                || !parameters.low_pressure_activation_energy_j_per_mol.is_finite()
                                || parameters.low_pressure_activation_energy_j_per_mol < 0.0
                                || (parameters.troe.is_some() && parameters.sri.is_some())
                                || parameters.troe.is_some_and(|troe| {
                                    !troe.alpha.is_finite()
                                        || !(0.0..=1.0).contains(&troe.alpha)
                                        || !troe.temperature_3_k.is_finite()
                                        || troe.temperature_3_k <= 0.0
                                        || !troe.temperature_1_k.is_finite()
                                        || troe.temperature_1_k <= 0.0
                                        || troe.temperature_2_k.is_some_and(|temperature| {
                                            !temperature.is_finite() || temperature <= 0.0
                                        })
                                })
                                || parameters.sri.is_some_and(|sri| {
                                    !sri.a.is_finite()
                                        || sri.a < 0.0
                                        || !sri.b_k.is_finite()
                                        || !sri.c_k.is_finite()
                                        || sri.c_k <= 0.0
                                        || !sri.d.is_finite()
                                        || sri.d <= 0.0
                                        || !sri.e.is_finite()
                                })
                                || parameters
                                    .collider_efficiencies
                                    .iter()
                                    .enumerate()
                                    .any(|(index, value)| {
                                        !value.is_finite()
                                            || *value < 0.0
                                            || (index >= species_count && *value != 0.0)
                                    })
                        })
                })
        })
        || forward_reactions.iter().any(|reaction| {
            reaction.species_count != species_count as i32
                || reaction.heat_capacity != wall_heat_capacity as f32
                || reaction.volume != reference_volume
        })
    {
        return Err(rejected());
    }
    for reaction in forward_reactions {
        let expected_heat = nasa9_gas_reaction_heat(
            species_count,
            species_thermo,
            &reaction.reactants,
            &reaction.products,
        )
        .map_err(|_| rejected())? as f64;
        let heat_tolerance = expected_heat.abs().max(1.0) * 1.0e-5;
        if (reaction.reaction_heat as f64 - expected_heat).abs() > heat_tolerance {
            return Err(rejected());
        }
    }
    let mut next_state = *state;
    let mut outputs = vec![ReactionOutput::default(); forward_reactions.len() * 2];
    let mut stats = ReactionSolveStats {
        status: 1,
        ..ReactionSolveStats::default()
    };
    let substeps = (dt as f64 / 0.01).ceil() as usize;
    let mut elapsed = 0.0_f64;
    for substep_index in 0..substeps {
        let remaining = (dt as f64 - elapsed).max(0.0);
        let step = remaining.min(0.01) as f32;
        if step <= 0.0 {
            return Err(rejected());
        }
        let temperature = next_state.temperature as f64;
        let Some(mixture_heat_capacity) = nasa9_gas_mixture_heat_capacity(
            &next_state,
            species_count,
            species_thermo,
            wall_heat_capacity,
            temperature,
        ) else {
            return Err(rejected());
        };
        if mixture_heat_capacity > f32::MAX as f64 {
            return Err(rejected());
        }
        let Some(sensible_energy_before) = nasa9_gas_mixture_sensible_energy(
            &next_state,
            species_count,
            species_thermo,
            wall_heat_capacity,
            temperature,
        ) else {
            return Err(rejected());
        };
        let mut paired = Vec::with_capacity(forward_reactions.len() * 2);
        let mut paired_reference_heats = Vec::with_capacity(forward_reactions.len() * 2);
        for (reaction_index, forward) in forward_reactions.iter().enumerate() {
            let species_count = forward.species_count;
            if !(1..=8).contains(&species_count)
                || forward
                    .reactants
                    .iter()
                    .chain(forward.products.iter())
                    .skip(species_count as usize)
                    .any(|coefficient| *coefficient != 0.0)
                || forward.reactants.iter().any(|v| !v.is_finite() || *v < 0.0)
                || forward.products.iter().any(|v| !v.is_finite() || *v < 0.0)
                || !forward.rate_coefficient.is_finite()
                || forward.rate_coefficient < 0.0
                || !forward.activation_energy.is_finite()
                || forward.activation_energy < 0.0
                || !forward.reaction_heat.is_finite()
                || !forward.volume.is_finite()
                || forward.volume <= 0.0
                || !forward.heat_capacity.is_finite()
                || forward.heat_capacity <= 0.0
            {
                return Err(rejected());
            }
            let active_species_count = species_count as usize;
            let corrected_heat = nasa9_gas_reaction_heat_at_temperature(
                temperature,
                active_species_count,
                species_thermo,
                &forward.reactants,
                &forward.products,
                forward.reaction_heat,
            )
            .map_err(|_| rejected())?;
            let rate_model = rate_models
                .map(|models| models[reaction_index])
                .unwrap_or_default();
            let arrhenius_rate = nasa9_modified_arrhenius_rate(
                forward.rate_coefficient,
                rate_model.temperature_exponent,
                forward.activation_energy,
                temperature,
            );
            let falloff_params = rate_model.falloff;
            let collider_efficiencies = rate_model
                .third_body_efficiencies
                .or_else(|| falloff_params.map(|params| params.collider_efficiencies));
            let collider_concentration = collider_efficiencies.map_or(1.0, |efficiencies| {
                efficiencies[..active_species_count]
                    .iter()
                    .zip(next_state.moles[..active_species_count].iter())
                    .map(|(efficiency, moles)| {
                        f64::from(*efficiency) * f64::from(*moles) / f64::from(forward.volume)
                    })
                    .sum()
            });
            let forward_rate = if let Some(params) = falloff_params {
                let high_pressure_rate = arrhenius_rate;
                let low_pressure_rate = nasa9_modified_arrhenius_rate(
                    params.low_pressure_pre_exponential,
                    params.low_pressure_temperature_exponent,
                    params.low_pressure_activation_energy_j_per_mol,
                    temperature,
                );
                if high_pressure_rate <= 0.0
                    || low_pressure_rate <= 0.0
                    || collider_concentration <= 0.0
                {
                    0.0
                } else {
                    let log_reduced_pressure = low_pressure_rate.ln()
                        + collider_concentration.ln()
                        - high_pressure_rate.ln();
                    let lindemann_fraction = if log_reduced_pressure >= 0.0 {
                        1.0 / (1.0 + (-log_reduced_pressure).exp())
                    } else {
                        let reduced_pressure = log_reduced_pressure.exp();
                        reduced_pressure / (1.0 + reduced_pressure)
                    };
                    let broadening = match (params.troe, params.sri) {
                        (Some(troe), None) => nasa9_troe_falloff_factor(
                            temperature,
                            log_reduced_pressure,
                            troe,
                        )
                        .ok_or_else(rejected)?,
                        (None, Some(sri)) => nasa9_sri_falloff_factor(
                            temperature,
                            log_reduced_pressure,
                            sri,
                        )
                        .ok_or_else(rejected)?,
                        (None, None) => 1.0,
                        (Some(_), Some(_)) => return Err(rejected()),
                    };
                    high_pressure_rate * lindemann_fraction * broadening
                }
            } else {
                arrhenius_rate * collider_concentration
            };
            if !forward_rate.is_finite() || forward_rate > f32::MAX as f64 {
                return Err(rejected());
            }
            let forward_rate_f32 = forward_rate as f32;
            if !forward_rate_f32.is_finite() {
                return Err(rejected());
            }
            let mut forward_step = *forward;
            forward_step.rate_coefficient = forward_rate_f32;
            forward_step.activation_energy = 0.0;
            forward_step.reaction_heat = corrected_heat;
            forward_step.heat_capacity = mixture_heat_capacity as f32;
            let reverse_rate = nasa9_gas_reverse_rate_coefficient(
                temperature,
                active_species_count,
                species_thermo,
                &forward.reactants,
                &forward.products,
                f64::from(forward_rate_f32),
                0.0,
            )
            .map_err(|_| rejected())?;
            let mut reverse_step = *forward;
            reverse_step.reactants = forward.products;
            reverse_step.products = forward.reactants;
            reverse_step.rate_coefficient = reverse_rate;
            reverse_step.activation_energy = 0.0;
            reverse_step.reaction_heat = -corrected_heat;
            reverse_step.heat_capacity = mixture_heat_capacity as f32;
            paired.push(forward_step);
            paired.push(reverse_step);
            paired_reference_heats.push(forward.reaction_heat as f64);
            paired_reference_heats.push(-(forward.reaction_heat as f64));
        }
        let (step_outputs, step_stats) = physics
            .step_reaction_network_adaptive(
                &mut next_state,
                &paired,
                composition,
                step,
                options,
            )
            .map_err(|error| match error {
                ReactionSolveError::Unavailable => ReactionSolveError::Unavailable,
                ReactionSolveError::Rejected(stats) => ReactionSolveError::Rejected(stats),
            })?;
        let reference_reaction_energy: f64 = step_outputs
            .iter()
            .zip(paired_reference_heats.iter())
            .map(|(output, heat)| output.extent as f64 * heat)
            .sum();
        let target_sensible_energy = sensible_energy_before + reference_reaction_energy;
        let Some(final_temperature) = nasa9_gas_mixture_temperature_for_energy(
            &next_state,
            species_count,
            species_thermo,
            wall_heat_capacity,
            target_sensible_energy,
        ) else {
            return Err(rejected());
        };
        if !final_temperature.is_finite()
            || final_temperature < 1.0
            || final_temperature > f32::MAX as f64
        {
            return Err(rejected());
        }
        next_state.temperature = final_temperature as f32;
        for (total, part) in outputs.iter_mut().zip(step_outputs) {
            total.extent += part.extent;
            total.heat_released += part.heat_released;
        }
        stats.accepted_steps = stats
            .accepted_steps
            .saturating_add(step_stats.accepted_steps);
        stats.rejected_steps = stats
            .rejected_steps
            .saturating_add(step_stats.rejected_steps);
        stats.status = step_stats.status;
        elapsed = if substep_index + 1 == substeps {
            dt as f64
        } else {
            elapsed + step as f64
        };
    }
    *state = next_state;
    Ok((outputs, stats))
}

/// Build a balanced gas reaction from common NASA9 species. Element order in
/// the returned composition is C, H, O, N. Rates remain caller-calibrated.
pub fn nasa9_gas_reaction(
    species: &[Option<Nasa9Gas>; 8],
    reactants: [f32; 8],
    products: [f32; 8],
    volume: f32,
    rate_coefficient: f32,
    activation_energy: f32,
    heat_capacity: f32,
) -> Result<(ReactionParams, ReactionComposition), &'static str> {
    if !volume.is_finite()
        || volume <= 0.0
        || !rate_coefficient.is_finite()
        || rate_coefficient < 0.0
        || !activation_energy.is_finite()
        || activation_energy < 0.0
        || !heat_capacity.is_finite()
        || heat_capacity <= 0.0
        || reactants
            .iter()
            .chain(products.iter())
            .any(|coefficient| !coefficient.is_finite() || *coefficient < 0.0)
    {
        return Err("NASA9 gas reaction parameters or stoichiometry are invalid");
    }
    let species_count = species
        .iter()
        .rposition(Option::is_some)
        .map_or(0, |index| index + 1);
    if species_count == 0
        || species[..species_count].iter().any(Option::is_none)
        || (species_count..8).any(|index| reactants[index] != 0.0 || products[index] != 0.0)
    {
        return Err("NASA9 reaction species must form a contiguous active prefix");
    }

    let mut molar_mass = [0.0; 8];
    let mut atoms = [0.0; 32];
    let mut thermo = [None; 8];
    let mut reactant_mass = 0.0_f64;
    let mut product_mass = 0.0_f64;
    let mut reactant_atoms = [0.0_f64; 4];
    let mut product_atoms = [0.0_f64; 4];
    for index in 0..species_count {
        let gas = species[index].expect("active prefix was checked");
        let (mass, composition) = gas.molar_mass_and_atoms();
        molar_mass[index] = mass;
        thermo[index] = Some(Nasa9Thermo::from_common_gas(gas));
        atoms[index * 4..index * 4 + 4].copy_from_slice(&composition);
        reactant_mass += reactants[index] as f64 * mass as f64;
        product_mass += products[index] as f64 * mass as f64;
        for element in 0..4 {
            reactant_atoms[element] += reactants[index] as f64 * composition[element] as f64;
            product_atoms[element] += products[index] as f64 * composition[element] as f64;
        }
    }
    if reactant_mass <= 0.0 || product_mass <= 0.0 {
        return Err("NASA9 gas reaction needs positive reactant and product mass");
    }
    let mass_scale = reactant_mass.max(product_mass).max(1.0e-6);
    if (reactant_mass - product_mass).abs() > mass_scale * 2.0e-5
        || (0..4).any(|element| {
            (reactant_atoms[element] - product_atoms[element]).abs()
                > reactant_atoms[element]
                    .abs()
                    .max(product_atoms[element].abs())
                    .max(1.0)
                    * 2.0e-5
        })
    {
        return Err("NASA9 gas reaction does not conserve mass and C/H/O/N atoms");
    }
    let reaction_heat = nasa9_gas_reaction_heat(species_count, &thermo, &reactants, &products)?;
    Ok((
        ReactionParams {
            species_count: species_count as i32,
            molar_mass,
            reactants,
            products,
            volume,
            rate_coefficient,
            activation_energy,
            reaction_heat,
            heat_capacity,
        },
        ReactionComposition {
            element_count: 4,
            atoms,
        },
    ))
}

/// Runtime state for a single dynamic body. Oxygen supply is expressed in kg/s.
pub struct ThermalBody {
    pub body_id: i32,
    pub entity: EntityId,
    pub state: ThermalState,
    pub params: ThermalParams,
    /// Optional lower temperature at which an established flame extinguishes.
    /// `None` keeps the legacy behavior where ignition and extinction share
    /// `params.ignition_temperature`.
    pub extinction_temperature: Option<f32>,
    /// Optional effective Arrhenius activation energy for the body's burn
    /// rate. `params.burn_rate` is treated as the rate at ignition temperature.
    /// Leave unset for the legacy temperature-independent rate.
    pub combustion_activation_energy_j_per_mol: Option<f32>,
    /// Total area used for convection and thermal radiation. `None` preserves
    /// the older behavior by reusing `params.area` (the drag reference area).
    pub thermal_surface_area_m2: Option<f32>,
    /// Optional equivalent diameter for convection around the body.
    /// When set, the engine estimates natural convection around an equivalent
    /// horizontal cylinder and forced cross-flow around an equivalent cylinder.
    /// `params.heat_transfer` remains a caller-supplied floor for natural
    /// convection, useful when the body's shape is not well represented here.
    pub forced_convection_diameter_m: Option<f32>,
    /// Gas-surface thermal accommodation used as the free-molecular heat
    /// transfer limit when the surrounding gas is rarefied. 1 means full
    /// accommodation; real values depend on gas, surface material and finish.
    pub gas_surface_accommodation: f32,
    pub air_density: f32,
    pub air_temperature: f32,
    /// Oxygen mass fraction of the configured gas mixture. The built-in
    /// standard atmosphere supplies its own dry-air value.
    pub oxygen_mass_fraction: f32,
    /// Optional isothermal atmosphere; world Y is altitude in metres.
    /// None uses the fixed air_density and air_temperature above.
    pub atmosphere: Option<AtmosphereProfile>,
    /// Sample the U.S. Standard Atmosphere 1976 at world Y instead of the
    /// custom profile or fixed air values.
    pub standard_atmosphere: bool,
    /// Optional material phase-change model; calibrated per material.
    pub ablation: Option<AblationParams>,
    pub wind_velocity: [f32; 3],
    /// Maximum oxygen feed at sea-level dry-air density, in kg/s. The
    /// available feed scales with the configured atmospheric oxygen density.
    pub oxygen_supply_per_second: f32,
    /// If true, draw the oxygen budget from the engine's shared reservoir.
    pub uses_shared_oxygen: bool,
    /// Thermal conductance to a contact surface in W/K; zero disables conduction.
    pub contact_conductance: f32,
    /// The component takes ownership of this light ID and removes it on cleanup.
    pub flame_light_id: Option<u32>,
    pub flame_color: [f32; 3],
    pub flame_intensity_per_watt: f32,
    pub flame_range: f32,
    pub last_output: ThermalOutput,
    pub last_ablation: AblationOutput,
}

/// Final mass and energy released when phase change consumes a whole thermal
/// body. Drain these events to route the removed material into another model.
#[derive(Clone, Copy, Debug)]
pub struct ThermalAblationEvent {
    pub body_id: i32,
    pub entity: EntityId,
    pub mass_lost_kg: f32,
    pub latent_energy_j: f32,
    pub residual_energy_j: f32,
}

/// A well-mixed reactive gas cell that transfers its heat to one registered
/// solid body. This is opt-in and does not represent spatial flame flow.
pub struct ReactiveHeatCell {
    pub body_id: i32,
    pub state: ReactionState,
    pub reactions: Vec<ReactionParams>,
    pub composition: ReactionComposition,
    /// Water condensed from the gas-phase H2O species, in moles. It remains
    /// part of this finite-volume cell's mass and energy inventory.
    pub condensed_water_moles: f64,
    /// Species molar heat capacities in J/(mol K). Use Cv for gas species in
    /// this fixed-volume cell and condensed-phase capacity for pseudo-fuels.
    /// Zero means unavailable; diffused species require positive values.
    pub species_molar_heat_capacity_j_per_mol_k: [f32; 8],
    /// Optional temperature-dependent NASA Glenn thermochemistry per species.
    /// When present, it overrides the constant Cv above for that species.
    pub species_thermo_nasa9: [Option<Nasa9Thermo>; 8],
    /// If enabled, track species sensible energy and add their mixture heat
    /// capacity to each reaction step. `ReactionParams::heat_capacity` then
    /// represents fixed wall and hardware capacity; all active species need
    /// positive molar capacities. When disabled, that parameter is the entire
    /// lumped thermal node and temperature-corrected reaction heat is applied
    /// directly to it without storing per-species sensible energy.
    pub dynamic_species_heat_capacity: bool,
    pub solver: ReactionSolveOptions,
    /// Optional volatile-liquid source: condensed material is transferred
    /// into one selected gas-phase reaction species before each chemistry step.
    pub liquid_vapor_source: Option<ReactiveCellLiquidVaporSource>,
    /// Last accepted source-term output, for telemetry/debugging.
    pub last_vapor_transfer: Option<AntoineMassTransferOutput>,
    /// Last Ranz–Marshall estimate used by the automatic spherical source.
    /// `None` means the fixed gas-film coefficient was used or no estimate
    /// was accepted for the latest update.
    pub last_mass_transfer_estimate: Option<SphericalMassTransferEstimate>,
    /// Effective gas-to-body thermal conductance in W/K.
    pub conductance: f32,
    /// Optional O2 species slot to replenish from the surrounding air.
    /// The slot must have a molar mass of 0.031998 kg/mol.
    pub oxygen_species_index: Option<usize>,
    /// Optional N2 species slot to co-feed with atmospheric oxygen.
    pub nitrogen_species_index: Option<usize>,
    /// Dry-mixture N2/O2 mass ratio; ignored for shared pure-oxygen reservoirs.
    pub nitrogen_to_oxygen_mass_ratio: f32,
    /// Optional inert Ar species slot to co-feed with O2 and N2 from air.
    pub argon_species_index: Option<usize>,
    /// Dry-mixture Ar/O2 mass ratio; ignored for shared pure-oxygen reservoirs.
    pub argon_to_oxygen_mass_ratio: f32,
    /// Maximum oxygen feed at sea-level density, in kg/s. Zero keeps the cell closed.
    pub oxygen_supply_per_second: f32,
    /// If true, feed is allocated from the engine's finite shared oxygen reservoir.
    pub uses_shared_oxygen: bool,
    /// Net O2 mass consumed by this cell's reactions during the most recent update.
    pub oxygen_consumed: f32,
    pub enabled: bool,
    pub last_outputs: Vec<ReactionOutput>,
    pub last_stats: ReactionSolveStats,
}

#[derive(Clone, Copy, Debug)]
pub struct ReactiveCellLiquidVaporSource {
    pub species_index: usize,
    pub params: AntoineMassTransferParams,
    /// Optional per-step spherical transfer model. When set, it replaces the
    /// fixed `params.mass_transfer_coefficient_m_s` using current body/air
    /// relative speed and sampled gas density.
    pub spherical_gas_film_model: Option<SphericalGasFilmModel>,
    /// Optional carrier-gas molar mass enables the Spalding correction.
    /// The engine uses the body's local ambient pressure. `None` keeps the
    /// legacy dilute-film concentration-difference model.
    pub stefan_carrier_molar_mass_kg_mol: Option<f32>,
    /// Derive latent heat from the Antoine fit at the live liquid temperature.
    /// When false, use `params.latent_heat_j_kg` unchanged.
    pub derive_latent_heat_from_antoine: bool,
}

/// Reference film properties for a spherical particle/droplet. The engine
/// adjusts viscosity and diffusivity with live film temperature and pressure,
/// then corrects continuum transfer for molecular transport using the
/// configured surface accommodation; speed, density and ambient state are
/// sampled each engine step.
#[derive(Clone, Copy, Debug)]
pub struct SphericalGasFilmModel {
    pub diameter_m: f32,
    /// Gas dynamic viscosity at the reference state (Pa·s).
    pub dynamic_viscosity_pa_s: f32,
    /// Binary diffusivity at the reference state (m²/s).
    pub binary_diffusivity_m2_s: f32,
    pub reference_temperature_k: f32,
    pub reference_pressure_pa: f32,
    /// Probability that a vapour molecule striking the liquid surface is
    /// accommodated. Use measured data when available; 1.0 is the ideal
    /// interface assumption used by the water-in-air preset.
    pub mass_accommodation_coefficient: f32,
}

impl SphericalGasFilmModel {
    /// Set the vapour mass-accommodation probability used by the
    /// Fuchs–Sutugin transition correction.
    pub fn with_mass_accommodation_coefficient(
        mut self,
        coefficient: f32,
    ) -> Result<Self, &'static str> {
        if !coefficient.is_finite() || !(0.0..=1.0).contains(&coefficient) || coefficient == 0.0 {
            return Err("mass accommodation coefficient must be finite and in (0, 1]");
        }
        self.mass_accommodation_coefficient = coefficient;
        Ok(self)
    }

    /// Build a reference transport model for a water droplet in air.
    /// The reference binary diffusivity follows the NASA Lewis water-air
    /// correlation; air viscosity follows Sutherland's law.
    pub fn water_vapor_in_air(
        diameter_m: f32,
        reference_temperature_k: f32,
        reference_pressure_pa: f32,
    ) -> Result<Self, &'static str> {
        if !diameter_m.is_finite() || diameter_m <= 0.0
            || !reference_temperature_k.is_finite() || reference_temperature_k <= 0.0
            || !reference_pressure_pa.is_finite() || reference_pressure_pa <= 0.0
        {
            return Err("water-air film model needs positive finite diameter and reference conditions");
        }
        let temperature = f64::from(reference_temperature_k);
        let pressure = f64::from(reference_pressure_pa);
        let viscosity = 1.458e-6 * temperature.powf(1.5) / (temperature + 110.4);
        // NASA correlation yields cm²/s, with P in Pa, molecular volumes in
        // cm³/mol, and molecular masses in g/mol.
        let diffusion_volumes_sum = 29.9_f64.cbrt() + 18.8_f64.cbrt();
        // NASA Lewis/Gilliland relation: D is cm²/s for P in Pa, T in K,
        // molecular volumes in cm³/mol, and molar masses in g/mol.
        let diffusivity_cm2_s = 577.7 * temperature.powf(1.5)
            / (pressure * diffusion_volumes_sum.powi(2))
            * (1.0_f64 / 28.9 + 1.0 / 18.0).sqrt();
        let diffusivity = diffusivity_cm2_s * 1.0e-4;
        let viscosity_f32 = viscosity as f32;
        let diffusivity_f32 = diffusivity as f32;
        if !viscosity.is_finite() || viscosity <= 0.0
            || !diffusivity.is_finite() || diffusivity <= 0.0
            || viscosity > f32::MAX as f64 || diffusivity > f32::MAX as f64
            || !viscosity_f32.is_finite() || viscosity_f32 <= 0.0
            || !diffusivity_f32.is_finite() || diffusivity_f32 <= 0.0
        {
            return Err("water-air transport properties are outside the supported range");
        }
        Ok(Self {
            diameter_m,
            dynamic_viscosity_pa_s: viscosity_f32,
            binary_diffusivity_m2_s: diffusivity_f32,
            reference_temperature_k,
            reference_pressure_pa,
            mass_accommodation_coefficient: 1.0,
        })
    }
}

/// Dimensionless values and gas-film coefficient from the spherical
/// Ranz–Marshall mass-transfer correlation.
#[derive(Clone, Copy, Debug, Default)]
pub struct SphericalMassTransferEstimate {
    pub reynolds_number: f32,
    pub schmidt_number: f32,
    pub sherwood_number: f32,
    pub coefficient_m_s: f32,
    /// Vapour mean-free-path / droplet-radius ratio used for the transition correction.
    pub knudsen_number: f32,
    /// Fuchs–Sutugin correction applied to the continuum coefficient.
    pub transition_correction: f32,
}

/// Estimate a gas-film coefficient around a sphere or droplet using
/// `Sh = 2 + 0.6 Re^0.5 Sc^(1/3)` and `k_m = Sh D_AB / d`. This is the
/// continuum estimate; use `correct_spherical_mass_transfer_for_knudsen` for
/// low-pressure transition-regime transport.
/// Inputs are relative speed (m/s), diameter (m), gas density (kg/m³),
/// dynamic viscosity (Pa·s), and binary diffusivity (m²/s).
pub fn ranz_marshall_sphere_mass_transfer(
    relative_speed_m_s: f32,
    diameter_m: f32,
    gas_density_kg_m3: f32,
    dynamic_viscosity_pa_s: f32,
    binary_diffusivity_m2_s: f32,
) -> Result<SphericalMassTransferEstimate, &'static str> {
    let values = [relative_speed_m_s, diameter_m, gas_density_kg_m3,
        dynamic_viscosity_pa_s, binary_diffusivity_m2_s];
    if values.iter().any(|value| !value.is_finite())
        || relative_speed_m_s < 0.0 || diameter_m <= 0.0
        || gas_density_kg_m3 <= 0.0 || dynamic_viscosity_pa_s <= 0.0
        || binary_diffusivity_m2_s <= 0.0
    {
        return Err("spherical mass-transfer inputs must be finite and physically positive");
    }
    let speed = f64::from(relative_speed_m_s);
    let diameter = f64::from(diameter_m);
    let density = f64::from(gas_density_kg_m3);
    let viscosity = f64::from(dynamic_viscosity_pa_s);
    let diffusivity = f64::from(binary_diffusivity_m2_s);
    let reynolds = density * speed * diameter / viscosity;
    let schmidt = viscosity / (density * diffusivity);
    let sherwood = 2.0 + 0.6 * reynolds.sqrt() * schmidt.cbrt();
    let coefficient = sherwood * diffusivity / diameter;
    let results = [reynolds, schmidt, sherwood, coefficient];
    if results.iter().any(|value| !value.is_finite() || *value < 0.0 || *value > f32::MAX as f64) {
        return Err("spherical mass-transfer estimate is outside the supported range");
    }
    let reynolds_f32 = reynolds as f32;
    let schmidt_f32 = schmidt as f32;
    let sherwood_f32 = sherwood as f32;
    let coefficient_f32 = coefficient as f32;
    if !reynolds_f32.is_finite() || reynolds_f32 < 0.0
        || !schmidt_f32.is_finite() || schmidt_f32 <= 0.0
        || !sherwood_f32.is_finite() || sherwood_f32 <= 0.0
        || !coefficient_f32.is_finite() || coefficient_f32 <= 0.0
    {
        return Err("spherical mass-transfer estimate cannot be represented as f32");
    }
    Ok(SphericalMassTransferEstimate {
        reynolds_number: reynolds_f32,
        schmidt_number: schmidt_f32,
        sherwood_number: sherwood_f32,
        coefficient_m_s: coefficient_f32,
        knudsen_number: 0.0,
        transition_correction: 1.0,
    })
}

/// Correct a continuum spherical mass-transfer estimate for molecular transport
/// in the transition/free-molecular regime using the Fuchs–Sutugin factor.
/// `binary_diffusivity_m2_s` is the live film diffusivity and `vapour_molar_mass_kg_mol`
/// is needed to estimate the vapour thermal speed. The correction approaches
/// one in the continuum limit and suppresses the unbounded `D ~ 1/P` growth
/// as pressure falls.
pub fn correct_spherical_mass_transfer_for_knudsen(
    estimate: SphericalMassTransferEstimate,
    diameter_m: f32,
    binary_diffusivity_m2_s: f32,
    film_temperature_k: f32,
    vapour_molar_mass_kg_mol: f32,
    mass_accommodation_coefficient: f32,
) -> Result<SphericalMassTransferEstimate, &'static str> {
    let values = [diameter_m, binary_diffusivity_m2_s, film_temperature_k,
        vapour_molar_mass_kg_mol, mass_accommodation_coefficient];
    if values.iter().any(|v| !v.is_finite()) || diameter_m <= 0.0
        || binary_diffusivity_m2_s <= 0.0 || film_temperature_k <= 0.0
        || vapour_molar_mass_kg_mol <= 0.0
        || !(0.0..=1.0).contains(&mass_accommodation_coefficient)
        || mass_accommodation_coefficient == 0.0
    {
        return Err("Knudsen correction needs positive finite transport inputs and accommodation in (0, 1]");
    }
    let diffusivity = f64::from(binary_diffusivity_m2_s);
    let diameter = f64::from(diameter_m);
    let temperature = f64::from(film_temperature_k);
    let molar_mass = f64::from(vapour_molar_mass_kg_mol);
    let alpha = f64::from(mass_accommodation_coefficient);
    const R: f64 = 8.314_462_618_153_24;
    let mean_speed = (8.0 * R * temperature / (std::f64::consts::PI * molar_mass)).sqrt();
    let mean_free_path = 3.0 * diffusivity / mean_speed;
    let kn = mean_free_path / (0.5 * diameter);
    let a = 4.0 / (3.0 * alpha);
    let factor = (1.0 + kn) / (1.0 + (a + 0.377) * kn + a * kn * kn);
    let coefficient = f64::from(estimate.coefficient_m_s) * factor;
    if !kn.is_finite() || !factor.is_finite() || factor <= 0.0 || factor > 1.0
        || !coefficient.is_finite() || coefficient <= 0.0 || coefficient > f64::from(f32::MAX)
    {
        return Err("Knudsen-corrected mass-transfer estimate is outside the supported range");
    }
    Ok(SphericalMassTransferEstimate {
        coefficient_m_s: coefficient as f32,
        knudsen_number: kn as f32,
        transition_correction: factor as f32,
        ..estimate
    })
}

impl ReactiveHeatCell {
    /// Return the ideal-gas pressure of the explicitly selected gas species
    /// in this fixed-volume cell. Pass `true` only for gas-phase slots; solid
    /// and liquid pseudo-species must be excluded. This is a diagnostic and
    /// does not expand the cell or model pressure-driven flow.
    pub fn ideal_gas_pressure_pa(&self, gas_species: [bool; 8]) -> Result<f64, &'static str> {
        let Some(reaction) = self.reactions.first() else {
            return Err("reactive gas cell has no reaction volume");
        };
        let species_count = reaction.species_count as usize;
        if species_count == 0
            || species_count > 8
            || gas_species[species_count..].iter().any(|v| *v)
        {
            return Err("reactive gas cell species mask is invalid");
        }
        let volume_m3 = f64::from(reaction.volume);
        let temperature_k = f64::from(self.state.temperature);
        if !volume_m3.is_finite()
            || volume_m3 <= 0.0
            || !temperature_k.is_finite()
            || temperature_k <= 0.0
        {
            return Err("reactive gas cell volume or temperature is invalid");
        }
        let mut gas_moles = 0.0f64;
        for (index, is_gas) in gas_species[..species_count].iter().enumerate() {
            let amount = f64::from(self.state.moles[index]);
            if !amount.is_finite() || amount < 0.0 {
                return Err("reactive gas cell species amount is invalid");
            }
            if *is_gas {
                gas_moles += amount;
            }
        }
        let pressure_pa = gas_moles * UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k / volume_m3;
        if !pressure_pa.is_finite() {
            return Err("reactive gas cell pressure is non-finite");
        }
        Ok(pressure_pa)
    }

    /// Return the ideal-gas partial pressure of one species slot in Pa.
    /// The caller must select a gas-phase species, not a condensed pseudo-species.
    pub fn ideal_gas_species_partial_pressure_pa(
        &self,
        species_index: usize,
    ) -> Result<f64, &'static str> {
        let Some(reaction) = self.reactions.first() else {
            return Err("partial pressure needs a reactive cell with a reaction volume");
        };
        let species_count = reaction.species_count as usize;
        if species_count == 0 || species_count > 8 || species_index >= species_count
            || !reaction.molar_mass[species_index].is_finite()
            || reaction.molar_mass[species_index] <= 0.0
        {
            return Err("partial-pressure species slot is invalid");
        }
        let moles = f64::from(self.state.moles[species_index]);
        let volume = f64::from(reaction.volume);
        let temperature = f64::from(self.state.temperature);
        if !moles.is_finite() || moles < 0.0 || !volume.is_finite() || volume <= 0.0
            || !temperature.is_finite() || temperature <= 0.0
        {
            return Err("partial-pressure cell state is invalid");
        }
        let pressure = moles * UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature / volume;
        pressure.is_finite().then_some(pressure)
            .ok_or("species partial pressure is non-finite")
    }

    /// Advance gas-film-limited transfer between a liquid inventory and this
    /// cell's gas species. On success the cell inventory and temperature are
    /// updated while conserving gas sensible energy. The returned energy is
    /// the separate latent term; the caller must apply it to the liquid body's
    /// thermal balance and remove/add the returned transferred mass there.
    pub fn step_liquid_vapor_exchange(
        &mut self,
        physics: &PhysicsPlugin,
        params: &AntoineMassTransferParams,
        species_index: usize,
        liquid_temperature_k: f32,
        liquid_mass_kg: f32,
        dt: f32,
    ) -> Result<(AntoineMassTransferOutput, f64), &'static str> {
        let Some(reaction) = self.reactions.first() else {
            return Err("phase transfer needs a reactive cell with at least one reaction");
        };
        if !(1..=8).contains(&reaction.species_count)
            || species_index >= reaction.species_count as usize
            || (reaction.molar_mass[species_index] as f64 - params.molar_mass_kg_mol as f64).abs()
                > (reaction.molar_mass[species_index] as f64)
                    .abs().max(params.molar_mass_kg_mol as f64).max(1.0e-9) * 1.0e-5
        {
            return Err("phase-transfer species molar mass does not match the reaction slot");
        }
        let vapor_temperature_k = self.state.temperature;
        let vapor_partial_pressure_pa =
            self.ideal_gas_species_partial_pressure_pa(species_index)? as f32;
        let vapor_mass_kg = self.state.moles[species_index] * reaction.molar_mass[species_index];
        let output = physics.step_antoine_mass_transfer(
            params,
            liquid_temperature_k,
            vapor_temperature_k,
            vapor_partial_pressure_pa,
            liquid_mass_kg,
            vapor_mass_kg,
            dt,
        )?;
        let delta_moles = output.transferred_mass_kg as f64
            / params.molar_mass_kg_mol as f64;
        let sensible_energy_into_cell = if delta_moles == 0.0 {
            0.0
        } else {
            self.transfer_gas_species_moles(
                species_index,
                delta_moles,
                liquid_temperature_k as f64,
            )?
        };
        Ok((output, sensible_energy_into_cell))
    }

    /// Spalding-corrected version of `step_liquid_vapor_exchange` for a
    /// binary vapour/carrier-gas film. Rejects saturation pressure at or above
    /// total pressure instead of pretending to model boiling.
    pub fn step_liquid_vapor_exchange_stefan(
        &mut self,
        physics: &PhysicsPlugin,
        params: &AntoineMassTransferParams,
        species_index: usize,
        liquid_temperature_k: f32,
        liquid_mass_kg: f32,
        total_pressure_pa: f32,
        carrier_molar_mass_kg_mol: f32,
        dt: f32,
    ) -> Result<(AntoineMassTransferOutput, f64), &'static str> {
        let Some(reaction) = self.reactions.first() else {
            return Err("phase transfer needs a reactive cell with at least one reaction");
        };
        if !(1..=8).contains(&reaction.species_count)
            || species_index >= reaction.species_count as usize
            || (reaction.molar_mass[species_index] as f64 - params.molar_mass_kg_mol as f64).abs()
                > (reaction.molar_mass[species_index] as f64)
                    .abs().max(params.molar_mass_kg_mol as f64).max(1.0e-9) * 1.0e-5
        {
            return Err("phase-transfer species molar mass does not match the reaction slot");
        }
        let reaction = self.reactions.first().unwrap();
        let vapour_temperature_k = self.state.temperature;
        let vapour_partial_pressure_pa =
            self.ideal_gas_species_partial_pressure_pa(species_index)? as f32;
        let vapour_mass_kg = self.state.moles[species_index] * reaction.molar_mass[species_index];
        let output = physics.step_antoine_mass_transfer_stefan(
            &AntoineMassTransferStefanParams {
                base: *params,
                total_pressure_pa,
                carrier_molar_mass_kg_mol,
            },
            liquid_temperature_k,
            vapour_temperature_k,
            vapour_partial_pressure_pa,
            liquid_mass_kg,
            vapour_mass_kg,
            dt,
        )?;
        let delta_moles = output.transferred_mass_kg as f64
            / params.molar_mass_kg_mol as f64;
        let sensible_energy_into_cell = if delta_moles == 0.0 {
            0.0
        } else {
            self.transfer_gas_species_moles(
                species_index,
                delta_moles,
                liquid_temperature_k as f64,
            )?
        };
        Ok((output, sensible_energy_into_cell))
    }

    /// Perform the same phase exchange while updating the attached lumped
    /// thermal material and its rigid-body mass in one operation. The body
    /// uses its configured bulk specific heat for the remaining material;
    /// latent and gas sensible energy are conserved across the two nodes.
    pub fn step_liquid_vapor_exchange_with_body(
        &mut self,
        physics: &PhysicsPlugin,
        params: &AntoineMassTransferParams,
        species_index: usize,
        body: &mut ThermalState,
        body_specific_heat_j_kg_k: f32,
        dt: f32,
    ) -> Result<AntoineMassTransferOutput, &'static str> {
        self.step_liquid_vapor_exchange_with_body_model(
            physics, params, species_index, body, body_specific_heat_j_kg_k, dt, None,
        )
    }

    /// Spalding-corrected phase exchange with conservative body mass and heat
    /// updates. `carrier_molar_mass_kg_mol` describes the non-vapour gas.
    pub fn step_liquid_vapor_exchange_with_body_stefan(
        &mut self,
        physics: &PhysicsPlugin,
        params: &AntoineMassTransferParams,
        species_index: usize,
        body: &mut ThermalState,
        body_specific_heat_j_kg_k: f32,
        total_pressure_pa: f32,
        carrier_molar_mass_kg_mol: f32,
        dt: f32,
    ) -> Result<AntoineMassTransferOutput, &'static str> {
        self.step_liquid_vapor_exchange_with_body_model(
            physics,
            params,
            species_index,
            body,
            body_specific_heat_j_kg_k,
            dt,
            Some((total_pressure_pa, carrier_molar_mass_kg_mol)),
        )
    }

    fn step_liquid_vapor_exchange_with_body_model(
        &mut self,
        physics: &PhysicsPlugin,
        params: &AntoineMassTransferParams,
        species_index: usize,
        body: &mut ThermalState,
        body_specific_heat_j_kg_k: f32,
        dt: f32,
        stefan: Option<(f32, f32)>,
    ) -> Result<AntoineMassTransferOutput, &'static str> {
        if self.body_id < 0 || !body.mass.is_finite() || body.mass <= 0.0
            || !body.fuel_mass.is_finite() || body.fuel_mass < 0.0
            || body.fuel_mass > body.mass || !body.temperature.is_finite()
            || body.temperature < 1.0 || !body_specific_heat_j_kg_k.is_finite()
            || body_specific_heat_j_kg_k <= 0.0
        {
            return Err("liquid-vapour body state or heat capacity is invalid");
        }
        let previous_cell_state = self.state;
        let previous_body_state = *body;
        let (mut output, _) = if let Some((total_pressure, carrier_molar_mass)) = stefan {
            self.step_liquid_vapor_exchange_stefan(
                physics, params, species_index, body.temperature, body.fuel_mass,
                total_pressure, carrier_molar_mass, dt,
            )?
        } else {
            self.step_liquid_vapor_exchange(
                physics, params, species_index, body.temperature, body.fuel_mass, dt,
            )?
        };
        let transferred_mass = output.transferred_mass_kg as f64;
        if transferred_mass == 0.0 {
            return Ok(output);
        }
        let heat_capacity = body_specific_heat_j_kg_k as f64;
        let old_mass = body.mass as f64;
        let old_temperature = body.temperature as f64;
        let old_cell_temperature = previous_cell_state.temperature as f64;
        let reference_temperature = REACTION_REFERENCE_TEMPERATURE_K;
        let body_mass_after = old_mass - transferred_mass;
        let body_energy_before = old_mass * heat_capacity * (old_temperature - reference_temperature);
        let gas_transfer_temperature = if transferred_mass > 0.0 {
            old_temperature
        } else {
            old_cell_temperature
        };
        // The Antoine source parameter is enthalpy of vaporization. This cell
        // is fixed-volume, so its paired body must supply ΔU_vap = ΔH_vap - RT
        // per mole of transferred ideal-gas vapour.
        let latent_internal_energy_j_kg = params.latent_heat_j_kg as f64
            - UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * gas_transfer_temperature
                / params.molar_mass_kg_mol as f64;
        if !latent_internal_energy_j_kg.is_finite() || latent_internal_energy_j_kg < 0.0 {
            self.state = previous_cell_state;
            return Err("phase-change internal energy is invalid for the configured vapour");
        }
        let gas_internal_energy_per_mole =
            reactive_species_sensible_u(self, species_index, gas_transfer_temperature);

        let body_temperature_after = |mass_after: f64, delta_mass: f64| -> Option<f64> {
            let liquid_after = body.fuel_mass as f64 - delta_mass;
            if !mass_after.is_finite() || mass_after <= 0.0
                || !liquid_after.is_finite() || liquid_after < 0.0
                || liquid_after > mass_after
            {
                return None;
            }
            let sensible_energy = delta_mass / params.molar_mass_kg_mol as f64
                * gas_internal_energy_per_mole;
            let latent = delta_mass * latent_internal_energy_j_kg;
            let remaining_energy = body_energy_before - sensible_energy - latent;
            let temperature = reference_temperature
                + remaining_energy / (mass_after * heat_capacity);
            (temperature.is_finite() && (1.0..=f32::MAX as f64).contains(&temperature))
                .then_some(temperature)
        };

        let mut accepted_mass = transferred_mass;
        if body_temperature_after(body_mass_after, accepted_mass).is_none() {
            let mut lower = 0.0_f64;
            let mut upper = 1.0_f64;
            for _ in 0..56 {
                let fraction = 0.5 * (lower + upper);
                let candidate = transferred_mass * fraction;
                let candidate_body_mass = old_mass - candidate;
                if body_temperature_after(candidate_body_mass, candidate).is_some() {
                    lower = fraction;
                } else {
                    upper = fraction;
                }
            }
            accepted_mass = transferred_mass * lower;
            if accepted_mass.abs() <= f64::EPSILON * transferred_mass.abs().max(1.0) {
                self.state = previous_cell_state;
                output.transferred_mass_kg = 0.0;
                output.latent_energy_j = 0.0;
                return Ok(output);
            }
            let corrected_moles = accepted_mass / params.molar_mass_kg_mol as f64;
            self.state = previous_cell_state;
            match self.transfer_gas_species_moles(
                species_index,
                corrected_moles,
                old_temperature,
            ) {
                Ok(_) => {}
                Err(error) => {
                    self.state = previous_cell_state;
                    return Err(error);
                }
            }
            output.transferred_mass_kg = accepted_mass as f32;
        }

        let final_mass = old_mass - accepted_mass;
        let Some(final_temperature) = body_temperature_after(final_mass, accepted_mass) else {
            self.state = previous_cell_state;
            *body = previous_body_state;
            return Err("phase exchange could not conserve body energy within valid state limits");
        };
        if physics.set_body_mass(self.body_id, final_mass as f32).is_err() {
            self.state = previous_cell_state;
            *body = previous_body_state;
            return Err("Inertial rejected the phase-transfer mass update");
        }
        body.mass = final_mass as f32;
        body.fuel_mass = (previous_body_state.fuel_mass as f64 - accepted_mass) as f32;
        body.temperature = final_temperature as f32;
        output.latent_energy_j = (accepted_mass * latent_internal_energy_j_kg) as f32;
        Ok(output)
    }

    /// Transfer a signed amount of one species into or out of this cell while
    /// conserving its sensible internal energy. Positive moles enter at
    /// `source_temperature_k`; negative moles leave at the cell's current
    /// temperature. Use only for gas-phase species already present in every
    /// reaction's species layout. Returns signed sensible energy transferred
    /// into the cell (J); latent heat and the donor's mass are handled by the
    /// caller.
    pub fn transfer_gas_species_moles(
        &mut self,
        species_index: usize,
        delta_moles: f64,
        source_temperature_k: f64,
    ) -> Result<f64, &'static str> {
        let Some(first) = self.reactions.first() else {
            return Err("gas transfer needs a reactive cell with at least one reaction");
        };
        let species_count = first.species_count as usize;
        if species_count == 0 || species_count > 8 || species_index >= species_count
            || self.reactions.iter().any(|reaction| {
                reaction.species_count != first.species_count
                    || !reaction.molar_mass[species_index].is_finite()
                    || reaction.molar_mass[species_index] <= 0.0
            })
            || !delta_moles.is_finite() || delta_moles == 0.0
            || !source_temperature_k.is_finite() || source_temperature_k < 1.0
        {
            return Err("gas transfer species, amount, or source temperature is invalid");
        }
        let initial = self.state;
        let old_moles = initial.moles[species_index] as f64;
        if !old_moles.is_finite() || old_moles < 0.0 {
            return Err("gas transfer found an invalid species inventory");
        }
        let next_moles = old_moles + delta_moles;
        if !next_moles.is_finite() || next_moles < 0.0 || next_moles > f32::MAX as f64 {
            return Err("gas transfer exceeds the available species inventory");
        }
        let transfer_temperature = if delta_moles > 0.0 {
            source_temperature_k
        } else {
            initial.temperature as f64
        };
        let species_energy = reactive_species_sensible_u(self, species_index, transfer_temperature);
        let before_energy = reactive_cell_sensible_energy(self, &initial);
        let transferred_energy = delta_moles * species_energy;
        let target_energy = before_energy + transferred_energy;
        if !species_energy.is_finite() || !before_energy.is_finite()
            || !transferred_energy.is_finite() || !target_energy.is_finite()
        {
            return Err("gas transfer sensible energy is outside the supported range");
        }
        let mut next = initial;
        next.moles[species_index] = next_moles as f32;
        let Some(temperature) = reactive_cell_temperature_for_energy(self, &next, target_energy)
        else {
            return Err("gas transfer could not find an energy-consistent cell temperature");
        };
        if !temperature.is_finite() || temperature < 1.0 || temperature > f32::MAX as f64 {
            return Err("gas transfer produced an invalid cell temperature");
        }
        next.temperature = temperature as f32;
        let capacity = reactive_cell_heat_capacity(self, &next);
        if !capacity.is_finite() || capacity <= 0.0 || capacity > f32::MAX as f64 {
            return Err("gas transfer produced an invalid cell heat capacity");
        }
        self.state = next;
        Ok(transferred_energy)
    }
}

fn reactive_cell_oxygen_request(cell: &ReactiveHeatCell, oxygen_scale: f32, dt: f32) -> f32 {
    let Some(index) = cell.oxygen_species_index else {
        return 0.0;
    };
    if !cell.enabled || cell.oxygen_supply_per_second <= 0.0 || dt <= 0.0 {
        return 0.0;
    }
    if index >= 8
        || cell
            .reactions
            .first()
            .map_or(true, |r| index >= r.species_count.max(0) as usize)
    {
        return 0.0;
    }
    let molar_mass = cell
        .reactions
        .first()
        .map(|r| r.molar_mass[index])
        .filter(|m| m.is_finite() && *m > 0.0)
        .unwrap_or(0.0) as f64;
    if molar_mass <= 0.0 {
        return 0.0;
    }
    // Bound this frame's feed by the amount the present reactants could use.
    // Oxygen already stored in the cell is subtracted so open-air cells do not
    // accumulate an unlimited unused atmosphere inventory.
    // Competing pathways that consume the same primary fuel share its finite
    // inventory; do not request oxygen twice for alternative channels.
    let mut demand_by_primary = [0.0_f64; 8];
    for reaction in &cell.reactions {
        let net_oxygen = (reaction.reactants[index] - reaction.products[index]).max(0.0) as f64;
        if net_oxygen == 0.0 {
            continue;
        }
        let mut extent_limit = f64::INFINITY;
        let mut primary_reactant = None;
        for species in 0..reaction.species_count.max(0) as usize {
            if species == index {
                continue;
            }
            let coefficient = reaction.reactants[species] as f64;
            if coefficient > 0.0 {
                primary_reactant.get_or_insert(species);
                extent_limit =
                    extent_limit.min(cell.state.moles[species].max(0.0) as f64 / coefficient);
            }
        }
        if extent_limit.is_finite() {
            if let Some(primary) = primary_reactant {
                demand_by_primary[primary] =
                    demand_by_primary[primary].max(extent_limit * net_oxygen);
            }
        }
    }
    let demand_moles: f64 = demand_by_primary.iter().sum();
    let stored = cell.state.moles[index].max(0.0) as f64;
    let demand_mass = ((demand_moles - stored).max(0.0) * molar_mass).min(f32::MAX as f64);
    (cell.oxygen_supply_per_second as f64 * dt as f64 * oxygen_scale.max(0.0) as f64)
        .min(demand_mass)
        .min(f32::MAX as f64) as f32
}

/// Explicit gray-body radiative coupling. `effective_area` in m² combines
/// area, view factor and emissivity, and must be updated if geometry changes.
#[derive(Clone, Copy, Debug)]
pub struct RadiativeThermalLink {
    pub body_a: i32,
    pub body_b: i32,
    pub effective_area: f32,
}

/// Coupling between two caller-selected neighboring, well-mixed gas cells.
/// Species conductance is the Fick coefficient D_i*A/L in m³/s, and optional
/// Darcy conductance drives bulk gas flow from high pressure to low pressure.
/// Heat conductance is W/K.
#[derive(Clone, Copy, Debug)]
pub struct ReactiveCellLink {
    pub body_a: i32,
    pub body_b: i32,
    pub species_conductance_m3_s: [f32; 8],
    /// Darcy hydraulic conductance k*A/(mu*L), in m³/(s Pa). Pressure-driven
    /// flow is disabled when this is zero.
    pub darcy_conductance_m3_s_pa: f32,
    pub heat_conductance: f32,
}

impl ReactiveCellLink {
    /// Build Fickian inter-cell links from binary diffusivities and geometry.
    /// Conductance is D*A/L, so the resulting species transfer rate is
    /// proportional to the concentration difference. Zero diffusivity turns
    /// off a species slot; all other geometry and heat inputs must be valid.
    pub fn from_geometry(
        body_a: i32,
        body_b: i32,
        binary_diffusivity_m2_s: [f32; 8],
        interface_area_m2: f32,
        path_length_m: f32,
        heat_conductance_w_k: f32,
    ) -> Result<Self, &'static str> {
        if body_a == body_b
            || binary_diffusivity_m2_s.iter().any(|d| !d.is_finite() || *d < 0.0)
            || !interface_area_m2.is_finite() || interface_area_m2 <= 0.0
            || !path_length_m.is_finite() || path_length_m <= 0.0
            || !heat_conductance_w_k.is_finite() || heat_conductance_w_k < 0.0
        {
            return Err("gas diffusion link needs distinct cells, nonnegative diffusivities and valid geometry");
        }
        let geometry_factor = interface_area_m2 / path_length_m;
        let mut species_conductance_m3_s = [0.0; 8];
        for (conductance, diffusivity) in species_conductance_m3_s
            .iter_mut()
            .zip(binary_diffusivity_m2_s)
        {
            *conductance = diffusivity * geometry_factor;
            if !conductance.is_finite() {
                return Err("gas diffusion link conductance overflowed its supported range");
            }
        }
        Ok(Self {
            body_a,
            body_b,
            species_conductance_m3_s,
            darcy_conductance_m3_s_pa: 0.0,
            heat_conductance: heat_conductance_w_k,
        })
    }

    /// Build a gas diffusion link through a porous solid using the common
    /// effective-medium approximation D_eff = D_gas * porosity / tortuosity.
    /// A pore gas cell must exist on each side; this constructor supplies the
    /// material-path resistance, while cell volumes and boundary conditions
    /// remain properties of those finite-volume cells.
    pub fn through_porous_medium(
        body_a: i32,
        body_b: i32,
        free_gas_diffusivity_m2_s: [f32; 8],
        interface_area_m2: f32,
        path_length_m: f32,
        porosity: f32,
        tortuosity: f32,
        heat_conductance_w_k: f32,
    ) -> Result<Self, &'static str> {
        if !porosity.is_finite() || !(0.0..=1.0).contains(&porosity) || porosity == 0.0
            || !tortuosity.is_finite() || tortuosity < 1.0
        {
            return Err("porous gas diffusion needs porosity in (0, 1] and tortuosity >= 1");
        }
        let effective_diffusivity = free_gas_diffusivity_m2_s
            .map(|diffusivity| diffusivity * porosity / tortuosity);
        Self::from_geometry(
            body_a,
            body_b,
            effective_diffusivity,
            interface_area_m2,
            path_length_m,
            heat_conductance_w_k,
        )
    }

    /// Build a porous diffusion link with molecular and Knudsen resistances
    /// in series (Bosanquet approximation). `mean_pore_radius_m` and
    /// `reference_temperature_k` define the cylindrical-pore Knudsen term;
    /// the supplied free-gas diffusivities are combined with it before the
    /// porosity/tortuosity correction is applied.
    pub fn through_porous_medium_with_knudsen(
        body_a: i32,
        body_b: i32,
        free_gas_diffusivity_m2_s: [f32; 8],
        species_molar_mass_kg_mol: [f32; 8],
        interface_area_m2: f32,
        path_length_m: f32,
        porosity: f32,
        tortuosity: f32,
        mean_pore_radius_m: f32,
        reference_temperature_k: f32,
        heat_conductance_w_k: f32,
    ) -> Result<Self, &'static str> {
        if !porosity.is_finite() || !(0.0..=1.0).contains(&porosity) || porosity == 0.0
            || !tortuosity.is_finite() || tortuosity < 1.0
            || !mean_pore_radius_m.is_finite() || mean_pore_radius_m <= 0.0
            || !reference_temperature_k.is_finite() || reference_temperature_k <= 0.0
            || free_gas_diffusivity_m2_s
                .iter().any(|diffusivity| !diffusivity.is_finite() || *diffusivity < 0.0)
            || species_molar_mass_kg_mol
                .iter().any(|mass| !mass.is_finite() || *mass < 0.0)
        {
            return Err("Knudsen porous diffusion needs valid pore geometry, temperature, and gas properties");
        }
        const R: f64 = 8.314_462_618_153_24;
        let pore_radius = f64::from(mean_pore_radius_m);
        let temperature = f64::from(reference_temperature_k);
        let geometry_correction = f64::from(porosity / tortuosity);
        let mut effective_diffusivity = [0.0_f32; 8];
        for index in 0..8 {
            let molecular = f64::from(free_gas_diffusivity_m2_s[index]);
            if molecular == 0.0 {
                continue;
            }
            let molar_mass = f64::from(species_molar_mass_kg_mol[index]);
            if molar_mass <= 0.0 {
                return Err("active Knudsen species needs a positive molar mass");
            }
            // Long cylindrical pore with diffuse wall reflection:
            // D_K = (2 r / 3) * sqrt(8 R T / (pi M)).
            let knudsen = (2.0 * pore_radius / 3.0)
                * (8.0 * R * temperature / (std::f64::consts::PI * molar_mass)).sqrt();
            let combined_pore = 1.0 / (1.0 / molecular + 1.0 / knudsen);
            let effective = geometry_correction * combined_pore;
            if !effective.is_finite() || effective > f64::from(f32::MAX) {
                return Err("Knudsen porous diffusion exceeds the supported range");
            }
            effective_diffusivity[index] = effective as f32;
        }
        Self::from_geometry(
            body_a,
            body_b,
            effective_diffusivity,
            interface_area_m2,
            path_length_m,
            heat_conductance_w_k,
        )
    }

    /// Add pressure-driven Darcy flow through the same material path. The
    /// imposed geometry and fluid viscosity determine the hydraulic
    /// conductance; each update computes the actual flow from cell pressures.
    pub fn with_darcy_flow(
        mut self,
        intrinsic_permeability_m2: f32,
        interface_area_m2: f32,
        path_length_m: f32,
        dynamic_viscosity_pa_s: f32,
    ) -> Result<Self, &'static str> {
        if !intrinsic_permeability_m2.is_finite() || intrinsic_permeability_m2 < 0.0
            || !interface_area_m2.is_finite() || interface_area_m2 <= 0.0
            || !path_length_m.is_finite() || path_length_m <= 0.0
            || !dynamic_viscosity_pa_s.is_finite() || dynamic_viscosity_pa_s <= 0.0
        {
            return Err("Darcy link needs nonnegative permeability and positive finite geometry and viscosity");
        }
        let conductance = f64::from(intrinsic_permeability_m2)
            * f64::from(interface_area_m2)
            / (f64::from(dynamic_viscosity_pa_s) * f64::from(path_length_m));
        if !conductance.is_finite() || conductance > f64::from(f32::MAX) {
            return Err("Darcy link conductance exceeds the supported range");
        }
        self.darcy_conductance_m3_s_pa = conductance as f32;
        Ok(self)
    }
}

fn reactive_species_cv(cell: &ReactiveHeatCell, species: usize, temperature_k: f64) -> f64 {
    match cell.species_thermo_nasa9[species] {
        Some(thermo) => thermo.cv(temperature_k).unwrap_or(f64::NAN),
        None => cell.species_molar_heat_capacity_j_per_mol_k[species] as f64,
    }
}

fn validate_liquid_vapor_source(
    cell: &ReactiveHeatCell,
    source: ReactiveCellLiquidVaporSource,
    physics: &PhysicsPlugin,
) -> Result<(), &'static str> {
    if source.stefan_carrier_molar_mass_kg_mol.is_some() {
        if !physics.supports_stefan_liquid_vapor_transfer() {
            return Err("loaded Inertial DLL does not support Spalding-corrected vapour transfer");
        }
    } else if !physics.supports_liquid_vapor_transfer() {
        return Err("loaded Inertial DLL does not support liquid-vapour transfer");
    }
    let Some(first) = cell.reactions.first() else {
        return Err("liquid-vapour transfer needs a configured reaction cell");
    };
    let species = source.species_index;
    let count = first.species_count;
    let molar_mass = source.params.molar_mass_kg_mol;
    if !(1..=8).contains(&count) || species >= count as usize {
        return Err("liquid-vapour source species slot is outside the reaction layout");
    }
    let cv_min = reactive_species_cv(cell, species, source.params.minimum_k as f64);
    let cv_max = reactive_species_cv(cell, species, source.params.maximum_k as f64);
    if !molar_mass.is_finite()
        || molar_mass <= 0.0
        || cell.reactions.iter().any(|reaction| {
            reaction.species_count != count
                || species >= reaction.species_count.max(0) as usize
                || (reaction.molar_mass[species] - molar_mass).abs()
                    > reaction.molar_mass[species].abs().max(molar_mass).max(1.0e-9) * 1.0e-5
        })
        || !cv_min.is_finite() || cv_min <= 0.0
        || !cv_max.is_finite() || cv_max <= 0.0
    {
        return Err("liquid-vapour source must target a gas species with matching molar mass and valid heat capacity");
    }
    if source.spherical_gas_film_model.is_some_and(|model| {
        !model.diameter_m.is_finite() || model.diameter_m <= 0.0
            || !model.dynamic_viscosity_pa_s.is_finite() || model.dynamic_viscosity_pa_s <= 0.0
            || !model.binary_diffusivity_m2_s.is_finite() || model.binary_diffusivity_m2_s <= 0.0
            || !model.reference_temperature_k.is_finite() || model.reference_temperature_k <= 0.0
            || !model.reference_pressure_pa.is_finite() || model.reference_pressure_pa <= 0.0
            || !model.mass_accommodation_coefficient.is_finite()
            || !(0.0..=1.0).contains(&model.mass_accommodation_coefficient)
            || model.mass_accommodation_coefficient == 0.0
    }) {
        return Err("spherical gas-film model requires positive finite reference properties and accommodation in (0, 1]");
    }
    if source.stefan_carrier_molar_mass_kg_mol
        .is_some_and(|mass| !mass.is_finite() || mass <= 0.0)
        || (source.stefan_carrier_molar_mass_kg_mol.is_some()
            && !physics.supports_stefan_liquid_vapor_transfer())
    {
        return Err("Spalding transfer needs a positive carrier molar mass and a compatible Inertial DLL");
    }
    let temperature = 0.5 * source.params.minimum_k + 0.5 * source.params.maximum_k;
    let mut probe_params = source.params;
    if source.derive_latent_heat_from_antoine {
        probe_params.latent_heat_j_kg =
            probe_params.latent_heat_from_antoine_j_kg(temperature)?;
    }
    if let Some(carrier_molar_mass) = source.stefan_carrier_molar_mass_kg_mol {
        physics.step_antoine_mass_transfer_stefan(
            &AntoineMassTransferStefanParams {
                base: probe_params,
                total_pressure_pa: 101_325.0,
                carrier_molar_mass_kg_mol: carrier_molar_mass,
            },
            temperature, temperature, 0.0, 0.0, 0.0, 0.0,
        )?;
    } else {
        physics.step_antoine_mass_transfer(
            &probe_params, temperature, temperature, 0.0, 0.0, 0.0, 0.0,
        )?;
    }
    Ok(())
}

fn reactive_species_sensible_u(cell: &ReactiveHeatCell, species: usize, temperature_k: f64) -> f64 {
    match cell.species_thermo_nasa9[species] {
        Some(thermo) => thermo
            .sensible_internal_energy(temperature_k)
            .unwrap_or(f64::NAN),
        None => {
            cell.species_molar_heat_capacity_j_per_mol_k[species] as f64
                * (temperature_k - REACTION_REFERENCE_TEMPERATURE_K)
        }
    }
}

fn reactive_species_sensible_h(cell: &ReactiveHeatCell, species: usize, temperature_k: f64) -> f64 {
    match cell.species_thermo_nasa9[species] {
        Some(thermo) => thermo.sensible_enthalpy(temperature_k).unwrap_or(f64::NAN),
        None => {
            (cell.species_molar_heat_capacity_j_per_mol_k[species] as f64
                + UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K)
                * (temperature_k - REACTION_REFERENCE_TEMPERATURE_K)
        }
    }
}

fn reactive_cell_sensible_energy(cell: &ReactiveHeatCell, state: &ReactionState) -> f64 {
    let temperature = state.temperature as f64;
    let wall_capacity = cell.reactions[0].heat_capacity as f64;
    let species_energy = if cell.dynamic_species_heat_capacity {
        (0..cell.reactions[0].species_count as usize)
            .map(|i| {
                state.moles[i].max(0.0) as f64 * reactive_species_sensible_u(cell, i, temperature)
            })
            .sum::<f64>()
    } else {
        0.0
    };
    let liquid_water_moles = if cell.dynamic_species_heat_capacity {
        cell.condensed_water_moles.max(0.0)
    } else {
        0.0
    };
    wall_capacity * (temperature - REACTION_REFERENCE_TEMPERATURE_K)
        + species_energy
        + liquid_water_moles
            * (75.3 * (temperature - REACTION_REFERENCE_TEMPERATURE_K) - 41_500.0)
}

fn reactive_cell_heat_capacity(cell: &ReactiveHeatCell, state: &ReactionState) -> f64 {
    let fixed_capacity = cell.reactions[0].heat_capacity as f64;
    if !cell.dynamic_species_heat_capacity {
        return fixed_capacity;
    }
    let species_count = cell.reactions[0].species_count as usize;
    fixed_capacity
        + (0..species_count)
            .map(|i| {
                state.moles[i].max(0.0) as f64
                    * reactive_species_cv(cell, i, state.temperature as f64)
            })
            .sum::<f64>()
        + cell.condensed_water_moles.max(0.0) * 75.3
}

fn reactive_cell_temperature_for_energy(
    cell: &ReactiveHeatCell,
    state: &ReactionState,
    target_energy_j: f64,
) -> Option<f64> {
    if !target_energy_j.is_finite() || cell.reactions.is_empty() {
        return None;
    }
    let profiles = cell.species_thermo_nasa9[..cell.reactions[0].species_count as usize]
        .iter()
        .flatten();
    let mut lower = profiles
        .clone()
        .map(|profile| profile.minimum_temperature_k)
        .fold(1.0, f64::max);
    let mut upper = profiles
        .map(|profile| profile.maximum_temperature_k)
        .fold(f64::MAX.min(100_000.0), f64::min);
    if !lower.is_finite() || !upper.is_finite() || lower >= upper {
        return None;
    }
    let energy_at = |temperature_k: f64| {
        let wall_capacity = cell.reactions[0].heat_capacity as f64;
        let species_energy = if cell.dynamic_species_heat_capacity {
            (0..cell.reactions[0].species_count as usize)
                .map(|i| {
                    state.moles[i].max(0.0) as f64
                        * reactive_species_sensible_u(cell, i, temperature_k)
                })
                .sum::<f64>()
        } else {
            0.0
        };
        let liquid_water_moles = if cell.dynamic_species_heat_capacity {
            cell.condensed_water_moles.max(0.0)
        } else {
            0.0
        };
        wall_capacity * (temperature_k - REACTION_REFERENCE_TEMPERATURE_K)
            + species_energy
            + liquid_water_moles
                * (75.3 * (temperature_k - REACTION_REFERENCE_TEMPERATURE_K) - 41_500.0)
    };
    let low_energy = energy_at(lower);
    let high_energy = energy_at(upper);
    if !low_energy.is_finite()
        || !high_energy.is_finite()
        || target_energy_j < low_energy
        || target_energy_j > high_energy
    {
        return None;
    }
    for _ in 0..80 {
        let middle = 0.5 * (lower + upper);
        if energy_at(middle) < target_energy_j {
            lower = middle;
        } else {
            upper = middle;
        }
    }
    let temperature = 0.5 * (lower + upper);
    reactive_cell_heat_capacity(
        cell,
        &ReactionState {
            temperature: temperature as f32,
            ..*state
        },
    )
    .is_finite()
    .then_some(temperature)
}

/// Phase-equilibrate a tracked H2O species inside its finite-volume gas cell.
/// Cell volume sets the saturation concentration; latent internal energy is
/// included in the temperature solve so condensation cannot create heat.
fn equilibrate_reactive_cell_water(cell: &mut ReactiveHeatCell) -> Result<bool, &'static str> {
    if !cell.enabled || !cell.dynamic_species_heat_capacity || cell.reactions.is_empty() {
        return Ok(false);
    }
    if !cell.condensed_water_moles.is_finite() || cell.condensed_water_moles < 0.0 {
        return Err("reactive-cell liquid water inventory is invalid");
    }
    let reaction = &cell.reactions[0];
    let species_count = reaction.species_count as usize;
    if !(1..=8).contains(&species_count) || cell.composition.element_count < 4 {
        return Ok(false);
    }
    let Some(water_index) = (0..species_count).find(|&index| {
        (f64::from(reaction.molar_mass[index]) - 0.018_015).abs() <= 3.6e-5
            && (cell.composition.atoms[index * 4] - 0.0).abs() <= 1.0e-5
            && (cell.composition.atoms[index * 4 + 1] - 2.0).abs() <= 1.0e-5
            && (cell.composition.atoms[index * 4 + 2] - 1.0).abs() <= 1.0e-5
            && (cell.composition.atoms[index * 4 + 3] - 0.0).abs() <= 1.0e-5
    }) else {
        return Ok(false);
    };
    if cell.reactions.iter().any(|reaction| {
        reaction.species_count as usize != species_count
            || (reaction.molar_mass[water_index] - 0.018_015).abs() > 3.6e-5
    }) {
        return Err("reactive-cell H2O species differs between reaction records");
    }
    let volume_m3 = f64::from(reaction.volume);
    if !volume_m3.is_finite() || volume_m3 <= 0.0 {
        return Err("reactive-cell water phase needs a positive finite cell volume");
    }

    let initial_energy = reactive_cell_sensible_energy(cell, &cell.state);
    if !initial_energy.is_finite() {
        return Err("reactive-cell water phase has non-finite initial energy");
    }
    let gas_water_moles = f64::from(cell.state.moles[water_index]);
    if !gas_water_moles.is_finite() || gas_water_moles < 0.0 {
        return Err("reactive-cell H2O gas inventory is invalid");
    }
    let total_water_moles = gas_water_moles + cell.condensed_water_moles;
    if !total_water_moles.is_finite() || total_water_moles <= 0.0 {
        return Ok(false);
    }

    let mut state = cell.state;
    let mut changed = false;
    for _ in 0..8 {
        let temperature_k = f64::from(state.temperature);
        if !temperature_k.is_finite() || temperature_k <= 0.0 {
            return Err("reactive-cell water phase has invalid temperature");
        }
        let saturation_pa = super::combustion::saturation_vapor_pressure_pa(temperature_k);
        let target_vapor_moles = (saturation_pa * volume_m3
            / (UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K * temperature_k))
            .clamp(0.0, total_water_moles);
        let target_vapor_f32 = (target_vapor_moles as f32)
            .min(total_water_moles.min(f64::from(f32::MAX)) as f32);
        let represented_vapor_moles = f64::from(target_vapor_f32);
        let next_condensed = (total_water_moles - represented_vapor_moles).max(0.0);
        let previous_vapor_moles = f64::from(state.moles[water_index]);
        let previous_condensed = cell.condensed_water_moles;
        if (previous_vapor_moles - represented_vapor_moles).abs() <= 1.0e-8
            && (previous_condensed - next_condensed).abs() <= 1.0e-8
        {
            break;
        }
        state.moles[water_index] = target_vapor_f32;
        cell.condensed_water_moles = next_condensed;
        let Some(next_temperature_k) =
            reactive_cell_temperature_for_energy(cell, &state, initial_energy)
        else {
            cell.condensed_water_moles = previous_condensed;
            return Err("reactive-cell water phase energy is outside the thermochemistry range");
        };
        state.temperature = next_temperature_k as f32;
        changed = true;
    }
    if changed {
        cell.state = state;
    }
    Ok(changed)
}

/// Remove a well-mixed quantity of gas from the configured phase species.
/// Exhaust leaves at cell temperature and carries its sensible enthalpy.
fn vent_reactive_gas_moles(
    cell: &ReactiveHeatCell,
    state: &mut ReactionState,
    requested: f64,
    mask: u8,
) -> bool {
    if requested <= 0.0 || !requested.is_finite() || cell.reactions.is_empty() {
        return true;
    }
    let species_count = cell.reactions[0].species_count.clamp(0, 8) as usize;
    let total = (0..species_count)
        .filter(|index| mask & (1 << index) != 0)
        .map(|index| state.moles[index].max(0.0) as f64)
        .sum::<f64>();
    if total <= 0.0 || !total.is_finite() {
        return true;
    }
    let original_state = *state;
    // This operator-split flow balances incoming and outgoing bulk moles.
    // Limit the outlet to the gas actually available after reaction.
    let fraction = (requested.min(total) / total).clamp(0.0, 1.0);
    let temperature = state.temperature.max(1.0) as f64;
    let energy_before = reactive_cell_sensible_energy(cell, state);
    let mut exhaust_enthalpy = 0.0_f64;
    for index in 0..species_count {
        if mask & (1 << index) == 0 {
            continue;
        }
        let moles = state.moles[index].max(0.0) as f64;
        let removed = moles * fraction;
        exhaust_enthalpy += removed * reactive_species_sensible_h(cell, index, temperature);
        state.moles[index] = (moles - removed) as f32;
    }
    if let Some(temperature_after) =
        reactive_cell_temperature_for_energy(cell, state, energy_before - exhaust_enthalpy)
    {
        state.temperature = temperature_after as f32;
        true
    } else {
        *state = original_state;
        false
    }
}

/// Convert local ambient-volume dry-air flow to O2/N2/Ar molar feed. The
/// configured component-to-oxygen mass ratios preserve mass consistently.
fn dry_air_flow_moles(
    air_density: f32,
    oxygen_mass_fraction: f32,
    volume_flow_m3_s: f32,
    dt: f32,
    nitrogen_to_oxygen_mass_ratio: f32,
    argon_to_oxygen_mass_ratio: f32,
) -> (f64, f64, f64) {
    const MOLAR_MASS_O2: f64 = 0.031_998;
    const MOLAR_MASS_N2: f64 = 0.028_014;
    const MOLAR_MASS_AR: f64 = 0.039_948;
    let density = (air_density as f64).max(0.0);
    let volume = (volume_flow_m3_s as f64).max(0.0) * (dt as f64).max(0.0);
    let mass_ratio = (nitrogen_to_oxygen_mass_ratio as f64).max(0.0);
    let air_mass = density * volume;
    let oxygen_mass = air_mass * (oxygen_mass_fraction as f64).clamp(0.0, 1.0);
    let nitrogen_mass = oxygen_mass * mass_ratio;
    let argon_mass = oxygen_mass * (argon_to_oxygen_mass_ratio as f64).max(0.0);
    (
        oxygen_mass / MOLAR_MASS_O2,
        nitrogen_mass / MOLAR_MASS_N2,
        argon_mass / MOLAR_MASS_AR,
    )
}

fn soot_flame_blackbody_color(physics: &PhysicsPlugin, temperature: f32) -> Option<[f32; 3]> {
    const SAMPLE_COUNT: usize = 41;
    const SECOND_RADIATION_CONSTANT_M_K: f64 = 1.438_776_877e-2;
    let temperature = (temperature as f64).clamp(500.0, 8000.0);
    let wavelengths_nm: [f32; SAMPLE_COUNT] = std::array::from_fn(|i| 380.0 + 10.0 * i as f32);
    let mut relative_power = [0.0_f64; SAMPLE_COUNT];
    for (i, wavelength_nm) in wavelengths_nm.iter().enumerate() {
        let wavelength_m = *wavelength_nm as f64 * 1.0e-9;
        let exponent = SECOND_RADIATION_CONSTANT_M_K / (wavelength_m * temperature);
        let denominator = exponent.exp_m1();
        if denominator.is_finite() && denominator > 0.0 {
            relative_power[i] = 1.0 / (wavelength_m.powi(5) * denominator);
        }
    }
    let maximum = relative_power.iter().copied().fold(0.0_f64, f64::max);
    if !maximum.is_finite() || maximum <= 0.0 {
        return None;
    }
    let power_fraction: [f32; SAMPLE_COUNT] =
        std::array::from_fn(|i| (relative_power[i] / maximum) as f32);
    let photometry = physics
        .spectral_light_output_samples(&power_fraction, &wavelengths_nm)
        .ok()?;
    (photometry.rgb.iter().all(|v| v.is_finite() && *v >= 0.0)).then_some(photometry.rgb)
}

fn exchange_reactive_cell_with_body(
    cell_model: &ReactiveHeatCell,
    cell: &mut ReactionState,
    body: &mut ThermalState,
    body_specific_heat: f32,
    conductance: f32,
    dt: f32,
) -> bool {
    if dt <= 0.0 || conductance <= 0.0 {
        return true;
    }
    let cell_capacity = reactive_cell_heat_capacity(cell_model, cell);
    let body_capacity = body.mass as f64 * body_specific_heat as f64;
    if !cell_capacity.is_finite()
        || cell_capacity <= 0.0
        || !body_capacity.is_finite()
        || body_capacity <= 0.0
    {
        return false;
    }
    let exponent = conductance as f64 * (1.0 / cell_capacity + 1.0 / body_capacity) * dt as f64;
    let fraction = -(-exponent).exp_m1();
    let cell_temperature = cell.temperature as f64;
    let body_temperature = body.temperature as f64;
    let transfer = (cell_temperature - body_temperature)
        * (cell_capacity * body_capacity / (cell_capacity + body_capacity))
        * fraction;
    let next_cell_energy = reactive_cell_sensible_energy(cell_model, cell) - transfer;
    let Some(next_cell_temperature) =
        reactive_cell_temperature_for_energy(cell_model, cell, next_cell_energy)
    else {
        return false;
    };
    let next_body_temperature = body_temperature + transfer / body_capacity;
    if !next_cell_temperature.is_finite()
        || !next_body_temperature.is_finite()
        || next_cell_temperature < 1.0
        || next_body_temperature < 1.0
        || next_cell_temperature > f32::MAX as f64
        || next_body_temperature > f32::MAX as f64
    {
        return false;
    }
    cell.temperature = next_cell_temperature as f32;
    body.temperature = next_body_temperature as f32;
    true
}

fn step_dynamic_reactive_cell(
    physics: &PhysicsPlugin,
    cell: &ReactiveHeatCell,
    kinetic_orders: Option<&[[f32; 8]]>,
    state: &mut ReactionState,
    body: &mut ThermalState,
    body_specific_heat: f32,
    dt: f32,
) -> Result<(Vec<ReactionOutput>, ReactionSolveStats), ReactionSolveError> {
    if !dt.is_finite()
        || !(0.0..=60.0).contains(&dt)
    {
        return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
    }
    let mut next_cell = *state;
    let mut next_body = *body;
    let mut outputs = vec![ReactionOutput::default(); cell.reactions.len()];
    let mut stats = ReactionSolveStats {
        status: 1,
        ..ReactionSolveStats::default()
    };
    let mut reactions = cell.reactions.clone();
    let mut remaining = dt;
    while remaining > 0.0 {
        let step = remaining.min(0.01);
        let capacity_before = reactive_cell_heat_capacity(cell, &next_cell);
        if !capacity_before.is_finite()
            || capacity_before <= 0.0
            || capacity_before > f32::MAX as f64
        {
            return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
        }
        for reaction in &mut reactions {
            reaction.heat_capacity = capacity_before as f32;
        }
        if !exchange_reactive_cell_with_body(
            cell,
            &mut next_cell,
            &mut next_body,
            body_specific_heat,
            cell.conductance,
            step * 0.5,
        ) {
            return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
        }
        let temperature_before_reaction = next_cell.temperature as f64;
        let reaction_state_before = next_cell;
        for (reaction, base) in reactions.iter_mut().zip(&cell.reactions) {
            // `reaction_heat` is ΔU release at 298.15 K. Shift it to the
            // current temperature by integrating each species' Cv(T), so
            // high-temperature reactions follow their thermochemistry.
            let delta_internal_energy: f64 = (0..base.species_count as usize)
                .map(|i| {
                    (base.products[i] as f64 - base.reactants[i] as f64)
                        * reactive_species_sensible_u(cell, i, temperature_before_reaction)
                })
                .sum();
            let heat_at_temperature = base.reaction_heat as f64 - delta_internal_energy;
            if !heat_at_temperature.is_finite() || heat_at_temperature.abs() > f32::MAX as f64 {
                return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
            }
            reaction.reaction_heat = heat_at_temperature as f32;
        }
        let (step_outputs, step_stats) = if let Some(orders) = kinetic_orders {
            physics.step_reaction_network_adaptive_with_orders(
                &mut next_cell,
                &reactions,
                orders,
                &cell.composition,
                step,
                &cell.solver,
            )?
        } else {
            physics.step_reaction_network_adaptive(
                &mut next_cell,
                &reactions,
                &cell.composition,
                step,
                &cell.solver,
            )?
        };
        let reaction_energy: f64 = if cell.dynamic_species_heat_capacity {
            // With species heat capacity in the cell inventory, apply the
            // reference reaction heat and let species sensible energies
            // account for the temperature-dependent composition change.
            step_outputs
                .iter()
                .zip(&cell.reactions)
                .map(|(output, reaction)| output.extent as f64 * reaction.reaction_heat as f64)
                .sum()
        } else {
            // Fixed-capacity cells do not retain per-species sensible energy;
            // apply the temperature-corrected heat used by the kinetic solver.
            step_outputs
                .iter()
                .map(|output| output.heat_released as f64)
                .sum()
        };
        let energy_before_reaction = reactive_cell_sensible_energy(cell, &reaction_state_before);
        let target_energy = energy_before_reaction + reaction_energy;
        let Some(next_temperature) =
            reactive_cell_temperature_for_energy(cell, &next_cell, target_energy)
        else {
            return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
        };
        next_cell.temperature = next_temperature as f32;
        let capacity_after = reactive_cell_heat_capacity(cell, &next_cell);
        if !capacity_after.is_finite() || capacity_after <= 0.0 || capacity_after > f32::MAX as f64
        {
            return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
        }
        if !exchange_reactive_cell_with_body(
            cell,
            &mut next_cell,
            &mut next_body,
            body_specific_heat,
            cell.conductance,
            step * 0.5,
        ) {
            return Err(ReactionSolveError::Rejected(ReactionSolveStats::default()));
        }
        for (total, part) in outputs.iter_mut().zip(step_outputs) {
            total.extent += part.extent;
            total.heat_released += part.heat_released;
        }
        stats.accepted_steps = stats
            .accepted_steps
            .saturating_add(step_stats.accepted_steps);
        stats.rejected_steps = stats
            .rejected_steps
            .saturating_add(step_stats.rejected_steps);
        stats.status = step_stats.status;
        remaining = (remaining - step).max(0.0);
    }
    *state = next_cell;
    *body = next_body;
    Ok((outputs, stats))
}

fn exchange_reactive_cell_states(
    states: &mut [ReactionState],
    cells: &[ReactiveHeatCell],
    links: &[ReactiveCellLink],
    dt: f32,
) {
    if !dt.is_finite() || dt <= 0.0 {
        return;
    }
    for link in links {
        let Some(ia) = cells
            .iter()
            .position(|cell| cell.body_id == link.body_a && cell.enabled)
        else {
            continue;
        };
        let Some(ib) = cells
            .iter()
            .position(|cell| cell.body_id == link.body_b && cell.enabled)
        else {
            continue;
        };
        let (va, vb) = (
            cells[ia].reactions[0].volume as f64,
            cells[ib].reactions[0].volume as f64,
        );
        let (mut ca, mut cb) = (
            reactive_cell_heat_capacity(&cells[ia], &states[ia]),
            reactive_cell_heat_capacity(&cells[ib], &states[ib]),
        );
        if va <= 0.0 || vb <= 0.0 || ca <= 0.0 || cb <= 0.0 {
            continue;
        }

        // Darcy flow transports the donor's whole gas mixture down the
        // pressure gradient. Exponential donor depletion keeps a large step
        // from moving more material than the source cell contains; the
        // pressure-equalization cap prevents a large frame from reversing the
        // gradient and transporting too much gas in one update.
        if link.darcy_conductance_m3_s_pa > 0.0 {
            let species_count = cells[ia].reactions[0].species_count as usize;
            let gas_moles_a: f64 = states[ia].moles[..species_count]
                .iter().map(|moles| f64::from((*moles).max(0.0))).sum();
            let gas_moles_b: f64 = states[ib].moles[..species_count]
                .iter().map(|moles| f64::from((*moles).max(0.0))).sum();
            let pressure_a = gas_moles_a * UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K
                * f64::from(states[ia].temperature) / va;
            let pressure_b = gas_moles_b * UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K
                * f64::from(states[ib].temperature) / vb;
            let flow_m3_s = f64::from(link.darcy_conductance_m3_s_pa) * (pressure_a - pressure_b);
            if flow_m3_s.is_finite() && flow_m3_s != 0.0 {
                let (donor, donor_volume, transfer_sign) = if flow_m3_s > 0.0 {
                    (ia, va, 1.0)
                } else {
                    (ib, vb, -1.0)
                };
                let moved_volume = flow_m3_s.abs() * f64::from(dt);
                let temperature_a = f64::from(states[ia].temperature);
                let temperature_b = f64::from(states[ib].temperature);
                let donor_moles: f64 = states[donor].moles[..species_count]
                    .iter().map(|moles| f64::from((*moles).max(0.0))).sum();
                let pressure_gap = (pressure_a - pressure_b).abs();
                let pressure_equalizing_moles = pressure_gap
                    / (UNIVERSAL_GAS_CONSTANT_J_PER_MOL_K
                        * (temperature_a / va + temperature_b / vb));
                let depletion_fraction =
                    (1.0 - (-moved_volume / donor_volume).exp()).clamp(0.0, 1.0);
                let fraction = if donor_moles > 0.0 && pressure_equalizing_moles.is_finite() {
                    depletion_fraction.min(pressure_equalizing_moles / donor_moles)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mut transfers = [0.0_f64; 8];
                let mut sensible_energy_to_b = 0.0;
                let mut valid_transfer = fraction.is_finite();
                for species in 0..species_count {
                    let donor_moles = f64::from(states[donor].moles[species]);
                    let amount = donor_moles * fraction;
                    let signed_amount = transfer_sign * amount;
                    let donor_temperature = if transfer_sign > 0.0 { temperature_a } else { temperature_b };
                    let enthalpy = reactive_species_sensible_h(
                        if transfer_sign > 0.0 { &cells[ia] } else { &cells[ib] },
                        species,
                        donor_temperature,
                    );
                    if !amount.is_finite() || amount < 0.0 || !enthalpy.is_finite() {
                        valid_transfer = false;
                        break;
                    }
                    transfers[species] = signed_amount;
                    sensible_energy_to_b += signed_amount * enthalpy;
                }
                if valid_transfer && sensible_energy_to_b.is_finite() {
                    let mut next_a = states[ia];
                    let mut next_b = states[ib];
                    for species in 0..species_count {
                        let amount_a = f64::from(next_a.moles[species]) - transfers[species];
                        let amount_b = f64::from(next_b.moles[species]) + transfers[species];
                        if !amount_a.is_finite() || !amount_b.is_finite()
                            || amount_a < -1.0e-9 || amount_b < -1.0e-9
                            || amount_a > f64::from(f32::MAX) || amount_b > f64::from(f32::MAX)
                        {
                            valid_transfer = false;
                            break;
                        }
                        next_a.moles[species] = amount_a.max(0.0) as f32;
                        next_b.moles[species] = amount_b.max(0.0) as f32;
                    }
                    if valid_transfer {
                        if cells[ia].dynamic_species_heat_capacity
                            || cells[ib].dynamic_species_heat_capacity
                        {
                            let energy_a = reactive_cell_sensible_energy(&cells[ia], &states[ia]);
                            let energy_b = reactive_cell_sensible_energy(&cells[ib], &states[ib]);
                            if let (Some(ta), Some(tb)) = (
                                reactive_cell_temperature_for_energy(
                                    &cells[ia], &next_a, energy_a - sensible_energy_to_b,
                                ),
                                reactive_cell_temperature_for_energy(
                                    &cells[ib], &next_b, energy_b + sensible_energy_to_b,
                                ),
                            ) {
                                next_a.temperature = ta as f32;
                                next_b.temperature = tb as f32;
                            } else {
                                valid_transfer = false;
                            }
                        } else {
                            let sensible_energy_to_b = sensible_energy_to_b
                                .clamp(-cb * (temperature_b - 1.0), ca * (temperature_a - 1.0));
                            next_a.temperature = (temperature_a - sensible_energy_to_b / ca) as f32;
                            next_b.temperature = (temperature_b + sensible_energy_to_b / cb) as f32;
                        }
                    }
                    if valid_transfer {
                        let next_ca = reactive_cell_heat_capacity(&cells[ia], &next_a);
                        let next_cb = reactive_cell_heat_capacity(&cells[ib], &next_b);
                        if next_ca.is_finite() && next_cb.is_finite()
                            && next_ca > 0.0 && next_cb > 0.0
                        {
                            states[ia] = next_a;
                            states[ib] = next_b;
                            ca = next_ca;
                            cb = next_cb;
                        }
                    }
                }
            }
        }

        let state_a_before = states[ia];
        let state_b_before = states[ib];
        let (temperature_a_before, temperature_b_before) =
            (states[ia].temperature as f64, states[ib].temperature as f64);
        let inverse_volume = 1.0 / va + 1.0 / vb;
        let mut species_transfers = [0.0_f64; 8];
        let species_count = cells[ia].reactions[0].species_count as usize;
        for species in 0..species_count {
            let species_rate = link.species_conductance_m3_s[species] as f64;
            if species_rate <= 0.0 {
                continue;
            }
            let fraction = -(-species_rate * inverse_volume * dt as f64).exp_m1();
            let delta_c =
                states[ia].moles[species] as f64 / va - states[ib].moles[species] as f64 / vb;
            let transfer = delta_c / inverse_volume * fraction;
            species_transfers[species] = transfer;
            let next_a = (states[ia].moles[species] as f64 - transfer).max(0.0);
            let next_b = (states[ib].moles[species] as f64 + transfer).max(0.0);
            states[ia].moles[species] = next_a as f32;
            states[ib].moles[species] = next_b as f32;
        }
        if species_transfers.iter().any(|transfer| *transfer != 0.0) {
            let ta = temperature_a_before;
            let tb = temperature_b_before;
            let sensible_to_b: f64 = species_transfers
                .iter()
                .enumerate()
                .map(|(species, transfer)| {
                    if *transfer >= 0.0 {
                        transfer * reactive_species_sensible_u(&cells[ia], species, ta)
                    } else {
                        transfer * reactive_species_sensible_u(&cells[ib], species, tb)
                    }
                })
                .sum();
            if cells[ia].dynamic_species_heat_capacity || cells[ib].dynamic_species_heat_capacity {
                let energy_a_before = reactive_cell_sensible_energy(&cells[ia], &state_a_before);
                let energy_b_before = reactive_cell_sensible_energy(&cells[ib], &state_b_before);
                let Some(temperature_a) = reactive_cell_temperature_for_energy(
                    &cells[ia],
                    &states[ia],
                    energy_a_before - sensible_to_b,
                ) else {
                    states[ia] = state_a_before;
                    states[ib] = state_b_before;
                    continue;
                };
                let Some(temperature_b) = reactive_cell_temperature_for_energy(
                    &cells[ib],
                    &states[ib],
                    energy_b_before + sensible_to_b,
                ) else {
                    states[ia] = state_a_before;
                    states[ib] = state_b_before;
                    continue;
                };
                states[ia].temperature = temperature_a as f32;
                states[ib].temperature = temperature_b as f32;
                ca = reactive_cell_heat_capacity(&cells[ia], &states[ia]);
                cb = reactive_cell_heat_capacity(&cells[ib], &states[ib]);
                if !ca.is_finite() || !cb.is_finite() || ca <= 0.0 || cb <= 0.0 {
                    states[ia] = state_a_before;
                    states[ib] = state_b_before;
                    continue;
                }
            } else {
                // Keep both legacy lumped nodes above the 1 K state floor.
                let sensible_to_b = sensible_to_b.clamp(-cb * (tb - 1.0), ca * (ta - 1.0));
                states[ia].temperature = (ta - sensible_to_b / ca) as f32;
                states[ib].temperature = (tb + sensible_to_b / cb) as f32;
            }
        }
        let heat_rate = link.heat_conductance as f64;
        if heat_rate > 0.0 {
            let energy_a_before = reactive_cell_sensible_energy(&cells[ia], &states[ia]);
            let energy_b_before = reactive_cell_sensible_energy(&cells[ib], &states[ib]);
            let fraction = -(-heat_rate * (1.0 / ca + 1.0 / cb) * dt as f64).exp_m1();
            let transfer = (states[ia].temperature as f64 - states[ib].temperature as f64)
                * (ca * cb / (ca + cb))
                * fraction;
            if cells[ia].dynamic_species_heat_capacity || cells[ib].dynamic_species_heat_capacity {
                if let (Some(temperature_a), Some(temperature_b)) = (
                    reactive_cell_temperature_for_energy(
                        &cells[ia],
                        &states[ia],
                        energy_a_before - transfer,
                    ),
                    reactive_cell_temperature_for_energy(
                        &cells[ib],
                        &states[ib],
                        energy_b_before + transfer,
                    ),
                ) {
                    states[ia].temperature = temperature_a as f32;
                    states[ib].temperature = temperature_b as f32;
                }
            } else {
                states[ia].temperature =
                    (states[ia].temperature as f64 - transfer / ca).max(1.0) as f32;
                states[ib].temperature =
                    (states[ib].temperature as f64 + transfer / cb).max(1.0) as f32;
            }
        }
    }
}

impl ThermalBody {
    fn thermal_surface_area(&self) -> f32 {
        self.thermal_surface_area_m2.unwrap_or(self.params.area)
    }

    fn dry_air_specific_heat_j_per_kg_k(temperature_k: f64) -> f64 {
        // NASA Glenn ideal-gas cp fits for the major dry-air species. Keep the
        // thermodynamic records initialized once: this runs for each convecting
        // body and should not rebuild the coefficient tables per frame.
        static AIR_SPECIES: std::sync::OnceLock<[Nasa9Thermo; 3]> =
            std::sync::OnceLock::new();
        const MOLE_FRACTIONS: [f64; 3] = [0.78084, 0.20946, 0.00934];
        const MOLAR_MASSES_KG_PER_MOL: [f64; 3] = [0.028014, 0.031998, 0.039948];

        let species = AIR_SPECIES.get_or_init(|| {
            [
                Nasa9Thermo::from_common_gas(Nasa9Gas::Nitrogen),
                Nasa9Thermo::from_common_gas(Nasa9Gas::Oxygen),
                Nasa9Thermo::from_common_gas(Nasa9Gas::Argon),
            ]
        });
        let temperature = if temperature_k.is_finite() {
            temperature_k.clamp(200.0, 2000.0)
        } else {
            273.15
        };
        let mole_fraction_sum = MOLE_FRACTIONS.iter().sum::<f64>();
        let molar_cp = species
            .iter()
            .zip(MOLE_FRACTIONS)
            .map(|(thermo, fraction)| thermo.cp(temperature).unwrap_or(29.1) * fraction)
            .sum::<f64>()
            / mole_fraction_sum;
        let molar_mass = MOLE_FRACTIONS
            .iter()
            .zip(MOLAR_MASSES_KG_PER_MOL)
            .map(|(fraction, molar_mass)| fraction * molar_mass)
            .sum::<f64>()
            / mole_fraction_sum;
        molar_cp / molar_mass
    }

    fn combined_heat_transfer(
        &self,
        baseline: f32,
        density: f32,
        air_temperature: f32,
        velocity: [f32; 3],
        convection_axis_world: Option<[f32; 3]>,
        ambient_pressure_pa: f32,
        heat_capacity_ratio: f32,
    ) -> f32 {
        let Some(diameter) = self.forced_convection_diameter_m else {
            return baseline;
        };
        if density <= 0.0 || diameter <= 0.0 {
            return baseline;
        }
        let velocity = velocity.map(f64::from);
        let velocity_squared = velocity.iter().map(|value| value * value).sum::<f64>();
        let speed = if let Some(axis) = convection_axis_world {
            let parallel_speed = velocity
                .iter()
                .zip(axis)
                .map(|(component, axis_component)| component * axis_component as f64)
                .sum::<f64>();
            (velocity_squared - parallel_speed * parallel_speed)
                .max(0.0)
                .sqrt()
        } else {
            velocity_squared.sqrt()
        };

        // Sutherland viscosity and k = mu*cp/Pr for dry air at the film
        // temperature. The Churchill–Chu horizontal-cylinder correlation
        // estimates natural convection; Churchill–Bernstein estimates forced
        // cross-flow. These are equivalent-shape estimates, not a flow solver.
        let film_temperature =
            (0.5 * (self.state.temperature as f64 + air_temperature as f64)).clamp(150.0, 2000.0);
        let viscosity = 1.716e-5 * (film_temperature / 273.15).powf(1.5) * (273.15 + 111.0)
            / (film_temperature + 111.0);
        let prandtl: f64 = 0.71;
        // The NASA9 fits are valid from 200 K; the lower clamp is a small
        // property extrapolation only for unusually cold environments.
        let specific_heat = Self::dry_air_specific_heat_j_per_kg_k(film_temperature);
        let conductivity = viscosity * specific_heat / prandtl;
        let length = diameter as f64;
        let density = density as f64;
        let delta_temperature = (self.state.temperature as f64 - air_temperature as f64).abs();
        let kinematic_viscosity = viscosity / density;
        let thermal_diffusivity = conductivity / (density * specific_heat);
        let rayleigh = (9.80665 * delta_temperature / film_temperature * length.powi(3)
            / (kinematic_viscosity * thermal_diffusivity))
            .clamp(0.0, 1.0e100);
        // Churchill–Chu's horizontal-cylinder fit approaches Nu = 0.36 at
        // low Rayleigh number. Do not impose Nu >= 1: that would overstate
        // the low-buoyancy heat-transfer estimate by nearly threefold.
        let nu_natural = (0.60
            + 0.387 * rayleigh.powf(1.0 / 6.0)
                / (1.0 + (0.559 / prandtl).powf(9.0 / 16.0)).powf(8.0 / 27.0))
        .powi(2);
        let calculated_natural = nu_natural * conductivity / length;
        // Treat the configured value as a lower bound, not an additional
        // independent heat path; that avoids counting natural convection twice.
        let natural = (baseline.max(0.0) as f64).max(calculated_natural);
        let forced = if speed <= 0.0 {
            0.0
        } else {
            let re = density * speed * length / viscosity;
            let peclet = re * prandtl;
            let nu = if peclet <= 0.2 {
                // Nakai–Okazaki low-Péclet limit for cylinder cross-flow.
                1.0 / (0.8237 - peclet.sqrt().ln())
            } else {
                // Churchill–Bernstein applies above Pe = Re*Pr = 0.2.
                let re_sqrt = re.sqrt();
                0.3 + 0.62 * re_sqrt * prandtl.powf(1.0 / 3.0)
                    / (1.0 + (0.4 / prandtl).powf(2.0 / 3.0)).powf(0.25)
                    * (1.0 + (re / 282_000.0).powf(5.0 / 8.0)).powf(4.0 / 5.0)
            };
            nu * conductivity / length
        }
        .clamp(0.0, f32::MAX as f64);
        let continuum = ((natural.powi(3) + forced.powi(3)).cbrt())
            .clamp(0.0, f32::MAX as f64);
        // Kennard free-molecular gas-surface transfer. The continuum and
        // molecular limits act as series resistances, so the result tends to
        // the continuum correlation at ordinary pressure and to a value
        // proportional to pressure as intermolecular collisions disappear.
        let pressure = ambient_pressure_pa.max(0.0) as f64;
        let gas_temperature = (air_temperature as f64).max(1.0);
        let gas_constant = if density > 0.0 {
            pressure / (density as f64 * gas_temperature)
        } else {
            0.0
        };
        let accommodation = self.gas_surface_accommodation.clamp(0.0, 1.0) as f64;
        if pressure <= 0.0 || gas_constant <= 0.0 || accommodation <= 0.0 {
            return 0.0;
        }
        let gamma = (heat_capacity_ratio as f64).clamp(1.01, 5.0 / 3.0);
        let molecular_limit = accommodation * ((gamma + 1.0) / (gamma - 1.0)) * pressure
            * (gas_constant / (8.0 * std::f64::consts::PI * film_temperature)).sqrt();
        if molecular_limit <= 0.0 || !molecular_limit.is_finite() {
            return 0.0;
        }
        (continuum * molecular_limit / (continuum + molecular_limit))
            .clamp(0.0, f32::MAX as f64) as f32
    }
}

impl AlkashEngine {
    /// Set or clear the equivalent cylinder's longitudinal axis in the rigid
    /// body's local coordinates. With an axis set, forced convection uses
    /// only the component of relative airflow perpendicular to that axis.
    /// `None` keeps the legacy estimate based on total relative speed. The
    /// natural-convection correlation still assumes a horizontal cylinder.
    pub fn set_thermal_convection_axis_local(
        &mut self,
        body_id: i32,
        axis_local: Option<[f32; 3]>,
    ) -> Result<(), &'static str> {
        let Some(body) = self.thermal_bodies.iter().find(|body| body.body_id == body_id) else {
            return Err("thermal convection axis requires a registered thermal body");
        };
        if body.forced_convection_diameter_m.is_none() {
            return Err("thermal convection axis requires an equivalent cylinder diameter");
        }
        let Some(axis) = axis_local else {
            self.thermal_convection_axes_local.remove(&body_id);
            return Ok(());
        };
        if !axis.iter().all(|value| value.is_finite()) {
            return Err("thermal convection axis must contain finite values");
        }
        let magnitude = axis
            .iter()
            .map(|value| (*value as f64).powi(2))
            .sum::<f64>()
            .sqrt();
        if magnitude <= 1.0e-12 {
            return Err("thermal convection axis must have nonzero length");
        }
        self.thermal_convection_axes_local.insert(
            body_id,
            axis.map(|value| (value as f64 / magnitude) as f32),
        );
        Ok(())
    }

    /// Explicitly link two registered bodies. The caller computes visibility,
    /// view factor and effective emissivity; nothing is inferred from distance.
    pub fn add_radiative_thermal_link(
        &mut self,
        link: RadiativeThermalLink,
    ) -> Result<(), &'static str> {
        if link.body_a == link.body_b
            || !link.effective_area.is_finite()
            || link.effective_area < 0.0
        {
            return Err(
                "radiative link requires distinct bodies and nonnegative finite effective area",
            );
        }
        if !self
            .physics
            .as_ref()
            .is_some_and(|p| p.supports_thermal_radiation_network())
        {
            return Err("the loaded Inertial DLL does not support radiative networks");
        }
        if !self.thermal_bodies.iter().any(|t| t.body_id == link.body_a)
            || !self.thermal_bodies.iter().any(|t| t.body_id == link.body_b)
        {
            return Err("both radiative bodies must be registered");
        }
        if self.thermal_radiative_links.iter().any(|existing| {
            (existing.body_a == link.body_a && existing.body_b == link.body_b)
                || (existing.body_a == link.body_b && existing.body_b == link.body_a)
        }) {
            return Err("radiative link already exists");
        }
        // Reserve the effective emitting area on both bodies. The same area
        // is removed from their exchange with the background atmosphere.
        for id in [link.body_a, link.body_b] {
            let body = self
                .thermal_bodies
                .iter()
                .find(|body| body.body_id == id)
                .unwrap();
            let capacity = body.thermal_surface_area() as f64 * body.params.emissivity as f64;
            let reserved: f64 = self
                .thermal_radiative_links
                .iter()
                .filter(|existing| existing.body_a == id || existing.body_b == id)
                .map(|existing| existing.effective_area as f64)
                .sum();
            if !capacity.is_finite()
                || capacity < 0.0
                || reserved + link.effective_area as f64 > capacity * (1.0 + 1e-7)
            {
                return Err("radiative links exceed the body's effective emitting area");
            }
        }
        self.thermal_radiative_links.push(link);
        Ok(())
    }

    pub fn remove_radiative_thermal_link(&mut self, body_a: i32, body_b: i32) -> bool {
        let old_count = self.thermal_radiative_links.len();
        self.thermal_radiative_links.retain(|link| {
            !((link.body_a == body_a && link.body_b == body_b)
                || (link.body_a == body_b && link.body_b == body_a))
        });
        self.thermal_radiative_links.len() != old_count
    }

    /// Set the available oxygen in kg, or disable the shared reservoir.
    /// Objects already using it must first be detached before disabling it.
    pub fn set_shared_oxygen_mass(&mut self, mass: Option<f32>) -> Result<(), &'static str> {
        if mass.is_some_and(|m| !m.is_finite() || m < 0.0) {
            return Err("oxygen mass must be finite and nonnegative");
        }
        if mass.is_none() && self.thermal_bodies.iter().any(|b| b.uses_shared_oxygen) {
            return Err("detach shared-oxygen bodies before disabling the reservoir");
        }
        self.shared_oxygen_mass = mass;
        Ok(())
    }

    pub fn shared_oxygen_mass(&self) -> Option<f32> {
        self.shared_oxygen_mass
    }

    /// Queue energy for the next thermal update of a registered body. The
    /// thermal solver applies the resulting average power over that update.
    pub fn queue_thermal_energy_j(&mut self, body_id: i32, energy_j: f64) -> Result<(), &'static str> {
        if !energy_j.is_finite() || energy_j < 0.0 {
            return Err("queued thermal energy must be finite and nonnegative");
        }
        if !self.thermal_bodies.iter().any(|body| body.body_id == body_id) {
            return Err("queued heat needs a registered thermal body");
        }
        if energy_j > 0.0
            && !self
                .physics
                .as_ref()
                .is_some_and(|physics| physics.supports_external_thermal_power())
        {
            return Err("loaded Inertial DLL does not support external thermal power");
        }
        let pending = self.queued_thermal_energy_j.get(&body_id).copied().unwrap_or(0.0);
        let total = pending + energy_j;
        if !total.is_finite() || total > f32::MAX as f64 * 60.0 {
            return Err("queued thermal energy exceeds the supported range");
        }
        self.queued_thermal_energy_j.insert(body_id, total);
        Ok(())
    }

    /// Attach a configured simulation to an existing linked body and entity.
    /// A flame light must have been created separately using `LightPlugin`.
    pub fn register_thermal_body(&mut self, body: ThermalBody) -> Result<(), &'static str> {
        if self.physics.is_none()
            || !self.scene.is_alive(body.entity)
            || !self
                .physics_links
                .iter()
                .any(|&(id, entity)| id == body.body_id && entity == body.entity)
        {
            return Err("thermal body needs an existing linked physics body and entity");
        }
        if !self.physics.as_ref().unwrap().supports_thermal_bodies() {
            return Err("the loaded Inertial DLL does not support thermal bodies");
        }
        if body.uses_shared_oxygen
            && (self.shared_oxygen_mass.is_none()
                || !self.physics.as_ref().unwrap().supports_shared_oxygen())
        {
            return Err("shared oxygen requires a reservoir and an updated Inertial DLL");
        }
        if body.standard_atmosphere && body.atmosphere.is_some() {
            return Err("choose either the standard or custom atmosphere profile");
        }
        if body.contact_conductance > 0.0
            && !self.physics.as_ref().unwrap().supports_heat_exchange()
        {
            return Err("the loaded Inertial DLL does not support heat exchange");
        }
        if body.ablation.is_some() && !self.physics.as_ref().unwrap().supports_ablation() {
            return Err("the loaded Inertial DLL does not support ablation");
        }
        if body.flame_light_id.is_some() && self.lights.is_none() {
            return Err("flame light needs the FirstFires plugin");
        }
        if body.flame_light_id.is_some() && !self.lights.as_ref().unwrap().supports_flame_light() {
            return Err("the loaded FirstFires DLL does not support flame lights");
        }
        if !body.oxygen_supply_per_second.is_finite()
            || body.oxygen_supply_per_second < 0.0
            || !body.oxygen_mass_fraction.is_finite()
            || !(0.0..=1.0).contains(&body.oxygen_mass_fraction)
            || !body.contact_conductance.is_finite()
            || body.contact_conductance < 0.0
        {
            return Err("oxygen fraction must be in [0, 1], and oxygen supply and contact conductance must be finite and nonnegative");
        }
        if body.extinction_temperature.is_some_and(|temperature| {
            !temperature.is_finite()
                || temperature < 1.0
                || temperature >= body.params.ignition_temperature
        }) {
            return Err("flame extinction temperature must be finite, at least 1 K, and below ignition temperature");
        }
        if body
            .combustion_activation_energy_j_per_mol
            .is_some_and(|energy| !energy.is_finite() || energy < 0.0)
        {
            return Err("combustion activation energy must be finite and nonnegative");
        }
        if body
            .thermal_surface_area_m2
            .is_some_and(|area| !area.is_finite() || area < 0.0)
        {
            return Err("thermal surface area must be finite and nonnegative");
        }
        if body
            .forced_convection_diameter_m
            .is_some_and(|diameter| !diameter.is_finite() || diameter <= 0.0)
        {
            return Err("forced-convection diameter must be finite and positive");
        }
        if !body.gas_surface_accommodation.is_finite()
            || !(0.0..=1.0).contains(&body.gas_surface_accommodation)
        {
            return Err("gas-surface accommodation must be finite and in [0, 1]");
        }
        if self.thermal_bodies.iter().any(|other| {
            other.body_id == body.body_id
                || (body.flame_light_id.is_some() && other.flame_light_id == body.flame_light_id)
        }) {
            return Err("body or flame light already belongs to a thermal component");
        }
        if !body.flame_color.iter().all(|v| v.is_finite() && *v >= 0.0)
            || !body.flame_intensity_per_watt.is_finite()
            || body.flame_intensity_per_watt < 0.0
            || !body.flame_range.is_finite()
            || body.flame_range < 0.0
        {
            return Err("flame color, range and scale must be finite and nonnegative");
        }
        // A zero-duration step validates the material, body handle and mass
        // without advancing the simulation or accumulating a drag force.
        let mut probe = body.state;
        let physics = self.physics.as_mut().unwrap();
        let altitude = physics.get_body(body.body_id).position[1];
        let (density, temperature) = if body.standard_atmosphere {
            let sample = physics.sample_standard_atmosphere(altitude)?;
            (sample.density, sample.temperature)
        } else if let Some(profile) = &body.atmosphere {
            (
                physics.sample_atmosphere(profile, altitude)?,
                profile.temperature,
            )
        } else {
            (body.air_density, body.air_temperature)
        };
        let env = ThermalEnvironment {
            air_density: density,
            air_temperature: temperature,
            oxygen_available: 0.0,
            relative_velocity: [0.0; 3],
        };
        let radiative_temperature = if body.standard_atmosphere && density == 0.0 {
            2.725
        } else {
            temperature
        };
        physics.step_thermal_body_with_radiative_ambient(
            body.body_id,
            &mut probe,
            &body.params,
            &env,
            radiative_temperature,
            body.thermal_surface_area(),
            body.ablation.as_ref(),
            0.0,
        )?;
        if !body.wind_velocity.iter().all(|v| v.is_finite()) {
            return Err("wind velocity must be finite");
        }
        self.thermal_bodies.push(body);
        Ok(())
    }

    /// Detach the thermal component and release its owned flame light. The
    /// rigid body and scene entity remain under the caller's control.
    pub fn unregister_thermal_body(&mut self, body_id: i32) -> bool {
        let Some(index) = self
            .thermal_bodies
            .iter()
            .position(|body| body.body_id == body_id)
        else {
            return false;
        };
        let body = self.thermal_bodies.swap_remove(index);
        self.queued_thermal_energy_j.remove(&body_id);
        self.thermal_convection_axes_local.remove(&body_id);
        self.thermal_radiative_background_k.remove(&body_id);
        self.thermal_radiative_links
            .retain(|link| link.body_a != body_id && link.body_b != body_id);
        self.reactive_heat_cells
            .retain(|cell| cell.body_id != body_id);
        self.reactive_cell_kinetic_orders.remove(&body_id);
        self.reactive_cell_vent_masks.remove(&body_id);
        self.reactive_cell_air_flows_m3_s.remove(&body_id);
        self.thermal_flame_spectrum_bodies.remove(&body_id);
        self.reactive_cell_links
            .retain(|link| link.body_a != body_id && link.body_b != body_id);
        if let (Some(lights), Some(id)) = (&mut self.lights, body.flame_light_id) {
            lights.remove_light(id);
        }
        true
    }

    /// Set the effective temperature of the surroundings exchanging gray-body
    /// radiation with a registered body. Convection still uses air temperature.
    /// `None` restores the default (air temperature; the built-in atmosphere
    /// uses 2.725 K when its density reaches zero).
    pub fn set_thermal_radiative_background_temperature(
        &mut self,
        body_id: i32,
        temperature_k: Option<f32>,
    ) -> Result<(), &'static str> {
        if !self.thermal_bodies.iter().any(|body| body.body_id == body_id) {
            return Err("radiative background needs a registered thermal body");
        }
        if temperature_k.is_some_and(|temperature| !temperature.is_finite() || temperature < 1.0) {
            return Err("radiative background temperature must be finite and at least 1 K");
        }
        if let Some(temperature) = temperature_k {
            self.thermal_radiative_background_k.insert(body_id, temperature);
        } else {
            self.thermal_radiative_background_k.remove(&body_id);
        }
        Ok(())
    }

    /// Retrieve and clear events for bodies completely consumed by ablation.
    /// Active bodies expose the latest ablation result through `last_ablation`.
    pub fn take_thermal_ablation_events(&mut self) -> Vec<ThermalAblationEvent> {
        std::mem::take(&mut self.thermal_ablation_events)
    }

    /// Use a temperature-derived Planck/CIE tint for a registered flame light.
    /// The reactive gas-cell temperature is used when available; otherwise
    /// the thermal body's temperature is the fallback.
    pub fn set_thermal_flame_color_from_temperature(
        &mut self,
        body_id: i32,
        enabled: bool,
    ) -> Result<(), &'static str> {
        let Some(body) = self
            .thermal_bodies
            .iter()
            .find(|body| body.body_id == body_id)
        else {
            return Err("thermal flame color needs a registered thermal body");
        };
        if enabled && body.flame_light_id.is_none() {
            return Err("temperature-derived flame color needs a registered flame light");
        }
        if enabled {
            self.thermal_flame_spectrum_bodies.insert(body_id);
        } else {
            self.thermal_flame_spectrum_bodies.remove(&body_id);
        }
        Ok(())
    }

    /// Attach a chemistry cell to an existing thermal scene body. A body may
    /// have only one well-mixed cell so the coupling order cannot bias its
    /// temperature when several cells are stepped sequentially.
    pub fn register_reactive_heat_cell(
        &mut self,
        mut cell: ReactiveHeatCell,
    ) -> Result<(), &'static str> {
        let Some(body) = self
            .thermal_bodies
            .iter()
            .find(|body| body.body_id == cell.body_id)
        else {
            return Err("reactive heat cell needs a registered thermal body");
        };
        if self
            .reactive_heat_cells
            .iter()
            .any(|existing| existing.body_id == cell.body_id)
        {
            return Err("thermal body already has a reactive chemistry cell");
        }
        if !cell.conductance.is_finite()
            || cell.conductance < 0.0
            || !cell.condensed_water_moles.is_finite()
            || cell.condensed_water_moles < 0.0
            || (cell.condensed_water_moles > 0.0 && !cell.dynamic_species_heat_capacity)
            || !body.params.heat_capacity.is_finite()
            || body.params.heat_capacity <= 0.0
        {
            return Err("reactive heat-transfer parameters must be finite and nonnegative");
        }
        if !cell.oxygen_supply_per_second.is_finite() || cell.oxygen_supply_per_second < 0.0 {
            return Err("reactive-cell oxygen feed must be finite and nonnegative");
        }
        if cell
            .species_molar_heat_capacity_j_per_mol_k
            .iter()
            .any(|cp| !cp.is_finite() || *cp < 0.0)
        {
            return Err("reactive species heat capacities must be finite and nonnegative");
        }
        if cell.species_thermo_nasa9.iter().flatten().any(|thermo| {
            !thermo.is_valid()
                || thermo
                    .cv(cell.state.temperature as f64)
                    .map_or(true, |cv| cv <= 0.0)
        }) || (!cell.dynamic_species_heat_capacity
            && cell.species_thermo_nasa9.iter().any(Option::is_some))
        {
            return Err("NASA species thermochemistry must be valid at the initial temperature and requires dynamic species heat capacity");
        }
        if cell.dynamic_species_heat_capacity {
            let Some(first) = cell.reactions.first() else {
                return Err("dynamic species heat capacity requires at least one reaction");
            };
            if !(1..=8).contains(&first.species_count) {
                return Err(
                    "dynamic species heat capacity requires a valid reaction species count",
                );
            }
            let species_count = first.species_count as usize;
            if cell.condensed_water_moles > 0.0
                && !(0..species_count).any(|index| {
                    (first.molar_mass[index] - 0.018_015).abs() <= 3.6e-5
                        && cell.composition.atoms[index * 4] == 0.0
                        && (cell.composition.atoms[index * 4 + 1] - 2.0).abs() <= 1.0e-5
                        && (cell.composition.atoms[index * 4 + 2] - 1.0).abs() <= 1.0e-5
                        && cell.composition.atoms[index * 4 + 3] == 0.0
                })
            {
                return Err("initial liquid-water inventory requires an H2O gas species");
            }
            let wall_capacity = first.heat_capacity as f64;
            if !wall_capacity.is_finite()
                || wall_capacity < 0.0
                || cell.reactions.iter().any(|reaction| {
                    !reaction.heat_capacity.is_finite()
                        || (reaction.heat_capacity as f64 - wall_capacity).abs()
                            > wall_capacity.abs().max(1.0) * 1.0e-6
                })
                || (0..species_count).any(|index| {
                    reactive_species_cv(&cell, index, cell.state.temperature as f64) <= 0.0
                })
                || !reactive_cell_heat_capacity(&cell, &cell.state).is_finite()
                || reactive_cell_heat_capacity(&cell, &cell.state) <= 0.0
                || reactive_cell_heat_capacity(&cell, &cell.state) > f32::MAX as f64
            {
                return Err("dynamic species heat capacity requires matching nonnegative wall capacities, positive molar capacities for every reaction species and a positive finite total capacity");
            }
        }
        if cell.uses_shared_oxygen && cell.oxygen_supply_per_second == 0.0 {
            return Err("shared reactive-cell oxygen requires a positive feed rate");
        }
        if cell.uses_shared_oxygen
            && (self.shared_oxygen_mass.is_none()
                || !self.physics.as_ref().unwrap().supports_shared_oxygen())
        {
            return Err(
                "shared reactive-cell oxygen requires a reservoir and an updated Inertial DLL",
            );
        }
        if let Some(index) = cell.oxygen_species_index {
            if index >= 8
                || cell.reactions.is_empty()
                || cell.reactions.iter().any(|r| {
                    index >= r.species_count.max(0) as usize
                        || (r.molar_mass[index] - 0.031_998).abs() > 3.2e-5
                })
            {
                return Err("atmospheric feed must target the O2 species (0.031998 kg/mol) in every reaction");
            }
            if cell.oxygen_supply_per_second > 0.0
                && reactive_species_cv(&cell, index, cell.state.temperature as f64) <= 0.0
            {
                return Err("atmospheric O2 feed requires a positive O2 molar heat capacity");
            }
            if let Some(nitrogen_index) = cell.nitrogen_species_index {
                if cell.uses_shared_oxygen
                    || nitrogen_index >= 8
                    || nitrogen_index >= cell.reactions[0].species_count as usize
                    || nitrogen_index == index
                    || cell
                        .reactions
                        .iter()
                        .any(|r| (r.molar_mass[nitrogen_index] - 0.028_014).abs() > 2.8e-5)
                    || cell.composition.element_count < 4
                    || (cell.composition.atoms[nitrogen_index * 4 + 3] - 2.0).abs() > 1.0e-6
                    || cell.composition.atoms[nitrogen_index * 4] != 0.0
                    || cell.composition.atoms[nitrogen_index * 4 + 1] != 0.0
                    || cell.composition.atoms[nitrogen_index * 4 + 2] != 0.0
                    || !cell.nitrogen_to_oxygen_mass_ratio.is_finite()
                    || cell.nitrogen_to_oxygen_mass_ratio <= 0.0
                {
                    return Err("atmospheric N2 feed needs a separate pure N2 species, a positive mixture ratio, and local atmosphere supply");
                }
                if cell.oxygen_supply_per_second > 0.0
                    && reactive_species_cv(&cell, nitrogen_index, cell.state.temperature as f64)
                        <= 0.0
                {
                    return Err("atmospheric N2 feed requires a positive N2 molar heat capacity");
                }
            } else if cell.nitrogen_to_oxygen_mass_ratio != 0.0 {
                return Err("N2/O2 feed ratio requires an atmospheric N2 species index");
            }
        } else if cell.oxygen_supply_per_second > 0.0 || cell.uses_shared_oxygen {
            return Err("reactive-cell oxygen feed requires an O2 species index");
        } else if cell.nitrogen_species_index.is_some() || cell.nitrogen_to_oxygen_mass_ratio != 0.0
        {
            return Err("atmospheric N2 feed requires an O2 species index");
        }
        if !cell.argon_to_oxygen_mass_ratio.is_finite() || cell.argon_to_oxygen_mass_ratio < 0.0 {
            return Err("atmospheric Ar/O2 mass ratio must be finite and nonnegative");
        }
        if let Some(argon_index) = cell.argon_species_index {
            let species_count = cell
                .reactions
                .first()
                .map_or(0, |reaction| reaction.species_count.clamp(0, 8) as usize);
            let is_inert_argon = argon_index < species_count
                && cell.oxygen_species_index != Some(argon_index)
                && cell.nitrogen_species_index != Some(argon_index)
                && cell.reactions.iter().all(|reaction| {
                    (reaction.molar_mass[argon_index] - 0.039_948).abs() <= 4.0e-5
                        && reaction.reactants[argon_index] == 0.0
                        && reaction.products[argon_index] == 0.0
                })
                && cell.composition.atoms[argon_index * 4..argon_index * 4 + 4]
                    .iter()
                    .all(|count| *count == 0.0);
            if cell.uses_shared_oxygen
                || cell.oxygen_species_index.is_none()
                || cell.nitrogen_species_index.is_none()
                || !is_inert_argon
                || cell.argon_to_oxygen_mass_ratio <= 0.0
            {
                return Err("atmospheric Ar feed needs a distinct inert Ar species, local O2/N2 feed, and a positive Ar/O2 mass ratio");
            }
            if cell.oxygen_supply_per_second > 0.0
                && reactive_species_cv(&cell, argon_index, cell.state.temperature as f64) <= 0.0
            {
                return Err("atmospheric Ar feed requires a positive argon molar heat capacity");
            }
        } else if cell.argon_to_oxygen_mass_ratio != 0.0 {
            return Err("Ar/O2 mass ratio requires an atmospheric argon species index");
        }
        let physics = self
            .physics
            .as_ref()
            .ok_or("Inertial plugin is not loaded")?;
        if let Some(source) = cell.liquid_vapor_source {
            validate_liquid_vapor_source(&cell, source, physics)?;
        }
        let mut probe = cell.state;
        let mut probe_reactions = cell.reactions.clone();
        if cell.dynamic_species_heat_capacity {
            let capacity = reactive_cell_heat_capacity(&cell, &probe) as f32;
            for reaction in &mut probe_reactions {
                reaction.heat_capacity = capacity;
            }
        }
        match physics.step_reaction_network_adaptive(
            &mut probe,
            &probe_reactions,
            &cell.composition,
            0.0,
            &cell.solver,
        ) {
            Ok(_) => {}
            Err(ReactionSolveError::Unavailable) => {
                return Err("loaded Inertial DLL does not support adaptive chemistry")
            }
            Err(ReactionSolveError::Rejected(_)) => {
                return Err("reactive cell failed chemistry validation")
            }
        }
        cell.enabled = true;
        cell.last_outputs = vec![ReactionOutput::default(); cell.reactions.len()];
        cell.last_stats = ReactionSolveStats::default();
        cell.last_vapor_transfer = None;
        cell.last_mass_transfer_estimate = None;
        self.reactive_heat_cells.push(cell);
        Ok(())
    }

    /// Attach or remove an automatically stepped liquid-vapour source on an
    /// already registered reaction cell. Liquid inventory is the parent
    /// ThermalBody's `fuel_mass`; the selected gas species must have matching
    /// molar mass and heat-capacity data.
    pub fn set_reactive_cell_liquid_vapor_source(
        &mut self,
        body_id: i32,
        source: Option<ReactiveCellLiquidVaporSource>,
    ) -> Result<(), &'static str> {
        let physics = self.physics.as_ref().ok_or("Inertial plugin is not loaded")?;
        let Some(cell) = self
            .reactive_heat_cells
            .iter_mut()
            .find(|cell| cell.body_id == body_id && cell.enabled)
        else {
            return Err("liquid-vapour source needs a registered reactive heat cell");
        };
        if let Some(source) = source {
            validate_liquid_vapor_source(cell, source, physics)?;
        }
        cell.liquid_vapor_source = source;
        cell.last_vapor_transfer = None;
        cell.last_mass_transfer_estimate = None;
        Ok(())
    }

    /// Assign empirical concentration orders without changing stoichiometry.
    /// One eight-species row is required for every reaction. Orders must be
    /// finite, nonnegative, and zero for species that are not reactants.
    pub fn set_reactive_cell_kinetic_orders(
        &mut self,
        body_id: i32,
        orders: Vec<[f32; 8]>,
    ) -> Result<(), &'static str> {
        let Some(cell) = self
            .reactive_heat_cells
            .iter()
            .find(|cell| cell.body_id == body_id && cell.enabled)
        else {
            return Err("kinetic orders need a registered reactive heat cell");
        };
        if orders.len() != cell.reactions.len()
            || orders.iter().zip(&cell.reactions).any(|(row, reaction)| {
                row.iter().enumerate().any(|(species, order)| {
                    !order.is_finite()
                        || *order < 0.0
                        || (species >= reaction.species_count.max(0) as usize && *order != 0.0)
                        || (*order > 0.0 && reaction.reactants[species] <= 0.0)
                })
            })
        {
            return Err("kinetic orders must match the reaction set and active reactants");
        }
        self.reactive_cell_kinetic_orders.insert(body_id, orders);
        Ok(())
    }

    /// Enable an ideal well-mixed exhaust for an atmosphere-fed reactive cell.
    /// Bits identify gas-phase species that may leave; solids and condensed
    /// fuels must be omitted. A zero mask disables venting. Incoming O2/N2/Ar
    /// feed sets the through-flow; exhaust removes a CSTR-mixed fraction of
    /// the gas inventory and carries sensible enthalpy at Cp.
    pub fn set_reactive_cell_vent_species_mask(
        &mut self,
        body_id: i32,
        gas_species_mask: u8,
    ) -> Result<(), &'static str> {
        let Some(cell) = self
            .reactive_heat_cells
            .iter()
            .find(|cell| cell.body_id == body_id && cell.enabled)
        else {
            return Err("gas venting needs a registered reactive heat cell");
        };
        if gas_species_mask == 0 {
            self.reactive_cell_vent_masks.remove(&body_id);
            return Ok(());
        }
        let Some(oxygen_index) = cell.oxygen_species_index else {
            return Err("gas venting needs atmospheric O2 feed");
        };
        let Some(nitrogen_index) = cell.nitrogen_species_index else {
            return Err("gas venting needs an atmospheric N2 species");
        };
        if oxygen_index >= 8 || nitrogen_index >= 8 || oxygen_index == nitrogen_index {
            return Err("gas venting species indices are invalid");
        }
        let species_count = cell
            .reactions
            .first()
            .map_or(0, |r| r.species_count.clamp(0, 8) as usize);
        let argon_index = cell.argon_species_index;
        let required_mask = (1u8 << oxygen_index)
            | (1u8 << nitrogen_index)
            | argon_index.map_or(0, |index| 1u8 << index);
        if !cell.dynamic_species_heat_capacity
            || cell.uses_shared_oxygen
            || cell.oxygen_supply_per_second <= 0.0
            || species_count == 0
            || oxygen_index >= species_count
            || nitrogen_index >= species_count
            || (species_count..8).any(|index| gas_species_mask & (1u8 << index) != 0)
            || gas_species_mask & required_mask != required_mask
            || (0..species_count).any(|index| {
                gas_species_mask & (1u8 << index) != 0
                    && reactive_species_cv(cell, index, cell.state.temperature as f64) <= 0.0
            })
        {
            return Err("gas venting needs dynamic heat capacity, atmospheric O2/N2 feed, and positive heat capacities for every vented gas species");
        }
        self.reactive_cell_vent_masks
            .insert(body_id, gas_species_mask);
        Ok(())
    }

    /// Set a continuous local-air exchange rate for a reactive cell. The rate
    /// is ambient cubic metres per second; O2, N2, and configured Ar are supplied at the
    /// body's sampled atmospheric pressure and temperature, then a well-mixed
    /// exhaust removes gas species selected by `gas_species_mask`.
    /// Set both `air_volume_flow_m3_s` and the mask to zero to disable it.
    pub fn set_reactive_cell_air_flow(
        &mut self,
        body_id: i32,
        air_volume_flow_m3_s: f32,
        gas_species_mask: u8,
    ) -> Result<(), &'static str> {
        let Some(cell) = self
            .reactive_heat_cells
            .iter()
            .find(|cell| cell.body_id == body_id && cell.enabled)
        else {
            return Err("air flow needs a registered reactive heat cell");
        };
        if !air_volume_flow_m3_s.is_finite() || air_volume_flow_m3_s < 0.0 {
            return Err("air volume flow must be finite and nonnegative");
        }
        if air_volume_flow_m3_s == 0.0 && gas_species_mask == 0 {
            self.reactive_cell_air_flows_m3_s.remove(&body_id);
            self.reactive_cell_vent_masks.remove(&body_id);
            return Ok(());
        }
        let Some(oxygen_index) = cell.oxygen_species_index else {
            return Err("air flow needs an O2 species slot");
        };
        let Some(nitrogen_index) = cell.nitrogen_species_index else {
            return Err("air flow needs a separate N2 species slot");
        };
        let argon_index = cell.argon_species_index;
        if air_volume_flow_m3_s <= 0.0
            || gas_species_mask == 0
            || oxygen_index >= 8
            || nitrogen_index >= 8
            || oxygen_index == nitrogen_index
            || argon_index
                .is_some_and(|index| index >= 8 || index == oxygen_index || index == nitrogen_index)
        {
            return Err("air flow and gas vent mask must use distinct valid O2/N2/Ar slots");
        }
        let species_count = cell
            .reactions
            .first()
            .map_or(0, |r| r.species_count.clamp(0, 8) as usize);
        let required_mask = (1u8 << oxygen_index)
            | (1u8 << nitrogen_index)
            | argon_index.map_or(0, |index| 1u8 << index);
        let body_oxygen_mass_fraction = self
            .thermal_bodies
            .iter()
            .find(|body| body.body_id == body_id)
            .map(|body| body.oxygen_mass_fraction)
            .unwrap_or(0.0);
        if !cell.dynamic_species_heat_capacity
            || cell.uses_shared_oxygen
            || cell.oxygen_supply_per_second != 0.0
            || !cell.nitrogen_to_oxygen_mass_ratio.is_finite()
            || cell.nitrogen_to_oxygen_mass_ratio <= 0.0
            || body_oxygen_mass_fraction
                * (1.0 + cell.nitrogen_to_oxygen_mass_ratio + cell.argon_to_oxygen_mass_ratio)
                > 1.000_001
            || oxygen_index >= species_count
            || nitrogen_index >= species_count
            || argon_index.is_some_and(|index| index >= species_count)
            || gas_species_mask & required_mask != required_mask
            || (species_count..8).any(|index| gas_species_mask & (1u8 << index) != 0)
            || (0..species_count).any(|index| {
                gas_species_mask & (1u8 << index) != 0
                    && reactive_species_cv(&cell, index, cell.state.temperature as f64) <= 0.0
            })
            || reactive_species_cv(&cell, oxygen_index, cell.state.temperature as f64) <= 0.0
            || reactive_species_cv(&cell, nitrogen_index, cell.state.temperature as f64) <= 0.0
            || argon_index.is_some_and(|index| {
                reactive_species_cv(&cell, index, cell.state.temperature as f64) <= 0.0
            })
        {
            return Err("air flow needs dynamic heat capacity, balanced local O2/N2/Ar input, and positive heat capacities for the input and vented gas species");
        }
        self.reactive_cell_vent_masks
            .insert(body_id, gas_species_mask);
        self.reactive_cell_air_flows_m3_s
            .insert(body_id, air_volume_flow_m3_s);
        Ok(())
    }

    /// Couple two reactive cells by Fick diffusion, optional pressure-driven
    /// Darcy flow and sensible heat exchange. The cells must use the same
    /// species order and O2 source.
    pub fn add_reactive_cell_link(&mut self, link: ReactiveCellLink) -> Result<(), &'static str> {
        if link.body_a == link.body_b
            || link
                .species_conductance_m3_s
                .iter()
                .any(|rate| !rate.is_finite() || *rate < 0.0)
            || !link.darcy_conductance_m3_s_pa.is_finite()
            || link.darcy_conductance_m3_s_pa < 0.0
            || !link.heat_conductance.is_finite()
            || link.heat_conductance < 0.0
        {
            return Err(
                "reactive-cell link needs distinct cells and nonnegative transfer coefficients",
            );
        }
        let Some(a) = self
            .reactive_heat_cells
            .iter()
            .find(|cell| cell.body_id == link.body_a && cell.enabled)
        else {
            return Err("first reactive cell is not registered and enabled");
        };
        let Some(b) = self
            .reactive_heat_cells
            .iter()
            .find(|cell| cell.body_id == link.body_b && cell.enabled)
        else {
            return Err("second reactive cell is not registered and enabled");
        };
        let pa = &a.reactions[0];
        let pb = &b.reactions[0];
        let species_count = pa.species_count as usize;
        if link.species_conductance_m3_s[..species_count]
            .iter()
            .all(|rate| *rate == 0.0)
            && link.heat_conductance == 0.0
        {
            return Err("reactive-cell link needs at least one nonzero transfer coefficient");
        }
        if link.species_conductance_m3_s[species_count..]
            .iter()
            .any(|rate| *rate != 0.0)
        {
            return Err("species transfer coefficients must match the active species slots");
        }
        if pa.species_count != pb.species_count
            || pa.molar_mass[..species_count]
                .iter()
                .zip(&pb.molar_mass[..species_count])
                .any(|(ma, mb)| (ma - mb).abs() > 1.0e-6 * ma.abs().max(mb.abs()).max(1.0e-9))
            || a.composition.element_count != b.composition.element_count
            || a.composition.atoms[..species_count * 4]
                .iter()
                .zip(&b.composition.atoms[..species_count * 4])
                .any(|(aa, ab)| (aa - ab).abs() > 1.0e-6)
            || a.species_molar_heat_capacity_j_per_mol_k[..species_count]
                .iter()
                .zip(&b.species_molar_heat_capacity_j_per_mol_k[..species_count])
                .any(|(cpa, cpb)| (cpa - cpb).abs() > 1.0e-6 * cpa.abs().max(cpb.abs()).max(1.0e-9))
            || a.species_thermo_nasa9[..species_count] != b.species_thermo_nasa9[..species_count]
            || a.oxygen_species_index != b.oxygen_species_index
            || a.nitrogen_species_index != b.nitrogen_species_index
            || (a.nitrogen_to_oxygen_mass_ratio - b.nitrogen_to_oxygen_mass_ratio).abs() > 1.0e-6
            || a.argon_species_index != b.argon_species_index
            || (a.argon_to_oxygen_mass_ratio - b.argon_to_oxygen_mass_ratio).abs() > 1.0e-6
            || a.uses_shared_oxygen != b.uses_shared_oxygen
            || a.dynamic_species_heat_capacity != b.dynamic_species_heat_capacity
        {
            return Err(
                "linked reactive cells must have matching species, composition and oxygen source",
            );
        }
        if (0..species_count).any(|species| {
            link.species_conductance_m3_s[species] > 0.0
                && reactive_species_cv(a, species, a.state.temperature as f64) <= 0.0
        }) {
            return Err("diffusing species require a positive molar heat capacity");
        }
        if self.reactive_cell_links.iter().any(|existing| {
            (existing.body_a == link.body_a && existing.body_b == link.body_b)
                || (existing.body_a == link.body_b && existing.body_b == link.body_a)
        }) {
            return Err("reactive-cell link already exists");
        }
        self.reactive_cell_links.push(link);
        Ok(())
    }

    pub fn remove_reactive_cell_link(&mut self, body_a: i32, body_b: i32) -> bool {
        let old_len = self.reactive_cell_links.len();
        self.reactive_cell_links.retain(|link| {
            !((link.body_a == body_a && link.body_b == body_b)
                || (link.body_a == body_b && link.body_b == body_a))
        });
        self.reactive_cell_links.len() != old_len
    }

    /// Move modeled tailpipe gases into a selected finite-volume gas cell.
    /// Soot and unburned fuel remain in the world parcel. CHON species match
    /// their elemental rows; other gases can use an all-zero passive row if
    /// every cell reaction leaves them unchanged. Unmatched gases stay in the
    /// plume. Dynamic species heat capacity conserves the incoming sensible
    /// enthalpy carried by the flowing gas.
    pub fn transfer_exhaust_gases_to_reactive_cell(
        &mut self,
        parcel_index: usize,
        body_id: i32,
    ) -> Result<(), &'static str> {
        let parcel = self
            .exhaust
            .parcels()
            .nth(parcel_index)
            .copied()
            .ok_or("exhaust parcel index does not exist")?;
        if parcel.gas.mass_kg() <= 0.0 {
            return Ok(());
        }
        let (cell_index, next_state, transferred) =
            self.plan_exhaust_gas_transfer(parcel.gas, parcel.temperature_k, body_id)?;
        self.exhaust
            .consume_selected_gases_at(parcel_index, transferred)
            .ok_or("exhaust parcel disappeared during gas-cell transfer")?;
        self.reactive_heat_cells[cell_index].state = next_state;
        Ok(())
    }

    /// Transfer modeled gases from the coarse spatial plume grid into a
    /// selected porous/material gas cell. The caller supplies the archived
    /// gas temperature; accepted gas and sensible energy are removed together.
    pub fn transfer_background_gases_to_reactive_cell(
        &mut self,
        position_m: [f32; 3],
        body_id: i32,
        source_temperature_k: f32,
    ) -> Result<(), &'static str> {
        let inventory = self.exhaust.background_cell_at(position_m)
            .ok_or("background exhaust cell does not exist at this position")?;
        if inventory.gas.mass_kg() <= 0.0 {
            return Ok(());
        }
        let (cell_index, next_state, transferred) = self.plan_exhaust_gas_transfer(
            inventory.gas, source_temperature_k, body_id,
        )?;
        self.exhaust.consume_background_gases_at(position_m, transferred)
            .ok_or("background exhaust changed during material-cell transfer")?;
        self.reactive_heat_cells[cell_index].state = next_state;
        Ok(())
    }

    fn plan_exhaust_gas_transfer(
        &self,
        gas: ExhaustGasMoles,
        source_temperature_k: f32,
        body_id: i32,
    ) -> Result<(usize, ReactionState, ExhaustGasMoles), &'static str> {
        let species = [
            (gas.carbon_dioxide, 0.044_009, [1.0, 0.0, 2.0, 0.0]),
            (gas.water_vapor, 0.018_015, [0.0, 2.0, 1.0, 0.0]),
            (gas.hydrogen, 0.002_016, [0.0, 2.0, 0.0, 0.0]),
            (gas.oxygen, 0.031_998, [0.0, 0.0, 2.0, 0.0]),
            (gas.nitrogen, 0.028_014, [0.0, 0.0, 0.0, 2.0]),
            (gas.nitric_oxide, 0.030_006, [0.0, 0.0, 1.0, 1.0]),
            (gas.nitrogen_dioxide, 0.046_005, [0.0, 0.0, 2.0, 1.0]),
            (gas.carbon_monoxide, 0.028_010, [1.0, 0.0, 1.0, 0.0]),
            // Passive species use a zero element row. Inertial permits this
            // only when every reaction leaves that species unchanged.
            (gas.argon, 0.039_948, [0.0, 0.0, 0.0, 0.0]),
            (gas.sulfur_dioxide, 0.064_058, [0.0, 0.0, 0.0, 0.0]),
            (gas.hydrogen_fluoride, 0.020_006, [0.0, 0.0, 0.0, 0.0]),
            (gas.hydrogen_chloride, 0.036_458, [0.0, 0.0, 0.0, 0.0]),
            (gas.hydrogen_bromide, 0.080_912, [0.0, 0.0, 0.0, 0.0]),
            (gas.hydrogen_iodide, 0.127_908, [0.0, 0.0, 0.0, 0.0]),
            (gas.fluorine, 0.037_996, [0.0, 0.0, 0.0, 0.0]),
            (gas.chlorine, 0.070_90, [0.0, 0.0, 0.0, 0.0]),
            (gas.bromine, 0.159_808, [0.0, 0.0, 0.0, 0.0]),
            (gas.iodine, 0.253_800, [0.0, 0.0, 0.0, 0.0]),
        ];
        if species.iter().any(|(moles, _, _)| !moles.is_finite() || *moles < 0.0)
            || !source_temperature_k.is_finite()
            || source_temperature_k <= 0.0
        {
            return Err("exhaust parcel contains an invalid species or temperature");
        }
        let cell_index = self
            .reactive_heat_cells
            .iter()
            .position(|cell| cell.body_id == body_id && cell.enabled)
            .ok_or("destination reactive gas cell is missing or disabled")?;
        let cell = &self.reactive_heat_cells[cell_index];
        let Some(reaction) = cell.reactions.first() else {
            return Err("destination gas cell has no reaction species list");
        };
        if !cell.dynamic_species_heat_capacity {
            return Err("destination gas cell needs dynamic species heat capacity to conserve exhaust energy");
        }
        let species_count = reaction.species_count as usize;
        if !(1..=8).contains(&species_count) || cell.state.temperature <= 0.0 {
            return Err("destination gas cell has an invalid species list or temperature");
        }

        let mut next_state = cell.state;
        let initial_energy = reactive_cell_sensible_energy(cell, &cell.state);
        let mut incoming_energy = 0.0;
        let mut transferred = ExhaustGasMoles::default();
        for (species_index, (moles, molar_mass, atoms)) in species.into_iter().enumerate() {
            if moles <= 0.0 {
                continue;
            }
            let slot = (0..species_count).find(|&index| {
                let mass_matches = (f64::from(reaction.molar_mass[index]) - molar_mass).abs()
                    <= molar_mass * 2.0e-4;
                let atoms_match = if atoms.iter().all(|count| *count == 0.0) {
                    let row_is_passive = (0..4).all(|element| {
                        cell.composition.atoms[index * 4 + element] == 0.0
                    });
                    let unchanged_by_reactions = cell.reactions.iter().all(|reaction| {
                        reaction.reactants[index] == reaction.products[index]
                    });
                    row_is_passive && unchanged_by_reactions
                } else {
                    (0..4).all(|element| {
                        let actual = f64::from(cell.composition.atoms[index * 4 + element]);
                        (actual - atoms[element]).abs() <= 2.0e-4
                    })
                };
                mass_matches && atoms_match
            });
            let Some(slot) = slot else {
                // This cell can still accept the species it models; the
                // remaining gases stay in the world plume for later mixing.
                continue;
            };
            if reactive_species_cv(cell, slot, f64::from(source_temperature_k)) <= 0.0 {
                return Err("destination gas cell needs positive heat capacity for incoming gas");
            }
            let updated_moles = f64::from(next_state.moles[slot]) + moles;
            if !updated_moles.is_finite() || updated_moles > f64::from(f32::MAX) {
                return Err("exhaust transfer exceeds the gas cell's supported amount");
            }
            // Gas entering a finite-volume control volume carries flow
            // enthalpy (u + pV), not only its stored internal energy.
            let species_energy = reactive_species_sensible_h(
                cell,
                slot,
                f64::from(source_temperature_k),
            );
            if !species_energy.is_finite() {
                return Err("exhaust species thermochemistry is invalid at the parcel temperature");
            }
            next_state.moles[slot] = updated_moles as f32;
            incoming_energy += moles * species_energy;
            match species_index {
                0 => transferred.carbon_dioxide = moles,
                1 => transferred.water_vapor = moles,
                2 => transferred.hydrogen = moles,
                3 => transferred.oxygen = moles,
                4 => transferred.nitrogen = moles,
                5 => transferred.nitric_oxide = moles,
                6 => transferred.nitrogen_dioxide = moles,
                7 => transferred.carbon_monoxide = moles,
                8 => transferred.argon = moles,
                9 => transferred.sulfur_dioxide = moles,
                10 => transferred.hydrogen_fluoride = moles,
                11 => transferred.hydrogen_chloride = moles,
                12 => transferred.hydrogen_bromide = moles,
                13 => transferred.hydrogen_iodide = moles,
                14 => transferred.fluorine = moles,
                15 => transferred.chlorine = moles,
                16 => transferred.bromine = moles,
                17 => transferred.iodine = moles,
                _ => unreachable!("exhaust species map and payload diverged"),
            }
        }
        if transferred.mass_kg() <= 0.0 {
            return Err("destination gas cell does not define any incoming exhaust species");
        }
        let target_energy = initial_energy + incoming_energy;
        let Some(next_temperature) =
            reactive_cell_temperature_for_energy(cell, &next_state, target_energy)
        else {
            return Err("gas cell cannot represent the exhaust energy within its thermochemistry range");
        };
        if !next_temperature.is_finite() || next_temperature <= 0.0 || next_temperature > f32::MAX as f64 {
            return Err("exhaust transfer produced an invalid gas-cell temperature");
        }
        next_state.temperature = next_temperature as f32;
        Ok((cell_index, next_state, transferred))
    }

    pub fn unregister_reactive_heat_cell(&mut self, body_id: i32) -> bool {
        let old_len = self.reactive_heat_cells.len();
        self.reactive_heat_cells
            .retain(|cell| cell.body_id != body_id);
        self.exhaust_gas_cell_routes
            .retain(|_, destination| *destination != body_id);
        self.reactive_cell_links
            .retain(|link| link.body_a != body_id && link.body_b != body_id);
        self.reactive_cell_kinetic_orders.remove(&body_id);
        self.reactive_heat_cells.len() != old_len
    }

    pub(super) fn update_thermal_bodies(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 || dt > 60.0 || self.physics.is_none() {
            return;
        }
        // Drop links to unloaded/despawned entities before reserving their
        // emitting area, so a surviving body resumes ambient exchange now.
        self.thermal_radiative_links.retain(|link| {
            [link.body_a, link.body_b].iter().all(|id| {
                self.thermal_bodies.iter().any(|body| {
                    body.body_id == *id
                        && self.scene.is_alive(body.entity)
                        && self
                            .physics_links
                            .iter()
                            .any(|&(body_id, entity)| body_id == *id && entity == body.entity)
                })
            })
        });
        // Public material parameters can be changed between frames. Drop
        // invalid links if the new surface budget no longer supports them.
        let invalid_bodies: std::collections::HashSet<i32> = self
            .thermal_bodies
            .iter()
            .filter_map(|body| {
                let capacity = body.thermal_surface_area() as f64 * body.params.emissivity as f64;
                let reserved: f64 = self
                    .thermal_radiative_links
                    .iter()
                    .filter(|link| link.body_a == body.body_id || link.body_b == body.body_id)
                    .map(|link| link.effective_area as f64)
                    .sum();
                if reserved > 0.0
                    && (!capacity.is_finite()
                        || capacity < 0.0
                        || reserved > capacity * (1.0 + 1e-7))
                {
                    Some(body.body_id)
                } else {
                    None
                }
            })
            .collect();
        if !invalid_bodies.is_empty() {
            self.thermal_radiative_links.retain(|link| {
                !invalid_bodies.contains(&link.body_a) && !invalid_bodies.contains(&link.body_b)
            });
            eprintln!("[THERMAL] removed radiative links with invalid emitting-area budgets");
        }
        let shared_budget = self.shared_oxygen_mass.unwrap_or(0.0);
        let oxygen_scales: Vec<f32> = self
            .thermal_bodies
            .iter()
            .map(|body| {
                let altitude = self
                    .physics
                    .as_ref()
                    .unwrap()
                    .get_body(body.body_id)
                    .position[1];
                let oxygen_density = if body.standard_atmosphere {
                    self.physics
                        .as_ref()
                        .unwrap()
                        .sample_standard_atmosphere(altitude)
                        .map(|sample| sample.oxygen_mass_density)
                        .unwrap_or(body.air_density.max(0.0) * body.oxygen_mass_fraction)
                } else if let Some(profile) = &body.atmosphere {
                    self.physics
                        .as_ref()
                        .unwrap()
                        .sample_atmosphere(profile, altitude)
                        .map(|density| density * body.oxygen_mass_fraction)
                        .unwrap_or(body.air_density.max(0.0) * body.oxygen_mass_fraction)
                } else {
                    body.air_density.max(0.0) * body.oxygen_mass_fraction
                };
                ((oxygen_density as f64) / (STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION as f64 * 1.225))
                    .clamp(0.0, f32::MAX as f64) as f32
            })
            .collect();
        let body_count = self.thermal_bodies.len();
        let mut requests: Vec<f32> = self
            .thermal_bodies
            .iter()
            .zip(&oxygen_scales)
            .map(|(body, oxygen_scale)| {
                if !body.uses_shared_oxygen
                    || !self.scene.is_alive(body.entity)
                    || !self
                        .physics_links
                        .iter()
                        .any(|&(id, entity)| id == body.body_id && entity == body.entity)
                    || body.state.fuel_mass <= 0.0
                    || (body.state.burning == 0
                        && body.state.temperature < body.params.ignition_temperature)
                {
                    return 0.0;
                }
                // Never reserve oxygen that this body cannot consume, even if its
                // supply rate is higher than its fuel or combustion-rate limit.
                // Match the Arrhenius rate used by the thermal kernel when
                // reserving shared oxygen. Using only the reference burn rate
                // under-requests oxygen for hot bodies, so their available
                // oxygen can cap combustion below the configured kinetic rate
                // and can bias proportional allocation against other bodies.
                let temperature = body.state.temperature.max(1.0) as f64;
                let reference_temperature = body.params.ignition_temperature.max(1.0) as f64;
                let rate_scale = body
                    .combustion_activation_energy_j_per_mol
                    .filter(|energy| *energy > 0.0)
                    .map(|energy| {
                        let log_rate_ratio = (energy as f64 / 8.314_462_618_153_24_f64)
                            * (1.0 / reference_temperature - 1.0 / temperature);
                        log_rate_ratio.clamp(-80.0, 80.0).exp()
                    })
                    .unwrap_or(1.0);
                let fuel = (body.state.fuel_mass as f64)
                    .min(body.params.burn_rate as f64 * rate_scale * dt as f64)
                    .max(0.0);
                let demand = fuel * (body.params.oxygen_per_fuel as f64).max(0.0);
                ((body.oxygen_supply_per_second as f64 * dt as f64 * oxygen_scale.max(0.0) as f64)
                    .min(demand)
                    .min(f32::MAX as f64)) as f32
            })
            .collect();
        let cell_oxygen_scales: Vec<f32> = self
            .reactive_heat_cells
            .iter()
            .map(|cell| {
                self.thermal_bodies
                    .iter()
                    .position(|body| body.body_id == cell.body_id)
                    .map(|index| oxygen_scales[index])
                    .unwrap_or(0.0)
            })
            .collect();
        for (cell, oxygen_scale) in self.reactive_heat_cells.iter().zip(&cell_oxygen_scales) {
            let linked = self
                .thermal_bodies
                .iter()
                .find(|body| body.body_id == cell.body_id)
                .is_some_and(|body| {
                    self.scene.is_alive(body.entity)
                        && self
                            .physics_links
                            .iter()
                            .any(|&(id, entity)| id == body.body_id && entity == body.entity)
                });
            requests.push(if cell.uses_shared_oxygen && linked {
                reactive_cell_oxygen_request(cell, *oxygen_scale, dt)
            } else {
                0.0
            });
        }
        let uses_shared_oxygen = self
            .thermal_bodies
            .iter()
            .any(|body| body.uses_shared_oxygen)
            || self
                .reactive_heat_cells
                .iter()
                .any(|cell| cell.uses_shared_oxygen);
        let allocations = if uses_shared_oxygen {
            match self
                .physics
                .as_ref()
                .unwrap()
                .allocate_oxygen(&requests, shared_budget)
            {
                Ok(result) => result,
                Err(error) => {
                    eprintln!("[THERMAL] oxygen allocation failed: {error}");
                    return;
                }
            }
        } else {
            vec![0.0; self.thermal_bodies.len()]
        };
        let mut shared_consumed = 0.0_f64;
        // Add this frame's oxygen feed before the first half of inter-cell
        // transport. Shared oxygen leaves the reservoir when it enters a cell;
        // unused oxygen remains stored in the cell for later reactions.
        let mut staged_cell_states: Vec<ReactionState> = self
            .reactive_heat_cells
            .iter()
            .map(|cell| cell.state)
            .collect();
        let mut cell_oxygen_feeds = vec![0.0f32; self.reactive_heat_cells.len()];
        let mut cell_vent_moles_by_body = std::collections::HashMap::<i32, f64>::new();
        for (cell_index, cell) in self.reactive_heat_cells.iter().enumerate() {
            if !cell.enabled || cell.oxygen_species_index.is_none() {
                continue;
            }
            let Some(body_index) = self
                .thermal_bodies
                .iter()
                .position(|body| body.body_id == cell.body_id)
            else {
                continue;
            };
            let body = &self.thermal_bodies[body_index];
            if !self.scene.is_alive(body.entity)
                || !self
                    .physics_links
                    .iter()
                    .any(|&(id, entity)| id == body.body_id && entity == body.entity)
            {
                continue;
            }
            let oxygen_index = cell.oxygen_species_index.unwrap();
            let altitude = self
                .physics
                .as_ref()
                .unwrap()
                .get_body(body.body_id)
                .position[1];
            let air_state = if body.standard_atmosphere {
                self.physics
                    .as_ref()
                    .unwrap()
                    .sample_standard_atmosphere(altitude)
                    .map(|sample| {
                        let oxygen_fraction = if sample.density > 0.0 {
                            sample.oxygen_mass_density / sample.density
                        } else {
                            body.oxygen_mass_fraction
                        };
                        (sample.density, sample.temperature, oxygen_fraction)
                    })
            } else if let Some(profile) = &body.atmosphere {
                self.physics
                    .as_ref()
                    .unwrap()
                    .sample_atmosphere(profile, altitude)
                    .map(|density| (density, profile.temperature, body.oxygen_mass_fraction))
            } else {
                Ok((
                    body.air_density,
                    body.air_temperature,
                    body.oxygen_mass_fraction,
                ))
            };
            let (air_density, feed_temperature, oxygen_mass_fraction) = air_state.unwrap_or((
                body.air_density,
                body.air_temperature,
                body.oxygen_mass_fraction,
            ));
            let mut flow_nitrogen_moles = None;
            let mut flow_argon_moles = None;
            let oxygen_feed_mass = if let Some(volume_flow) = self
                .reactive_cell_air_flows_m3_s
                .get(&cell.body_id)
                .copied()
            {
                let (oxygen_moles, nitrogen_moles, argon_moles) = dry_air_flow_moles(
                    air_density,
                    oxygen_mass_fraction,
                    volume_flow,
                    dt,
                    cell.nitrogen_to_oxygen_mass_ratio,
                    cell.argon_to_oxygen_mass_ratio,
                );
                flow_nitrogen_moles = Some(nitrogen_moles);
                flow_argon_moles = Some(argon_moles);
                (oxygen_moles * cell.reactions[0].molar_mass[oxygen_index] as f64)
                    .min(f32::MAX as f64) as f32
            } else if cell.uses_shared_oxygen {
                allocations
                    .get(body_count + cell_index)
                    .copied()
                    .unwrap_or(0.0)
            } else {
                reactive_cell_oxygen_request(cell, oxygen_scales[body_index], dt)
            };
            let molar_mass = cell.reactions[0].molar_mass[oxygen_index] as f64;
            let state_before_feed = staged_cell_states[cell_index];
            let energy_before_feed = reactive_cell_sensible_energy(cell, &state_before_feed);
            let temperature_before = state_before_feed.temperature as f64;
            let old_moles = staged_cell_states[cell_index].moles[oxygen_index].max(0.0) as f64;
            let safe_feed =
                ((f32::MAX as f64 - old_moles).max(0.0) * molar_mass).min(oxygen_feed_mass as f64);
            cell_oxygen_feeds[cell_index] = safe_feed as f32;
            staged_cell_states[cell_index].moles[oxygen_index] =
                (old_moles + safe_feed / molar_mass) as f32;
            let feed_temperature = feed_temperature as f64;
            let open_cell_flow = self.reactive_cell_vent_masks.contains_key(&cell.body_id);
            let mut feed_sensible_energy = safe_feed / molar_mass
                * if open_cell_flow {
                    reactive_species_sensible_h(cell, oxygen_index, feed_temperature)
                } else {
                    reactive_species_sensible_u(cell, oxygen_index, feed_temperature)
                };
            let mut nitrogen_feed_moles = 0.0_f64;
            let mut argon_feed_moles = 0.0_f64;
            if !cell.uses_shared_oxygen {
                if let Some(nitrogen_index) = cell.nitrogen_species_index {
                    let nitrogen_molar_mass = cell.reactions[0].molar_mass[nitrogen_index] as f64;
                    let old_nitrogen_moles =
                        staged_cell_states[cell_index].moles[nitrogen_index].max(0.0) as f64;
                    let o2_feed_scale = if oxygen_feed_mass > 0.0 {
                        (safe_feed / oxygen_feed_mass as f64).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let requested_nitrogen_mass = flow_nitrogen_moles
                        .map(|moles| moles * nitrogen_molar_mass * o2_feed_scale)
                        .unwrap_or_else(|| {
                            safe_feed as f64 * cell.nitrogen_to_oxygen_mass_ratio as f64
                        });
                    let safe_nitrogen_mass = ((f32::MAX as f64 - old_nitrogen_moles).max(0.0)
                        * nitrogen_molar_mass)
                        .min(requested_nitrogen_mass);
                    staged_cell_states[cell_index].moles[nitrogen_index] =
                        (old_nitrogen_moles + safe_nitrogen_mass / nitrogen_molar_mass) as f32;
                    nitrogen_feed_moles = safe_nitrogen_mass / nitrogen_molar_mass;
                    feed_sensible_energy += safe_nitrogen_mass / nitrogen_molar_mass
                        * if open_cell_flow {
                            reactive_species_sensible_h(cell, nitrogen_index, feed_temperature)
                        } else {
                            reactive_species_sensible_u(cell, nitrogen_index, feed_temperature)
                        };
                }
                if let Some(argon_index) = cell.argon_species_index {
                    let argon_molar_mass = cell.reactions[0].molar_mass[argon_index] as f64;
                    let old_argon_moles =
                        staged_cell_states[cell_index].moles[argon_index].max(0.0) as f64;
                    let o2_feed_scale = if oxygen_feed_mass > 0.0 {
                        (safe_feed / oxygen_feed_mass as f64).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let requested_argon_mass = flow_argon_moles
                        .map(|moles| moles * argon_molar_mass * o2_feed_scale)
                        .unwrap_or_else(|| {
                            safe_feed as f64 * cell.argon_to_oxygen_mass_ratio as f64
                        });
                    let safe_argon_mass = ((f32::MAX as f64 - old_argon_moles).max(0.0)
                        * argon_molar_mass)
                        .min(requested_argon_mass);
                    staged_cell_states[cell_index].moles[argon_index] =
                        (old_argon_moles + safe_argon_mass / argon_molar_mass) as f32;
                    argon_feed_moles = safe_argon_mass / argon_molar_mass;
                    feed_sensible_energy += safe_argon_mass / argon_molar_mass
                        * if open_cell_flow {
                            reactive_species_sensible_h(cell, argon_index, feed_temperature)
                        } else {
                            reactive_species_sensible_u(cell, argon_index, feed_temperature)
                        };
                }
            }
            if cell.dynamic_species_heat_capacity {
                let mixed_energy = energy_before_feed + feed_sensible_energy;
                let Some(feed_temperature_after) = reactive_cell_temperature_for_energy(
                    cell,
                    &staged_cell_states[cell_index],
                    mixed_energy,
                ) else {
                    staged_cell_states[cell_index] = state_before_feed;
                    cell_oxygen_feeds[cell_index] = 0.0;
                    continue;
                };
                staged_cell_states[cell_index].temperature = feed_temperature_after as f32;
            } else {
                let cell_capacity = cell.reactions[0].heat_capacity as f64;
                let feed_sensible_energy =
                    feed_sensible_energy.max(-cell_capacity * (temperature_before - 1.0));
                staged_cell_states[cell_index].temperature =
                    (temperature_before + feed_sensible_energy / cell_capacity) as f32;
            }
            if self.reactive_cell_vent_masks.contains_key(&cell.body_id) {
                cell_vent_moles_by_body.insert(
                    cell.body_id,
                    safe_feed / molar_mass + nitrogen_feed_moles + argon_feed_moles,
                );
            }
        }
        self.reactive_cell_links.retain(|link| {
            let cells_enabled = [link.body_a, link.body_b].iter().all(|id| {
                self.reactive_heat_cells
                    .iter()
                    .any(|cell| cell.body_id == *id && cell.enabled)
            });
            let bodies_linked = [link.body_a, link.body_b].iter().all(|id| {
                self.thermal_bodies.iter().any(|body| {
                    body.body_id == *id
                        && self.scene.is_alive(body.entity)
                        && self
                            .physics_links
                            .iter()
                            .any(|&(body_id, entity)| body_id == *id && entity == body.entity)
                })
            });
            cells_enabled && bodies_linked
        });
        exchange_reactive_cell_states(
            &mut staged_cell_states,
            &self.reactive_heat_cells,
            &self.reactive_cell_links,
            dt * 0.5,
        );
        for (cell, state) in self.reactive_heat_cells.iter_mut().zip(staged_cell_states) {
            if cell.enabled {
                cell.state = state;
            }
        }
        // Allocate pairwise radiation from the same effective area that
        // would otherwise radiate into the ambient. This avoids charging the
        // body twice for emission through a linked surface.
        let ambient_emissivity: Vec<f32> = self
            .thermal_bodies
            .iter()
            .map(|body| {
                let reserved: f64 = self
                    .thermal_radiative_links
                    .iter()
                    .filter(|link| link.body_a == body.body_id || link.body_b == body.body_id)
                    .map(|link| link.effective_area as f64)
                    .sum();
                let surface_area = body.thermal_surface_area();
                if surface_area <= 0.0 {
                    0.0
                } else {
                    ((body.params.emissivity as f64 - reserved / surface_area as f64).max(0.0))
                        as f32
                }
            })
            .collect();
        let mut active = Vec::with_capacity(self.thermal_bodies.len());
        for cell in &mut self.reactive_heat_cells {
            cell.oxygen_consumed = 0.0;
        }
        for (index, mut component) in std::mem::take(&mut self.thermal_bodies)
            .into_iter()
            .enumerate()
        {
            let linked = self.scene.is_alive(component.entity)
                && self
                    .physics_links
                    .iter()
                    .any(|&(id, entity)| id == component.body_id && entity == component.entity);
            if !linked {
                self.queued_thermal_energy_j.remove(&component.body_id);
                if let (Some(lights), Some(id)) = (&mut self.lights, component.flame_light_id) {
                    lights.remove_light(id);
                }
                continue;
            }
            let mut reaction_heat_power = 0.0f32;
            for cell in self.reactive_heat_cells.iter_mut() {
                if cell.body_id != component.body_id || !cell.enabled {
                    continue;
                }
                if let Some(source) = cell.liquid_vapor_source {
                    cell.last_mass_transfer_estimate = None;
                    let surface_temperature = component.state.temperature;
                    if (source.params.minimum_k..=source.params.maximum_k)
                        .contains(&surface_temperature)
                    {
                        let physics = self.physics.as_ref().unwrap();
                        let mut transfer_params = Some(source.params);
                        let rigid = physics.get_body(component.body_id);
                        let altitude = rigid.position[1];
                        let carrier_molar_mass = source
                            .stefan_carrier_molar_mass_kg_mol
                            .unwrap_or(0.028_964_4);
                        let pressure_from_gas_state = |density: f32, temperature: f32| {
                            (f64::from(density.max(0.0)) * 8.314_462_618_153_24
                                * f64::from(temperature.max(1.0))
                                / f64::from(carrier_molar_mass))
                                .clamp(0.0, f32::MAX as f64) as f32
                        };
                        let mut transfer_pressure_pa = if component.standard_atmosphere {
                            physics.sample_standard_atmosphere(altitude)
                                .map(|sample| sample.pressure)
                        } else if let Some(profile) = &component.atmosphere {
                            physics.sample_atmosphere(profile, altitude).map(|density| {
                                pressure_from_gas_state(density, profile.temperature)
                            })
                        } else {
                            Ok(pressure_from_gas_state(
                                component.air_density,
                                component.air_temperature,
                            ))
                        }.unwrap_or_else(|_| {
                            pressure_from_gas_state(
                                component.air_density,
                                component.air_temperature,
                            )
                        });
                        if let Some(model) = source.spherical_gas_film_model {
                            let (gas_density, gas_temperature, gas_pressure) = if component.standard_atmosphere {
                                physics.sample_standard_atmosphere(altitude)
                                    .map(|sample| (sample.density, sample.temperature, sample.pressure))
                            } else if let Some(profile) = &component.atmosphere {
                                physics.sample_atmosphere(profile, altitude).map(|density| {
                                    (
                                        density,
                                        profile.temperature,
                                        pressure_from_gas_state(density, profile.temperature),
                                    )
                                })
                            } else {
                                Ok((
                                    component.air_density,
                                    component.air_temperature,
                                    pressure_from_gas_state(
                                        component.air_density,
                                        component.air_temperature,
                                    ),
                                ))
                            }
                            .unwrap_or_else(|_| {
                                (
                                    component.air_density,
                                    component.air_temperature,
                                    pressure_from_gas_state(
                                        component.air_density,
                                        component.air_temperature,
                                    ),
                                )
                            });
                            transfer_pressure_pa = gas_pressure;
                            let relative_speed = (0..3)
                                .map(|axis| {
                                    let relative = rigid.velocity[axis] - component.wind_velocity[axis];
                                    relative * relative
                                })
                                .sum::<f32>()
                                .sqrt();
                            let film_temperature =
                                0.5 * (surface_temperature + gas_temperature).max(1.0);
                            let dynamic_viscosity = f64::from(model.dynamic_viscosity_pa_s)
                                * (f64::from(film_temperature) / f64::from(model.reference_temperature_k)).powf(1.5)
                                * (f64::from(model.reference_temperature_k) + 110.4)
                                / (f64::from(film_temperature) + 110.4);
                            let binary_diffusivity = f64::from(model.binary_diffusivity_m2_s)
                                * (f64::from(film_temperature) / f64::from(model.reference_temperature_k)).powf(1.5)
                                * f64::from(model.reference_pressure_pa)
                                / f64::from(gas_pressure);
                            let mass_transfer = ranz_marshall_sphere_mass_transfer(
                                relative_speed,
                                model.diameter_m,
                                gas_density,
                                dynamic_viscosity as f32,
                                binary_diffusivity as f32,
                            ).and_then(|estimate| {
                                correct_spherical_mass_transfer_for_knudsen(
                                    estimate,
                                    model.diameter_m,
                                    binary_diffusivity as f32,
                                    film_temperature,
                                    source.params.molar_mass_kg_mol,
                                    model.mass_accommodation_coefficient,
                                )
                            });
                            match mass_transfer {
                                Ok(estimate) => {
                                    cell.last_mass_transfer_estimate = Some(estimate);
                                    if let Some(params) = transfer_params.as_mut() {
                                        params.mass_transfer_coefficient_m_s = estimate.coefficient_m_s;
                                    }
                                }
                                Err(error) => {
                                    transfer_params = None;
                                    cell.last_vapor_transfer = None;
                                    eprintln!(
                                        "[CHEMISTRY] body {} spherical gas-film estimate skipped: {error}",
                                        component.body_id
                                    );
                                }
                            }
                        }
                        if source.derive_latent_heat_from_antoine {
                            if let Some(params) = transfer_params.as_mut() {
                                match params.latent_heat_from_antoine_j_kg(surface_temperature) {
                                    Ok(latent_heat) => params.latent_heat_j_kg = latent_heat,
                                    Err(error) => {
                                        transfer_params = None;
                                        cell.last_vapor_transfer = None;
                                        eprintln!(
                                            "[CHEMISTRY] body {} Antoine latent-heat estimate skipped: {error}",
                                            component.body_id
                                        );
                                    }
                                }
                            }
                        }
                        // The legacy dilute-film equation has no boiling or
                        // pressure-driven vapour-flow model. Do not let it
                        // keep evaporating once the fitted saturation pressure
                        // reaches ambient total pressure; Stefan mode performs
                        // this same check in the Inertial kernel.
                        if source.stefan_carrier_molar_mass_kg_mol.is_none() {
                            if let Some(params) = transfer_params {
                                let saturation = physics.antoine_saturation_pressure_pa(
                                    params.a,
                                    params.b,
                                    params.c_k,
                                    params.minimum_k,
                                    params.maximum_k,
                                    surface_temperature,
                                );
                                if saturation.map_or(true, |pressure| pressure >= transfer_pressure_pa) {
                                    transfer_params = None;
                                    cell.last_vapor_transfer = None;
                                }
                            }
                        }
                        if let Some(transfer_params) = transfer_params {
                            let transfer_result = if let Some(carrier_molar_mass) =
                                source.stefan_carrier_molar_mass_kg_mol
                            {
                                cell.step_liquid_vapor_exchange_with_body_stefan(
                                    physics, &transfer_params, source.species_index,
                                    &mut component.state, component.params.heat_capacity,
                                    transfer_pressure_pa, carrier_molar_mass, dt,
                                )
                            } else {
                                cell.step_liquid_vapor_exchange_with_body(
                                    physics, &transfer_params, source.species_index,
                                    &mut component.state, component.params.heat_capacity, dt,
                                )
                            };
                            match transfer_result {
                                Ok(output) => cell.last_vapor_transfer = Some(output),
                                Err(error) => {
                                    cell.last_vapor_transfer = None;
                                    eprintln!(
                                        "[CHEMISTRY] body {} liquid-vapour transfer skipped: {error}",
                                        component.body_id
                                    );
                                }
                            }
                        }
                    } else {
                        cell.last_vapor_transfer = None;
                        cell.last_mass_transfer_estimate = None;
                    }
                } else {
                    cell.last_mass_transfer_estimate = None;
                }
                let mut next_cell_state = cell.state;
                let body_state_before_cell = component.state;
                let kinetic_orders = self
                    .reactive_cell_kinetic_orders
                    .get(&cell.body_id)
                    .map(Vec::as_slice);
                let physics = self.physics.as_ref().unwrap();
                let result = if cell.dynamic_species_heat_capacity {
                    step_dynamic_reactive_cell(
                        physics,
                        cell,
                        kinetic_orders,
                        &mut next_cell_state,
                        &mut component.state,
                        component.params.heat_capacity,
                        dt,
                    )
                } else {
                    physics.step_reaction_network_with_body_heat_transfer_and_orders(
                        &mut next_cell_state,
                        &cell.reactions,
                        kinetic_orders,
                        &cell.composition,
                        &mut component.state,
                        component.params.heat_capacity,
                        cell.conductance,
                        dt,
                        &cell.solver,
                    )
                };
                match result {
                    Ok((outputs, stats)) => {
                        if let Some(oxygen_index) = cell.oxygen_species_index {
                            let consumed_moles: f64 = outputs
                                .iter()
                                .zip(&cell.reactions)
                                .map(|(output, reaction)| {
                                    output.extent as f64
                                        * (reaction.reactants[oxygen_index] as f64
                                            - reaction.products[oxygen_index] as f64)
                                })
                                .sum();
                            let molar_mass = cell.reactions[0].molar_mass[oxygen_index] as f64;
                            cell.oxygen_consumed = (consumed_moles * molar_mass).max(0.0) as f32;
                        }
                        let vent_ok = if let (Some(mask), Some(exhaust_moles)) = (
                            self.reactive_cell_vent_masks.get(&cell.body_id),
                            cell_vent_moles_by_body.get(&cell.body_id),
                        ) {
                            vent_reactive_gas_moles(
                                cell,
                                &mut next_cell_state,
                                *exhaust_moles,
                                *mask,
                            )
                        } else {
                            true
                        };
                        if !vent_ok {
                            // Venting failed to find a valid energy-consistent
                            // post-exhaust temperature. Roll back the body's
                            // half of this cell/body exchange. The staged feed
                            // remains in the disabled cell's inventory, so its
                            // shared-oxygen allocation stays consumed.
                            component.state = body_state_before_cell;
                            cell.enabled = false;
                            cell.oxygen_consumed = 0.0;
                            cell.last_stats.status = 0;
                            eprintln!(
                                "[CHEMISTRY] body {} reaction cell disabled: exhaust energy state rejected",
                                component.body_id
                            );
                            continue;
                        }
                        cell.state = next_cell_state;
                        if let Err(error) = equilibrate_reactive_cell_water(cell) {
                            eprintln!("[CHEMISTRY] body {} water phase step skipped: {error}",
                                component.body_id);
                        }
                        if dt > 0.0 {
                            reaction_heat_power += outputs
                                .iter()
                                .map(|output| output.heat_released)
                                .sum::<f32>()
                                / dt;
                        }
                        cell.last_outputs = outputs;
                        cell.last_stats = stats;
                    }
                    Err(error) => {
                        eprintln!("[CHEMISTRY] body {} reaction cell disabled after solver rejection: {error:?}",
                            component.body_id);
                        cell.enabled = false;
                        cell.last_stats.status = 0;
                    }
                }
            }
            let physics = self.physics.as_mut().unwrap();
            let rigid = physics.get_body(component.body_id);
            let atmosphere = if component.standard_atmosphere {
                physics
                    .sample_standard_atmosphere(rigid.position[1])
                    .map(|sample| {
                        let gamma = if sample.speed_of_sound > 0.0
                            && sample.pressure > 0.0
                            && sample.density > 0.0
                        {
                            sample.speed_of_sound.powi(2) * sample.density / sample.pressure
                        } else {
                            // In the exosphere the standard model reports no
                            // continuum sound speed; its dominant neutral
                            // species are monatomic, so use gamma = 5/3.
                            5.0 / 3.0
                        };
                        (sample.density, sample.temperature, sample.pressure, gamma)
                    })
            } else if let Some(profile) = &component.atmosphere {
                physics
                    .sample_atmosphere(profile, rigid.position[1])
                    .map(|density| {
                        (
                            density,
                            profile.temperature,
                            density * 287.05 * profile.temperature,
                            1.4,
                        )
                    })
            } else {
                Ok((
                    component.air_density,
                    component.air_temperature,
                    component.air_density * 287.05 * component.air_temperature,
                    1.4,
                ))
            };
            let (density, temperature, ambient_pressure_pa, heat_capacity_ratio) = match atmosphere {
                Ok(properties) => properties,
                Err(error) => {
                    eprintln!("[THERMAL] atmosphere sampling failed: {error}; using the body's fixed air values");
                    (
                        component.air_density,
                        component.air_temperature,
                        component.air_density * 287.05 * component.air_temperature,
                        1.4,
                    )
                }
            };
            let convection_axis_world = self
                .thermal_convection_axes_local
                .get(&component.body_id)
                .map(|axis_local| {
                    let orientation = rigid.orientation;
                    let orientation_length_squared = orientation
                        .iter()
                        .map(|value| (*value as f64).powi(2))
                        .sum::<f64>();
                    let rotation = if orientation.iter().all(|value| value.is_finite())
                        && orientation_length_squared > 1.0e-12
                    {
                        Quat::from_xyzw(
                            orientation[0],
                            orientation[1],
                            orientation[2],
                            orientation[3],
                        )
                        .normalize()
                    } else {
                        Quat::IDENTITY
                    };
                    (rotation * Vec3::from_array(*axis_local)).to_array()
                });
            let env = ThermalEnvironment {
                air_density: density,
                air_temperature: temperature,
                oxygen_available: if component.uses_shared_oxygen {
                    allocations[index]
                } else {
                    ((component.oxygen_supply_per_second as f64
                        * dt as f64
                        * oxygen_scales[index] as f64)
                        .min(f32::MAX as f64)) as f32
                },
                relative_velocity: [
                    rigid.velocity[0] - component.wind_velocity[0],
                    rigid.velocity[1] - component.wind_velocity[1],
                    rigid.velocity[2] - component.wind_velocity[2],
                ],
            };
            let radiative_temperature = self
                .thermal_radiative_background_k
                .get(&component.body_id)
                .copied()
                .unwrap_or_else(|| {
                    if component.standard_atmosphere && density == 0.0 {
                        2.725
                    } else {
                        temperature
                    }
                });
            let mut step_params = component.params;
            step_params.emissivity = ambient_emissivity[index];
            if component.state.burning != 0 {
                if let Some(extinction_temperature) = component.extinction_temperature {
                    // The Fortran kernel uses this threshold both to keep an
                    // active flame alive and to extinguish it. Only lower it
                    // after ignition, creating a stable hysteresis band.
                    step_params.ignition_temperature = extinction_temperature;
                }
            }
            // The configured coefficient is referenced to the atmosphere's
            // reference density. Scale it for every atmosphere mode so custom
            // profiles and fixed-vacuum scenes also lose convective cooling
            // as density tends to zero. Forced cross-flow is added below from
            // its local Re/Nu estimate.
            let reference_air_density = if component.standard_atmosphere {
                1.225
            } else if let Some(profile) = &component.atmosphere {
                profile.reference_density
            } else {
                component.air_density
            };
            let convection_density_scale = if density <= 0.0 {
                0.0
            } else if reference_air_density.is_finite() && reference_air_density > 0.0 {
                (density as f64 / reference_air_density as f64).clamp(0.0, f32::MAX as f64) as f32
            } else {
                1.0
            };
            step_params.heat_transfer *= convection_density_scale;
            step_params.heat_transfer = component.combined_heat_transfer(
                step_params.heat_transfer,
                density,
                temperature,
                env.relative_velocity,
                convection_axis_world,
                ambient_pressure_pa,
                heat_capacity_ratio,
            );
            let thermal_surface_area = component.thermal_surface_area();
            let queued_heat_j = self
                .queued_thermal_energy_j
                .get(&component.body_id)
                .copied()
                .unwrap_or(0.0);
            let applied_heat_j = if dt > 0.0 {
                queued_heat_j.min(f32::MAX as f64 * dt as f64)
            } else {
                0.0_f64
            };
            let external_heat_power_w = (applied_heat_j / dt as f64) as f32;
            let result = physics.step_thermal_body_with_radiative_ambient_and_power_arrhenius(
                component.body_id,
                &mut component.state,
                &step_params,
                &env,
                radiative_temperature,
                thermal_surface_area,
                component.ablation.as_ref(),
                external_heat_power_w,
                component.combustion_activation_energy_j_per_mol,
                component.params.ignition_temperature.max(1.0),
                dt,
            );
            match result {
                Ok((output, ablation, consumed)) => {
                    let unapplied_heat_j = (queued_heat_j - applied_heat_j).max(0.0);
                    if unapplied_heat_j > 0.0 {
                        self.queued_thermal_energy_j
                            .insert(component.body_id, unapplied_heat_j);
                    } else {
                        self.queued_thermal_energy_j.remove(&component.body_id);
                    }
                    if component.uses_shared_oxygen {
                        shared_consumed += output.oxygen_consumed as f64;
                    }
                    component.last_output = output;
                    component.last_ablation = ablation;
                    if consumed {
                        if ablation.mass_lost > 0.0 {
                            self.thermal_ablation_events.push(ThermalAblationEvent {
                                body_id: component.body_id,
                                entity: component.entity,
                                mass_lost_kg: ablation.mass_lost,
                                latent_energy_j: ablation.latent_energy,
                                residual_energy_j: ablation.residual_energy,
                            });
                        }
                        self.physics_links
                            .retain(|&(id, _)| id != component.body_id);
                        self.scene.remove_mesh_renderer(component.entity);
                        if let (Some(lights), Some(id)) =
                            (&mut self.lights, component.flame_light_id)
                        {
                            lights.remove_light(id);
                        }
                        continue;
                    }
                    if let (Some(lights), Some(id)) = (&mut self.lights, component.flame_light_id) {
                        let combustion_power =
                            (output.combustion_power + reaction_heat_power).max(0.0);
                        let color = if self
                            .thermal_flame_spectrum_bodies
                            .contains(&component.body_id)
                            && combustion_power > 0.0
                        {
                            let cell_temperature = self
                                .reactive_heat_cells
                                .iter()
                                .filter(|cell| cell.body_id == component.body_id && cell.enabled)
                                .map(|cell| cell.state.temperature)
                                .filter(|temperature| temperature.is_finite())
                                .max_by(f32::total_cmp);
                            let flame_temperature =
                                cell_temperature.unwrap_or(component.state.temperature);
                            let temperature_bin =
                                (flame_temperature.clamp(500.0, 8000.0) / 25.0).round() as i16;
                            if let Some(color) =
                                self.thermal_flame_color_cache.get(&temperature_bin)
                            {
                                *color
                            } else if let Some(color) = self.physics.as_ref().and_then(|physics| {
                                soot_flame_blackbody_color(physics, temperature_bin as f32 * 25.0)
                            }) {
                                self.thermal_flame_color_cache
                                    .insert(temperature_bin, color);
                                color
                            } else {
                                component.flame_color
                            }
                        } else {
                            component.flame_color
                        };
                        let flame = FlameLight {
                            position: rigid.position,
                            color,
                            combustion_power,
                            intensity_per_watt: component.flame_intensity_per_watt,
                            range: component.flame_range,
                            cast_shadows: 0,
                        };
                        if let Err(error) = lights.update_flame_light(id, flame) {
                            eprintln!("[THERMAL] light update failed: {error}");
                            lights.remove_light(id);
                            component.flame_light_id = None;
                        }
                    }
                    active.push(component);
                }
                Err(error) => {
                    self.queued_thermal_energy_j.remove(&component.body_id);
                    eprintln!("[THERMAL] body {} stopped: {error}", component.body_id);
                    if let (Some(lights), Some(id)) = (&mut self.lights, component.flame_light_id) {
                        lights.remove_light(id);
                    }
                }
            }
        }
        let active_ids: std::collections::HashSet<i32> =
            active.iter().map(|body| body.body_id).collect();
        self.reactive_cell_kinetic_orders
            .retain(|body_id, _| active_ids.contains(body_id));
        self.reactive_cell_vent_masks
            .retain(|body_id, _| active_ids.contains(body_id));
        self.thermal_flame_spectrum_bodies
            .retain(|body_id| active_ids.contains(body_id));
        self.thermal_radiative_background_k
            .retain(|body_id, _| active_ids.contains(body_id));
        shared_consumed += self
            .reactive_heat_cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.uses_shared_oxygen && active_ids.contains(&cell.body_id))
            .map(|(index, _)| cell_oxygen_feeds[index] as f64)
            .sum::<f64>();
        self.reactive_heat_cells
            .retain(|cell| active_ids.contains(&cell.body_id));
        self.reactive_cell_links.retain(|link| {
            self.reactive_heat_cells
                .iter()
                .any(|cell| cell.body_id == link.body_a && cell.enabled)
                && self
                    .reactive_heat_cells
                    .iter()
                    .any(|cell| cell.body_id == link.body_b && cell.enabled)
        });
        let mut final_cell_states: Vec<ReactionState> = self
            .reactive_heat_cells
            .iter()
            .map(|cell| cell.state)
            .collect();
        exchange_reactive_cell_states(
            &mut final_cell_states,
            &self.reactive_heat_cells,
            &self.reactive_cell_links,
            dt * 0.5,
        );
        for (cell, state) in self.reactive_heat_cells.iter_mut().zip(final_cell_states) {
            if cell.enabled {
                cell.state = state;
            }
        }
        self.thermal_bodies = active;
        if let Some(mass) = self.shared_oxygen_mass.as_mut() {
            *mass = ((*mass as f64 - shared_consumed).max(0.0)) as f32;
        }
    }

    /// Uses the physics contacts from the current step. Heat capacities are
    /// lumped; half-contact conductances combine as thermal resistances.
    pub(super) fn exchange_thermal_contacts(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 || self.thermal_bodies.len() < 2 {
            return;
        }
        let Some(physics) = self.physics.as_ref() else {
            return;
        };
        let mut pairs: Vec<(i32, i32)> = physics
            .get_contacts()
            .iter()
            .filter_map(|c| {
                if c.body_a < 0 || c.body_b < 0 || c.body_a == c.body_b {
                    return None;
                }
                Some((c.body_a.min(c.body_b), c.body_a.max(c.body_b)))
            })
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        for (a, b) in pairs {
            let Some(ia) = self.thermal_bodies.iter().position(|t| t.body_id == a) else {
                continue;
            };
            let Some(ib) = self.thermal_bodies.iter().position(|t| t.body_id == b) else {
                continue;
            };
            let (low, high) = if ia < ib { (ia, ib) } else { (ib, ia) };
            let (left, right) = self.thermal_bodies.split_at_mut(high);
            let first = &mut left[low];
            let second = &mut right[0];
            let ga = first.contact_conductance;
            let gb = second.contact_conductance;
            if ga <= 0.0 || gb <= 0.0 {
                continue;
            }
            let conductance = ga.min(gb) / (1.0 + ga.min(gb) / ga.max(gb));
            if let Err(error) = physics.exchange_heat(
                &mut first.state,
                &mut second.state,
                first.params.heat_capacity,
                second.params.heat_capacity,
                conductance,
                dt,
            ) {
                eprintln!("[THERMAL] heat exchange failed: {error}");
            }
        }
    }

    pub(super) fn exchange_thermal_radiation(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 || dt > 60.0 {
            return;
        }
        self.thermal_radiative_links.retain(|link| {
            self.thermal_bodies
                .iter()
                .any(|body| body.body_id == link.body_a)
                && self
                    .thermal_bodies
                    .iter()
                    .any(|body| body.body_id == link.body_b)
        });
        if self.thermal_radiative_links.is_empty() {
            return;
        }
        let Some(physics) = self.physics.as_ref() else { return };
        if !physics.supports_thermal_radiation_network() {
            eprintln!("[THERMAL] loaded Inertial DLL has no radiative network solver");
            return;
        }

        let mut linked_ids = Vec::with_capacity(self.thermal_radiative_links.len() * 2);
        for link in &self.thermal_radiative_links {
            linked_ids.push(link.body_a);
            linked_ids.push(link.body_b);
        }
        linked_ids.sort_unstable();
        linked_ids.dedup();
        let linked_indices: Vec<usize> = linked_ids.iter().filter_map(|id| {
            self.thermal_bodies.iter().position(|body| body.body_id == *id)
        }).collect();
        if linked_indices.len() != linked_ids.len() { return; }
        let body_indices: std::collections::HashMap<i32, i32> = linked_ids.iter()
            .enumerate().map(|(index, id)| (*id, index as i32)).collect();
        let mut temperatures_k: Vec<f64> = linked_indices.iter()
            .map(|index| f64::from(self.thermal_bodies[*index].state.temperature)).collect();
        let heat_capacities_j_k: Vec<f64> = linked_indices.iter().map(|index| {
            let body = &self.thermal_bodies[*index];
            f64::from(body.state.mass) * f64::from(body.params.heat_capacity)
        }).collect();
        let links: Vec<_> = self.thermal_radiative_links.iter().filter_map(|link| {
            Some(RadiationNetworkLink {
                body_a: *body_indices.get(&link.body_a)?,
                body_b: *body_indices.get(&link.body_b)?,
                effective_area_m2: f64::from(link.effective_area),
            })
        }).collect();
        if let Err(error) = physics.exchange_radiation_network(
            &mut temperatures_k, &heat_capacities_j_k, &links, f64::from(dt),
        ) {
            eprintln!("[THERMAL] radiative network exchange failed: {error}");
            return;
        }
        for (index, temperature) in linked_indices.into_iter().zip(temperatures_k) {
            self.thermal_bodies[index].state.temperature = temperature as f32;
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::plugin::{GPULight, LightConfig, LightPlugin, PhysicsConfig, PhysicsPlugin};

    #[test]
    fn water_air_diffusivity_matches_reference_at_room_temperature() {
        let model = SphericalGasFilmModel::water_vapor_in_air(
            1.0e-3, 298.15, 101_325.0,
        ).unwrap();
        let expected = 2.6538e-5_f32;
        let relative_error = (model.binary_diffusivity_m2_s - expected).abs() / expected;
        assert!(relative_error < 0.01, "D={:.8e} m²/s", model.binary_diffusivity_m2_s);
    }

    #[test]
    #[ignore = "requires locally built Inertial release DLL"]
    fn static_scene_body_burns_and_cleans_up() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let dll = root.join("alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll");
        let mut engine = AlkashEngine::new(320, 240);
        engine.physics = Some(
            PhysicsPlugin::load(
                dll.to_str().unwrap(),
                PhysicsConfig {
                    max_bodies: 8,
                    world_size: 100.0,
                    cell_size: 5.0,
                    solver_iterations: 1,
                    use_simd: 0,
                },
            )
            .expect("load Inertial"),
        );
        let entity = engine.scene.spawn();
        engine.scene.add_mesh_renderer(entity, 0);
        let body_id = engine.add_sphere_body(0.0, 0.0, 0.0, 0.0).unwrap();
        engine.physics_links.push((body_id, entity));
        engine
            .register_thermal_body(ThermalBody {
                body_id,
                entity,
                state: ThermalState {
                    mass: 1.0,
                    fuel_mass: 1.0,
                    temperature: 500.0,
                    burning: 0,
                },
                params: ThermalParams {
                    heat_capacity: 1000.0,
                    ignition_temperature: 400.0,
                    burn_rate: 1.0,
                    oxygen_per_fuel: 1.0,
                    heat_of_combustion: 1000.0,
                    ..Default::default()
                },
                extinction_temperature: None,
                combustion_activation_energy_j_per_mol: None,
                thermal_surface_area_m2: None,
                forced_convection_diameter_m: None,
                gas_surface_accommodation: 1.0,
                air_density: 1.0,
                air_temperature: 300.0,
                oxygen_mass_fraction: STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION,
                atmosphere: None,
                standard_atmosphere: false,
                ablation: None,
                wind_velocity: [0.0; 3],
                oxygen_supply_per_second: 2.0,
                uses_shared_oxygen: false,
                contact_conductance: 0.0,
                flame_light_id: None,
                flame_color: [1.0; 3],
                flame_intensity_per_watt: 0.0,
                flame_range: 0.0,
                last_output: ThermalOutput::default(),
                last_ablation: AblationOutput::default(),
            })
            .unwrap();
        engine.update_thermal_bodies(0.25);
        assert_eq!(engine.thermal_bodies.len(), 1);
        assert!(engine.thermal_bodies[0].state.mass < 1.0);
        assert_eq!(
            engine.physics.as_ref().unwrap().get_body(body_id).is_static,
            1
        );
        engine.update_thermal_bodies(1.0);
        assert!(engine.thermal_bodies.is_empty());
        assert!(engine.physics_links.is_empty());
        assert!(engine.scene.mesh_renderer(entity).is_none());
    }

    #[test]
    #[ignore = "requires locally built Inertial release DLL"]
    fn explicit_radiative_link_heats_distant_body_and_cleans_up() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let dll = root.join("alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll");
        let mut engine = AlkashEngine::new(320, 240);
        engine.physics = Some(
            PhysicsPlugin::load(
                dll.to_str().unwrap(),
                PhysicsConfig {
                    max_bodies: 8,
                    world_size: 100.0,
                    cell_size: 5.0,
                    solver_iterations: 1,
                    use_simd: 0,
                },
            )
            .expect("load Inertial"),
        );
        for (x, temperature) in [(0.0, 1000.0), (4.0, 300.0)] {
            let entity = engine.scene.spawn();
            let body_id = engine.add_sphere_body(x, 0.0, 0.0, 1.0).unwrap();
            engine.physics_links.push((body_id, entity));
            engine
                .register_thermal_body(ThermalBody {
                    body_id,
                    entity,
                    state: ThermalState {
                        mass: 1.0,
                        fuel_mass: 0.0,
                        temperature,
                        burning: 0,
                    },
                    params: ThermalParams {
                        area: 1.0,
                        emissivity: 1.0,
                        heat_capacity: 1000.0,
                        ignition_temperature: 2000.0,
                        ..Default::default()
                    },
                    extinction_temperature: None,
                    combustion_activation_energy_j_per_mol: None,
                    thermal_surface_area_m2: None,
                    forced_convection_diameter_m: None,
                    gas_surface_accommodation: 1.0,
                    air_density: 0.0,
                    air_temperature: 300.0,
                    oxygen_mass_fraction: STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION,
                    atmosphere: None,
                    standard_atmosphere: false,
                    ablation: None,
                    wind_velocity: [0.0; 3],
                    oxygen_supply_per_second: 0.0,
                    uses_shared_oxygen: false,
                    contact_conductance: 0.0,
                    flame_light_id: None,
                    flame_color: [1.0; 3],
                    flame_intensity_per_watt: 0.0,
                    flame_range: 0.0,
                    last_output: ThermalOutput::default(),
                    last_ablation: AblationOutput::default(),
                })
                .unwrap();
        }
        let a = engine.thermal_bodies[0].body_id;
        let b = engine.thermal_bodies[1].body_id;
        assert!(engine
            .add_radiative_thermal_link(RadiativeThermalLink {
                body_a: a,
                body_b: b,
                effective_area: 1.01
            })
            .is_err());
        engine
            .add_radiative_thermal_link(RadiativeThermalLink {
                body_a: a,
                body_b: b,
                effective_area: 1.0,
            })
            .unwrap();
        // All emitting area is reserved for the pair: the ambient update
        // must not leak the same radiative energy into the environment.
        engine.update_thermal_bodies(0.1);
        assert!(
            (engine.thermal_bodies[0].state.temperature
                + engine.thermal_bodies[1].state.temperature
                - 1300.0)
                .abs()
                < 1e-3
        );
        engine.exchange_thermal_radiation(0.1);
        let hot = engine.thermal_bodies[0].state.temperature;
        let cold = engine.thermal_bodies[1].state.temperature;
        assert!(hot < 1000.0 && cold > 300.0);
        assert!((hot + cold - 1300.0).abs() < 1e-3);
        let removed_entity = engine.thermal_bodies[1].entity;
        engine.scene.despawn(removed_entity);
        engine.update_thermal_bodies(0.1);
        assert!(engine.thermal_radiative_links.is_empty());
        assert_eq!(engine.thermal_bodies.len(), 1);
        assert!(
            engine.thermal_bodies[0].state.temperature < hot,
            "surviving body must resume ambient radiation immediately"
        );
        assert!(engine.unregister_thermal_body(a));
        assert!(engine.thermal_radiative_links.is_empty());
    }

    #[test]
    #[ignore = "requires locally built Inertial release DLL"]
    fn touching_bodies_exchange_heat_through_physics_contacts() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let dll = root.join("alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll");
        let mut engine = AlkashEngine::new(320, 240);
        engine.physics = Some(
            PhysicsPlugin::load(
                dll.to_str().unwrap(),
                PhysicsConfig {
                    max_bodies: 8,
                    world_size: 100.0,
                    cell_size: 5.0,
                    solver_iterations: 1,
                    use_simd: 0,
                },
            )
            .expect("load Inertial"),
        );
        for (x, temperature) in [(0.0, 600.0), (0.9, 300.0)] {
            let entity = engine.scene.spawn();
            let body_id = engine.add_sphere_body(x, 0.0, 0.0, 1.0).unwrap();
            engine.physics_links.push((body_id, entity));
            engine
                .register_thermal_body(ThermalBody {
                    body_id,
                    entity,
                    state: ThermalState {
                        mass: 1.0,
                        fuel_mass: 0.0,
                        temperature,
                        burning: 0,
                    },
                    params: ThermalParams {
                        heat_capacity: 1000.0,
                        ignition_temperature: 1000.0,
                        ..Default::default()
                    },
                    extinction_temperature: None,
                    combustion_activation_energy_j_per_mol: None,
                    thermal_surface_area_m2: None,
                    forced_convection_diameter_m: None,
                    gas_surface_accommodation: 1.0,
                    air_density: 0.0,
                    air_temperature: 300.0,
                    oxygen_mass_fraction: STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION,
                    atmosphere: None,
                    standard_atmosphere: false,
                    ablation: None,
                    wind_velocity: [0.0; 3],
                    oxygen_supply_per_second: 0.0,
                    uses_shared_oxygen: false,
                    contact_conductance: 1000.0,
                    flame_light_id: None,
                    flame_color: [1.0; 3],
                    flame_intensity_per_watt: 0.0,
                    flame_range: 0.0,
                    last_output: ThermalOutput::default(),
                    last_ablation: AblationOutput::default(),
                })
                .unwrap();
        }
        engine.physics.as_mut().unwrap().update(0.1, 0.0);
        engine.exchange_thermal_contacts(0.1);
        let hot = engine.thermal_bodies[0].state.temperature;
        let cold = engine.thermal_bodies[1].state.temperature;
        assert!(hot < 600.0 && cold > 300.0);
        assert!((hot + cold - 900.0).abs() < 1e-3);
    }

    #[test]
    #[ignore = "requires locally built Inertial release DLL"]
    fn shared_reservoir_is_consumed_by_two_bodies() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let dll = root.join("alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll");
        let mut engine = AlkashEngine::new(320, 240);
        engine.physics = Some(
            PhysicsPlugin::load(
                dll.to_str().unwrap(),
                PhysicsConfig {
                    max_bodies: 8,
                    world_size: 100.0,
                    cell_size: 5.0,
                    solver_iterations: 1,
                    use_simd: 0,
                },
            )
            .expect("load Inertial"),
        );
        engine.set_shared_oxygen_mass(Some(0.1)).unwrap();
        for x in [0.0, 4.0] {
            let entity = engine.scene.spawn();
            let body_id = engine.add_sphere_body(x, 0.0, 0.0, 1.0).unwrap();
            engine.physics_links.push((body_id, entity));
            engine
                .register_thermal_body(ThermalBody {
                    body_id,
                    entity,
                    state: ThermalState {
                        mass: 1.0,
                        fuel_mass: 0.5,
                        temperature: 500.0,
                        burning: 0,
                    },
                    params: ThermalParams {
                        heat_capacity: 1000.0,
                        ignition_temperature: 400.0,
                        burn_rate: 1.0,
                        oxygen_per_fuel: 1.0,
                        heat_of_combustion: 0.0,
                        ..Default::default()
                    },
                    extinction_temperature: None,
                    combustion_activation_energy_j_per_mol: None,
                    thermal_surface_area_m2: None,
                    forced_convection_diameter_m: None,
                    gas_surface_accommodation: 1.0,
                    air_density: 1.225,
                    air_temperature: 293.15,
                    oxygen_mass_fraction: STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION,
                    atmosphere: None,
                    standard_atmosphere: false,
                    ablation: None,
                    wind_velocity: [0.0; 3],
                    oxygen_supply_per_second: 1.0,
                    uses_shared_oxygen: true,
                    contact_conductance: 0.0,
                    flame_light_id: None,
                    flame_color: [1.0; 3],
                    flame_intensity_per_watt: 0.0,
                    flame_range: 0.0,
                    last_output: ThermalOutput::default(),
                    last_ablation: AblationOutput::default(),
                })
                .unwrap();
        }
        engine.update_thermal_bodies(0.1);
        assert_eq!(engine.thermal_bodies.len(), 2);
        let a = engine.thermal_bodies[0].last_output.oxygen_consumed;
        let b = engine.thermal_bodies[1].last_output.oxygen_consumed;
        assert!((a - 0.05).abs() < 1e-5 && (b - 0.05).abs() < 1e-5);
        assert!(engine.shared_oxygen_mass().unwrap() < 1e-6);
        engine.update_thermal_bodies(0.1);
        assert!(engine
            .thermal_bodies
            .iter()
            .all(|body| body.last_output.oxygen_consumed < 1e-6));
        assert!(engine
            .thermal_bodies
            .iter()
            .all(|body| body.state.burning == 0));

        // A nearly empty body must not reserve the same oxygen as a full one.
        engine.thermal_bodies[0].state.fuel_mass = 0.01;
        engine.set_shared_oxygen_mass(Some(0.1)).unwrap();
        engine.update_thermal_bodies(0.1);
        let a = engine.thermal_bodies[0].last_output.oxygen_consumed;
        let b = engine.thermal_bodies[1].last_output.oxygen_consumed;
        assert!((a - 0.1 / 11.0).abs() < 1e-5 && (b - 1.0 / 11.0).abs() < 1e-5);
        assert!(engine.shared_oxygen_mass().unwrap() < 1e-5);

        // A hot Arrhenius body requests more of the finite oxygen reservoir
        // than an otherwise identical body at the ignition reference
        // temperature. This keeps proportional allocation consistent with
        // the kinetic rate used by the thermal kernel.
        engine.set_shared_oxygen_mass(Some(0.1)).unwrap();
        for (index, body) in engine.thermal_bodies.iter_mut().enumerate() {
            let rigid_mass = engine
                .physics
                .as_ref()
                .unwrap()
                .get_body(body.body_id)
                .mass;
            body.state.mass = rigid_mass;
            body.state.fuel_mass = rigid_mass;
            body.state.temperature = if index == 0 { 800.0 } else { 400.0 };
            body.state.burning = 0;
            body.params.heat_transfer = 0.0;
            body.params.burn_rate = 1.0;
            body.params.oxygen_per_fuel = 1.0;
            body.params.heat_of_combustion = 0.0;
            body.oxygen_supply_per_second = 10.0;
            body.combustion_activation_energy_j_per_mol =
                (index == 0).then_some(100_000.0);
        }
        engine.update_thermal_bodies(0.1);
        let hot_consumption = engine.thermal_bodies[0].last_output.oxygen_consumed;
        let reference_consumption = engine.thermal_bodies[1].last_output.oxygen_consumed;
        assert!(hot_consumption > reference_consumption * 5.0);
        assert!(hot_consumption + reference_consumption <= 0.1 + 1e-5);
        assert!(engine.shared_oxygen_mass().unwrap() < 1e-5);
    }

    /// Run explicitly after building both release DLLs; exercises the actual
    /// dynamic ABI, Inertial, FirstFires and the engine's component lifecycle.
    #[test]
    #[ignore = "requires locally built Inertial and FirstFires release DLLs"]
    fn real_plugins_update_and_cleanup_thermal_scene() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap();
        let inertial =
            root.join("alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll");
        let firstfires = root.join("alkash3d-FirstFires/target/release/alkash3d_firstfires.dll");
        let mut engine = AlkashEngine::new(320, 240);
        engine.physics = Some(
            PhysicsPlugin::load(
                inertial.to_str().unwrap(),
                PhysicsConfig {
                    max_bodies: 16,
                    world_size: 100.0,
                    cell_size: 5.0,
                    solver_iterations: 1,
                    use_simd: 0,
                },
            )
            .expect("load Inertial"),
        );
        engine.lights = Some(
            LightPlugin::load(
                firstfires.to_str().unwrap(),
                std::ptr::null_mut(),
                LightConfig {
                    max_lights: 16,
                    tile_size: 16,
                    far_plane: 50.0,
                    lod_distances: [10.0, 25.0, 50.0],
                    grid_cell_size: 10.0,
                },
            )
            .expect("load FirstFires"),
        );
        let entity = engine.scene.spawn();
        engine.scene.add_mesh_renderer(entity, 0);
        let body_id = engine.add_sphere_body(0.0, 0.0, 0.0, 1.0).unwrap();
        engine.physics_links.push((body_id, entity));
        let light = GPULight {
            position: [0.0, 0.0, 0.0, 0.0],
            color: [1.0, 0.5, 0.1, 0.0],
            direction: [0.0, -1.0, 0.0, 8.0],
            params: [0.0; 4],
        };
        let light_id = engine.lights.as_mut().unwrap().add_light(&light);
        engine
            .register_thermal_body(ThermalBody {
                body_id,
                entity,
                state: ThermalState {
                    mass: 1.0,
                    fuel_mass: 1.0,
                    temperature: 500.0,
                    burning: 0,
                },
                params: ThermalParams {
                    heat_capacity: 1000.0,
                    ignition_temperature: 400.0,
                    burn_rate: 1.0,
                    oxygen_per_fuel: 1.0,
                    heat_of_combustion: 1000.0,
                    ..Default::default()
                },
                extinction_temperature: None,
                combustion_activation_energy_j_per_mol: None,
                thermal_surface_area_m2: None,
                forced_convection_diameter_m: None,
                gas_surface_accommodation: 1.0,
                air_density: 1.0,
                air_temperature: 300.0,
                oxygen_mass_fraction: STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION,
                atmosphere: None,
                standard_atmosphere: false,
                ablation: None,
                wind_velocity: [0.0; 3],
                oxygen_supply_per_second: 2.0,
                uses_shared_oxygen: false,
                contact_conductance: 0.0,
                flame_light_id: Some(light_id),
                flame_color: [1.0, 0.5, 0.1],
                flame_intensity_per_watt: 0.001,
                flame_range: 8.0,
                last_output: ThermalOutput::default(),
                last_ablation: AblationOutput::default(),
            })
            .unwrap();
        engine.update_thermal_bodies(0.25);
        assert_eq!(engine.thermal_bodies.len(), 1);
        assert!(engine.thermal_bodies[0].last_output.combustion_power > 0.0);
        assert!(engine.physics.as_ref().unwrap().get_body(body_id).mass < 1.0);
        let lights = engine.lights.as_mut().unwrap();
        lights.cull(
            [0.0; 3],
            &[
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            0.25,
        );
        assert!(lights.get_gpu_lights().iter().any(|l| l.color[3] > 0.0));
        engine.update_thermal_bodies(1.0);
        assert!(engine.thermal_bodies.is_empty());
        assert!(engine.physics_links.is_empty());
        assert!(engine.scene.mesh_renderer(entity).is_none());
        let lights = engine.lights.as_ref().unwrap();
        assert_eq!((lights.api.get_lights_count)(lights.instance), 0);
    }
}
