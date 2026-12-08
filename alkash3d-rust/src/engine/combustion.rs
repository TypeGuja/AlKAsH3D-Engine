//! Element-balanced, per-cycle fuel oxidation bookkeeping.
//!
//! This module calculates element-balanced cycle products for a caller-supplied
//! empirical fuel formula and feeds the engine-owned exhaust queue. It is not
//! a flame-rate or cylinder-pressure solver: burn fraction, carbon split to
//! CO/soot, and trapped intake inventory come from the engine model/config.

use std::collections::{HashMap, VecDeque};

use crate::scene::EntityId;
use crate::plugin::{
    OctaneCombustionInput, PhysicsPlugin, ThermalNoxParams, ThermalNoxState,
};
use super::{
    nasa9_gas_log_equilibrium_kp, AlkashEngine, ElementalComposition, Nasa9Gas, Nasa9Thermo,
};

/// Exact molecular models available for unburned-fuel sensible energy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuelThermodynamicSpecies {
    Hydrogen,
    Methane,
    Propane,
    NButane,
    Isooctane,
    Methanol,
    Ethanol,
}

/// Empirical fuel formula for one mole: CHONS plus halogens, and optional extra
/// element mass handled by an explicit oxide or inert-residue rule. The fuel
/// formula and lower heating value must describe the same material and phase.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ElementalFuelFormula {
    pub carbon: f64,
    pub hydrogen: f64,
    pub oxygen: f64,
    pub nitrogen: f64,
    pub sulfur: f64,
    /// Halogen atom counts. During primary oxidation, available hydrogen is
    /// assigned to HX products in F/Cl/Br/I order; remaining halogen leaves as
    /// X2 gas. This is a balanced product rule, not a kinetic prediction.
    pub fluorine: f64,
    pub chlorine: f64,
    pub bromine: f64,
    pub iodine: f64,
    /// Mass per mole of fuel from elements carried out unchanged as solid
    /// residue. Enable this explicitly when using the extended formula parser;
    /// these atoms are not treated as chemically inert by nature.
    pub inert_residue_molar_mass_kg_per_mol: f64,
    /// Molar mass of additional elements oxidized by the explicit oxide-rule
    /// constructor (selected alkali, alkaline-earth, and metal oxides).
    pub oxide_forming_element_mass_kg_per_mol: f64,
    /// O2 consumed to convert those oxide-forming atoms to their configured
    /// solid oxides, per mole of fuel formula.
    pub oxide_oxygen_demand_moles_per_mole: f64,
    /// Lower heating value in J/kg of fuel. Water in complete-combustion
    /// products is treated as vapour.
    pub lower_heating_value_j_kg: f64,
    /// Optional molecular identity for exact unburned-fuel thermodynamics.
    /// Elemental formula alone does not determine molecular structure or phase.
    pub thermodynamic_species: Option<FuelThermodynamicSpecies>,
}

/// Caller-selected complete oxidation rule for one additional element.
/// `o2_moles_per_atom` is the moles of O2 required per mole of this element
/// atom to form the declared solid-oxide product. The resulting oxide is
/// carried in the cycle's solid-residue mass; this compact model does not
/// distinguish individual ash compounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FuelOxideRule {
    pub atomic_number: u8,
    pub o2_moles_per_atom: f64,
}

impl ElementalFuelFormula {
    /// Build a combustible fuel from a CHONS/halogen formula and declared
    /// lower heating value. Other elements need an explicit product rule.
    pub fn from_chemical_formula(
        formula: &str,
        lower_heating_value_j_kg: f64,
    ) -> Result<Self, &'static str> {
        let composition = ElementalComposition::from_formula(formula)?;
        Self::from_composition(&composition, lower_heating_value_j_kg)
    }

    /// Build a fuel while retaining unsupported formula elements unchanged as
    /// solid residue. Halogens use the built-in HX/X2 product rule.
    pub fn from_chemical_formula_with_inert_residue(
        formula: &str,
        lower_heating_value_j_kg: f64,
    ) -> Result<Self, &'static str> {
        let composition = ElementalComposition::from_formula(formula)?;
        Self::from_composition_with_inert_residue(&composition, lower_heating_value_j_kg)
    }

    /// Build a general fuel formula using explicit complete-oxidation rules
    /// for selected metals and metalloids. Other extra elements remain in
    /// solid residue; caller supplies the fuel LHV.
    pub fn from_chemical_formula_with_oxide_products(
        formula: &str,
        lower_heating_value_j_kg: f64,
    ) -> Result<Self, &'static str> {
        let composition = ElementalComposition::from_formula(formula)?;
        Self::from_composition_with_oxide_products(&composition, lower_heating_value_j_kg)
    }

    /// Build a formula with caller-selected oxide products for any additional
    /// periodic-table elements. Unconfigured extra elements are retained as
    /// inert solid residue. Supply an O2-per-atom rule for each element that
    /// should oxidize; its LHV must describe that chosen final product mix.
    pub fn from_chemical_formula_with_oxide_rules(
        formula: &str,
        lower_heating_value_j_kg: f64,
        rules: &[FuelOxideRule],
    ) -> Result<Self, &'static str> {
        let composition = ElementalComposition::from_formula(formula)?;
        Self::from_composition_with_oxide_rules(
            &composition,
            lower_heating_value_j_kg,
            rules,
        )
    }

    /// Combine combustible components specified by mass share. The result is
    /// an equivalent empirical formula with the correct mixture molar mass
    /// and mass-weighted lower heating value for cycle calculations.
    pub fn blend_by_mass(
        components: &[(Self, f64)],
    ) -> Result<Self, &'static str> {
        if components.is_empty()
            || components.iter().any(|(_, share)| !share.is_finite() || *share < 0.0)
        {
            return Err("fuel blend needs finite nonnegative component mass shares");
        }
        let share_sum: f64 = components.iter().map(|(_, share)| *share).sum();
        if !share_sum.is_finite() || share_sum <= 0.0 {
            return Err("fuel blend mass shares must have a positive finite sum");
        }

        let mut mol_per_kg = 0.0;
        for (component, share) in components {
            if *share == 0.0 {
                continue;
            }
            mol_per_kg += (*share / share_sum) / component.molar_mass_kg_per_mol()?;
        }
        if !mol_per_kg.is_finite() || mol_per_kg <= 0.0 {
            return Err("fuel blend has invalid component molar masses");
        }

        let mut blend = Self::default();
        let mut thermodynamic_species = None;
        let mut thermodynamic_species_is_consistent = true;
        for (component, share) in components {
            let mass_share = *share / share_sum;
            if mass_share == 0.0 {
                continue;
            }
            let component_moles_per_kg = mass_share / component.molar_mass_kg_per_mol()?;
            let mole_share = component_moles_per_kg / mol_per_kg;
            if blend.lower_heating_value_j_kg == 0.0 {
                thermodynamic_species = component.thermodynamic_species;
            } else if thermodynamic_species != component.thermodynamic_species {
                thermodynamic_species_is_consistent = false;
            }
            blend.carbon += component.carbon * mole_share;
            blend.hydrogen += component.hydrogen * mole_share;
            blend.oxygen += component.oxygen * mole_share;
            blend.nitrogen += component.nitrogen * mole_share;
            blend.sulfur += component.sulfur * mole_share;
            blend.fluorine += component.fluorine * mole_share;
            blend.chlorine += component.chlorine * mole_share;
            blend.bromine += component.bromine * mole_share;
            blend.iodine += component.iodine * mole_share;
            blend.inert_residue_molar_mass_kg_per_mol +=
                component.inert_residue_molar_mass_kg_per_mol * mole_share;
            blend.oxide_forming_element_mass_kg_per_mol +=
                component.oxide_forming_element_mass_kg_per_mol * mole_share;
            blend.oxide_oxygen_demand_moles_per_mole +=
                component.oxide_oxygen_demand_moles_per_mole * mole_share;
            blend.lower_heating_value_j_kg +=
                component.lower_heating_value_j_kg * mass_share;
        }
        blend.thermodynamic_species = if thermodynamic_species_is_consistent {
            thermodynamic_species
        } else {
            None
        };
        let expected_molar_mass = 1.0 / mol_per_kg;
        let actual_molar_mass = blend.molar_mass_kg_per_mol()?;
        if (actual_molar_mass - expected_molar_mass).abs()
            > 2.0e-6 * expected_molar_mass.max(1.0e-9)
        {
            return Err("fuel blend elemental mass does not match component mass shares");
        }
        Ok(blend)
    }

    /// Convert a formula to the active CHONS/halogen oxidation subset. This
    /// strict constructor rejects additional elements; use an explicit
    /// product-rule constructor for those fuels.
    pub fn from_composition(
        composition: &ElementalComposition,
        lower_heating_value_j_kg: f64,
    ) -> Result<Self, &'static str> {
        if !lower_heating_value_j_kg.is_finite() || lower_heating_value_j_kg <= 0.0 {
            return Err("fuel heating value must be finite and positive");
        }
        let supported = [0, 5, 6, 7, 8, 15, 16, 34, 52];
        if composition.atom_counts.iter().enumerate().any(|(index, count)| {
            !count.is_finite() || *count < 0.0
                || (*count > 0.0 && !supported.contains(&index))
        }) {
            return Err("combustion products are not configured for every element in this fuel");
        }
        let formula = Self {
            hydrogen: composition.atom_counts[0],
            carbon: composition.atom_counts[5],
            nitrogen: composition.atom_counts[6],
            oxygen: composition.atom_counts[7],
            sulfur: composition.atom_counts[15],
            fluorine: composition.atom_counts[8],
            chlorine: composition.atom_counts[16],
            bromine: composition.atom_counts[34],
            iodine: composition.atom_counts[52],
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            lower_heating_value_j_kg,
            thermodynamic_species: None,
        };
        formula.molar_mass_kg_per_mol()?;
        Ok(formula)
    }

    pub fn from_composition_with_inert_residue(
        composition: &ElementalComposition,
        lower_heating_value_j_kg: f64,
    ) -> Result<Self, &'static str> {
        if !lower_heating_value_j_kg.is_finite() || lower_heating_value_j_kg <= 0.0 {
            return Err("fuel heating value must be finite and positive");
        }
        if composition.atom_counts.iter().any(|count| !count.is_finite() || *count < 0.0) {
            return Err("fuel element counts must be finite and nonnegative");
        }
        let mut formula = Self {
            hydrogen: composition.atom_counts[0],
            carbon: composition.atom_counts[5],
            nitrogen: composition.atom_counts[6],
            oxygen: composition.atom_counts[7],
            sulfur: composition.atom_counts[15],
            fluorine: composition.atom_counts[8],
            chlorine: composition.atom_counts[16],
            bromine: composition.atom_counts[34],
            iodine: composition.atom_counts[52],
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            lower_heating_value_j_kg,
            thermodynamic_species: None,
        };
        let full_mass = composition.molar_mass_kg_per_mol()?;
        let reactive_mass = formula.reactive_molar_mass_kg_per_mol()?;
        if reactive_mass <= 0.0 {
            return Err("inert-residue formula must also contain configured fuel elements");
        }
        if full_mass + 1.0e-12 < reactive_mass {
            return Err("fuel composition has an inconsistent molar mass");
        }
        formula.inert_residue_molar_mass_kg_per_mol = (full_mass - reactive_mass).max(0.0);
        formula.molar_mass_kg_per_mol()?;
        Ok(formula)
    }

    pub fn from_composition_with_oxide_products(
        composition: &ElementalComposition,
        lower_heating_value_j_kg: f64,
    ) -> Result<Self, &'static str> {
        let rules: Vec<_> = (1..=118)
            .filter_map(|atomic_number| {
                oxide_oxygen_demand_per_atom(atomic_number).map(|o2_moles_per_atom| {
                    FuelOxideRule { atomic_number, o2_moles_per_atom }
                })
            })
            .collect();
        Self::from_composition_with_oxide_rules(composition, lower_heating_value_j_kg, &rules)
    }

    pub fn from_composition_with_oxide_rules(
        composition: &ElementalComposition,
        lower_heating_value_j_kg: f64,
        rules: &[FuelOxideRule],
    ) -> Result<Self, &'static str> {
        if !lower_heating_value_j_kg.is_finite() || lower_heating_value_j_kg <= 0.0
            || composition.atom_counts.iter().any(|count| !count.is_finite() || *count < 0.0)
        {
            return Err("fuel formula or heating value is invalid");
        }
        let mut oxygen_rule_by_element = [0.0_f64; 118];
        for rule in rules {
            let Some(index) = rule.atomic_number.checked_sub(1).map(usize::from) else {
                return Err("oxide-rule atomic number must be in the range 1..=118");
            };
            if index >= oxygen_rule_by_element.len()
                || !rule.o2_moles_per_atom.is_finite()
                || rule.o2_moles_per_atom <= 0.0
                || oxygen_rule_by_element[index] != 0.0
                || [1, 6, 7, 8, 9, 16, 17, 35, 53].contains(&rule.atomic_number)
            {
                return Err("oxide rule is invalid, duplicated, or conflicts with a built-in fuel element");
            }
            oxygen_rule_by_element[index] = rule.o2_moles_per_atom;
        }
        let mut fuel = Self {
            hydrogen: composition.atom_counts[0],
            carbon: composition.atom_counts[5],
            nitrogen: composition.atom_counts[6],
            oxygen: composition.atom_counts[7],
            sulfur: composition.atom_counts[15],
            fluorine: composition.atom_counts[8],
            chlorine: composition.atom_counts[16],
            bromine: composition.atom_counts[34],
            iodine: composition.atom_counts[52],
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            lower_heating_value_j_kg,
            thermodynamic_species: None,
        };
        let full_mass = composition.molar_mass_kg_per_mol()?;
        let reactive_mass = fuel.reactive_molar_mass_kg_per_mol()?;
        let mut other_mass = 0.0;
        for (index, amount) in composition.atom_counts.iter().copied().enumerate() {
            if amount == 0.0 || [0, 5, 6, 7, 8, 15, 16, 34, 52].contains(&index) {
                continue;
            }
            let element = super::element_by_atomic_number((index + 1) as u8)
                .ok_or("fuel formula contains an unknown element")?;
            let atomic_mass = element.standard_atomic_weight_g_mol
                .ok_or("fuel uses an element that needs an explicit isotope mass")?
                * 0.001;
            let oxygen_per_atom = oxygen_rule_by_element[index];
            if oxygen_per_atom > 0.0 {
                fuel.oxide_forming_element_mass_kg_per_mol += amount * atomic_mass;
                fuel.oxide_oxygen_demand_moles_per_mole += amount * oxygen_per_atom;
            } else {
                other_mass += amount * atomic_mass;
            }
        }
        fuel.inert_residue_molar_mass_kg_per_mol = other_mass;
        let accounted_mass = reactive_mass + fuel.oxide_forming_element_mass_kg_per_mol + other_mass;
        if reactive_mass + fuel.oxide_forming_element_mass_kg_per_mol <= 0.0
            || !full_mass.is_finite()
            || (full_mass - accounted_mass).abs() > 2.0e-8
        {
            return Err("fuel formula mass could not be split into configured products");
        }
        fuel.molar_mass_kg_per_mol()?;
        if fuel.stoichiometric_oxygen_moles_per_mole()? <= 0.0 {
            return Err("fuel oxidation rules require a positive oxygen demand");
        }
        Ok(fuel)
    }

    fn reactive_molar_mass_kg_per_mol(self) -> Result<f64, &'static str> {
        let mass = self.carbon * 0.012_011 + self.hydrogen * 0.001_008
            + self.oxygen * 0.015_999 + self.nitrogen * 0.014_007
            + self.sulfur * 0.032_060 + self.fluorine * 0.018_998
            + self.chlorine * 0.035_45 + self.bromine * 0.079_904
            + self.iodine * 0.126_90;
        if mass.is_finite() && mass >= 0.0 {
            Ok(mass)
        } else {
            Err("configured fuel molar mass is invalid")
        }
    }

    pub fn molar_mass_kg_per_mol(self) -> Result<f64, &'static str> {
        let counts = [self.carbon, self.hydrogen, self.oxygen, self.nitrogen, self.sulfur,
            self.fluorine, self.chlorine, self.bromine, self.iodine,
            self.inert_residue_molar_mass_kg_per_mol,
            self.oxide_forming_element_mass_kg_per_mol,
            self.oxide_oxygen_demand_moles_per_mole];
        if counts.iter().any(|value| !value.is_finite() || *value < 0.0)
            || !self.lower_heating_value_j_kg.is_finite()
            || self.lower_heating_value_j_kg <= 0.0
        {
            return Err("fuel formula and heating value must be finite and nonnegative/positive");
        }
        if !self.thermodynamic_species_matches_formula() {
            return Err("fuel thermodynamic species does not match its elemental formula");
        }
        let reactive_mass = self.reactive_molar_mass_kg_per_mol()?;
        let mass = reactive_mass + self.inert_residue_molar_mass_kg_per_mol
            + self.oxide_forming_element_mass_kg_per_mol;
        if !mass.is_finite() || mass <= 0.0
            || reactive_mass + self.oxide_forming_element_mass_kg_per_mol <= 0.0
        {
            return Err("fuel formula has no configured combustible-element mass");
        }
        Ok(mass)
    }

    fn thermodynamic_species_matches_formula(self) -> bool {
        const TOLERANCE: f64 = 1.0e-10;
        let all_unmodeled_elements_zero = self.nitrogen.abs() <= TOLERANCE
            && self.sulfur.abs() <= TOLERANCE
            && self.fluorine.abs() <= TOLERANCE
            && self.chlorine.abs() <= TOLERANCE
            && self.bromine.abs() <= TOLERANCE
            && self.iodine.abs() <= TOLERANCE
            && self.inert_residue_molar_mass_kg_per_mol.abs() <= TOLERANCE
            && self.oxide_forming_element_mass_kg_per_mol.abs() <= TOLERANCE
            && self.oxide_oxygen_demand_moles_per_mole.abs() <= TOLERANCE;
        match self.thermodynamic_species {
            None => true,
            Some(FuelThermodynamicSpecies::Hydrogen) => all_unmodeled_elements_zero
                && self.oxygen.abs() <= TOLERANCE
                && self.carbon.abs() <= TOLERANCE
                && (self.hydrogen - 2.0).abs() <= TOLERANCE,
            Some(FuelThermodynamicSpecies::Methane) => all_unmodeled_elements_zero
                && self.oxygen.abs() <= TOLERANCE
                && (self.carbon - 1.0).abs() <= TOLERANCE
                && (self.hydrogen - 4.0).abs() <= TOLERANCE,
            Some(FuelThermodynamicSpecies::Propane) => all_unmodeled_elements_zero
                && self.oxygen.abs() <= TOLERANCE
                && (self.carbon - 3.0).abs() <= TOLERANCE
                && (self.hydrogen - 8.0).abs() <= TOLERANCE,
            Some(FuelThermodynamicSpecies::NButane) => all_unmodeled_elements_zero
                && self.oxygen.abs() <= TOLERANCE
                && (self.carbon - 4.0).abs() <= TOLERANCE
                && (self.hydrogen - 10.0).abs() <= TOLERANCE,
            Some(FuelThermodynamicSpecies::Isooctane) => all_unmodeled_elements_zero
                && self.oxygen.abs() <= TOLERANCE
                && (self.carbon - 8.0).abs() <= TOLERANCE
                && (self.hydrogen - 18.0).abs() <= TOLERANCE,
            Some(FuelThermodynamicSpecies::Methanol) => all_unmodeled_elements_zero
                && (self.carbon - 1.0).abs() <= TOLERANCE
                && (self.hydrogen - 4.0).abs() <= TOLERANCE
                && (self.oxygen - 1.0).abs() <= TOLERANCE,
            Some(FuelThermodynamicSpecies::Ethanol) => all_unmodeled_elements_zero
                && (self.carbon - 2.0).abs() <= TOLERANCE
                && (self.hydrogen - 6.0).abs() <= TOLERANCE
                && (self.oxygen - 1.0).abs() <= TOLERANCE,
            Some(_) => false,
        }
    }

    /// Attach NASA-9 thermochemistry to a matching pure-molecule formula.
    /// Unknown fuels retain the mixture fallback.
    pub fn with_thermodynamic_species(
        mut self,
        species: FuelThermodynamicSpecies,
    ) -> Result<Self, &'static str> {
        self.thermodynamic_species = Some(species);
        if !self.thermodynamic_species_matches_formula() {
            return Err("fuel thermodynamic species does not match the supported molecular formula");
        }
        Ok(self)
    }

    /// Oxygen needed per mole of fuel for the selected carbon products.
    /// Carbon not sent to CO or soot becomes CO2; hydrogen left after HX
    /// formation becomes H2O; sulfur becomes SO2. Fuel-bound oxygen reduces
    /// the external O2 demand.
    pub fn oxygen_demand_moles_per_mole(
        self,
        carbon_to_co_fraction: f64,
        carbon_to_soot_fraction: f64,
    ) -> Result<f64, &'static str> {
        self.molar_mass_kg_per_mol()?;
        if !carbon_to_co_fraction.is_finite()
            || !carbon_to_soot_fraction.is_finite()
            || !(0.0..=1.0).contains(&carbon_to_co_fraction)
            || !(0.0..=1.0).contains(&carbon_to_soot_fraction)
            || carbon_to_co_fraction + carbon_to_soot_fraction > 1.0
            || (self.carbon == 0.0
                && (carbon_to_co_fraction > 0.0 || carbon_to_soot_fraction > 0.0))
        {
            return Err("combustion product split is invalid for this fuel formula");
        }
        let co2_fraction = 1.0 - carbon_to_co_fraction - carbon_to_soot_fraction;
        let hydrogen_for_water = (self.hydrogen
            - self.fluorine - self.chlorine - self.bromine - self.iodine).max(0.0);
        let oxygen_demand = self.carbon
            * (co2_fraction + 0.5 * carbon_to_co_fraction)
            + 0.25 * hydrogen_for_water
            + self.sulfur
            - 0.5 * self.oxygen
            + self.oxide_oxygen_demand_moles_per_mole;
        if !oxygen_demand.is_finite() {
            return Err("fuel oxygen demand is non-finite");
        }
        Ok(oxygen_demand.max(0.0))
    }

    /// Theoretical external oxygen demand for complete oxidation to CO2, H2O
    /// and SO2, in moles of O2 per mole of fuel.
    pub fn stoichiometric_oxygen_moles_per_mole(self) -> Result<f64, &'static str> {
        self.oxygen_demand_moles_per_mole(0.0, 0.0)
    }

    const fn isooctane_with_lhv(lower_heating_value_j_kg: f64) -> Self {
        Self {
            carbon: 8.0,
            hydrogen: 18.0,
            oxygen: 0.0,
            nitrogen: 0.0,
            sulfur: 0.0,
            fluorine: 0.0,
            chlorine: 0.0,
            bromine: 0.0,
            iodine: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            lower_heating_value_j_kg,
            thermodynamic_species: Some(FuelThermodynamicSpecies::Isooctane),
        }
    }

    /// Pure 2,2,4-trimethylpentane (C8H18). LHV is 44.34 MJ/kg, derived
    /// from NIST's liquid heat of combustion with product water as vapor.
    pub const fn isooctane() -> Self {
        Self::isooctane_with_lhv(44.34e6)
    }

    /// Gasoline represented by an isooctane formula and a 43 MJ/kg blend LHV.
    /// Real retail gasoline is a mixture, so this is a surrogate, not pure C8H18.
    pub const fn gasoline_isooctane() -> Self {
        Self::isooctane_with_lhv(43.0e6)
    }

    pub const fn hydrogen() -> Self {
        Self { carbon: 0.0, hydrogen: 2.0, oxygen: 0.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 120.0e6,
            thermodynamic_species: Some(FuelThermodynamicSpecies::Hydrogen) }
    }

    pub const fn methane() -> Self {
        Self { carbon: 1.0, hydrogen: 4.0, oxygen: 0.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 50.0e6,
            thermodynamic_species: Some(FuelThermodynamicSpecies::Methane) }
    }

    pub const fn propane() -> Self {
        Self { carbon: 3.0, hydrogen: 8.0, oxygen: 0.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 46.4e6,
            thermodynamic_species: Some(FuelThermodynamicSpecies::Propane) }
    }

    /// Methanol (CH3OH), lower heating value around 19.9 MJ/kg.
    pub const fn methanol() -> Self {
        Self { carbon: 1.0, hydrogen: 4.0, oxygen: 1.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 19.9e6,
            thermodynamic_species: Some(FuelThermodynamicSpecies::Methanol) }
    }

    /// n-Butane (C4H10), representative gaseous LPG component. LHV is
    /// 45.72 MJ/kg from NIST ΔcH° = -2877.5 kJ/mol with product water as vapor;
    /// 49.5 MJ/kg is HHV with liquid product water.
    pub const fn butane() -> Self {
        Self { carbon: 4.0, hydrogen: 10.0, oxygen: 0.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 45.72e6,
            thermodynamic_species: Some(FuelThermodynamicSpecies::NButane) }
    }

    /// Dodecane (C12H26), a diesel/kerosene-range surrogate rather than a
    /// claim that commercial diesel or kerosene has a single molecular formula.
    pub const fn dodecane_surrogate() -> Self {
        Self { carbon: 12.0, hydrogen: 26.0, oxygen: 0.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 44.0e6, thermodynamic_species: None }
    }

    /// Ammonia (NH3), used in combustion and co-firing models.
    pub const fn ammonia() -> Self {
        Self { carbon: 0.0, hydrogen: 3.0, oxygen: 0.0, nitrogen: 1.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 18.6e6, thermodynamic_species: None }
    }

    pub const fn ethanol() -> Self {
        Self { carbon: 2.0, hydrogen: 6.0, oxygen: 1.0, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 26.8e6,
            thermodynamic_species: Some(FuelThermodynamicSpecies::Ethanol) }
    }

    pub const fn dry_wood_empirical() -> Self {
        Self { carbon: 1.0, hydrogen: 1.44, oxygen: 0.66, nitrogen: 0.0,
            inert_residue_molar_mass_kg_per_mol: 0.0,
            oxide_forming_element_mass_kg_per_mol: 0.0,
            oxide_oxygen_demand_moles_per_mole: 0.0,
            sulfur: 0.0, fluorine: 0.0, chlorine: 0.0, bromine: 0.0, iodine: 0.0,
            lower_heating_value_j_kg: 15.0e6, thermodynamic_species: None }
    }
}

fn oxide_oxygen_demand_per_atom(atomic_number: u8) -> Option<f64> {
    match atomic_number {
        3 | 11 | 19 => Some(0.25), // Li2O, Na2O, K2O
        5 => Some(0.75),            // B2O3
        12 | 20 | 28 | 29 | 30 => Some(0.5), // MgO, CaO, NiO, CuO, ZnO
        13 => Some(0.75),           // Al2O3
        14 | 40 => Some(1.0),       // SiO2, ZrO2
        15 => Some(1.25),           // P2O5
        22 => Some(1.0),            // TiO2
        24 | 26 => Some(0.75),      // Cr2O3, Fe2O3
        _ => None,
    }
}

/// Gas-phase species retained in or released from one cylinder cycle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExhaustGasMoles {
    pub carbon_dioxide: f64,
    pub water_vapor: f64,
    pub hydrogen: f64,
    pub oxygen: f64,
    pub nitrogen: f64,
    pub nitric_oxide: f64,
    pub nitrogen_dioxide: f64,
    pub argon: f64,
    pub carbon_monoxide: f64,
    pub sulfur_dioxide: f64,
    pub hydrogen_fluoride: f64,
    pub hydrogen_chloride: f64,
    pub hydrogen_bromide: f64,
    pub hydrogen_iodide: f64,
    /// Moles of diatomic X2 molecules remaining after HX formation.
    pub fluorine: f64,
    pub chlorine: f64,
    pub bromine: f64,
    pub iodine: f64,
}

impl ExhaustGasMoles {
    /// Molar inventory for one tracked gas species.
    pub fn moles_of(self, species: ExhaustSpecies) -> f64 {
        match species {
            ExhaustSpecies::CarbonDioxide => self.carbon_dioxide,
            ExhaustSpecies::WaterVapor => self.water_vapor,
            ExhaustSpecies::Hydrogen => self.hydrogen,
            ExhaustSpecies::Oxygen => self.oxygen,
            ExhaustSpecies::Nitrogen => self.nitrogen,
            ExhaustSpecies::NitricOxide => self.nitric_oxide,
            ExhaustSpecies::NitrogenDioxide => self.nitrogen_dioxide,
            ExhaustSpecies::Argon => self.argon,
            ExhaustSpecies::CarbonMonoxide => self.carbon_monoxide,
            ExhaustSpecies::SulfurDioxide => self.sulfur_dioxide,
            ExhaustSpecies::HydrogenFluoride => self.hydrogen_fluoride,
            ExhaustSpecies::HydrogenChloride => self.hydrogen_chloride,
            ExhaustSpecies::HydrogenBromide => self.hydrogen_bromide,
            ExhaustSpecies::HydrogenIodide => self.hydrogen_iodide,
            ExhaustSpecies::Fluorine => self.fluorine,
            ExhaustSpecies::Chlorine => self.chlorine,
            ExhaustSpecies::Bromine => self.bromine,
            ExhaustSpecies::Iodine => self.iodine,
        }
    }

    pub fn total(self) -> f64 {
        self.carbon_dioxide + self.water_vapor + self.hydrogen + self.oxygen + self.nitrogen
            + self.nitric_oxide + self.nitrogen_dioxide
            + self.argon + self.carbon_monoxide + self.sulfur_dioxide
            + self.hydrogen_fluoride + self.hydrogen_chloride
            + self.hydrogen_bromide + self.hydrogen_iodide
            + self.fluorine + self.chlorine + self.bromine + self.iodine
    }

    pub fn mass_kg(self) -> f64 {
        self.carbon_dioxide * 0.044_009
            + self.water_vapor * 0.018_015
            + self.hydrogen * 0.002_016
            + self.oxygen * 0.031_998
            + self.nitrogen * 0.028_014
            + self.nitric_oxide * 0.030_006
            + self.nitrogen_dioxide * 0.046_005
            + self.argon * 0.039_948
            + self.carbon_monoxide * 0.028_010
            + self.sulfur_dioxide * 0.064_058
            + self.hydrogen_fluoride * 0.020_006
            + self.hydrogen_chloride * 0.036_458
            + self.hydrogen_bromide * 0.080_912
            + self.hydrogen_iodide * 0.127_908
            + self.fluorine * 0.037_996
            + self.chlorine * 0.070_90
            + self.bromine * 0.159_808
            + self.iodine * 0.253_800
    }

    fn difference_scaled(self, other: Self, factor: f64) -> Self {
        Self {
            carbon_dioxide: (self.carbon_dioxide - other.carbon_dioxide) * factor,
            water_vapor: (self.water_vapor - other.water_vapor) * factor,
            hydrogen: (self.hydrogen - other.hydrogen) * factor,
            oxygen: (self.oxygen - other.oxygen) * factor,
            nitrogen: (self.nitrogen - other.nitrogen) * factor,
            nitric_oxide: (self.nitric_oxide - other.nitric_oxide) * factor,
            nitrogen_dioxide: (self.nitrogen_dioxide - other.nitrogen_dioxide) * factor,
            argon: (self.argon - other.argon) * factor,
            carbon_monoxide: (self.carbon_monoxide - other.carbon_monoxide) * factor,
            sulfur_dioxide: (self.sulfur_dioxide - other.sulfur_dioxide) * factor,
            hydrogen_fluoride: (self.hydrogen_fluoride - other.hydrogen_fluoride) * factor,
            hydrogen_chloride: (self.hydrogen_chloride - other.hydrogen_chloride) * factor,
            hydrogen_bromide: (self.hydrogen_bromide - other.hydrogen_bromide) * factor,
            hydrogen_iodide: (self.hydrogen_iodide - other.hydrogen_iodide) * factor,
            fluorine: (self.fluorine - other.fluorine) * factor,
            chlorine: (self.chlorine - other.chlorine) * factor,
            bromine: (self.bromine - other.bromine) * factor,
            iodine: (self.iodine - other.iodine) * factor,
        }
    }

    fn add_scaled(&mut self, other: Self, factor: f64) {
        self.carbon_dioxide += other.carbon_dioxide * factor;
        self.water_vapor += other.water_vapor * factor;
        self.hydrogen += other.hydrogen * factor;
        self.oxygen += other.oxygen * factor;
        self.nitrogen += other.nitrogen * factor;
        self.nitric_oxide += other.nitric_oxide * factor;
        self.nitrogen_dioxide += other.nitrogen_dioxide * factor;
        self.argon += other.argon * factor;
        self.carbon_monoxide += other.carbon_monoxide * factor;
        self.sulfur_dioxide += other.sulfur_dioxide * factor;
        self.hydrogen_fluoride += other.hydrogen_fluoride * factor;
        self.hydrogen_chloride += other.hydrogen_chloride * factor;
        self.hydrogen_bromide += other.hydrogen_bromide * factor;
        self.hydrogen_iodide += other.hydrogen_iodide * factor;
        self.fluorine += other.fluorine * factor;
        self.chlorine += other.chlorine * factor;
        self.bromine += other.bromine * factor;
        self.iodine += other.iodine * factor;
    }
}

/// Gas species that can be queried in a dispersed exhaust plume.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExhaustSpecies {
    CarbonDioxide,
    WaterVapor,
    Hydrogen,
    Oxygen,
    Nitrogen,
    NitricOxide,
    NitrogenDioxide,
    Argon,
    CarbonMonoxide,
    SulfurDioxide,
    HydrogenFluoride,
    HydrogenChloride,
    HydrogenBromide,
    HydrogenIodide,
    Fluorine,
    Chlorine,
    Bromine,
    Iodine,
}

/// Cylinder inventory and caller-selected incomplete-combustion split.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CombustionCycleInput {
    pub fuel: ElementalFuelFormula,
    pub fuel_mass_kg: f64,
    /// Trapped oxygen, nitrogen and argon before combustion, in mol.
    pub oxygen_moles: f64,
    pub nitrogen_moles: f64,
    pub argon_moles: f64,
    /// Requested fraction of the trapped fuel that burns; oxygen can reduce it.
    pub requested_burn_fraction: f64,
    /// Fractions of burned fuel carbon atoms routed to CO and solid carbon.
    pub carbon_to_co_fraction: f64,
    pub carbon_to_soot_fraction: f64,
}

/// Conditions for ideal-gas equilibrium of hot CO2/CO/O2, H2O/H2, and
/// N2/NO/NO2 products after the primary oxidation step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CombustionEquilibriumConditions {
    pub temperature_k: f64,
    pub pressure_pa: f64,
}

/// Duration for which hot engine products remain at the configured cylinder
/// temperature before expansion and cooling freeze the thermal-NO estimate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CombustionKineticsConditions {
    pub hot_residence_time_s: f64,
}

impl CombustionCycleInput {
    /// Build a complete-oxidation cylinder inventory from fuel and dry-air
    /// masses. The dry-air mixture is represented by O2/N2/Ar; trace gases are
    /// intentionally outside this compact exhaust mechanism.
    pub fn from_fuel_and_dry_air(
        fuel: ElementalFuelFormula,
        fuel_mass_kg: f64,
        dry_air_mass_kg: f64,
        requested_burn_fraction: f64,
    ) -> Result<Self, &'static str> {
        if !dry_air_mass_kg.is_finite() || dry_air_mass_kg < 0.0 {
            return Err("dry-air mass must be finite and nonnegative");
        }
        // Mole fractions renormalized over the three explicitly represented
        // dry-air species, so input and exhaust mass close exactly.
        const X_O2: f64 = 0.2095;
        const X_N2: f64 = 0.7812;
        const X_AR: f64 = 0.0093;
        const M_O2: f64 = 0.031_998;
        const M_N2: f64 = 0.028_014;
        const M_AR: f64 = 0.039_948;
        let mean_molar_mass = X_O2 * M_O2 + X_N2 * M_N2 + X_AR * M_AR;
        let total_air_moles = dry_air_mass_kg / mean_molar_mass;
        Ok(Self {
            fuel,
            fuel_mass_kg,
            oxygen_moles: total_air_moles * X_O2,
            nitrogen_moles: total_air_moles * X_N2,
            argon_moles: total_air_moles * X_AR,
            requested_burn_fraction,
            carbon_to_co_fraction: 0.0,
            carbon_to_soot_fraction: 0.0,
        })
    }
}

/// Lumping parameters for one cylinder firing event. The intake charge is
/// estimated from swept volume, volumetric efficiency, and ideal-gas state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineCycleParameters {
    pub fuel: ElementalFuelFormula,
    pub cylinder_count: u16,
    pub displacement_per_cylinder_m3: f64,
    /// 2 or 4 strokes per firing cycle.
    pub strokes_per_cycle: u8,
    pub rpm: f64,
    pub volumetric_efficiency: f64,
    /// Actual intake air / stoichiometric air. Values below 1 are rich.
    pub excess_air_ratio: f64,
    pub intake_temperature_k: f64,
    pub intake_pressure_pa: f64,
    pub requested_burn_fraction: f64,
    pub carbon_to_co_fraction: f64,
    pub carbon_to_soot_fraction: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineCycleSample {
    pub combustion: CombustionCycleInput,
    pub intake_air_moles: f64,
    pub intake_air_mass_kg: f64,
    pub fuel_mass_kg: f64,
    /// Aggregate firing events per second across all cylinders.
    pub firing_events_per_second: f64,
}

/// Cycle-resolved products and corresponding steady-rate exhaust inventory
/// for one configured engine operating point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EngineExhaustFlow {
    pub products_per_firing_event: CombustionCycleOutput,
    pub firing_events_per_second: f64,
    pub gas_moles_per_second: ExhaustGasMoles,
    pub unburned_fuel_moles_per_second: f64,
    pub gas_mass_kg_per_second: f64,
    pub soot_mass_kg_per_second: f64,
    pub solid_residue_mass_kg_per_second: f64,
    pub unburned_fuel_mass_kg_per_second: f64,
    pub total_exhaust_mass_kg_per_second: f64,
    pub chemical_power_w: f64,
}

impl EngineExhaustFlow {
    /// Ideal-gas volume produced by one firing event at the selected exhaust
    /// temperature and absolute pressure. The state is supplied by the caller
    /// because a hot cylinder and a cooled tailpipe have different volumes.
    pub fn gas_volume_m3_per_firing_event_at(
        self,
        temperature_k: f64,
        pressure_pa: f64,
    ) -> Result<f64, &'static str> {
        if !temperature_k.is_finite() || temperature_k <= 0.0
            || !pressure_pa.is_finite() || pressure_pa <= 0.0
        {
            return Err("exhaust volume needs positive finite temperature and absolute pressure");
        }
        let volume = (self.products_per_firing_event.gas.total()
            + self.products_per_firing_event.unburned_fuel_moles)
            * 8.314_462_618_153_24 * temperature_k / pressure_pa;
        if volume.is_finite() && volume >= 0.0 {
            Ok(volume)
        } else {
            Err("exhaust cycle volume is non-finite")
        }
    }

    /// Ideal-gas volumetric flow at the selected exhaust temperature and
    /// absolute pressure.
    pub fn gas_volume_flow_m3_per_second_at(
        self,
        temperature_k: f64,
        pressure_pa: f64,
    ) -> Result<f64, &'static str> {
        if !temperature_k.is_finite() || temperature_k <= 0.0
            || !pressure_pa.is_finite() || pressure_pa <= 0.0
        {
            return Err("exhaust volume needs positive finite temperature and absolute pressure");
        }
        let volume_flow = (self.gas_moles_per_second.total()
            + self.unburned_fuel_moles_per_second)
            * 8.314_462_618_153_24 * temperature_k / pressure_pa;
        if volume_flow.is_finite() && volume_flow >= 0.0 {
            Ok(volume_flow)
        } else {
            Err("exhaust volumetric flow is non-finite")
        }
    }
}

pub(super) struct CombustionEngineRuntime {
    pub source: EntityId,
    pub parameters: EngineCycleParameters,
    pub tailpipe_offset_m: [f32; 3],
    pub manual_velocity_m_s: Option<[f32; 3]>,
    pub outlet_diameter_m: f32,
    pub wake_width_m: f32,
    pub wake_length_m: f32,
    pub source_velocity_m_s: [f32; 3],
    pub exhaust_temperature_k: f32,
    pub exhaust_pressure_pa: f32,
    pub equilibrium_conditions: Option<CombustionEquilibriumConditions>,
    pub kinetics_conditions: Option<CombustionKineticsConditions>,
    pub fractional_cycle_phase: f64,
    pub simulation_time_s: f64,
}

struct PendingEngineExhaust {
    source: EntityId,
    emitted_at_s: f64,
    position_m: [f32; 3],
    velocity_m_s: [f32; 3],
    temperature_k: f32,
    pressure_pa: f32,
    input: CombustionCycleInput,
}

/// Calculate one cylinder's trapped air and metered fuel from engine geometry
/// and operating state. The combustion solver then determines oxygen-limited
/// products, with all masses expressed for one firing event.
pub fn calculate_engine_cylinder_cycle(
    parameters: EngineCycleParameters,
) -> Result<EngineCycleSample, &'static str> {
    let numeric = [
        parameters.displacement_per_cylinder_m3,
        parameters.rpm,
        parameters.volumetric_efficiency,
        parameters.excess_air_ratio,
        parameters.intake_temperature_k,
        parameters.intake_pressure_pa,
        parameters.requested_burn_fraction,
        parameters.carbon_to_co_fraction,
        parameters.carbon_to_soot_fraction,
    ];
    if parameters.cylinder_count == 0
        || !matches!(parameters.strokes_per_cycle, 2 | 4)
        || numeric.iter().any(|value| !value.is_finite())
        || parameters.displacement_per_cylinder_m3 <= 0.0
        || parameters.rpm < 0.0
        || !(0.0..=2.0).contains(&parameters.volumetric_efficiency)
        || parameters.volumetric_efficiency == 0.0
        || parameters.excess_air_ratio <= 0.0
        || parameters.intake_temperature_k <= 0.0
        || parameters.intake_pressure_pa <= 0.0
        || !(0.0..=1.0).contains(&parameters.requested_burn_fraction)
        || !(0.0..=1.0).contains(&parameters.carbon_to_co_fraction)
        || !(0.0..=1.0).contains(&parameters.carbon_to_soot_fraction)
        || parameters.carbon_to_co_fraction + parameters.carbon_to_soot_fraction > 1.0
    {
        return Err("engine cylinder-cycle parameters are invalid");
    }
    let fuel_molar_mass = parameters.fuel.molar_mass_kg_per_mol()?;
    let stoichiometric_oxygen_per_fuel_mol =
        parameters.fuel.stoichiometric_oxygen_moles_per_mole()?;
    if stoichiometric_oxygen_per_fuel_mol <= 0.0 {
        return Err("fuel formula has no positive stoichiometric oxygen demand");
    }

    const R: f64 = 8.314_462_618_153_24;
    const X_O2: f64 = 0.2095;
    const X_N2: f64 = 0.7812;
    const X_AR: f64 = 0.0093;
    const M_O2: f64 = 0.031_998;
    const M_N2: f64 = 0.028_014;
    const M_AR: f64 = 0.039_948;
    let intake_air_moles = parameters.intake_pressure_pa
        * parameters.displacement_per_cylinder_m3
        * parameters.volumetric_efficiency
        / (R * parameters.intake_temperature_k);
    let intake_air_mass_kg = intake_air_moles
        * (X_O2 * M_O2 + X_N2 * M_N2 + X_AR * M_AR);
    let oxygen_moles = intake_air_moles * X_O2;
    let fuel_moles = oxygen_moles
        / (parameters.excess_air_ratio * stoichiometric_oxygen_per_fuel_mol);
    let fuel_mass_kg = fuel_moles * fuel_molar_mass;
    let firing_events_per_second = parameters.rpm / 60.0
        * f64::from(parameters.cylinder_count)
        * 2.0 / f64::from(parameters.strokes_per_cycle);
    let combustion = CombustionCycleInput {
        fuel: parameters.fuel,
        fuel_mass_kg,
        oxygen_moles,
        nitrogen_moles: intake_air_moles * X_N2,
        argon_moles: intake_air_moles * X_AR,
        requested_burn_fraction: parameters.requested_burn_fraction,
        carbon_to_co_fraction: parameters.carbon_to_co_fraction,
        carbon_to_soot_fraction: parameters.carbon_to_soot_fraction,
    };
    let values = [intake_air_moles, intake_air_mass_kg, fuel_mass_kg,
        firing_events_per_second];
    if values.iter().any(|value| !value.is_finite()) {
        return Err("engine cylinder-cycle calculation overflowed");
    }
    Ok(EngineCycleSample {
        combustion,
        intake_air_moles,
        intake_air_mass_kg,
        fuel_mass_kg,
        firing_events_per_second,
    })
}

/// Calculate exhaust from one firing event and the matching average flow rate
/// at the requested engine speed. Set equilibrium conditions to include
/// temperature/pressure-dependent CO, H2, and NO in hot products.
pub fn calculate_engine_exhaust_flow(
    parameters: EngineCycleParameters,
    equilibrium_conditions: Option<CombustionEquilibriumConditions>,
) -> Result<EngineExhaustFlow, &'static str> {
    calculate_engine_exhaust_flow_with_kinetics(parameters, equilibrium_conditions, None, None)
}

/// Calculate engine exhaust using equilibrium for CO/H2 and finite hot-gas
/// residence kinetics for engine-out NO. The NOx path requires the Inertial
/// physics plugin and explicit hot residence time.
pub fn calculate_engine_exhaust_flow_with_kinetics(
    parameters: EngineCycleParameters,
    equilibrium_conditions: Option<CombustionEquilibriumConditions>,
    kinetics_conditions: Option<CombustionKineticsConditions>,
    physics: Option<&PhysicsPlugin>,
) -> Result<EngineExhaustFlow, &'static str> {
    let sample = calculate_engine_cylinder_cycle(parameters)?;
    let mut primary_input = sample.combustion;
    if equilibrium_conditions.is_some() {
        // Seed the primary oxidation with enough CO to avoid falsely treating
        // all oxygen-deficient fuel as unburned. The equilibrium pass below
        // recomputes the final CO/H2 split from temperature and pressure.
        prepare_equilibrium_primary_input(&mut primary_input)?;
    }
    let primary_products = calculate_engine_primary_cycle_products(primary_input, physics)?;
    let mut products = if let Some(conditions) = equilibrium_conditions {
        calculate_equilibrium_from_primary_products(primary_products, conditions)?
    } else {
        primary_products
    };
    if let Some(kinetics) = kinetics_conditions {
        let equilibrium = equilibrium_conditions
            .ok_or("thermal NO kinetics requires hot-product temperature and pressure")?;
        apply_thermal_nox(&mut products, equilibrium, kinetics, physics
            .ok_or("thermal NO kinetics requires the Inertial physics plugin")?)?;
    }
    let rate = sample.firing_events_per_second;
    let gas_moles_per_second = ExhaustGasMoles {
        carbon_dioxide: products.gas.carbon_dioxide * rate,
        water_vapor: products.gas.water_vapor * rate,
        hydrogen: products.gas.hydrogen * rate,
        oxygen: products.gas.oxygen * rate,
        nitrogen: products.gas.nitrogen * rate,
        nitric_oxide: products.gas.nitric_oxide * rate,
        nitrogen_dioxide: products.gas.nitrogen_dioxide * rate,
        argon: products.gas.argon * rate,
        carbon_monoxide: products.gas.carbon_monoxide * rate,
        sulfur_dioxide: products.gas.sulfur_dioxide * rate,
        hydrogen_fluoride: products.gas.hydrogen_fluoride * rate,
        hydrogen_chloride: products.gas.hydrogen_chloride * rate,
        hydrogen_bromide: products.gas.hydrogen_bromide * rate,
        hydrogen_iodide: products.gas.hydrogen_iodide * rate,
        fluorine: products.gas.fluorine * rate,
        chlorine: products.gas.chlorine * rate,
        bromine: products.gas.bromine * rate,
        iodine: products.gas.iodine * rate,
    };
    let flow = EngineExhaustFlow {
        products_per_firing_event: products,
        firing_events_per_second: rate,
        gas_mass_kg_per_second: (products.gas.mass_kg()
            + products.unburned_fuel_mass_kg) * rate,
        gas_moles_per_second,
        unburned_fuel_moles_per_second: products.unburned_fuel_moles * rate,
        soot_mass_kg_per_second: products.soot_mass_kg * rate,
        solid_residue_mass_kg_per_second: products.solid_residue_mass_kg * rate,
        unburned_fuel_mass_kg_per_second: products.unburned_fuel_mass_kg * rate,
        total_exhaust_mass_kg_per_second: products.exhaust_mass_kg * rate,
        chemical_power_w: products.chemical_heat_released_j * rate,
    };
    let values = [flow.firing_events_per_second, flow.gas_mass_kg_per_second,
        flow.unburned_fuel_moles_per_second,
        flow.soot_mass_kg_per_second, flow.solid_residue_mass_kg_per_second,
        flow.unburned_fuel_mass_kg_per_second,
        flow.total_exhaust_mass_kg_per_second, flow.chemical_power_w];
    if values.iter().any(|value| !value.is_finite())
        || !flow.gas_moles_per_second.total().is_finite()
    {
        return Err("engine exhaust flow calculation produced a non-finite result");
    }
    Ok(flow)
}

/// Use Inertial's Fortran octane kernel for the primary fuel-consumption
/// extent when available, then retain this module's full elemental product,
/// enthalpy, equilibrium, and NOx accounting. Other fuels and older plugin
/// builds continue through the generic Rust cycle solver.
fn calculate_engine_primary_cycle_products(
    mut input: CombustionCycleInput,
    physics: Option<&PhysicsPlugin>,
) -> Result<CombustionCycleOutput, &'static str> {
    let Some(physics) = physics.filter(|plugin| plugin.has_octane_combustion_model()) else {
        return calculate_combustion_cycle(input);
    };
    let fuel = input.fuel;
    let is_octane = (fuel.carbon - 8.0).abs() <= 1.0e-12
        && (fuel.hydrogen - 18.0).abs() <= 1.0e-12
        && fuel.oxygen.abs() <= 1.0e-12
        && fuel.nitrogen.abs() <= 1.0e-12
        && fuel.sulfur.abs() <= 1.0e-12
        && fuel.fluorine.abs() <= 1.0e-12
        && fuel.chlorine.abs() <= 1.0e-12
        && fuel.bromine.abs() <= 1.0e-12
        && fuel.iodine.abs() <= 1.0e-12
        && fuel.inert_residue_molar_mass_kg_per_mol.abs() <= 1.0e-12
        && fuel.oxide_forming_element_mass_kg_per_mol.abs() <= 1.0e-12
        && fuel.oxide_oxygen_demand_moles_per_mole.abs() <= 1.0e-12;
    if !is_octane
        || input.carbon_to_co_fraction != 0.0
        || input.carbon_to_soot_fraction != 0.0
    {
        return calculate_combustion_cycle(input);
    }

    // Scale the dry-air mass so the Fortran mixture has exactly this cycle's
    // trapped O2 inventory. We consume only its returned burned-fuel extent;
    // the Rust cycle solver retains the engine's exact N2/Ar inventories and
    // closes mass/element balances for the full exhaust mixture.
    const AIR_O2: f64 = 0.209_397;
    const AIR_N2: f64 = 0.780_871;
    const AIR_AR: f64 = 0.009_332;
    const AIR_CO2: f64 = 0.000_400;
    const M_O2: f64 = 0.031_998_8;
    const M_N2: f64 = 0.028_013_4;
    const M_AR: f64 = 0.039_948;
    const M_CO2: f64 = 0.044_009_5;
    let mean_air_molar_mass = AIR_O2 * M_O2 + AIR_N2 * M_N2
        + AIR_AR * M_AR + AIR_CO2 * M_CO2;
    let dry_air_mass_kg = if input.oxygen_moles > 0.0 {
        input.oxygen_moles / AIR_O2 * mean_air_molar_mass
    } else {
        0.0
    };
    let octane = physics.combust_octane(&OctaneCombustionInput {
        fuel_mass_kg: input.fuel_mass_kg,
        dry_air_mass_kg,
        combustion_fraction: input.requested_burn_fraction,
        // Volume is unused in this engine path; the API still requires a
        // valid reference exhaust state.
        exhaust_temperature_k: 298.15,
        exhaust_pressure_pa: 101_325.0,
    }).map_err(|_| "Inertial rejected the engine octane cycle balance")?;
    let fuel_molar_mass = fuel.molar_mass_kg_per_mol()?;
    let burned_moles = octane.burned_fuel_mass_kg / fuel_molar_mass;
    // The Fortran constants and elemental molar mass are rounded separately.
    // Allow their stated precision while ensuring the Rust solver still clamps
    // to the requested fuel and exact trapped-oxygen inventory.
    let total_fuel_moles = input.fuel_mass_kg / fuel_molar_mass;
    let tolerance = 2.0e-6 * total_fuel_moles.max(1.0e-12);
    let expected_max = total_fuel_moles * input.requested_burn_fraction;
    if !burned_moles.is_finite() || burned_moles < 0.0
        || burned_moles > expected_max + tolerance
    {
        return Err("Fortran octane result exceeds the engine fuel charge");
    }
    let max_oxygen_limited = input.oxygen_moles / 12.5;
    if burned_moles > max_oxygen_limited + tolerance {
        return Err("Fortran octane result exceeds the engine oxygen charge");
    }
    input.requested_burn_fraction = if total_fuel_moles > 0.0 {
        (burned_moles / total_fuel_moles).clamp(0.0, 1.0)
    } else {
        0.0
    };
    calculate_combustion_cycle_with_burned_override(input, Some(burned_moles))
}

fn apply_thermal_nox(
    products: &mut CombustionCycleOutput,
    conditions: CombustionEquilibriumConditions,
    kinetics: CombustionKineticsConditions,
    physics: &PhysicsPlugin,
) -> Result<(), &'static str> {
    if !kinetics.hot_residence_time_s.is_finite()
        || !(0.0..=0.1).contains(&kinetics.hot_residence_time_s)
    {
        return Err("thermal NO hot residence time must be finite and between 0 and 0.1 seconds");
    }

    let gas = products.gas;
    let (mut state, other_gas_moles) = thermal_nox_initial_inventory(gas);
    let mut thermo = [None; 8];
    thermo[0] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Oxygen));
    thermo[1] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::AtomicOxygen));
    let mut reactants = [0.0f32; 8];
    let mut products_o = [0.0f32; 8];
    reactants[0] = 1.0;
    products_o[1] = 2.0;
    let log_kp = nasa9_gas_log_equilibrium_kp(
        conditions.temperature_k, 2, &thermo, &reactants, &products_o,
    )?;
    physics.step_thermal_nox(&mut state, &ThermalNoxParams {
        other_gas_moles,
        temperature_k: conditions.temperature_k,
        pressure_pa: conditions.pressure_pa,
        log_o2_dissociation_kp: log_kp,
        hot_residence_time_s: kinetics.hot_residence_time_s,
    }).map_err(|_| "Inertial thermal-NO calculation failed")?;

    let no_hf = Nasa9Thermo::from_common_gas(Nasa9Gas::NitricOxide)
        .standard_enthalpy_j_per_mol()
        .ok_or("NO thermochemistry does not cover the reference state")?;
    apply_thermal_nox_products(products, state, no_hf);
    Ok(())
}

/// Extract just the species participating in N2 + O2 <=> 2 NO. NO2 and
/// remaining gases stay in the bath as unchanged species.
fn thermal_nox_initial_inventory(gas: ExhaustGasMoles) -> (ThermalNoxState, f64) {
    // The hot-gas model advances only N2 + O2 <=> 2 NO. Preserve existing
    // NO as the initial reversible species and keep NO2 in the inert bath;
    // folding either oxide back into N2/O2 would make a zero-time step alter
    // the exhaust composition and erase the separate NO2 inventory.
    let state = ThermalNoxState {
        nitrogen_moles: gas.nitrogen,
        oxygen_moles: gas.oxygen,
        nitric_oxide_moles: gas.nitric_oxide,
    };
    let other_gas_moles = (gas.total() - gas.nitrogen - gas.oxygen
        - gas.nitric_oxide).max(0.0);
    (state, other_gas_moles)
}

fn apply_thermal_nox_products(
    products: &mut CombustionCycleOutput,
    state: ThermalNoxState,
    no_formation_enthalpy_j_per_mol: f64,
) {
    let initial_oxygen = products.gas.oxygen;
    let initial_no = products.gas.nitric_oxide;
    products.gas.nitrogen = state.nitrogen_moles;
    products.gas.oxygen = state.oxygen_moles;
    products.gas.nitric_oxide = state.nitric_oxide_moles;
    // NO2 is not part of this high-temperature mechanism and is preserved.
    products.chemical_heat_released_j +=
        (initial_no - state.nitric_oxide_moles) * no_formation_enthalpy_j_per_mol;
    products.exhaust_mass_kg = products.gas.mass_kg()
        + products.soot_mass_kg + products.solid_residue_mass_kg
        + products.unburned_fuel_mass_kg;
    products.mass_balance_error_kg = products.exhaust_mass_kg - products.input_mass_kg;
    products.oxygen_consumed_moles = (products.oxygen_consumed_moles
        + initial_oxygen - state.oxygen_moles).max(0.0);
}

/// Element-balanced products from one combustion event. Soot is kept separate
/// from gas because it is particulate matter; unburned fuel is reported so a
/// downstream exhaust model can retain it as vapour or condensed droplets.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CombustionCycleOutput {
    pub gas: ExhaustGasMoles,
    /// Formula of the fuel consumed or released by this cycle.
    pub fuel: ElementalFuelFormula,
    pub burned_fuel_moles: f64,
    pub unburned_fuel_moles: f64,
    pub oxygen_consumed_moles: f64,
    pub soot_mass_kg: f64,
    pub solid_residue_mass_kg: f64,
    pub unburned_fuel_mass_kg: f64,
    /// Molar mass is carried with the vapour so plume density can include
    /// unburned fuel as a gas rather than misclassifying it as aerosol.
    pub fuel_molar_mass_kg_per_mol: f64,
    /// Positive is exothermic; negative is endothermic, from standard
    /// formation enthalpies and the supplied fuel LHV reference.
    pub chemical_heat_released_j: f64,
    pub input_mass_kg: f64,
    pub exhaust_mass_kg: f64,
    pub mass_balance_error_kg: f64,
    pub oxygen_limited: bool,
}

/// One cycle's exhaust packet, emitted at the tailpipe. It stores gases,
/// soot, and solid residue together so the plume can transport them while
/// keeping invisible gas distinct from visible particles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExhaustParcel {
    pub source: EntityId,
    pub emitted_at_s: f64,
    /// Center of the gas and unburned-fuel vapor cloud.
    pub position_m: [f32; 3],
    /// Center of soot, ash, liquid-water droplets, and ice aerosol.
    pub aerosol_position_m: [f32; 3],
    pub velocity_m_s: [f32; 3],
    pub temperature_k: f32,
    pub pressure_pa: f32,
    pub gas: ExhaustGasMoles,
    pub soot_mass_kg: f64,
    pub solid_residue_mass_kg: f64,
    /// Liquid water condensed from exhaust vapour, retained as aerosol mass.
    pub condensed_water_mass_kg: f64,
    /// Frozen water in the plume; tracked separately for latent heat and settling.
    pub ice_mass_kg: f64,
    pub unburned_fuel_mass_kg: f64,
    pub unburned_fuel_moles: f64,
    /// Formula carried through the plume for species-specific fuel-vapour queries.
    pub fuel: ElementalFuelFormula,
    pub fuel_molar_mass_kg_per_mol: f64,
    pub total_mass_kg: f64,
    /// Standard deviation of a Gaussian plume kernel, in metres.
    pub dispersion_sigma_m: f32,
    /// Atmospheric diffusion variance, kept separately from outlet and wake
    /// spreading so that the result does not depend on frame subdivision.
    pub ambient_dispersion_variance_m2: f32,
    /// Distance travelled relative to ambient air while the outlet jet mixes.
    pub jet_travel_m: f32,
    /// Outlet flow in the source frame, separated from vehicle motion.
    pub jet_initial_velocity_m_s: [f32; 3],
    pub source_velocity_m_s: [f32; 3],
    pub buoyant_velocity_m_s: f32,
    pub outlet_diameter_m: f32,
    /// Vehicle-induced mixing parameters captured when this parcel was emitted.
    pub wake_width_m: f32,
    pub wake_length_m: f32,
    pub wake_relative_speed_m_s: f32,
    pub age_s: f32,
    /// Time accumulated since the last plume integration step. Large plumes
    /// update older parcels less often and catch them up with this full delta.
    pub pending_update_s: f32,
}

/// World-owned bounded queue of fresh exhaust parcels. Gas spread and aerosol
/// aging consume these packets; old packets are evicted first to cap memory.
pub struct ExhaustStore {
    parcels: VecDeque<ExhaustParcel>,
    capacity: usize,
    last_integrated_parcel_count: usize,
    dropped_parcels: u64,
    background_inventory: ExhaustInventory,
    /// Aerosol mass captured after crossing a configured deposition surface.
    surface_deposition: ExhaustInventory,
    background_cell_size_m: f32,
    background_cells: HashMap<[i32; 3], ExhaustInventory>,
    pending_background_wind_displacement_m: [f64; 3],
    pending_background_diffusion_m2: f64,
    /// Accumulated downward settling distance: soot, ash, liquid water, ice.
    pending_background_settling_displacement_m: [f64; 4],
}

/// Conserved exhaust transferred out of the detailed moving-plume queue.
/// A world or atmosphere model can use this coarse reservoir as an input for
/// longer-lived background contamination.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExhaustInventory {
    pub gas: ExhaustGasMoles,
    pub soot_mass_kg: f64,
    pub solid_residue_mass_kg: f64,
    pub condensed_water_mass_kg: f64,
    pub ice_mass_kg: f64,
    pub unburned_fuel_mass_kg: f64,
    pub unburned_fuel_moles: f64,
    /// Sum of parcel masses, retained independently as a conservation check.
    pub total_mass_kg: f64,
    pub parcel_count: u64,
}

impl ExhaustInventory {
    fn absorb(&mut self, parcel: ExhaustParcel) {
        self.absorb_scaled(parcel, 1.0);
        self.parcel_count = self.parcel_count.saturating_add(1);
    }

    fn absorb_scaled(&mut self, parcel: ExhaustParcel, fraction: f64) {
        self.gas.add_scaled(parcel.gas, fraction);
        self.soot_mass_kg += parcel.soot_mass_kg * fraction;
        self.solid_residue_mass_kg += parcel.solid_residue_mass_kg * fraction;
        self.condensed_water_mass_kg += parcel.condensed_water_mass_kg * fraction;
        self.ice_mass_kg += parcel.ice_mass_kg * fraction;
        self.unburned_fuel_mass_kg += parcel.unburned_fuel_mass_kg * fraction;
        self.unburned_fuel_moles += parcel.unburned_fuel_moles * fraction;
        self.total_mass_kg += parcel.total_mass_kg * fraction;
    }

    /// Recompute component mass for consistency checks.
    pub fn component_mass_kg(self) -> f64 {
        self.gas.mass_kg() + self.soot_mass_kg + self.solid_residue_mass_kg
            + self.condensed_water_mass_kg + self.ice_mass_kg + self.unburned_fuel_mass_kg
    }

    pub fn mass_balance_error_kg(self) -> f64 {
        self.component_mass_kg() - self.total_mass_kg
    }

    fn add_inventory(&mut self, other: Self) {
        self.gas.add_scaled(other.gas, 1.0);
        self.soot_mass_kg += other.soot_mass_kg;
        self.solid_residue_mass_kg += other.solid_residue_mass_kg;
        self.condensed_water_mass_kg += other.condensed_water_mass_kg;
        self.ice_mass_kg += other.ice_mass_kg;
        self.unburned_fuel_mass_kg += other.unburned_fuel_mass_kg;
        self.unburned_fuel_moles += other.unburned_fuel_moles;
        self.total_mass_kg += other.total_mass_kg;
        self.parcel_count = self.parcel_count.saturating_add(other.parcel_count);
    }

    fn transfer_gas_to(
        &mut self,
        receiver: &mut Self,
        gas_moles: ExhaustGasMoles,
        fuel_moles: f64,
    ) {
        let gas_mass = gas_moles.mass_kg();
        self.gas.add_scaled(gas_moles, -1.0);
        receiver.gas.add_scaled(gas_moles, 1.0);
        self.total_mass_kg -= gas_mass;
        receiver.total_mass_kg += gas_mass;

        let fuel_mass_per_mole = if fuel_moles >= 0.0 {
            if self.unburned_fuel_moles > 0.0 {
                self.unburned_fuel_mass_kg / self.unburned_fuel_moles
            } else { 0.0 }
        } else if receiver.unburned_fuel_moles > 0.0 {
            receiver.unburned_fuel_mass_kg / receiver.unburned_fuel_moles
        } else { 0.0 };
        let fuel_mass = fuel_moles * fuel_mass_per_mole;
        self.unburned_fuel_moles -= fuel_moles;
        receiver.unburned_fuel_moles += fuel_moles;
        self.unburned_fuel_mass_kg -= fuel_mass;
        receiver.unburned_fuel_mass_kg += fuel_mass;
        self.total_mass_kg -= fuel_mass;
        receiver.total_mass_kg += fuel_mass;

        self.total_mass_kg = self.total_mass_kg.max(0.0);
        self.unburned_fuel_moles = self.unburned_fuel_moles.max(0.0);
        self.unburned_fuel_mass_kg = self.unburned_fuel_mass_kg.max(0.0);
    }

    fn aerosol_masses(self) -> [f64; 4] {
        [self.soot_mass_kg, self.solid_residue_mass_kg,
            self.condensed_water_mass_kg, self.ice_mass_kg]
    }

    fn has_transportable_mass(self) -> bool {
        self.gas.mass_kg() > 1.0e-30
            || self.unburned_fuel_moles.abs() > 1.0e-30
            || self.aerosol_masses().iter().any(|mass| *mass > 1.0e-30)
    }

    /// Move signed left-to-right aerosol fluxes while keeping component and
    /// total mass inventories synchronized.
    fn transfer_aerosols_to(&mut self, receiver: &mut Self, transfer_kg: [f64; 4]) {
        let mut own = self.aerosol_masses();
        let mut other = receiver.aerosol_masses();
        for index in 0..4 {
            let amount = transfer_kg[index];
            own[index] -= amount;
            other[index] += amount;
            self.total_mass_kg -= amount;
            receiver.total_mass_kg += amount;
        }
        self.soot_mass_kg = own[0].max(0.0);
        self.solid_residue_mass_kg = own[1].max(0.0);
        self.condensed_water_mass_kg = own[2].max(0.0);
        self.ice_mass_kg = own[3].max(0.0);
        receiver.soot_mass_kg = other[0].max(0.0);
        receiver.solid_residue_mass_kg = other[1].max(0.0);
        receiver.condensed_water_mass_kg = other[2].max(0.0);
        receiver.ice_mass_kg = other[3].max(0.0);
        self.total_mass_kg = self.total_mass_kg.max(0.0);
        receiver.total_mass_kg = receiver.total_mass_kg.max(0.0);
    }

    fn add_aerosols(&mut self, masses_kg: [f64; 4]) {
        self.soot_mass_kg += masses_kg[0];
        self.solid_residue_mass_kg += masses_kg[1];
        self.condensed_water_mass_kg += masses_kg[2];
        self.ice_mass_kg += masses_kg[3];
        self.total_mass_kg += masses_kg.iter().sum::<f64>();
    }
}

/// Planar absorbing boundary for archived exhaust aerosols.
///
/// The normal points from the surface into the air. When the coarse plume grid
/// transports a cell centre to the opposite (solid) half-space, its aerosol
/// mass is moved into [`ExhaustStore::surface_deposition`]. Gas remains in the
/// atmosphere. This is a grid-scale deposition boundary, not a collision mesh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExhaustDepositionPlane {
    /// Unit normal pointing from the surface into the air.
    pub normal: [f32; 3],
    /// Any point on the surface, in world metres.
    pub point_m: [f32; 3],
}

impl ExhaustDepositionPlane {
    pub fn new(normal: [f32; 3], point_m: [f32; 3]) -> Result<Self, &'static str> {
        Self { normal, point_m }.normalized()
            .ok_or("deposition plane needs a finite point and nonzero finite normal")
    }

    fn normalized(self) -> Option<Self> {
        if self.normal.iter().chain(self.point_m.iter()).any(|value| !value.is_finite()) {
            return None;
        }
        let length = self.normal.iter().map(|value| f64::from(*value).powi(2))
            .sum::<f64>().sqrt();
        if !length.is_finite() || length <= 1.0e-12 {
            return None;
        }
        Some(Self {
            normal: self.normal.map(|value| (f64::from(value) / length) as f32),
            point_m: self.point_m,
        })
    }

    fn signed_distance_m(self, point_m: [f32; 3]) -> f64 {
        (0..3).map(|axis| {
            f64::from(self.normal[axis])
                * (f64::from(point_m[axis]) - f64::from(self.point_m[axis]))
        }).sum()
    }
}

/// Uniform ambient inputs used by the engine's per-frame exhaust-plume step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExhaustPlumeEnvironment {
    pub wind_velocity_m_s: [f32; 3],
    pub temperature_k: f32,
    pub pressure_pa: f32,
    /// Ambient relative humidity, used for exhaust-water condensation.
    pub relative_humidity: f32,
    pub turbulent_diffusivity_m2_s: f32,
    pub velocity_relaxation_time_s: f32,
    pub thermal_relaxation_time_s: f32,
    /// Effective soot aggregate diameter used for gravitational settling.
    pub soot_particle_diameter_m: f32,
    /// Effective ash particle diameter used for gravitational settling.
    pub ash_particle_diameter_m: f32,
    /// Condensed-water droplet diameter used for gravitational settling.
    pub water_droplet_diameter_m: f32,
    /// Keep Lagrangian parcels in the detailed update only while they are
    /// near enough to affect the visible exhaust trail. Older mass is moved
    /// to the conservative coarse background grid.
    pub maximum_age_s: f32,
    /// Optional absorbing boundary for archived aerosol; cells whose centres
    /// enter the solid half-space deposit their aerosol mass. The plane normal
    /// points into the air, and the surface is resolved at the coarse-grid scale.
    pub deposition_plane: Option<ExhaustDepositionPlane>,
}

impl Default for ExhaustPlumeEnvironment {
    fn default() -> Self {
        Self {
            wind_velocity_m_s: [0.0; 3],
            temperature_k: 293.15,
            pressure_pa: 101_325.0,
            relative_humidity: 0.5,
            turbulent_diffusivity_m2_s: 0.03,
            velocity_relaxation_time_s: 1.5,
            thermal_relaxation_time_s: 4.0,
            soot_particle_diameter_m: 1.0e-7,
            ash_particle_diameter_m: 1.0e-6,
            water_droplet_diameter_m: 2.0e-6,
            maximum_age_s: 5.0,
            deposition_plane: None,
        }
    }
}

impl Default for ExhaustStore {
    fn default() -> Self {
        Self::with_capacity(8192)
    }
}

impl ExhaustStore {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            parcels: VecDeque::new(),
            capacity: capacity.max(1),
            last_integrated_parcel_count: 0,
            dropped_parcels: 0,
            background_inventory: ExhaustInventory::default(),
            surface_deposition: ExhaustInventory::default(),
            background_cell_size_m: 2.0,
            background_cells: HashMap::new(),
            pending_background_wind_displacement_m: [0.0; 3],
            pending_background_diffusion_m2: 0.0,
            pending_background_settling_displacement_m: [0.0; 4],
        }
    }

    pub fn emit_cycle(
        &mut self,
        source: EntityId,
        emitted_at_s: f64,
        position_m: [f32; 3],
        velocity_m_s: [f32; 3],
        temperature_k: f32,
        pressure_pa: f32,
        products: CombustionCycleOutput,
    ) -> Result<(), &'static str> {
        let formula_molar_mass = products.fuel.molar_mass_kg_per_mol()?;
        let values = [emitted_at_s, f64::from(temperature_k), f64::from(pressure_pa),
            products.soot_mass_kg, products.solid_residue_mass_kg,
            products.unburned_fuel_mass_kg,
            products.unburned_fuel_moles, products.fuel_molar_mass_kg_per_mol,
            products.exhaust_mass_kg];
        if values.iter().any(|value| !value.is_finite())
            || emitted_at_s < 0.0 || temperature_k <= 0.0 || pressure_pa < 0.0
            || products.soot_mass_kg < 0.0 || products.solid_residue_mass_kg < 0.0
            || products.unburned_fuel_mass_kg < 0.0
            || products.unburned_fuel_moles < 0.0
            || (products.unburned_fuel_moles > 0.0
                && products.fuel_molar_mass_kg_per_mol <= 0.0)
            || (products.fuel_molar_mass_kg_per_mol - formula_molar_mass).abs()
                > 2.0e-6 * formula_molar_mass.max(1.0e-9)
            || products.exhaust_mass_kg < 0.0
            || position_m.iter().chain(velocity_m_s.iter()).any(|value| !value.is_finite())
            || [products.gas.carbon_dioxide, products.gas.water_vapor, products.gas.hydrogen,
                products.gas.oxygen, products.gas.nitrogen, products.gas.nitric_oxide,
                products.gas.nitrogen_dioxide, products.gas.argon,
                products.gas.carbon_monoxide, products.gas.sulfur_dioxide,
                products.gas.hydrogen_fluoride, products.gas.hydrogen_chloride,
                products.gas.hydrogen_bromide, products.gas.hydrogen_iodide,
                products.gas.fluorine, products.gas.chlorine,
                products.gas.bromine, products.gas.iodine]
                .iter().any(|value| !value.is_finite() || *value < 0.0)
        {
            return Err("exhaust parcel contains an invalid state or negative species mass");
        }
        let parcel_mass = products.gas.mass_kg()
            + products.soot_mass_kg + products.solid_residue_mass_kg
            + products.unburned_fuel_mass_kg;
        let unburned_mass_from_moles =
            products.unburned_fuel_moles * products.fuel_molar_mass_kg_per_mol;
        if (unburned_mass_from_moles - products.unburned_fuel_mass_kg).abs()
            > 2.0e-6 * products.unburned_fuel_mass_kg.max(1.0e-9)
        {
            return Err("unburned fuel mass does not match its mole inventory");
        }
        if (parcel_mass - products.exhaust_mass_kg).abs()
            > 2.0e-6 * products.exhaust_mass_kg.max(1.0e-9)
        {
            return Err("exhaust parcel mass does not match the cycle output");
        }
        if self.parcels.len() == self.capacity {
            if let Some(retired) = self.parcels.pop_front() {
                self.retire_parcel(retired);
                self.coarsen_background_grid();
            }
            self.dropped_parcels = self.dropped_parcels.saturating_add(1);
        }
        self.parcels.push_back(ExhaustParcel {
            source,
            emitted_at_s,
            position_m,
            aerosol_position_m: position_m,
            velocity_m_s,
            temperature_k,
            pressure_pa,
            gas: products.gas,
            soot_mass_kg: products.soot_mass_kg,
            solid_residue_mass_kg: products.solid_residue_mass_kg,
            condensed_water_mass_kg: 0.0,
            ice_mass_kg: 0.0,
            unburned_fuel_mass_kg: products.unburned_fuel_mass_kg,
            unburned_fuel_moles: products.unburned_fuel_moles,
            fuel: products.fuel,
            fuel_molar_mass_kg_per_mol: products.fuel_molar_mass_kg_per_mol,
            total_mass_kg: products.exhaust_mass_kg,
            dispersion_sigma_m: 0.025,
            ambient_dispersion_variance_m2: 0.025_f32.powi(2),
            jet_travel_m: 0.0,
            jet_initial_velocity_m_s: velocity_m_s,
            source_velocity_m_s: [0.0; 3],
            buoyant_velocity_m_s: 0.0,
            outlet_diameter_m: 0.05,
            wake_width_m: 0.0,
            wake_length_m: 0.0,
            wake_relative_speed_m_s: 0.0,
            age_s: 0.0,
            pending_update_s: 0.0,
        });
        Ok(())
    }

    /// Advect and spread each emitted packet through a uniform ambient flow.
    /// Buoyancy uses the ideal-gas density ratio; turbulent spreading uses
    /// sigma² += 2 D dt. This is a plume approximation between gas cells,
    /// not a replacement for CFD or resolved building-scale air flow.
    pub fn advance_plume(
        &mut self,
        dt_s: f32,
        ambient_wind_m_s: [f32; 3],
        ambient_temperature_k: f32,
        ambient_pressure_pa: f32,
        turbulent_diffusivity_m2_s: f32,
        velocity_relaxation_time_s: f32,
        thermal_relaxation_time_s: f32,
    ) -> Result<(), &'static str> {
        self.advance_plume_with_humidity(
            dt_s,
            ambient_wind_m_s,
            ambient_temperature_k,
            ambient_pressure_pa,
            0.0,
            turbulent_diffusivity_m2_s,
            velocity_relaxation_time_s,
            thermal_relaxation_time_s,
        )
    }

    /// Same plume step with ambient humidity and reversible water aerosol
    /// phase change. Condensation preserves parcel water mass and uses the
    /// local Gaussian plume volume as the finite mixing volume.
    pub fn advance_plume_with_humidity(
        &mut self,
        dt_s: f32,
        ambient_wind_m_s: [f32; 3],
        ambient_temperature_k: f32,
        ambient_pressure_pa: f32,
        ambient_relative_humidity: f32,
        turbulent_diffusivity_m2_s: f32,
        velocity_relaxation_time_s: f32,
        thermal_relaxation_time_s: f32,
    ) -> Result<(), &'static str> {
        self.advance_plume_with_aerosol_settling(
            dt_s, ambient_wind_m_s, ambient_temperature_k, ambient_pressure_pa,
            ambient_relative_humidity, turbulent_diffusivity_m2_s,
            velocity_relaxation_time_s, thermal_relaxation_time_s,
            1.0e-7, 1.0e-6, 2.0e-6,
        )
    }

    /// Same plume update with configurable effective aerosol sizes. Settling
    /// uses Cunningham-corrected Stokes drag at low Reynolds numbers and
    /// Schiller–Naumann sphere drag when particle Reynolds numbers increase.
    pub fn advance_plume_with_aerosol_settling(
        &mut self,
        dt_s: f32,
        ambient_wind_m_s: [f32; 3],
        ambient_temperature_k: f32,
        ambient_pressure_pa: f32,
        ambient_relative_humidity: f32,
        turbulent_diffusivity_m2_s: f32,
        velocity_relaxation_time_s: f32,
        thermal_relaxation_time_s: f32,
        soot_particle_diameter_m: f32,
        ash_particle_diameter_m: f32,
        water_droplet_diameter_m: f32,
    ) -> Result<(), &'static str> {
        self.last_integrated_parcel_count = 0;
        let inputs = [dt_s, ambient_temperature_k, ambient_pressure_pa,
            ambient_relative_humidity, turbulent_diffusivity_m2_s, velocity_relaxation_time_s,
            thermal_relaxation_time_s, soot_particle_diameter_m,
            ash_particle_diameter_m, water_droplet_diameter_m];
        if inputs.iter().any(|value| !value.is_finite())
            || ambient_wind_m_s.iter().any(|value| !value.is_finite())
            || dt_s < 0.0 || ambient_temperature_k <= 0.0 || ambient_pressure_pa <= 0.0
            || !(0.0..=1.0).contains(&ambient_relative_humidity)
            || turbulent_diffusivity_m2_s < 0.0
            || velocity_relaxation_time_s <= 0.0 || thermal_relaxation_time_s <= 0.0
            || !(1.0e-9..=1.0e-4).contains(&soot_particle_diameter_m)
            || !(1.0e-9..=1.0e-4).contains(&ash_particle_diameter_m)
            || !(1.0e-9..=1.0e-4).contains(&water_droplet_diameter_m)
        {
            return Err("plume step needs valid ambient state, diffusivity, and aerosol sizes");
        }
        if dt_s == 0.0 {
            return Ok(());
        }
        // Keep fresh exhaust at full cadence. Once a plume is large, older
        // parcels receive analytically integrated longer steps; their age
        // stays current even while their transport waits for its next tick.
        const LARGE_PLUME_THRESHOLD: usize = 1_024;
        let use_aged_parcel_lod = self.parcels.len() > LARGE_PLUME_THRESHOLD;
        let air_viscosity = dynamic_air_viscosity_pa_s(f64::from(ambient_temperature_k));
        let ambient_vapor_pa = (f64::from(ambient_relative_humidity)
            * saturation_vapor_pressure_pa(f64::from(ambient_temperature_k)))
            .min(f64::from(ambient_pressure_pa));
        let ambient_density = humid_air_density_kg_m3(
            f64::from(ambient_temperature_k),
            f64::from(ambient_pressure_pa),
            ambient_vapor_pa,
        );
        let soot_settling = aerosol_terminal_settling_speed_m_s(
            f64::from(soot_particle_diameter_m), 1_800.0, ambient_density,
            air_viscosity, f64::from(ambient_temperature_k), f64::from(ambient_pressure_pa),
        );
        let ash_settling = aerosol_terminal_settling_speed_m_s(
            f64::from(ash_particle_diameter_m), 2_500.0, ambient_density,
            air_viscosity, f64::from(ambient_temperature_k), f64::from(ambient_pressure_pa),
        );
        let water_settling = aerosol_terminal_settling_speed_m_s(
            f64::from(water_droplet_diameter_m), 997.0, ambient_density,
            air_viscosity, f64::from(ambient_temperature_k), f64::from(ambient_pressure_pa),
        );
        let ice_settling = aerosol_terminal_settling_speed_m_s(
            f64::from(water_droplet_diameter_m), 917.0, ambient_density,
            air_viscosity, f64::from(ambient_temperature_k), f64::from(ambient_pressure_pa),
        );
        let gaussian_volume_factor = (2.0 * std::f64::consts::PI).powf(1.5);
        let mut integrated_parcels = 0usize;
        for parcel in &mut self.parcels {
            // Most retained parcels in a large plume are between transport
            // updates. Advance only their small scheduling fields in place;
            // copying the full gas/aerosol state for every skipped parcel
            // needlessly moves dozens of bytes per packet every frame.
            parcel.age_s += dt_s;
            parcel.pending_update_s += dt_s;
            parcel.pressure_pa = ambient_pressure_pa;
            let update_period_s = if use_aged_parcel_lod {
                if parcel.age_s < 1.0 {
                    0.0
                } else if parcel.age_s < 5.0 {
                    0.2
                } else {
                    0.4
                }
            } else {
                0.0
            };
            if parcel.pending_update_s + 1.0e-5 < update_period_s {
                continue;
            }
            // Keep transport integration transactional for the current
            // parcel if a thermodynamic substep rejects its state.
            let mut next = *parcel;
            integrated_parcels = integrated_parcels.saturating_add(1);
            let parcel_dt_s = next.pending_update_s;
            next.pending_update_s = 0.0;
            // A free round jet keeps a short potential core, then its mean
            // centerline speed falls approximately as 1 / distance. This
            // removes outlet momentum on the scale of pipe diameters rather
            // than preserving it for the ambient 1.5 s relaxation time.
            // Vehicle-wake recirculation is a separate, unresolved effect.
            const CORE_DIAMETERS: f32 = 6.2;
            const JET_SPREAD_PER_METRE: f32 = 0.10;
            let core_length_m = next.outlet_diameter_m * CORE_DIAMETERS;
            let drag_alpha = 1.0 - (-parcel_dt_s / velocity_relaxation_time_s).exp();
            let age_start_s = (next.age_s - parcel_dt_s).max(0.0);
            let age_end_s = next.age_s;
            let jet_speed_m_s = next.jet_initial_velocity_m_s.iter()
                .map(|value| value * value).sum::<f32>().sqrt();
            let old_jet_travel_m = next.jet_travel_m;
            // Integrate the exponentially damped outlet speed exactly in time.
            // Beyond the potential core, momentum entrainment makes the jet
            // centerline speed proportional to 1 / distance from the outlet.
            let effective_jet_time_s = velocity_relaxation_time_s
                * ((-age_start_s / velocity_relaxation_time_s).exp()
                    - (-age_end_s / velocity_relaxation_time_s).exp());
            if jet_speed_m_s > 1.0e-5 {
                let core_distance_m = (core_length_m - next.jet_travel_m).max(0.0);
                let core_effective_time_s =
                    (core_distance_m / jet_speed_m_s).min(effective_jet_time_s);
                next.jet_travel_m += jet_speed_m_s * core_effective_time_s;
                let mixing_effective_time_s = effective_jet_time_s - core_effective_time_s;
                if mixing_effective_time_s > 0.0 {
                    let old_distance_m = next.jet_travel_m.max(core_length_m);
                    next.jet_travel_m = (old_distance_m * old_distance_m
                        + 2.0 * jet_speed_m_s * core_length_m * mixing_effective_time_s)
                        .sqrt();
                }
            }
            let jet_displacement_m = next.jet_travel_m - old_jet_travel_m;
            let jet_velocity_factor = if jet_speed_m_s > 1.0e-5 {
                core_length_m / next.jet_travel_m.max(core_length_m)
                    * (-age_end_s / velocity_relaxation_time_s).exp()
            } else {
                0.0
            };
            let wake_time_s = if next.wake_width_m > 0.0 && next.wake_length_m > 0.0
                && next.wake_relative_speed_m_s > 1.0e-5 {
                next.wake_length_m / next.wake_relative_speed_m_s
            } else {
                0.0
            };
            let (wake_transport_s, wake_velocity_factor) = if wake_time_s > 0.0 {
                let start_factor = (-age_start_s / wake_time_s).exp();
                let end_factor = (-age_end_s / wake_time_s).exp();
                (wake_time_s * (start_factor - end_factor), end_factor)
            } else {
                (0.0, 0.0)
            };
            let sigma = f64::from(next.dispersion_sigma_m.max(1.0e-4));
            let plume_volume_m3 = gaussian_volume_factor * sigma.powi(3);
            let ambient_moles = f64::from(ambient_pressure_pa) * plume_volume_m3
                / (8.314_462_618_153_24 * f64::from(ambient_temperature_k));
            let exhaust_moles = next.gas.total() + next.unburned_fuel_moles;
            let exhaust_gas_mass = next.gas.mass_kg() + next.unburned_fuel_mass_kg;
            let mixed_molar_mass = if exhaust_moles > 0.0 {
                (exhaust_gas_mass + ambient_density * plume_volume_m3)
                    / (exhaust_moles + ambient_moles)
            } else {
                ambient_density * 8.314_462_618_153_24
                    * f64::from(ambient_temperature_k)
                    / f64::from(ambient_pressure_pa)
            };
            let aerosol_density =
                (next.soot_mass_kg + next.solid_residue_mass_kg
                    + next.condensed_water_mass_kg + next.ice_mass_kg) / plume_volume_m3;
            let plume_density = f64::from(ambient_pressure_pa) * mixed_molar_mass
                / (8.314_462_618_153_24 * f64::from(next.temperature_k.max(1.0)))
                + aerosol_density;
            let buoyancy = 9.806_65 * (1.0 - plume_density / ambient_density);
            let buoyancy_acceleration_m_s2 = buoyancy as f32;
            let buoyancy_displacement_m = next.buoyant_velocity_m_s
                * velocity_relaxation_time_s * drag_alpha
                + buoyancy_acceleration_m_s2 * velocity_relaxation_time_s
                    * (parcel_dt_s - velocity_relaxation_time_s * drag_alpha);
            next.buoyant_velocity_m_s = next.buoyant_velocity_m_s * (1.0 - drag_alpha)
                + buoyancy_acceleration_m_s2 * velocity_relaxation_time_s * drag_alpha;
            let aerosol_mass = next.soot_mass_kg + next.solid_residue_mass_kg
                + next.condensed_water_mass_kg + next.ice_mass_kg;
            let aerosol_settling = if aerosol_mass > 0.0 {
                (next.soot_mass_kg * soot_settling
                    + next.solid_residue_mass_kg * ash_settling
                    + next.condensed_water_mass_kg * water_settling
                    + next.ice_mass_kg * ice_settling) / aerosol_mass
            } else {
                0.0
            };
            for axis in 0..3 {
                let source_relative_velocity =
                    next.source_velocity_m_s[axis] - ambient_wind_m_s[axis];
                let jet_direction = if jet_speed_m_s > 1.0e-5 {
                    next.jet_initial_velocity_m_s[axis] / jet_speed_m_s
                } else {
                    0.0
                };
                let displacement = ambient_wind_m_s[axis] * parcel_dt_s
                    + source_relative_velocity * wake_transport_s
                    + jet_direction * jet_displacement_m;
                next.position_m[axis] += displacement;
                next.aerosol_position_m[axis] += displacement;
                next.velocity_m_s[axis] = ambient_wind_m_s[axis]
                    + source_relative_velocity * wake_velocity_factor
                    + next.jet_initial_velocity_m_s[axis] * jet_velocity_factor;
            }
            next.velocity_m_s[1] += next.buoyant_velocity_m_s;
            next.position_m[1] += buoyancy_displacement_m;
            next.aerosol_position_m[1] += buoyancy_displacement_m;
            // Particle drift is separate from gas advection; otherwise the
            // gas and aerosol would fall together as one material cloud.
            next.aerosol_position_m[1] -=
                (aerosol_settling * f64::from(parcel_dt_s)) as f32;
            let temperature_before_cooling_k = next.temperature_k;
            next.ambient_dispersion_variance_m2 +=
                2.0 * turbulent_diffusivity_m2_s * parcel_dt_s;
            let jet_spread_m = JET_SPREAD_PER_METRE
                * (next.jet_travel_m - core_length_m).max(0.0);
            let wake_spread_m = if next.wake_width_m > 0.0 && next.wake_length_m > 0.0
                && next.wake_relative_speed_m_s > 0.0
            {
                // A moving body stirs its emissions over a scale set by its
                // width. The wake fades after the body has travelled roughly
                // one length relative to the air. This Gaussian initial-spread
                // approximation is calibrated by geometry, not a CFD wake.
                let wake_passages = next.wake_relative_speed_m_s * next.age_s
                    / next.wake_length_m;
                0.5 * next.wake_width_m
                    * (1.0 - (-2.0 * wake_passages).exp()).sqrt()
            } else {
                0.0
            };
            next.dispersion_sigma_m = (next.ambient_dispersion_variance_m2
                + jet_spread_m.powi(2) + wake_spread_m.powi(2)).sqrt();
            let parcel_volume_m3 = gaussian_volume_factor
                * f64::from(next.dispersion_sigma_m.max(1.0e-4)).powi(3);
            // Adiabatic mixing conserves the parcel's sensible enthalpy
            // anomaly, including the actual molar heat capacities of the
            // exhaust and humid ambient gas. The relaxation factor then
            // represents additional unresolved heat exchange.
            next.temperature_k = mixed_plume_temperature_k(
                &next,
                f64::from(temperature_before_cooling_k),
                f64::from(ambient_temperature_k),
                plume_volume_m3,
                parcel_volume_m3,
                f64::from(ambient_pressure_pa),
                ambient_vapor_pa,
                f64::from(parcel_dt_s),
                f64::from(thermal_relaxation_time_s),
            );
            let (no2_oxidation_time_s, no2_oxidation_temperature_k) =
                no_oxidation_window_during_cooling(
                    f64::from(temperature_before_cooling_k),
                    f64::from(next.temperature_k),
                    f64::from(ambient_temperature_k),
                    f64::from(thermal_relaxation_time_s),
                    f64::from(parcel_dt_s),
                );
            if no2_oxidation_time_s > 0.0 {
                oxidize_exhaust_no(
                    &mut next,
                    parcel_volume_m3,
                    no2_oxidation_temperature_k,
                    no2_oxidation_time_s,
                );
            }
            equilibrate_exhaust_water_phase(
                &mut next,
                parcel_volume_m3,
                ambient_vapor_pa,
                f64::from(ambient_pressure_pa),
                f64::from(ambient_temperature_k),
            )?;
            if next.position_m.iter().chain(next.aerosol_position_m.iter())
                .any(|value| !value.is_finite())
                || next.velocity_m_s.iter().any(|value| !value.is_finite())
                || !next.temperature_k.is_finite()
                || !next.dispersion_sigma_m.is_finite()
                || next.dispersion_sigma_m <= 0.0
                || !next.age_s.is_finite()
                || !next.pending_update_s.is_finite()
                || next.pending_update_s < 0.0
                || !next.condensed_water_mass_kg.is_finite()
                || next.condensed_water_mass_kg < 0.0
                || !next.ice_mass_kg.is_finite()
                || next.ice_mass_kg < 0.0
            {
                return Err("plume integration produced a non-finite packet state");
            }
            *parcel = next;
        }
        self.last_integrated_parcel_count = integrated_parcels;
        Ok(())
    }

    /// Sample soot concentration from detailed Gaussian packets and the
    /// uniform coarse background cell that contains the point.
    pub fn soot_concentration_kg_m3_at(&self, position_m: [f32; 3]) -> f64 {
        if position_m.iter().any(|value| !value.is_finite()) {
            return 0.0;
        }
        let detailed = self.parcels.iter().map(|parcel| {
            let sigma = f64::from(parcel.dispersion_sigma_m.max(1.0e-4));
            let r2: f64 = (0..3).map(|axis| {
                let delta = f64::from(position_m[axis] - parcel.aerosol_position_m[axis]);
                delta * delta
            }).sum();
            let normalization = (2.0 * std::f64::consts::PI).powf(1.5) * sigma.powi(3);
            f64::from((-0.5 * r2 / sigma.powi(2)).exp())
                * parcel.soot_mass_kg / normalization
        }).sum::<f64>();
        let archived = self.background_cell_at(position_m)
            .map_or(0.0, |cell| cell.soot_mass_kg / self.background_cell_volume_m3());
        detailed + archived
    }

    /// Sample one exhaust gas species as molar concentration at a world point.
    /// Each queued parcel is treated as a normalized 3D Gaussian cloud, so
    /// overlapping parcels add their local species inventories in mol/m³.
    pub fn gas_molar_concentration_mol_m3_at(
        &self,
        position_m: [f32; 3],
        species: ExhaustSpecies,
    ) -> f64 {
        self.sample_gas_molar_concentrations(position_m).moles_of(species)
            + self.background_gas_molar_concentration_mol_m3_at(position_m, species)
    }

    /// Sample one product-gas mole fraction at a world point. The denominator
    /// includes the carrier gases and unburned fuel vapour, but excludes ambient
    /// air and aerosol particles.
    pub fn gas_mole_fraction_at(
        &self,
        position_m: [f32; 3],
        species: ExhaustSpecies,
    ) -> f64 {
        let concentrations = self.sample_gas_molar_concentrations(position_m);
        let background = self.background_cell_at(position_m).unwrap_or_default();
        let species_moles = concentrations.moles_of(species)
            + background.gas.moles_of(species) / self.background_cell_volume_m3();
        let total = concentrations.total()
            + self.unburned_fuel_vapor_molar_concentration_mol_m3_at(position_m)
            + background.gas.total() / self.background_cell_volume_m3()
            + background.unburned_fuel_moles / self.background_cell_volume_m3();
        if total > 0.0 {
            species_moles / total
        } else {
            0.0
        }
    }

    /// Sample aggregate unburned fuel vapour concentration in mol/m³. Different
    /// fuels remain lumped here because each parcel can carry a different fuel.
    pub fn unburned_fuel_vapor_molar_concentration_mol_m3_at(
        &self,
        position_m: [f32; 3],
    ) -> f64 {
        self.sample_unburned_fuel_molar_concentration(position_m, None)
            + self.background_cell_at(position_m).unwrap_or_default().unburned_fuel_moles
                / self.background_cell_volume_m3()
    }

    /// Sample only the unburned fuel whose formula matches `fuel`.
    pub fn unburned_fuel_formula_molar_concentration_mol_m3_at(
        &self,
        position_m: [f32; 3],
        fuel: ElementalFuelFormula,
    ) -> f64 {
        self.sample_unburned_fuel_molar_concentration(position_m, Some(fuel))
    }

    fn sample_unburned_fuel_molar_concentration(
        &self,
        position_m: [f32; 3],
        fuel_filter: Option<ElementalFuelFormula>,
    ) -> f64 {
        if position_m.iter().any(|value| !value.is_finite()) {
            return 0.0;
        }
        self.parcels.iter().map(|parcel| {
            if fuel_filter.is_some_and(|fuel| fuel != parcel.fuel) {
                return 0.0;
            }
            let sigma = f64::from(parcel.dispersion_sigma_m.max(1.0e-4));
            let r2: f64 = (0..3).map(|axis| {
                let delta = f64::from(position_m[axis] - parcel.position_m[axis]);
                delta * delta
            }).sum();
            let volume = (2.0 * std::f64::consts::PI).powf(1.5) * sigma.powi(3);
            let gaussian_density = (-0.5 * r2 / sigma.powi(2)).exp() / volume;
            parcel.unburned_fuel_moles * gaussian_density
        }).sum()
    }

    fn sample_gas_molar_concentrations(&self, position_m: [f32; 3]) -> ExhaustGasMoles {
        let mut concentration = ExhaustGasMoles::default();
        if position_m.iter().any(|value| !value.is_finite()) {
            return concentration;
        }
        for parcel in &self.parcels {
            let sigma = f64::from(parcel.dispersion_sigma_m.max(1.0e-4));
            let r2: f64 = (0..3).map(|axis| {
                let delta = f64::from(position_m[axis] - parcel.position_m[axis]);
                delta * delta
            }).sum();
            let volume = (2.0 * std::f64::consts::PI).powf(1.5) * sigma.powi(3);
            let local_weight_per_m3 = (-0.5 * r2 / sigma.powi(2)).exp() / volume;
            let gas = parcel.gas;
            concentration.carbon_dioxide += gas.carbon_dioxide * local_weight_per_m3;
            concentration.water_vapor += gas.water_vapor * local_weight_per_m3;
            concentration.hydrogen += gas.hydrogen * local_weight_per_m3;
            concentration.oxygen += gas.oxygen * local_weight_per_m3;
            concentration.nitrogen += gas.nitrogen * local_weight_per_m3;
            concentration.nitric_oxide += gas.nitric_oxide * local_weight_per_m3;
            concentration.nitrogen_dioxide += gas.nitrogen_dioxide * local_weight_per_m3;
            concentration.argon += gas.argon * local_weight_per_m3;
            concentration.carbon_monoxide += gas.carbon_monoxide * local_weight_per_m3;
            concentration.sulfur_dioxide += gas.sulfur_dioxide * local_weight_per_m3;
            concentration.hydrogen_fluoride += gas.hydrogen_fluoride * local_weight_per_m3;
            concentration.hydrogen_chloride += gas.hydrogen_chloride * local_weight_per_m3;
            concentration.hydrogen_bromide += gas.hydrogen_bromide * local_weight_per_m3;
            concentration.hydrogen_iodide += gas.hydrogen_iodide * local_weight_per_m3;
            concentration.fluorine += gas.fluorine * local_weight_per_m3;
            concentration.chlorine += gas.chlorine * local_weight_per_m3;
            concentration.bromine += gas.bromine * local_weight_per_m3;
            concentration.iodine += gas.iodine * local_weight_per_m3;
        }
        concentration
    }

    pub fn parcels(&self) -> impl DoubleEndedIterator<Item = &ExhaustParcel> + ExactSizeIterator + '_ {
        self.parcels.iter()
    }

    /// Consume the gas-phase portion after it has been transferred into a
    /// finite-volume reactive gas cell. Soot and unburned fuel remain in the
    /// world parcel for aerosol handling.
    pub fn consume_gas_at(&mut self, index: usize) -> Option<ExhaustGasMoles> {
        let parcel = self.parcels.get_mut(index)?;
        let gas = parcel.gas;
        let gas_mass = gas.mass_kg();
        parcel.gas = ExhaustGasMoles::default();
        parcel.total_mass_kg = (parcel.total_mass_kg - gas_mass).max(0.0);
        if parcel.total_mass_kg <= 1.0e-12 {
            self.parcels.remove(index);
        }
        Some(gas)
    }

    /// Remove a selected subset of gas species after a finite-volume cell has
    /// accepted them. Unmatched gases remain in the world plume unchanged.
    pub fn consume_selected_gases_at(
        &mut self,
        index: usize,
        selected: ExhaustGasMoles,
    ) -> Option<ExhaustGasMoles> {
        let parcel = self.parcels.get_mut(index)?;
        let values = [
            selected.carbon_dioxide, selected.water_vapor, selected.hydrogen,
            selected.oxygen, selected.nitrogen, selected.nitric_oxide,
            selected.nitrogen_dioxide, selected.argon, selected.carbon_monoxide,
            selected.sulfur_dioxide, selected.hydrogen_fluoride,
            selected.hydrogen_chloride, selected.hydrogen_bromide,
            selected.hydrogen_iodide, selected.fluorine, selected.chlorine,
            selected.bromine, selected.iodine,
        ];
        let available = [
            parcel.gas.carbon_dioxide, parcel.gas.water_vapor, parcel.gas.hydrogen,
            parcel.gas.oxygen, parcel.gas.nitrogen, parcel.gas.nitric_oxide,
            parcel.gas.nitrogen_dioxide, parcel.gas.argon, parcel.gas.carbon_monoxide,
            parcel.gas.sulfur_dioxide, parcel.gas.hydrogen_fluoride,
            parcel.gas.hydrogen_chloride, parcel.gas.hydrogen_bromide,
            parcel.gas.hydrogen_iodide, parcel.gas.fluorine, parcel.gas.chlorine,
            parcel.gas.bromine, parcel.gas.iodine,
        ];
        if values.iter().zip(available).any(|(take, have)| {
            !take.is_finite() || *take < 0.0 || *take > have
        }) {
            return None;
        }
        parcel.gas = ExhaustGasMoles {
            carbon_dioxide: parcel.gas.carbon_dioxide - selected.carbon_dioxide,
            water_vapor: parcel.gas.water_vapor - selected.water_vapor,
            hydrogen: parcel.gas.hydrogen - selected.hydrogen,
            oxygen: parcel.gas.oxygen - selected.oxygen,
            nitrogen: parcel.gas.nitrogen - selected.nitrogen,
            nitric_oxide: parcel.gas.nitric_oxide - selected.nitric_oxide,
            nitrogen_dioxide: parcel.gas.nitrogen_dioxide - selected.nitrogen_dioxide,
            argon: parcel.gas.argon - selected.argon,
            carbon_monoxide: parcel.gas.carbon_monoxide - selected.carbon_monoxide,
            sulfur_dioxide: parcel.gas.sulfur_dioxide - selected.sulfur_dioxide,
            hydrogen_fluoride: parcel.gas.hydrogen_fluoride - selected.hydrogen_fluoride,
            hydrogen_chloride: parcel.gas.hydrogen_chloride - selected.hydrogen_chloride,
            hydrogen_bromide: parcel.gas.hydrogen_bromide - selected.hydrogen_bromide,
            hydrogen_iodide: parcel.gas.hydrogen_iodide - selected.hydrogen_iodide,
            fluorine: parcel.gas.fluorine - selected.fluorine,
            chlorine: parcel.gas.chlorine - selected.chlorine,
            bromine: parcel.gas.bromine - selected.bromine,
            iodine: parcel.gas.iodine - selected.iodine,
        };
        let selected_mass = selected.mass_kg();
        parcel.total_mass_kg = (parcel.total_mass_kg - selected_mass).max(0.0);
        if parcel.total_mass_kg <= 1.0e-12 {
            self.parcels.remove(index);
        }
        Some(selected)
    }

    /// Legacy helper that consumes only the eight CHON species understood by
    /// the original reactive-cell route. For mapped passive gases use
    /// `consume_selected_gases_at` so the parcel and cell remain mass-balanced.
    pub fn consume_chon_gases_at(&mut self, index: usize) -> Option<ExhaustGasMoles> {
        let parcel = self.parcels.get_mut(index)?;
        let consumed = ExhaustGasMoles {
            argon: 0.0,
            sulfur_dioxide: 0.0,
            hydrogen_fluoride: 0.0,
            hydrogen_chloride: 0.0,
            hydrogen_bromide: 0.0,
            hydrogen_iodide: 0.0,
            fluorine: 0.0,
            chlorine: 0.0,
            bromine: 0.0,
            iodine: 0.0,
            ..parcel.gas
        };
        let consumed_mass = consumed.mass_kg();
        parcel.gas = ExhaustGasMoles {
            argon: parcel.gas.argon,
            sulfur_dioxide: parcel.gas.sulfur_dioxide,
            hydrogen_fluoride: parcel.gas.hydrogen_fluoride,
            hydrogen_chloride: parcel.gas.hydrogen_chloride,
            hydrogen_bromide: parcel.gas.hydrogen_bromide,
            hydrogen_iodide: parcel.gas.hydrogen_iodide,
            fluorine: parcel.gas.fluorine,
            chlorine: parcel.gas.chlorine,
            bromine: parcel.gas.bromine,
            iodine: parcel.gas.iodine,
            ..ExhaustGasMoles::default()
        };
        parcel.total_mass_kg = (parcel.total_mass_kg - consumed_mass).max(0.0);
        if parcel.total_mass_kg <= 1.0e-12 {
            self.parcels.remove(index);
        }
        Some(consumed)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = ExhaustParcel> + '_ {
        self.parcels.drain(..)
    }

    /// Move aged parcels from the detailed queue into the coarse background inventory.
    pub fn discard_older_than(&mut self, time_s: f64) -> usize {
        let mut retired = 0usize;
        let parcels = std::mem::take(&mut self.parcels);
        for parcel in parcels {
            if parcel.emitted_at_s < time_s {
                self.retire_parcel(parcel);
                retired += 1;
            } else {
                self.parcels.push_back(parcel);
            }
        }
        if retired > 0 {
            self.coarsen_background_grid();
        }
        retired
    }

    pub fn discard_aged(&mut self, maximum_age_s: f32) -> Result<usize, &'static str> {
        if !maximum_age_s.is_finite() || maximum_age_s <= 0.0 {
            return Err("maximum plume age must be finite and positive");
        }
        let mut retired = 0usize;
        // Packets are appended in emission order and every plume step advances
        // all packet ages by the same dt, so expired packets form a prefix.
        // Removing only that prefix keeps VecDeque's allocation and avoids
        // copying the entire live plume on every 0.1 s update.
        while self.parcels.front().is_some_and(|parcel| parcel.age_s > maximum_age_s) {
            if let Some(parcel) = self.parcels.pop_front() {
                self.retire_parcel(parcel);
                retired += 1;
            }
        }
        if retired > 0 {
            self.coarsen_background_grid();
        }
        Ok(retired)
    }

    pub fn len(&self) -> usize {
        self.parcels.len()
    }

    pub fn last_integrated_parcel_count(&self) -> usize {
        self.last_integrated_parcel_count
    }

    pub fn background_cell_count(&self) -> usize {
        self.background_cells.len()
    }

    pub fn background_cell_size_m(&self) -> f32 {
        self.background_cell_size_m
    }

    /// Merge the long-lived background field into larger finite-volume cells
    /// as its footprint grows. Every species and mass total is summed exactly;
    /// only spatial detail is reduced, keeping the active grid bounded.
    fn coarsen_background_grid(&mut self) {
        const MAX_BACKGROUND_CELLS: usize = 128;
        const MAX_CELL_SIZE_M: f32 = 512.0;
        while self.background_cells.len() > MAX_BACKGROUND_CELLS
            && self.background_cell_size_m < MAX_CELL_SIZE_M
        {
            let mut coarser = HashMap::with_capacity(self.background_cells.len() / 2);
            for (key, inventory) in self.background_cells.drain() {
                let parent = key.map(|coordinate| coordinate.div_euclid(2));
                coarser.entry(parent).or_insert_with(ExhaustInventory::default)
                    .add_inventory(inventory);
            }
            self.background_cells = coarser;
            self.background_cell_size_m = (self.background_cell_size_m * 2.0)
                .min(MAX_CELL_SIZE_M);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.parcels.is_empty()
    }

    /// Number of detailed parcels compacted into the background inventory
    /// because the active queue reached capacity.
    pub fn dropped_parcels(&self) -> u64 {
        self.dropped_parcels
    }

    /// Coarse conserved inventory of parcels that aged out or were compacted
    /// when the detailed queue reached capacity.
    pub fn background_inventory(&self) -> ExhaustInventory {
        self.background_inventory
    }

    /// Aerosol mass captured by the optional deposition-plane boundary.
    /// This is a subset of archived mass and must not be added to
    /// `background_inventory()` when calculating global conservation.
    pub fn surface_deposition(&self) -> ExhaustInventory {
        self.surface_deposition
    }

    /// Set the coarse background-grid cell edge before any parcels have retired.
    pub fn set_background_cell_size_m(&mut self, cell_size_m: f32) -> Result<(), &'static str> {
        if !cell_size_m.is_finite() || cell_size_m <= 0.0 || !self.background_cells.is_empty() {
            return Err("background cell size must be positive and set before cells are populated");
        }
        self.background_cell_size_m = cell_size_m;
        Ok(())
    }

    /// Read the archived exhaust inventory for the grid cell containing a point.
    pub fn background_cell_at(&self, position_m: [f32; 3]) -> Option<ExhaustInventory> {
        let key = background_cell_key(position_m, self.background_cell_size_m)?;
        self.background_cells.get(&key).copied()
    }

    /// Remove selected gas moles from the spatial background cell after a
    /// receiving material cell has accepted them.
    pub fn consume_background_gases_at(
        &mut self,
        position_m: [f32; 3],
        selected: ExhaustGasMoles,
    ) -> Option<ExhaustGasMoles> {
        let key = background_cell_key(position_m, self.background_cell_size_m)?;
        let cell = self.background_cells.get_mut(&key)?;
        let selected_values = [
            selected.carbon_dioxide, selected.water_vapor, selected.hydrogen,
            selected.oxygen, selected.nitrogen, selected.nitric_oxide,
            selected.nitrogen_dioxide, selected.argon, selected.carbon_monoxide,
            selected.sulfur_dioxide, selected.hydrogen_fluoride, selected.hydrogen_chloride,
            selected.hydrogen_bromide, selected.hydrogen_iodide, selected.fluorine,
            selected.chlorine, selected.bromine, selected.iodine,
        ];
        let available_values = [
            cell.gas.carbon_dioxide, cell.gas.water_vapor, cell.gas.hydrogen,
            cell.gas.oxygen, cell.gas.nitrogen, cell.gas.nitric_oxide,
            cell.gas.nitrogen_dioxide, cell.gas.argon, cell.gas.carbon_monoxide,
            cell.gas.sulfur_dioxide, cell.gas.hydrogen_fluoride, cell.gas.hydrogen_chloride,
            cell.gas.hydrogen_bromide, cell.gas.hydrogen_iodide, cell.gas.fluorine,
            cell.gas.chlorine, cell.gas.bromine, cell.gas.iodine,
        ];
        if selected_values.iter().zip(available_values).any(|(take, have)| {
            !take.is_finite() || *take < 0.0 || *take > have
        }) {
            return None;
        }
        cell.gas.add_scaled(selected, -1.0);
        let selected_mass = selected.mass_kg();
        cell.total_mass_kg = (cell.total_mass_kg - selected_mass).max(0.0);
        if cell.component_mass_kg() <= 1.0e-18 {
            self.background_cells.remove(&key);
        }
        Some(selected)
    }

    pub fn background_gas_molar_concentration_mol_m3_at(
        &self,
        position_m: [f32; 3],
        species: ExhaustSpecies,
    ) -> f64 {
        self.background_cell_at(position_m).map_or(0.0, |cell| {
            cell.gas.moles_of(species) / self.background_cell_volume_m3()
        })
    }

    /// Diffuse archived gas, fuel vapour, and aerosols through neighboring
    /// background cells. This compatibility entry point uses standard ambient
    /// conditions and the plume's default effective particle sizes.
    pub fn advance_background_diffusion(
        &mut self,
        dt_s: f32,
        effective_diffusivity_m2_s: f32,
    ) -> Result<(), &'static str> {
        self.advance_background_transport(dt_s, [0.0; 3], effective_diffusivity_m2_s)
    }

    /// Advect and diffuse archived gas through the coarse grid. Advection uses
    /// an upwind finite-volume flux; diffusion uses centered Fick fluxes.
    pub fn advance_background_transport(
        &mut self,
        dt_s: f32,
        wind_velocity_m_s: [f32; 3],
        effective_diffusivity_m2_s: f32,
    ) -> Result<(), &'static str> {
        let mut environment = ExhaustPlumeEnvironment::default();
        environment.wind_velocity_m_s = wind_velocity_m_s;
        environment.turbulent_diffusivity_m2_s = effective_diffusivity_m2_s;
        self.advance_background_transport_with_environment(dt_s, environment)
    }

    /// Advect and diffuse archived gas and aerosol, and settle each aerosol
    /// class using its ambient-temperature terminal velocity.
    pub fn advance_background_transport_with_environment(
        &mut self,
        dt_s: f32,
        environment: ExhaustPlumeEnvironment,
    ) -> Result<(), &'static str> {
        let wind_velocity_m_s = environment.wind_velocity_m_s;
        let effective_diffusivity_m2_s = environment.turbulent_diffusivity_m2_s;
        let deposition_plane = match environment.deposition_plane {
            Some(plane) => Some(plane.normalized().ok_or(
                "deposition plane needs a finite point and nonzero finite normal",
            )?),
            None => None,
        };
        if !dt_s.is_finite() || dt_s < 0.0
            || !effective_diffusivity_m2_s.is_finite()
            || effective_diffusivity_m2_s < 0.0
            || wind_velocity_m_s.iter().any(|speed| !speed.is_finite())
            || !environment.temperature_k.is_finite() || environment.temperature_k <= 0.0
            || !environment.pressure_pa.is_finite() || environment.pressure_pa <= 0.0
            || !environment.relative_humidity.is_finite()
            || !(0.0..=1.0).contains(&environment.relative_humidity)
            || [environment.soot_particle_diameter_m, environment.ash_particle_diameter_m,
                environment.water_droplet_diameter_m].iter().any(|diameter| {
                    !diameter.is_finite() || !(1.0e-9..=1.0e-4).contains(diameter)
                })
        {
            return Err("background transport needs valid ambient conditions and aerosol sizes");
        }
        if dt_s == 0.0 {
            return Ok(());
        }
        if self.background_cells.is_empty() {
            self.pending_background_wind_displacement_m = [0.0; 3];
            self.pending_background_diffusion_m2 = 0.0;
            self.pending_background_settling_displacement_m = [0.0; 4];
            return Ok(());
        }

        const MAX_CELLS: usize = 32_768;
        const MAX_SUBSTEPS: usize = 4_096;
        let cell_size = f64::from(self.background_cell_size_m);
        let dt = f64::from(dt_s);
        let pending_diffusion_m2 = self.pending_background_diffusion_m2
            + f64::from(effective_diffusivity_m2_s) * dt;
        let pending_wind_displacement_m = std::array::from_fn(|axis| {
            self.pending_background_wind_displacement_m[axis]
                + f64::from(wind_velocity_m_s[axis]) * dt
        });
        let settling_speed_m_s = background_aerosol_settling_speeds(environment);
        let ambient_vapor_pressure_pa = (f64::from(environment.relative_humidity)
            * saturation_vapor_pressure_pa(f64::from(environment.temperature_k)))
            .min(f64::from(environment.pressure_pa));
        let pending_settling_displacement_m = std::array::from_fn(|index| {
            self.pending_background_settling_displacement_m[index]
                + settling_speed_m_s[index] * dt
        });
        let aerosol_displacements: [[f64; 3]; 4] = std::array::from_fn(|species| {
            [pending_wind_displacement_m[0],
                pending_wind_displacement_m[1] - pending_settling_displacement_m[species],
                pending_wind_displacement_m[2]]
        });
        let gas_transport_ratio = pending_wind_displacement_m.iter()
            .map(|distance| distance.abs() / cell_size).sum::<f64>();
        let aerosol_transport_ratio = aerosol_displacements.iter().map(|displacement| {
            displacement.iter().map(|distance| distance.abs() / cell_size).sum::<f64>()
        }).fold(0.0_f64, f64::max);
        let stability_ratio = 6.0 * pending_diffusion_m2 / cell_size.powi(2)
            + gas_transport_ratio.max(aerosol_transport_ratio);
        // Retain sub-cell transport over successive frames instead of
        // discarding it. With spatially uniform wind and diffusivity, their
        // integrated displacement and diffusion time commute, so they can be
        // applied together once the accumulated flux is resolvable.
        if stability_ratio < 1.0e-4 {
            self.pending_background_diffusion_m2 = pending_diffusion_m2;
            self.pending_background_wind_displacement_m = pending_wind_displacement_m;
            self.pending_background_settling_displacement_m = pending_settling_displacement_m;
            return Ok(());
        }
        if !stability_ratio.is_finite() || stability_ratio > MAX_SUBSTEPS as f64 {
            return Err("background diffusion step exceeds the stable substep budget");
        }
        let substeps = stability_ratio.ceil().max(1.0) as usize;
        let diffusion_alpha = pending_diffusion_m2 / (substeps as f64 * cell_size.powi(2));
        let courant: [[f64; 3]; 4] = std::array::from_fn(|species| {
            aerosol_displacements[species].map(|distance| {
                distance.abs() / (substeps as f64 * cell_size)
            })
        });
        let gas_courant = pending_wind_displacement_m.map(|distance| {
            distance.abs() / (substeps as f64 * cell_size)
        });

        for _ in 0..substeps {
            // The current grid is already a stable snapshot for this explicit
            // finite-volume step. Clone it once for accumulation and enumerate
            // each neighboring face directly instead of allocating a second
            // full grid and a BTreeSet of interfaces on every substep.
            let mut next = self.background_cells.clone();
            for (&cell_key, cell) in &self.background_cells {
                if !cell.has_transportable_mass() {
                    continue;
                }
                for axis in 0..3 {
                    for offset in [-1_i32, 1_i32] {
                        let mut neighbor_key = cell_key;
                        let Some(coordinate) = cell_key[axis].checked_add(offset) else { continue };
                        neighbor_key[axis] = coordinate;
                        // Visit occupied-to-occupied faces once. A missing
                        // neighbor still needs its face so gas can diffuse or
                        // advect into empty space on either side of the grid.
                        let neighbor_has_mass = self.background_cells.get(&neighbor_key)
                            .is_some_and(|neighbor| neighbor.has_transportable_mass());
                        if neighbor_has_mass && cell_key > neighbor_key { continue; }
                        let (left_key, right_key) = if cell_key[axis] < neighbor_key[axis] {
                            (cell_key, neighbor_key)
                        } else {
                            (neighbor_key, cell_key)
                        };
                        let left = self.background_cells.get(&left_key).copied().unwrap_or_default();
                        let right = self.background_cells.get(&right_key).copied().unwrap_or_default();
                        let wind_positive = pending_wind_displacement_m[axis] >= 0.0;
                        let mut gas_transfer = left.gas.difference_scaled(right.gas, diffusion_alpha);
                        gas_transfer.add_scaled(
                            if wind_positive { left.gas } else { right.gas },
                            if wind_positive { gas_courant[axis] } else { -gas_courant[axis] },
                        );
                        let fuel_transfer = (left.unburned_fuel_moles - right.unburned_fuel_moles)
                            * diffusion_alpha
                            + if wind_positive {
                                left.unburned_fuel_moles * gas_courant[axis]
                            } else {
                                -right.unburned_fuel_moles * gas_courant[axis]
                            };
                        let left_aerosols = left.aerosol_masses();
                        let right_aerosols = right.aerosol_masses();
                        let aerosol_transfer: [f64; 4] = std::array::from_fn(|species| {
                            let displacement_positive = aerosol_displacements[species][axis] >= 0.0;
                            (left_aerosols[species] - right_aerosols[species]) * diffusion_alpha
                                + if displacement_positive {
                                    left_aerosols[species] * courant[species][axis]
                                } else {
                                    -right_aerosols[species] * courant[species][axis]
                                }
                        });
                        if gas_transfer.total().abs() <= 1.0e-30
                            && fuel_transfer.abs() <= 1.0e-30
                            && aerosol_transfer.iter().all(|amount| amount.abs() <= 1.0e-30)
                        {
                            continue;
                        }

                        if !next.contains_key(&left_key) {
                            if next.len() >= MAX_CELLS { continue; }
                            next.insert(left_key, ExhaustInventory::default());
                        }
                        if !next.contains_key(&right_key) {
                            if next.len() >= MAX_CELLS { continue; }
                            next.insert(right_key, ExhaustInventory::default());
                        }
                        let mut next_left = next.get(&left_key).copied().unwrap_or_default();
                        let mut next_right = next.get(&right_key).copied().unwrap_or_default();
                        next_left.transfer_gas_to(&mut next_right, gas_transfer, fuel_transfer);
                        next_left.transfer_aerosols_to(&mut next_right, aerosol_transfer);
                        next.insert(left_key, next_left);
                        next.insert(right_key, next_right);
                    }
                }
            }
            next.retain(|_, cell| cell.component_mass_kg() > 1.0e-18);
            self.background_cells = next;
            for cell in self.background_cells.values_mut() {
                equilibrate_background_water_phase(
                    cell,
                    cell_size.powi(3),
                    f64::from(environment.temperature_k),
                    ambient_vapor_pressure_pa,
                    f64::from(environment.pressure_pa),
                );
            }
            if let Some(plane) = deposition_plane {
                self.collect_surface_deposition(plane);
            }
        }
        self.pending_background_wind_displacement_m = [0.0; 3];
        self.pending_background_diffusion_m2 = 0.0;
        self.pending_background_settling_displacement_m = [0.0; 4];
        Ok(())
    }

    fn background_cell_volume_m3(&self) -> f64 {
        f64::from(self.background_cell_size_m).powi(3)
    }

    fn collect_surface_deposition(&mut self, plane: ExhaustDepositionPlane) {
        let cell_size = f64::from(self.background_cell_size_m);
        for (&key, cell) in &mut self.background_cells {
            let center = key.map(|coordinate| {
                ((f64::from(coordinate) + 0.5) * cell_size) as f32
            });
            if plane.signed_distance_m(center) > 0.0 {
                continue;
            }
            let aerosol_masses = cell.aerosol_masses();
            let moved_mass = aerosol_masses.iter().sum::<f64>();
            if moved_mass <= 0.0 {
                continue;
            }
            cell.soot_mass_kg = 0.0;
            cell.solid_residue_mass_kg = 0.0;
            cell.condensed_water_mass_kg = 0.0;
            cell.ice_mass_kg = 0.0;
            cell.total_mass_kg = (cell.total_mass_kg - moved_mass).max(0.0);
            self.surface_deposition.add_aerosols(aerosol_masses);
        }
        self.background_cells.retain(|_, cell| cell.component_mass_kg() > 1.0e-18);
    }

    fn retire_parcel(&mut self, parcel: ExhaustParcel) {
        self.background_inventory.absorb(parcel);
        let mut gas = parcel;
        gas.soot_mass_kg = 0.0;
        gas.solid_residue_mass_kg = 0.0;
        gas.condensed_water_mass_kg = 0.0;
        gas.ice_mass_kg = 0.0;
        gas.total_mass_kg = gas.gas.mass_kg() + gas.unburned_fuel_mass_kg;
        if gas.total_mass_kg > 0.0 {
            deposit_background_parcel(
                &mut self.background_cells, gas, parcel.position_m,
                self.background_cell_size_m,
            );
        }

        let mut aerosol = parcel;
        aerosol.gas = ExhaustGasMoles::default();
        aerosol.unburned_fuel_mass_kg = 0.0;
        aerosol.unburned_fuel_moles = 0.0;
        aerosol.total_mass_kg = aerosol.soot_mass_kg + aerosol.solid_residue_mass_kg
            + aerosol.condensed_water_mass_kg + aerosol.ice_mass_kg;
        if aerosol.total_mass_kg > 0.0 {
            deposit_background_parcel(
                &mut self.background_cells, aerosol, parcel.aerosol_position_m,
                self.background_cell_size_m,
            );
        }
    }
}

/// Saturation vapour pressure over ice/liquid water, in pascals.
///
/// Uses the IAPWS sublimation-pressure release below the triple point and
/// the Wagner–Pruß saturation correlation above it. The model caps the input
/// at water's critical point because a liquid-vapour saturation curve does not
/// exist in the supercritical region.
pub(super) fn saturation_vapor_pressure_pa(temperature_k: f64) -> f64 {
    const TRIPLE_TEMPERATURE_K: f64 = 273.16;
    const TRIPLE_PRESSURE_PA: f64 = 611.657;
    const CRITICAL_TEMPERATURE_K: f64 = 647.096;
    const CRITICAL_PRESSURE_PA: f64 = 22.064e6;
    let temperature_k = temperature_k.clamp(50.0, CRITICAL_TEMPERATURE_K);

    if temperature_k <= TRIPLE_TEMPERATURE_K {
        // IAPWS R14-08(2011), Eq. (6), ice Ih sublimation curve.
        let theta = temperature_k / TRIPLE_TEMPERATURE_K;
        let log_pressure_ratio = (
            -0.212_144_006e2 * theta.powf(0.003_333_333_33)
                + 0.273_203_819e2 * theta.powf(1.206_666_667)
                - 0.610_598_130e1 * theta.powf(1.703_333_333)
        ) / theta;
        return TRIPLE_PRESSURE_PA * log_pressure_ratio.exp();
    }

    // Wagner–Pruß (IAPWS-95), saturation-pressure equation for liquid water.
    // theta approaches zero continuously at the critical point, giving Pc.
    let theta = 1.0 - temperature_k / CRITICAL_TEMPERATURE_K;
    let log_pressure_ratio = (CRITICAL_TEMPERATURE_K / temperature_k)
        * (-7.859_517_83 * theta
            + 1.844_082_59 * theta.powf(1.5)
            - 11.786_649_7 * theta.powi(3)
            + 22.680_741_1 * theta.powf(3.5)
            - 15.961_871_9 * theta.powi(4)
            + 1.801_225_02 * theta.powf(7.5));
    CRITICAL_PRESSURE_PA * log_pressure_ratio.exp()
}

fn background_cell_key(position_m: [f32; 3], cell_size_m: f32) -> Option<[i32; 3]> {
    if !cell_size_m.is_finite() || cell_size_m <= 0.0
        || position_m.iter().any(|value| !value.is_finite())
    {
        return None;
    }
    let mut key = [0_i32; 3];
    for axis in 0..3 {
        let coordinate = (f64::from(position_m[axis]) / f64::from(cell_size_m)).floor();
        if coordinate < f64::from(i32::MIN) || coordinate > f64::from(i32::MAX) {
            return None;
        }
        key[axis] = coordinate as i32;
    }
    Some(key)
}

/// Ideal-gas density for humid air, including water vapour's lower molar mass.
/// The water partial pressure is capped by total pressure so invalid saturated
/// states at low ambient pressure cannot create a negative dry-air fraction.
fn humid_air_density_kg_m3(
    temperature_k: f64,
    pressure_pa: f64,
    water_vapor_pressure_pa: f64,
) -> f64 {
    let water_pressure = water_vapor_pressure_pa.clamp(0.0, pressure_pa);
    let dry_pressure = (pressure_pa - water_pressure).max(0.0);
    (dry_pressure * 0.028_965_2 + water_pressure * 0.018_015_28)
        / (8.314_462_618_153_24 * temperature_k)
}

fn nasa9_sensible_enthalpy_extended_j_mol(gas: Nasa9Gas, temperature_k: f64) -> f64 {
    const NASA_MIN_T_K: f64 = 200.0;
    const NASA_MAX_T_K: f64 = 6_000.0;
    let thermo = Nasa9Thermo::from_common_gas(gas);
    if temperature_k < NASA_MIN_T_K {
        thermo.sensible_enthalpy(NASA_MIN_T_K).unwrap_or(0.0)
            + thermo.cp(NASA_MIN_T_K).unwrap_or(30.0) * (temperature_k - NASA_MIN_T_K)
    } else if temperature_k > NASA_MAX_T_K {
        thermo.sensible_enthalpy(NASA_MAX_T_K).unwrap_or(0.0)
            + thermo.cp(NASA_MAX_T_K).unwrap_or(30.0) * (temperature_k - NASA_MAX_T_K)
    } else {
        thermo.sensible_enthalpy(temperature_k).unwrap_or(0.0)
    }
}

fn nasa9_sensible_internal_energy_delta_j_mol(
    gas: Nasa9Gas,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    nasa9_sensible_enthalpy_extended_j_mol(gas, temperature_k)
        - nasa9_sensible_enthalpy_extended_j_mol(gas, reference_temperature_k)
        - GAS_CONSTANT_J_MOL_K * (temperature_k - reference_temperature_k)
}

#[derive(Clone, Copy)]
enum ExhaustNasa9Species {
    SulfurDioxide,
    HydrogenFluoride,
    HydrogenChloride,
    HydrogenBromide,
    HydrogenIodide,
    Fluorine,
    Chlorine,
    Bromine,
    Iodine,
}

fn exhaust_nasa9_coefficients(species: ExhaustNasa9Species) -> (&'static [f64; 9], &'static [f64; 9]) {
    const SO2_LOW: [f64; 9] = [-5.310842140e4, 9.090311670e2, -2.356891244, 2.204449885e-2,
        -2.510781471e-5, 1.446300484e-8, -3.369070940e-12, -4.113752080e4, 4.045512519e1];
    const SO2_HIGH: [f64; 9] = [-1.127640116e5, -8.252261380e2, 7.616178630, -1.999327610e-4,
        5.655631430e-8, -5.454316610e-12, 2.918294102e-16, -3.351308690e4, -1.655776085e1];
    const HF_LOW: [f64; 9] = [-3.192098970e3, 5.986807720e1, 3.055113902, 1.684673783e-3,
        -3.287394830e-6, 3.095923617e-9, -9.764691610e-13, -3.418443160e4, 3.294904120];
    const HF_HIGH: [f64; 9] = [7.257089040e5, -1.484797741e3, 3.855527470, 7.138989850e-4,
        -2.106757333e-7, 3.050092453e-11, -1.639495583e-15, -2.355456660e4, -3.203856830];
    const HCL_LOW: [f64; 9] = [2.062588287e4, -3.093368855e2, 5.275418850, -4.828874220e-3,
        6.195794600e-6, -3.040023782e-9, 4.916790030e-13, -1.067782299e4, -7.309305408];
    const HCL_HIGH: [f64; 9] = [9.157749510e5, -2.770550211e3, 5.973539790, -3.629810060e-4,
        4.735529190e-8, 2.810262054e-12, -6.656104220e-16, 5.674958050e3, -1.642825822e1];
    const HBR_LOW: [f64; 9] = [2.527222498e4, -4.065110270e2, 6.043116610, -7.717882870e-3,
        1.149123213e-5, -7.293633280e-9, 1.747406491e-12, -3.510414550e3, -9.903186290];
    const HBR_HIGH: [f64; 9] = [1.170033949e6, -3.786521010e3, 7.503148050, -1.284963943e-3,
        3.206257190e-7, -3.444925160e-11, 1.126758417e-15, 1.856413349e4, -2.562712911e1];
    const HI_LOW: [f64; 9] = [1.872881730e4, -3.431788840e2, 5.956712430, -8.543439600e-3,
        1.454780274e-5, -1.049104164e-8, 2.839734003e-12, 3.682950720e3, -8.149756090];
    const HI_HIGH: [f64; 9] = [4.724921450e5, -1.923465741e3, 5.758048970, -4.066266380e-4,
        9.474332050e-8, -1.033534431e-11, 4.611614790e-16, 1.394857037e4, -1.182487652e1];
    const F2_LOW: [f64; 9] = [1.018176308e4, 2.274241183e1, 1.971353040, 8.151604010e-3,
        -1.148960090e-5, 7.958652530e-9, -2.167079526e-12, -9.586943000e2, 1.130600296e1];
    const F2_HIGH: [f64; 9] = [-2.941167790e6, 9.456597700e3, -7.738616150, 7.644712990e-3,
        -2.241007605e-6, 2.915845236e-10, -1.425033974e-14, -6.071005610e4, 8.423835080e1];
    const CL2_LOW: [f64; 9] = [3.462815170e4, -5.547126520e2, 6.207589370, -2.989632078e-3,
        3.173027290e-6, -1.793629562e-9, 4.260043590e-13, 1.534069331e3, -9.438331107];
    const CL2_HIGH: [f64; 9] = [6.092569420e6, -1.949627662e4, 2.854535795e1, -1.449968764e-2,
        4.463890770e-6, -6.358525860e-10, 3.327360290e-14, 1.212117724e5, -1.690778824e2];
    const BR2_LOW: [f64; 9] = [7.497047540e3, -2.350884557e2, 5.491934320, -2.227573303e-3,
        2.932401703e-6, -1.954889514e-9, 5.312307890e-13, 3.521475050e3, -1.964151570];
    const BR2_HIGH: [f64; 9] = [-4.311698570e6, 1.111268634e4, -5.555775610, 3.630516590e-3,
        -2.754164226e-7, -6.217506760e-11, 7.375341620e-15, -7.036584160e4, 7.878478020e1];
    const I2_LOW: [f64; 9] = [-5.087968770e3, -1.249585210e1, 4.504219090, 1.370962533e-4,
        -1.390523014e-7, 1.174813853e-10, -2.337541043e-14, 6.213469810e3, 5.583836940];
    const I2_HIGH: [f64; 9] = [-5.632594160e6, 1.793961560e4, -1.723055169e1, 1.244214080e-2,
        -3.332768580e-6, 4.125477940e-10, -1.960461713e-14, -1.068505292e5, 1.600531883e2];

    match species {
        ExhaustNasa9Species::SulfurDioxide => (&SO2_LOW, &SO2_HIGH),
        ExhaustNasa9Species::HydrogenFluoride => (&HF_LOW, &HF_HIGH),
        ExhaustNasa9Species::HydrogenChloride => (&HCL_LOW, &HCL_HIGH),
        ExhaustNasa9Species::HydrogenBromide => (&HBR_LOW, &HBR_HIGH),
        ExhaustNasa9Species::HydrogenIodide => (&HI_LOW, &HI_HIGH),
        ExhaustNasa9Species::Fluorine => (&F2_LOW, &F2_HIGH),
        ExhaustNasa9Species::Chlorine => (&CL2_LOW, &CL2_HIGH),
        ExhaustNasa9Species::Bromine => (&BR2_LOW, &BR2_HIGH),
        ExhaustNasa9Species::Iodine => (&I2_LOW, &I2_HIGH),
    }
}

fn nasa9_enthalpy_from_coefficients_j_mol(coefficients: &[f64; 9], temperature_k: f64) -> f64 {
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    let t = temperature_k;
    let h_over_rt = -coefficients[0] / t.powi(2)
        + coefficients[1] * t.ln() / t
        + coefficients[2]
        + coefficients[3] * t / 2.0
        + coefficients[4] * t.powi(2) / 3.0
        + coefficients[5] * t.powi(3) / 4.0
        + coefficients[6] * t.powi(4) / 5.0
        + coefficients[7] / t;
    GAS_CONSTANT_J_MOL_K * t * h_over_rt
}

fn nasa9_cp_from_coefficients_j_mol_k(coefficients: &[f64; 9], temperature_k: f64) -> f64 {
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    let t = temperature_k;
    GAS_CONSTANT_J_MOL_K * (coefficients[0] / t.powi(2)
        + coefficients[1] / t
        + coefficients[2]
        + coefficients[3] * t
        + coefficients[4] * t.powi(2)
        + coefficients[5] * t.powi(3)
        + coefficients[6] * t.powi(4))
}

fn nasa9_extended_enthalpy_from_coefficients_j_mol(
    species: ExhaustNasa9Species,
    temperature_k: f64,
) -> f64 {
    let (low, high) = exhaust_nasa9_coefficients(species);
    nasa9_extended_enthalpy_from_pair_j_mol(low, high, temperature_k)
}

fn nasa9_extended_enthalpy_from_pair_j_mol(
    low: &[f64; 9],
    high: &[f64; 9],
    temperature_k: f64,
) -> f64 {
    const NASA_MIN_T_K: f64 = 300.0;
    const NASA_MID_T_K: f64 = 1_000.0;
    const NASA_MAX_T_K: f64 = 6_000.0;
    if temperature_k < NASA_MIN_T_K {
        nasa9_enthalpy_from_coefficients_j_mol(low, NASA_MIN_T_K)
            + nasa9_cp_from_coefficients_j_mol_k(low, NASA_MIN_T_K)
                * (temperature_k - NASA_MIN_T_K)
    } else if temperature_k > NASA_MAX_T_K {
        nasa9_enthalpy_from_coefficients_j_mol(high, NASA_MAX_T_K)
            + nasa9_cp_from_coefficients_j_mol_k(high, NASA_MAX_T_K)
                * (temperature_k - NASA_MAX_T_K)
    } else if temperature_k <= NASA_MID_T_K {
        nasa9_enthalpy_from_coefficients_j_mol(low, temperature_k)
    } else {
        nasa9_enthalpy_from_coefficients_j_mol(high, temperature_k)
    }
}

fn fuel_nasa9_enthalpy_delta_j_mol(
    species: FuelThermodynamicSpecies,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    // Fuel coefficients are from NASA CEA thermo.inp (NASA Glenn NASA-9).
    let enthalpy_at = |temperature| match species {
        FuelThermodynamicSpecies::Hydrogen => nasa9_sensible_enthalpy_extended_j_mol(
            Nasa9Gas::Hydrogen, temperature,
        ),
        FuelThermodynamicSpecies::Methane => nasa9_sensible_enthalpy_extended_j_mol(
            Nasa9Gas::Methane, temperature,
        ),
        FuelThermodynamicSpecies::Propane => {
            const LOW: [f64; 9] = [-2.433144337e5, 4.656270810e3, -2.939466091e1,
                1.188952745e-1, -1.376308269e-4, 8.814823910e-8, -2.342987994e-11,
                -3.540335270e4, 1.841749277e2];
            const HIGH: [f64; 9] = [6.420731680e6, -2.659791134e4, 4.534356840e1,
                -5.020663920e-3, 9.471216940e-7, -9.575405230e-11, 4.009672880e-15,
                1.455582459e5, -2.818374734e2];
            nasa9_extended_enthalpy_from_pair_j_mol(&LOW, &HIGH, temperature)
        }
        FuelThermodynamicSpecies::NButane => {
            const LOW: [f64; 9] = [-3.175872540e5, 6.176331820e3, -3.891562120e1,
                1.584654284e-1, -1.860050159e-4, 1.199676349e-7, -3.201670550e-11,
                -4.540363390e4, 2.379488665e2];
            const HIGH: [f64; 9] = [7.682322450e6, -3.256051510e4, 5.736732750e1,
                -6.197916810e-3, 1.180186048e-6, -1.221893698e-10, 5.250635250e-15,
                1.774526560e5, -3.587918760e2];
            nasa9_extended_enthalpy_from_pair_j_mol(&LOW, &HIGH, temperature)
        }
        FuelThermodynamicSpecies::Isooctane => {
            const LOW: [f64; 9] = [-1.688758565e5, 3.126903227e3, -2.123502828e1,
                1.489151508e-1, -1.151180135e-4, 4.473216170e-8, -5.554882070e-12,
                -4.468060620e4, 1.417455793e2];
            const HIGH: [f64; 9] = [1.352765032e7, -4.663370340e4, 7.795313180e1,
                1.423729984e-2, -5.073593910e-6, 7.248232970e-10, -3.819190110e-14,
                2.541178017e5, -4.933887190e2];
            nasa9_extended_enthalpy_from_pair_j_mol(&LOW, &HIGH, temperature)
        }
        FuelThermodynamicSpecies::Methanol => {
            const LOW: [f64; 9] = [-2.416642886e5, 4.032147190e3, -2.046415436e1,
                6.903698070e-2, -7.598932690e-5, 4.598208360e-8, -1.158706744e-11,
                -4.433261170e4, 1.400142190e2];
            const HIGH: [f64; 9] = [3.411570760e6, -1.345500201e4, 2.261407623e1,
                -2.141029179e-3, 3.730050540e-7, -3.498846390e-11, 1.366073444e-15,
                5.636081560e4, -1.277814279e2];
            nasa9_extended_enthalpy_from_pair_j_mol(&LOW, &HIGH, temperature)
        }
        FuelThermodynamicSpecies::Ethanol => {
            const LOW: [f64; 9] = [-2.342791392e5, 4.479180550e3, -2.744817302e1,
                1.088679162e-1, -1.305309334e-4, 8.437346400e-8, -2.234559017e-11,
                -5.022229000e4, 1.764829211e2];
            const HIGH: [f64; 9] = [4.694817650e6, -1.929798213e4, 3.447584040e1,
                -3.236165980e-3, 5.784947720e-7, -5.564600270e-11, 2.226226400e-15,
                8.601622710e4, -2.034801732e2];
            nasa9_extended_enthalpy_from_pair_j_mol(&LOW, &HIGH, temperature)
        }
    };
    enthalpy_at(temperature_k) - enthalpy_at(reference_temperature_k)
}

fn nasa9_sensible_enthalpy_delta_for_exhaust_species_j_mol(
    species: ExhaustNasa9Species,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    nasa9_extended_enthalpy_from_coefficients_j_mol(species, temperature_k)
        - nasa9_extended_enthalpy_from_coefficients_j_mol(species, reference_temperature_k)
}

fn nasa9_sensible_internal_energy_delta_for_exhaust_species_j_mol(
    species: ExhaustNasa9Species,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    nasa9_sensible_enthalpy_delta_for_exhaust_species_j_mol(
        species, temperature_k, reference_temperature_k,
    ) - GAS_CONSTANT_J_MOL_K * (temperature_k - reference_temperature_k)
}

fn graphite_nasa9_coefficients(temperature_k: f64) -> &'static [f64; 9] {
    const LOW: [f64; 9] = [1.132856760e5, -1.980421677e3, 1.365384188e1, -4.636096440e-2,
        1.021333011e-4, -1.082893179e-7, 4.472258860e-11, 8.943859760e3, -7.295824740e1];
    const MID: [f64; 9] = [3.356004410e5, -2.596528368e3, 6.948841910, -3.484836090e-3,
        1.844192445e-6, -5.055205960e-10, 5.750639010e-14, 1.398412456e4, -4.477183040e1];
    const HIGH: [f64; 9] = [2.023105106e5, -1.138235908e3, 3.700279500, -1.833807727e-4,
        6.343683250e-8, -7.068589480e-12, 3.335435980e-16, 5.848134850e3, -2.350925275e1];
    if temperature_k < 600.0 {
        &LOW
    } else if temperature_k < 2_000.0 {
        &MID
    } else {
        &HIGH
    }
}

fn graphite_nasa9_cp_j_mol_k(temperature_k: f64) -> f64 {
    let coefficients = graphite_nasa9_coefficients(temperature_k.clamp(300.0, 6_000.0));
    nasa9_cp_from_coefficients_j_mol_k(coefficients, temperature_k.clamp(300.0, 6_000.0))
}

fn graphite_nasa9_enthalpy_j_mol(temperature_k: f64) -> f64 {
    const MIN_T_K: f64 = 300.0;
    const MAX_T_K: f64 = 6_000.0;
    let temperature_k = temperature_k.max(0.0);
    if temperature_k < MIN_T_K {
        let h_at_min = nasa9_enthalpy_from_coefficients_j_mol(
            graphite_nasa9_coefficients(MIN_T_K), MIN_T_K,
        );
        h_at_min + graphite_nasa9_cp_j_mol_k(MIN_T_K) * (temperature_k - MIN_T_K)
    } else if temperature_k > MAX_T_K {
        let h_at_max = nasa9_enthalpy_from_coefficients_j_mol(
            graphite_nasa9_coefficients(MAX_T_K), MAX_T_K,
        );
        h_at_max + graphite_nasa9_cp_j_mol_k(MAX_T_K) * (temperature_k - MAX_T_K)
    } else {
        nasa9_enthalpy_from_coefficients_j_mol(
            graphite_nasa9_coefficients(temperature_k), temperature_k,
        )
    }
}

fn soot_sensible_enthalpy_delta_j_kg(temperature_k: f64, reference_temperature_k: f64) -> f64 {
    // Soot is represented by solid graphite as a carbon-only heat-capacity proxy.
    const GRAPHITE_MOLAR_MASS_KG_MOL: f64 = 0.012_010_7;
    (graphite_nasa9_enthalpy_j_mol(temperature_k)
        - graphite_nasa9_enthalpy_j_mol(reference_temperature_k))
        / GRAPHITE_MOLAR_MASS_KG_MOL
}

fn soot_specific_heat_capacity_j_kg_k(temperature_k: f64) -> f64 {
    const GRAPHITE_MOLAR_MASS_KG_MOL: f64 = 0.012_010_7;
    graphite_nasa9_cp_j_mol_k(temperature_k.clamp(300.0, 6_000.0))
        / GRAPHITE_MOLAR_MASS_KG_MOL
}

#[derive(Clone, Copy)]
struct ComplexThermoValue {
    re: f64,
    im: f64,
}

fn complex_thermo_add(a: ComplexThermoValue, b: ComplexThermoValue) -> ComplexThermoValue {
    ComplexThermoValue { re: a.re + b.re, im: a.im + b.im }
}

fn complex_thermo_sub(a: ComplexThermoValue, b: ComplexThermoValue) -> ComplexThermoValue {
    ComplexThermoValue { re: a.re - b.re, im: a.im - b.im }
}

fn complex_thermo_mul(a: ComplexThermoValue, b: ComplexThermoValue) -> ComplexThermoValue {
    ComplexThermoValue {
        re: a.re * b.re - a.im * b.im,
        im: a.re * b.im + a.im * b.re,
    }
}

fn complex_thermo_div(a: ComplexThermoValue, b: ComplexThermoValue) -> ComplexThermoValue {
    let denominator = b.re * b.re + b.im * b.im;
    ComplexThermoValue {
        re: (a.re * b.re + a.im * b.im) / denominator,
        im: (a.im * b.re - a.re * b.im) / denominator,
    }
}

fn complex_thermo_ln(value: ComplexThermoValue) -> ComplexThermoValue {
    ComplexThermoValue {
        re: value.re.hypot(value.im).ln(),
        im: value.im.atan2(value.re),
    }
}

fn iapws_ice_ih_gibbs_state_j(temperature_k: f64, pressure_pa: f64) -> (f64, f64, f64) {
    // IAPWS R10-06(2009), Eqs. (1), (5), and (8), using the IAPWS-95
    // reference state. The reference offset cancels in sensible-energy deltas.
    const TRIPLE_TEMPERATURE_K: f64 = 273.16;
    const TRIPLE_PRESSURE_PA: f64 = 611.657;
    const NORMAL_PRESSURE_PA: f64 = 101_325.0;
    const S0_IAPWS95_J_KG_K: f64 = -3_327.337_564_921_68;
    const G0: [f64; 5] = [
        -0.632_020_233_335_886e6,
        0.655_022_213_658_955,
        -0.189_369_929_326_131e-7,
        0.339_746_123_271_053e-14,
        -0.556_464_869_058_991e-21,
    ];
    let temperature_k = temperature_k.clamp(0.0, TRIPLE_TEMPERATURE_K);
    let tau = temperature_k / TRIPLE_TEMPERATURE_K;
    let reduced_pressure_delta = pressure_pa / TRIPLE_PRESSURE_PA
        - NORMAL_PRESSURE_PA / TRIPLE_PRESSURE_PA;
    let pressure_delta_powers = [
        1.0,
        reduced_pressure_delta,
        reduced_pressure_delta.powi(2),
        reduced_pressure_delta.powi(3),
        reduced_pressure_delta.powi(4),
    ];
    let g0 = G0.iter().zip(pressure_delta_powers)
        .map(|(coefficient, power)| coefficient * power).sum::<f64>();
    let g0_p = (G0[1]
        + 2.0 * G0[2] * reduced_pressure_delta
        + 3.0 * G0[3] * reduced_pressure_delta.powi(2)
        + 4.0 * G0[4] * reduced_pressure_delta.powi(3))
        / TRIPLE_PRESSURE_PA;

    let t1 = ComplexThermoValue { re: 0.036_801_711_285_505_1, im: 0.051_087_811_495_957_2 };
    let r1 = ComplexThermoValue { re: 44.705_071_628_538_8, im: 65.687_684_746_348_1 };
    let t2 = ComplexThermoValue { re: 0.337_315_741_065_416, im: 0.335_449_415_919_309 };
    let r20 = ComplexThermoValue { re: -72.597_457_432_922_0, im: -78.100_842_711_287_0 };
    let r21 = ComplexThermoValue { re: -5.571_076_980_301_23e-5, im: 4.645_786_345_808_06e-5 };
    let r22 = ComplexThermoValue { re: 2.348_014_092_159_13e-11, im: -2.856_511_429_049_72e-11 };
    let r2 = complex_thermo_add(
        complex_thermo_add(
            r20,
            ComplexThermoValue {
                re: r21.re * reduced_pressure_delta,
                im: r21.im * reduced_pressure_delta,
            },
        ),
        ComplexThermoValue {
            re: r22.re * reduced_pressure_delta.powi(2),
            im: r22.im * reduced_pressure_delta.powi(2),
        },
    );
    let r2_p = ComplexThermoValue {
        re: (r21.re + 2.0 * r22.re * reduced_pressure_delta) / TRIPLE_PRESSURE_PA,
        im: (r21.im + 2.0 * r22.im * reduced_pressure_delta) / TRIPLE_PRESSURE_PA,
    };

    let tau_complex = ComplexThermoValue { re: tau, im: 0.0 };
    let gibbs_term = |t: ComplexThermoValue| {
        let minus = complex_thermo_sub(t, tau_complex);
        let plus = complex_thermo_add(t, tau_complex);
        let t_ln_t = complex_thermo_mul(t, complex_thermo_ln(t));
        let twice_t_ln_t = ComplexThermoValue {
            re: 2.0 * t_ln_t.re,
            im: 2.0 * t_ln_t.im,
        };
        let tau_squared_over_t = complex_thermo_div(
            ComplexThermoValue { re: tau * tau, im: 0.0 }, t,
        );
        complex_thermo_sub(
            complex_thermo_sub(
                complex_thermo_add(
                    complex_thermo_mul(minus, complex_thermo_ln(minus)),
                    complex_thermo_mul(plus, complex_thermo_ln(plus)),
                ),
                twice_t_ln_t,
            ),
            tau_squared_over_t,
        )
    };
    let gibbs_temperature_derivative = |t: ComplexThermoValue| {
        let minus = complex_thermo_sub(t, tau_complex);
        let plus = complex_thermo_add(t, tau_complex);
        let tau_over_t = complex_thermo_div(tau_complex, t);
        complex_thermo_add(
            complex_thermo_sub(
                ComplexThermoValue { re: 0.0, im: 0.0 },
                complex_thermo_ln(minus),
            ),
            complex_thermo_sub(complex_thermo_ln(plus), ComplexThermoValue {
                re: 2.0 * tau_over_t.re,
                im: 2.0 * tau_over_t.im,
            }),
        )
    };

    let term1 = gibbs_term(t1);
    let term2 = gibbs_term(t2);
    let derivative1 = gibbs_temperature_derivative(t1);
    let derivative2 = gibbs_temperature_derivative(t2);
    let gibbs_j_kg = g0 - S0_IAPWS95_J_KG_K * TRIPLE_TEMPERATURE_K * tau
        + TRIPLE_TEMPERATURE_K
            * complex_thermo_add(complex_thermo_mul(r1, term1), complex_thermo_mul(r2, term2)).re;
    let gibbs_temperature_j_kg_k = -S0_IAPWS95_J_KG_K
        + complex_thermo_add(
            complex_thermo_mul(r1, derivative1),
            complex_thermo_mul(r2, derivative2),
        ).re;
    let gibbs_pressure_m3_kg = g0_p
        + TRIPLE_TEMPERATURE_K * complex_thermo_mul(r2_p, term2).re;
    (gibbs_j_kg, gibbs_temperature_j_kg_k, gibbs_pressure_m3_kg)
}

fn iapws_ice_ih_internal_energy_j_kg(temperature_k: f64, pressure_pa: f64) -> f64 {
    let (gibbs, gibbs_temperature, gibbs_pressure) =
        iapws_ice_ih_gibbs_state_j(temperature_k, pressure_pa);
    gibbs - temperature_k.clamp(0.0, 273.16) * gibbs_temperature - pressure_pa * gibbs_pressure
}

fn iapws_ice_ih_enthalpy_j_kg(temperature_k: f64, pressure_pa: f64) -> f64 {
    let (gibbs, gibbs_temperature, _) =
        iapws_ice_ih_gibbs_state_j(temperature_k, pressure_pa);
    gibbs - temperature_k.clamp(0.0, 273.16) * gibbs_temperature
}

fn iapws_ice_ih_sensible_energy_delta_j_kg(temperature_k: f64, pressure_pa: f64) -> f64 {
    const REFERENCE_TEMPERATURE_K: f64 = 273.15;
    iapws_ice_ih_internal_energy_j_kg(temperature_k, pressure_pa)
        - iapws_ice_ih_internal_energy_j_kg(REFERENCE_TEMPERATURE_K, pressure_pa)
}

fn iapws_ice_ih_enthalpy_delta_j_kg(
    temperature_k: f64,
    reference_temperature_k: f64,
    pressure_pa: f64,
) -> f64 {
    iapws_ice_ih_enthalpy_j_kg(temperature_k, pressure_pa)
        - iapws_ice_ih_enthalpy_j_kg(reference_temperature_k, pressure_pa)
}

fn iapws_if97_liquid_water_specific_energies_j_kg(
    temperature_k: f64,
    pressure_pa: f64,
) -> (f64, f64) {
    // IAPWS-IF97 Region 1, Eq. (7), Table 2 and Table 3.
    const WATER_GAS_CONSTANT_J_KG_K: f64 = 461.526;
    const COEFFICIENTS: [(i32, i32, f64); 34] = [
        (0, -2, 0.146_329_712_131_67),
        (0, -1, -0.845_481_871_691_14),
        (0, 0, -3.756_360_367_204_0),
        (0, 1, 3.385_516_916_838_5),
        (0, 2, -0.957_919_633_878_72),
        (0, 3, 0.157_720_385_132_28),
        (0, 4, -0.016_616_417_199_501),
        (0, 5, 0.000_812_146_299_835_68),
        (1, -9, 0.000_283_190_801_238_04),
        (1, -7, -0.000_607_063_015_658_74),
        (1, -1, -0.018_990_068_218_419),
        (1, 0, -0.032_529_748_770_505),
        (1, 1, -0.021_841_717_175_414),
        (1, 3, -0.000_052_838_357_969_930),
        (2, -3, -0.000_471_843_210_732_67),
        (2, 0, -0.000_300_017_807_930_26),
        (2, 1, 0.000_047_661_393_906_987),
        (2, 3, -0.000_004_414_184_533_084_6),
        (2, 17, -7.269_499_629_759_4e-16),
        (3, -4, -0.000_031_679_644_845_054),
        (3, 0, -0.000_002_827_079_798_531_2),
        (3, 6, -8.520_512_812_010_3e-10),
        (4, -5, -0.000_002_242_528_190_800_0),
        (4, -2, -6.517_122_289_560_1e-7),
        (4, 10, -1.434_172_993_792_4e-13),
        (5, -8, -4.051_699_686_011_7e-7),
        (8, -11, -1.273_430_174_164_1e-9),
        (8, -6, -1.742_487_123_063_4e-10),
        (21, -29, -6.876_213_129_553_1e-19),
        (23, -31, 1.447_830_782_852_1e-20),
        (29, -38, 2.633_578_166_279_5e-23),
        (30, -39, -1.194_762_264_007_1e-23),
        (31, -40, 1.822_809_458_140_4e-24),
        (32, -41, -9.353_708_729_245_8e-26),
    ];
    let temperature_k = temperature_k.clamp(273.15, 623.15);
    let pressure_mpa = (pressure_pa / 1.0e6).clamp(0.000_611_657, 100.0);
    let pi = pressure_mpa / 16.53;
    let tau = 1_386.0 / temperature_k;
    let pressure_base = 7.1 - pi;
    let temperature_base = tau - 1.222;
    let mut gamma_pi = 0.0;
    let mut gamma_tau = 0.0;
    for (i, j, coefficient) in COEFFICIENTS {
        gamma_pi -= coefficient * f64::from(i)
            * pressure_base.powi(i - 1) * temperature_base.powi(j);
        gamma_tau += coefficient * pressure_base.powi(i)
            * f64::from(j) * temperature_base.powi(j - 1);
    }
    let internal_energy = WATER_GAS_CONSTANT_J_KG_K
        * temperature_k * (tau * gamma_tau - pi * gamma_pi);
    let enthalpy = WATER_GAS_CONSTANT_J_KG_K * temperature_k * tau * gamma_tau;
    (internal_energy, enthalpy)
}

fn iapws_if97_liquid_water_internal_energy_j_kg(
    temperature_k: f64,
    pressure_pa: f64,
) -> f64 {
    iapws_if97_liquid_water_specific_energies_j_kg(temperature_k, pressure_pa).0
}

fn iapws_if97_liquid_water_enthalpy_j_kg(
    temperature_k: f64,
    pressure_pa: f64,
) -> f64 {
    iapws_if97_liquid_water_specific_energies_j_kg(temperature_k, pressure_pa).1
}

fn iapws_if97_liquid_water_sensible_energy_delta_j_kg(
    temperature_k: f64,
    pressure_pa: f64,
) -> f64 {
    const REFERENCE_TEMPERATURE_K: f64 = 273.15;
    iapws_if97_liquid_water_internal_energy_j_kg(temperature_k, pressure_pa)
        - iapws_if97_liquid_water_internal_energy_j_kg(REFERENCE_TEMPERATURE_K, pressure_pa)
}

fn iapws_if97_liquid_water_enthalpy_delta_j_kg(
    temperature_k: f64,
    reference_temperature_k: f64,
    pressure_pa: f64,
) -> f64 {
    iapws_if97_liquid_water_enthalpy_j_kg(temperature_k, pressure_pa)
        - iapws_if97_liquid_water_enthalpy_j_kg(reference_temperature_k, pressure_pa)
}

fn species_sensible_enthalpy_delta_j(
    moles: f64,
    gas: Option<Nasa9Gas>,
    fallback_cp_j_mol_k: f64,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    let per_mole = if let Some(gas) = gas {
        nasa9_sensible_enthalpy_extended_j_mol(gas, temperature_k)
            - nasa9_sensible_enthalpy_extended_j_mol(gas, reference_temperature_k)
    } else {
        fallback_cp_j_mol_k * (temperature_k - reference_temperature_k)
    };
    moles * per_mole
}

fn unburned_fuel_sensible_enthalpy_delta_j(
    parcel: &ExhaustParcel,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    if let Some(species) = parcel.fuel.thermodynamic_species {
        parcel.unburned_fuel_moles * fuel_nasa9_enthalpy_delta_j_mol(
            species, temperature_k, reference_temperature_k,
        )
    } else {
        // Most formulas do not identify an exact molecule or phase.
        parcel.unburned_fuel_mass_kg * 2_000.0
            * (temperature_k - reference_temperature_k)
    }
}

fn unburned_fuel_sensible_internal_energy_delta_j(
    parcel: &ExhaustParcel,
    temperature_k: f64,
    reference_temperature_k: f64,
) -> f64 {
    if parcel.fuel.thermodynamic_species.is_some() {
        const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
        unburned_fuel_sensible_enthalpy_delta_j(
            parcel, temperature_k, reference_temperature_k,
        ) - parcel.unburned_fuel_moles * GAS_CONSTANT_J_MOL_K
            * (temperature_k - reference_temperature_k)
    } else {
        parcel.unburned_fuel_mass_kg * 2_000.0
            * (temperature_k - reference_temperature_k)
    }
}

/// Sensible enthalpy anomaly of exhaust, entrained humid air and particles.
fn plume_sensible_enthalpy_anomaly_j(
    parcel: &ExhaustParcel,
    temperature_k: f64,
    ambient_temperature_k: f64,
    plume_volume_m3: f64,
    ambient_pressure_pa: f64,
    ambient_vapor_pressure_pa: f64,
) -> f64 {
    let gas = parcel.gas;
    let known_species = [
        (gas.carbon_dioxide, Nasa9Gas::CarbonDioxide),
        (gas.water_vapor, Nasa9Gas::WaterVapor),
        (gas.hydrogen, Nasa9Gas::Hydrogen),
        (gas.oxygen, Nasa9Gas::Oxygen),
        (gas.nitrogen, Nasa9Gas::Nitrogen),
        (gas.nitric_oxide, Nasa9Gas::NitricOxide),
        (gas.nitrogen_dioxide, Nasa9Gas::NitrogenDioxide),
        (gas.argon, Nasa9Gas::Argon),
        (gas.carbon_monoxide, Nasa9Gas::CarbonMonoxide),
    ];
    let mut energy = known_species.iter().map(|(moles, species)| {
        species_sensible_enthalpy_delta_j(
            *moles, Some(*species), 0.0, temperature_k, ambient_temperature_k,
        )
    }).sum::<f64>();
    let unsupported_species = [
        (gas.sulfur_dioxide, ExhaustNasa9Species::SulfurDioxide),
        (gas.hydrogen_fluoride, ExhaustNasa9Species::HydrogenFluoride),
        (gas.hydrogen_chloride, ExhaustNasa9Species::HydrogenChloride),
        (gas.hydrogen_bromide, ExhaustNasa9Species::HydrogenBromide),
        (gas.hydrogen_iodide, ExhaustNasa9Species::HydrogenIodide),
        (gas.fluorine, ExhaustNasa9Species::Fluorine),
        (gas.chlorine, ExhaustNasa9Species::Chlorine),
        (gas.bromine, ExhaustNasa9Species::Bromine),
        (gas.iodine, ExhaustNasa9Species::Iodine),
    ];
    energy += unsupported_species.iter().map(|(moles, species)| {
        moles * nasa9_sensible_enthalpy_delta_for_exhaust_species_j_mol(
            *species, temperature_k, ambient_temperature_k,
        )
    }).sum::<f64>();

    let gas_constant = 8.314_462_618_153_24;
    let ambient_total_moles = ambient_pressure_pa * plume_volume_m3
        / (gas_constant * ambient_temperature_k);
    let water_pressure = ambient_vapor_pressure_pa.clamp(0.0, ambient_pressure_pa);
    let ambient_water_moles = ambient_total_moles * water_pressure / ambient_pressure_pa;
    let ambient_dry_moles = (ambient_total_moles - ambient_water_moles).max(0.0);
    for (moles, species) in [
        (ambient_dry_moles * 0.7812, Nasa9Gas::Nitrogen),
        (ambient_dry_moles * 0.2095, Nasa9Gas::Oxygen),
        (ambient_dry_moles * 0.0093, Nasa9Gas::Argon),
        (ambient_water_moles, Nasa9Gas::WaterVapor),
    ] {
        energy += species_sensible_enthalpy_delta_j(
            moles, Some(species), 0.0, temperature_k, ambient_temperature_k,
        );
    }

    let pressure_pa = ambient_pressure_pa.max(0.0);
    energy + parcel.soot_mass_kg
        * soot_sensible_enthalpy_delta_j_kg(temperature_k, ambient_temperature_k)
        + parcel.solid_residue_mass_kg * 800.0
            * (temperature_k - ambient_temperature_k)
        + parcel.condensed_water_mass_kg
            * iapws_if97_liquid_water_enthalpy_delta_j_kg(
                temperature_k, ambient_temperature_k, pressure_pa,
            )
        + parcel.ice_mass_kg * iapws_ice_ih_enthalpy_delta_j_kg(
            temperature_k, ambient_temperature_k, pressure_pa,
        )
        + unburned_fuel_sensible_enthalpy_delta_j(
            parcel, temperature_k, ambient_temperature_k,
        )
}

fn mixed_plume_temperature_k(
    parcel: &ExhaustParcel,
    temperature_before_k: f64,
    ambient_temperature_k: f64,
    volume_before_m3: f64,
    volume_after_m3: f64,
    ambient_pressure_pa: f64,
    ambient_vapor_pressure_pa: f64,
    duration_s: f64,
    thermal_relaxation_time_s: f64,
) -> f32 {
    let energy_before = plume_sensible_enthalpy_anomaly_j(
        parcel,
        temperature_before_k,
        ambient_temperature_k,
        volume_before_m3,
        ambient_pressure_pa,
        ambient_vapor_pressure_pa,
    );
    if !energy_before.is_finite() || energy_before.abs() <= 1.0e-12 {
        return ambient_temperature_k as f32;
    }
    let decay = (-duration_s / thermal_relaxation_time_s).exp();
    let target_energy = energy_before * decay;
    let mut lower = temperature_before_k.min(ambient_temperature_k).max(1.0);
    let mut upper = temperature_before_k.max(ambient_temperature_k).max(1.0);
    let residual_at = |temperature_k| {
        plume_sensible_enthalpy_anomaly_j(
            parcel,
            temperature_k,
            ambient_temperature_k,
            volume_after_m3,
            ambient_pressure_pa,
            ambient_vapor_pressure_pa,
        ) - target_energy
    };
    let low_residual = residual_at(lower);
    let high_residual = residual_at(upper);
    if !low_residual.is_finite() || !high_residual.is_finite()
        || low_residual > 0.0 || high_residual < 0.0
    {
        return (ambient_temperature_k + (temperature_before_k - ambient_temperature_k) * decay)
            as f32;
    }
    for _ in 0..64 {
        let midpoint = 0.5 * (lower + upper);
        if residual_at(midpoint) > 0.0 {
            upper = midpoint;
        } else {
            lower = midpoint;
        }
    }
    (0.5 * (lower + upper)) as f32
}

fn deposit_background_parcel(
    cells: &mut HashMap<[i32; 3], ExhaustInventory>,
    parcel: ExhaustParcel,
    position_m: [f32; 3],
    cell_size_m: f32,
) {
    const MAX_DEPOSIT_CELLS: usize = 32_768;
    let sigma = f64::from(parcel.dispersion_sigma_m.max(1.0e-4));
    let radius = 3.0 * sigma;
    let lower = [
        (f64::from(position_m[0]) - radius) as f32,
        (f64::from(position_m[1]) - radius) as f32,
        (f64::from(position_m[2]) - radius) as f32,
    ];
    let upper = [
        (f64::from(position_m[0]) + radius) as f32,
        (f64::from(position_m[1]) + radius) as f32,
        (f64::from(position_m[2]) + radius) as f32,
    ];
    let Some(min_key) = background_cell_key(lower, cell_size_m) else { return };
    let Some(max_key) = background_cell_key(upper, cell_size_m) else { return };
    let dimensions = [0, 1, 2].map(|axis| {
        (i64::from(max_key[axis]) - i64::from(min_key[axis]) + 1).max(0) as usize
    });
    let candidate_count = dimensions[0].saturating_mul(dimensions[1])
        .saturating_mul(dimensions[2]);
    if candidate_count == 0 || candidate_count > MAX_DEPOSIT_CELLS {
        if let Some(key) = background_cell_key(position_m, cell_size_m) {
            cells.entry(key).or_default().absorb(parcel);
        }
        return;
    }

    // A 3D Gaussian is separable: exp(-(x²+y²+z²)/2σ²) equals the
    // product of three 1D weights. Cache each axis once, then combine those
    // weights across the cells; evaluating exp() inside the nested 3D loop
    // repeated the same y/z work thousands of times per retired parcel.
    let axis_weights: [Vec<f64>; 3] = std::array::from_fn(|axis| {
        (min_key[axis]..=max_key[axis]).map(|index| {
            let center = (f64::from(index) + 0.5) * f64::from(cell_size_m);
            let delta = center - f64::from(position_m[axis]);
            let weight = (-0.5 * delta * delta / (sigma * sigma)).exp();
            if weight.is_finite() && weight > 0.0 { weight } else { 0.0 }
        }).collect()
    });
    let axis_sums = std::array::from_fn::<_, 3, _>(|axis| {
        axis_weights[axis].iter().sum::<f64>()
    });
    let weight_sum = axis_sums.iter().product::<f64>();
    if !weight_sum.is_finite() || weight_sum <= 0.0 {
        if let Some(key) = background_cell_key(position_m, cell_size_m) {
            cells.entry(key).or_default().absorb(parcel);
        }
        return;
    }
    for (x_offset, wx) in axis_weights[0].iter().copied().enumerate() {
        if wx <= 0.0 {
            continue;
        }
        let x = min_key[0] + x_offset as i32;
        for (y_offset, wy) in axis_weights[1].iter().copied().enumerate() {
            if wy <= 0.0 {
                continue;
            }
            let y = min_key[1] + y_offset as i32;
            for (z_offset, wz) in axis_weights[2].iter().copied().enumerate() {
                if wz <= 0.0 {
                    continue;
                }
                let z = min_key[2] + z_offset as i32;
                let fraction = (wx * wy * wz / weight_sum).clamp(0.0, 1.0);
                cells.entry([x, y, z]).or_default().absorb_scaled(parcel, fraction);
            }
        }
    }
}

fn dynamic_air_viscosity_pa_s(temperature_k: f64) -> f64 {
    // Sutherland law for dry air, referenced to 273.15 K.
    1.716e-5 * (temperature_k / 273.15).powf(1.5)
        * (273.15 + 111.0) / (temperature_k + 111.0)
}

fn background_aerosol_settling_speeds(
    environment: ExhaustPlumeEnvironment,
) -> [f64; 4] {
    let temperature = f64::from(environment.temperature_k);
    let pressure = f64::from(environment.pressure_pa);
    let vapor_pressure = (f64::from(environment.relative_humidity)
        * saturation_vapor_pressure_pa(temperature)).min(pressure);
    let density = humid_air_density_kg_m3(temperature, pressure, vapor_pressure);
    let viscosity = dynamic_air_viscosity_pa_s(temperature);
    let diameters = [environment.soot_particle_diameter_m,
        environment.ash_particle_diameter_m, environment.water_droplet_diameter_m,
        environment.water_droplet_diameter_m];
    let particle_densities = [1_800.0, 2_500.0, 997.0, 917.0];
    std::array::from_fn(|index| aerosol_terminal_settling_speed_m_s(
        f64::from(diameters[index]), particle_densities[index], density,
        viscosity, temperature, pressure,
    ))
}

fn aerosol_terminal_settling_speed_m_s(
    particle_diameter_m: f64,
    particle_density_kg_m3: f64,
    air_density_kg_m3: f64,
    air_viscosity_pa_s: f64,
    temperature_k: f64,
    pressure_pa: f64,
) -> f64 {
    // Mean free path scales approximately with T/p near ambient conditions.
    const REFERENCE_MEAN_FREE_PATH_M: f64 = 66.0e-9;
    const REFERENCE_TEMPERATURE_K: f64 = 293.15;
    const REFERENCE_PRESSURE_PA: f64 = 101_325.0;
    let mean_free_path = REFERENCE_MEAN_FREE_PATH_M
        * (air_viscosity_pa_s / dynamic_air_viscosity_pa_s(REFERENCE_TEMPERATURE_K))
        * (temperature_k / REFERENCE_TEMPERATURE_K).sqrt()
        * (REFERENCE_PRESSURE_PA / pressure_pa);
    let knudsen = 2.0 * mean_free_path / particle_diameter_m;
    let slip_correction = 1.0 + knudsen * (1.257 + 0.4 * (-1.1 / knudsen).exp());
    let stokes_speed = ((particle_density_kg_m3 - air_density_kg_m3).max(0.0)
        * 9.806_65 * particle_diameter_m.powi(2) * slip_correction
        / (18.0 * air_viscosity_pa_s)).max(0.0);
    if stokes_speed == 0.0 || air_density_kg_m3 <= 0.0 {
        return stokes_speed;
    }

    // Cunningham-corrected Stokes drag is only the Re -> 0 limit. For
    // larger soot, ash, and water droplets, solve terminal force balance with
    // the Schiller–Naumann sphere-drag correction instead of continuing to
    // overpredict settling speed as diameter². Cd*Re/24 is the drag multiplier
    // relative to Stokes drag; the high-Re branch follows the model's Cd=0.44
    // limit. The bounded solve is monotone and inexpensive (three species per
    // plume update, not per parcel).
    let drag_multiplier = |speed: f64| {
        let reynolds = air_density_kg_m3 * speed * particle_diameter_m / air_viscosity_pa_s;
        if reynolds > 1_000.0 {
            0.44 * reynolds / 24.0
        } else {
            1.0 + 0.15 * reynolds.max(0.0).powf(0.687)
        }
    };
    let mut lower = 0.0_f64;
    let mut upper = stokes_speed;
    for _ in 0..48 {
        let midpoint = 0.5 * (lower + upper);
        if midpoint * drag_multiplier(midpoint) > stokes_speed {
            upper = midpoint;
        } else {
            lower = midpoint;
        }
    }
    0.5 * (lower + upper)
}

/// Solve water-vapour, liquid-water and ice equilibrium at the parcel's current
/// plume volume while conserving its sensible and latent energy. Tracked gas
/// species use NASA-9 ideal-gas internal energies; condensed water uses phase
/// equations and solid residue still uses a representative heat capacity, so
/// this remains an ideal-mixture plume model rather than a real-gas equation
/// of state.
fn equilibrate_exhaust_water_phase(
    parcel: &mut ExhaustParcel,
    volume_m3: f64,
    ambient_vapor_pressure_pa: f64,
    ambient_pressure_pa: f64,
    ambient_temperature_k: f64,
) -> Result<(), &'static str> {
    const WATER_MOLAR_MASS_KG_MOL: f64 = 0.018_015;
    const FREEZING_TEMPERATURE_K: f64 = 273.15;
    let initial_liquid_moles = parcel.condensed_water_mass_kg / WATER_MOLAR_MASS_KG_MOL;
    let initial_ice_moles = parcel.ice_mass_kg / WATER_MOLAR_MASS_KG_MOL;
    let water_total_moles = parcel.gas.water_vapor + initial_liquid_moles + initial_ice_moles;
    if [water_total_moles, volume_m3, ambient_vapor_pressure_pa,
        ambient_pressure_pa, ambient_temperature_k]
        .iter()
        .any(|value| !value.is_finite() || *value < 0.0)
        || volume_m3 <= 0.0
        || ambient_pressure_pa <= 0.0
        || ambient_temperature_k <= 0.0
        || parcel.gas.water_vapor < 0.0
        || parcel.condensed_water_mass_kg < 0.0
        || parcel.ice_mass_kg < 0.0
        || !parcel.temperature_k.is_finite()
        || parcel.temperature_k <= 0.0
    {
        return Err("exhaust water-phase inputs are invalid");
    }
    if water_total_moles == 0.0 {
        return Ok(());
    }

    let ambient_vapor_pressure_pa = ambient_vapor_pressure_pa.min(ambient_pressure_pa);
    let ambient_water_vapor_moles = ambient_vapor_pressure_pa * volume_m3
        / (8.314_462_618_153_24 * ambient_temperature_k);
    let temperature_before_k = f64::from(parcel.temperature_k);
    let (equilibrium_vapor, equilibrium_liquid, equilibrium_ice) =
        exhaust_water_equilibrium_moles_at(
            temperature_before_k,
            water_total_moles,
            volume_m3,
            ambient_water_vapor_moles,
        );
    let phase_tolerance = 1.0e-12 * water_total_moles.max(1.0);
    let already_equilibrated =
        (parcel.gas.water_vapor - equilibrium_vapor).abs() <= phase_tolerance
            && (initial_liquid_moles - equilibrium_liquid).abs() <= phase_tolerance
            && (initial_ice_moles - equilibrium_ice).abs() <= phase_tolerance;
    if already_equilibrated {
        return Ok(());
    }
    let nonwater_energy_at = |temperature_k: f64| {
        exhaust_nonwater_sensible_energy_j(
            parcel, volume_m3, ambient_vapor_pressure_pa,
            ambient_pressure_pa, ambient_temperature_k, temperature_k,
        )
    };
    let initial_energy = exhaust_water_phase_internal_energy_at_pressure_j(
        f64::from(parcel.temperature_k),
        nonwater_energy_at(temperature_before_k),
        parcel.gas.water_vapor,
        initial_liquid_moles,
        initial_ice_moles,
        ambient_pressure_pa,
    );
    let energy_at = |temperature_k: f64, ice_phase: bool| {
        let vapor_moles = exhaust_water_equilibrium_moles_at(
            temperature_k,
            water_total_moles,
            volume_m3,
            ambient_water_vapor_moles,
        ).0;
        let (liquid_moles, ice_moles) = if temperature_k < FREEZING_TEMPERATURE_K {
            (0.0, water_total_moles - vapor_moles)
        } else if temperature_k > FREEZING_TEMPERATURE_K {
            (water_total_moles - vapor_moles, 0.0)
        } else if ice_phase {
            (0.0, water_total_moles - vapor_moles)
        } else {
            (water_total_moles - vapor_moles, 0.0)
        };
        exhaust_water_phase_internal_energy_at_pressure_j(
            temperature_k,
            nonwater_energy_at(temperature_k),
            vapor_moles,
            liquid_moles,
            ice_moles,
            ambient_pressure_pa,
        )
    };
    let vapor_at_freezing = exhaust_water_equilibrium_moles_at(
        FREEZING_TEMPERATURE_K,
        water_total_moles,
        volume_m3,
        ambient_water_vapor_moles,
    ).0;
    let condensed_at_freezing = (water_total_moles - vapor_at_freezing).max(0.0);
    let ice_energy_at_freezing = exhaust_water_phase_internal_energy_at_pressure_j(
        FREEZING_TEMPERATURE_K,
        nonwater_energy_at(FREEZING_TEMPERATURE_K),
        vapor_at_freezing,
        0.0,
        condensed_at_freezing,
        ambient_pressure_pa,
    );
    let liquid_energy_at_freezing = exhaust_water_phase_internal_energy_at_pressure_j(
        FREEZING_TEMPERATURE_K,
        nonwater_energy_at(FREEZING_TEMPERATURE_K),
        vapor_at_freezing,
        condensed_at_freezing,
        0.0,
        ambient_pressure_pa,
    );
    if !initial_energy.is_finite()
        || !ice_energy_at_freezing.is_finite()
        || !liquid_energy_at_freezing.is_finite()
    {
        return Err("exhaust water-phase energy is outside the solver range");
    }

    let (final_temperature_k, final_vapor_moles, final_liquid_moles, final_ice_moles) =
        if condensed_at_freezing > 0.0
            && initial_energy >= ice_energy_at_freezing
            && initial_energy <= liquid_energy_at_freezing
        {
            // At the triple point latent fusion changes the liquid/ice ratio
            // while temperature stays fixed; preserve that ratio in the parcel.
            let liquid_fraction = ((initial_energy - ice_energy_at_freezing)
                / (liquid_energy_at_freezing - ice_energy_at_freezing).max(1.0e-12))
                .clamp(0.0, 1.0);
            (
                FREEZING_TEMPERATURE_K,
                vapor_at_freezing,
                condensed_at_freezing * liquid_fraction,
                condensed_at_freezing * (1.0 - liquid_fraction),
            )
        } else {
            let ice_phase = initial_energy < ice_energy_at_freezing;
            let (mut lower, mut upper) = if ice_phase {
                (1.0_f64, FREEZING_TEMPERATURE_K)
            } else {
                (FREEZING_TEMPERATURE_K, temperature_before_k.max(5_000.0))
            };
            let low_energy = energy_at(lower, ice_phase);
            let high_energy = energy_at(upper, ice_phase);
            if !low_energy.is_finite()
                || !high_energy.is_finite()
                || initial_energy < low_energy
                || initial_energy > high_energy
            {
                return Err("exhaust water-phase energy is outside the solver range");
            }
            // Resolve the bracket to below 1e-7 K. This runs only when a
            // phase actually changes; warm unsaturated exhaust returns above.
            for _ in 0..36 {
                let middle = 0.5 * (lower + upper);
                if energy_at(middle, ice_phase) < initial_energy {
                    lower = middle;
                } else {
                    upper = middle;
                }
            }
            let temperature_k = 0.5 * (lower + upper);
            let vapor_moles = exhaust_water_equilibrium_moles_at(
                temperature_k,
                water_total_moles,
                volume_m3,
                ambient_water_vapor_moles,
            ).0;
            let condensed_moles = (water_total_moles - vapor_moles).max(0.0);
            if ice_phase {
                (temperature_k, vapor_moles, 0.0, condensed_moles)
            } else {
                (temperature_k, vapor_moles, condensed_moles, 0.0)
            }
        };

    if !final_temperature_k.is_finite()
        || final_temperature_k <= 0.0
        || final_temperature_k > f32::MAX as f64
        || [final_vapor_moles, final_liquid_moles, final_ice_moles]
            .iter().any(|value| !value.is_finite() || *value < 0.0)
    {
        return Err("exhaust water-phase solution is invalid");
    }
    parcel.temperature_k = final_temperature_k as f32;
    parcel.gas.water_vapor = final_vapor_moles;
    parcel.condensed_water_mass_kg = final_liquid_moles * WATER_MOLAR_MASS_KG_MOL;
    parcel.ice_mass_kg = final_ice_moles * WATER_MOLAR_MASS_KG_MOL;
    Ok(())
}

fn exhaust_water_equilibrium_moles_at(
    temperature_k: f64,
    water_total_moles: f64,
    volume_m3: f64,
    ambient_water_vapor_moles: f64,
) -> (f64, f64, f64) {
    const FREEZING_TEMPERATURE_K: f64 = 273.15;
    const CRITICAL_TEMPERATURE_K: f64 = 647.096;
    if temperature_k >= CRITICAL_TEMPERATURE_K {
        // Above Tc there is no liquid-vapour coexistence curve. In this
        // model the water remains in the gas/supercritical-fluid inventory.
        return (water_total_moles, 0.0, 0.0);
    }
    let saturation_pa = saturation_vapor_pressure_pa(temperature_k);
    // At fixed volume the entrained ambient water keeps its mole count, while
    // its partial pressure scales with plume temperature. Subtract the fixed
    // ambient inventory from the saturation inventory at this temperature.
    let saturation_water_moles = saturation_pa * volume_m3
        / (8.314_462_618_153_24 * temperature_k);
    let vapor_moles = (saturation_water_moles - ambient_water_vapor_moles)
        .clamp(0.0, water_total_moles);
    let condensed_moles = (water_total_moles - vapor_moles).max(0.0);
    if temperature_k < FREEZING_TEMPERATURE_K {
        (vapor_moles, 0.0, condensed_moles)
    } else {
        (vapor_moles, condensed_moles, 0.0)
    }
}

/// Re-equilibrate the excess water in an archived cell at ambient temperature.
/// The coarse background inventory has no thermal state, so it exchanges the
/// phase-change latent heat with the ambient reservoir while conserving H2O
/// mass inside the inventory.
fn equilibrate_background_water_phase(
    inventory: &mut ExhaustInventory,
    volume_m3: f64,
    temperature_k: f64,
    ambient_vapor_pressure_pa: f64,
    ambient_pressure_pa: f64,
) {
    const WATER_MOLAR_MASS_KG_MOL: f64 = 0.018_015;
    const WATER_CRITICAL_TEMPERATURE_K: f64 = 647.096;
    const FREEZING_TEMPERATURE_K: f64 = 273.15;
    let total_water_moles = inventory.gas.water_vapor
        + inventory.condensed_water_mass_kg / WATER_MOLAR_MASS_KG_MOL
        + inventory.ice_mass_kg / WATER_MOLAR_MASS_KG_MOL;
    if !total_water_moles.is_finite() || total_water_moles <= 0.0 {
        return;
    }
    if temperature_k >= WATER_CRITICAL_TEMPERATURE_K {
        inventory.gas.water_vapor = total_water_moles;
        inventory.condensed_water_mass_kg = 0.0;
        inventory.ice_mass_kg = 0.0;
        return;
    }
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    let saturation_pressure_pa = saturation_vapor_pressure_pa(temperature_k)
        .min(ambient_pressure_pa.max(0.0));
    let background_vapor_pressure_pa = ambient_vapor_pressure_pa
        .clamp(0.0, saturation_pressure_pa);
    let vapor_capacity_moles = ((saturation_pressure_pa - background_vapor_pressure_pa)
        * volume_m3 / (GAS_CONSTANT_J_MOL_K * temperature_k))
        .clamp(0.0, total_water_moles);
    let condensed_moles = total_water_moles - vapor_capacity_moles;
    let (vapor_moles, liquid_moles, ice_moles) = if temperature_k < FREEZING_TEMPERATURE_K {
        (vapor_capacity_moles, 0.0, condensed_moles)
    } else {
        (vapor_capacity_moles, condensed_moles, 0.0)
    };
    inventory.gas.water_vapor = vapor_moles;
    inventory.condensed_water_mass_kg = liquid_moles * WATER_MOLAR_MASS_KG_MOL;
    inventory.ice_mass_kg = ice_moles * WATER_MOLAR_MASS_KG_MOL;
}

fn exhaust_nonwater_sensible_energy_j(
    parcel: &ExhaustParcel,
    volume_m3: f64,
    ambient_vapor_pressure_pa: f64,
    ambient_pressure_pa: f64,
    ambient_temperature_k: f64,
    temperature_k: f64,
) -> f64 {
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    const REFERENCE_TEMPERATURE_K: f64 = 273.15;
    // The entrained ambient mass is fixed for this phase solve and comes from
    // the ambient state, not from the hot or cooling plume temperature.
    let ambient_dry_air_moles = (ambient_pressure_pa - ambient_vapor_pressure_pa)
        * volume_m3 / (GAS_CONSTANT_J_MOL_K * ambient_temperature_k);
    let ambient_water_vapor_moles = ambient_vapor_pressure_pa * volume_m3
        / (GAS_CONSTANT_J_MOL_K * ambient_temperature_k);

    let nasa_gas_energy = [
        (parcel.gas.carbon_dioxide, Nasa9Gas::CarbonDioxide),
        (parcel.gas.hydrogen, Nasa9Gas::Hydrogen),
        (parcel.gas.oxygen, Nasa9Gas::Oxygen),
        (parcel.gas.nitrogen, Nasa9Gas::Nitrogen),
        (parcel.gas.nitric_oxide, Nasa9Gas::NitricOxide),
        (parcel.gas.nitrogen_dioxide, Nasa9Gas::NitrogenDioxide),
        (parcel.gas.argon, Nasa9Gas::Argon),
        (parcel.gas.carbon_monoxide, Nasa9Gas::CarbonMonoxide),
        (ambient_dry_air_moles * 0.7812, Nasa9Gas::Nitrogen),
        (ambient_dry_air_moles * 0.2095, Nasa9Gas::Oxygen),
        (ambient_dry_air_moles * 0.0093, Nasa9Gas::Argon),
        (ambient_water_vapor_moles, Nasa9Gas::WaterVapor),
    ];
    let gas_energy = nasa_gas_energy.iter().map(|(moles, species)| {
        moles * nasa9_sensible_internal_energy_delta_j_mol(
            *species, temperature_k, REFERENCE_TEMPERATURE_K,
        )
    }).sum::<f64>();

    let minor_gas_energy = [
        (parcel.gas.sulfur_dioxide, ExhaustNasa9Species::SulfurDioxide),
        (parcel.gas.hydrogen_fluoride, ExhaustNasa9Species::HydrogenFluoride),
        (parcel.gas.hydrogen_chloride, ExhaustNasa9Species::HydrogenChloride),
        (parcel.gas.hydrogen_bromide, ExhaustNasa9Species::HydrogenBromide),
        (parcel.gas.hydrogen_iodide, ExhaustNasa9Species::HydrogenIodide),
        (parcel.gas.fluorine, ExhaustNasa9Species::Fluorine),
        (parcel.gas.chlorine, ExhaustNasa9Species::Chlorine),
        (parcel.gas.bromine, ExhaustNasa9Species::Bromine),
        (parcel.gas.iodine, ExhaustNasa9Species::Iodine),
    ].iter().map(|(moles, species)| {
        moles * nasa9_sensible_internal_energy_delta_for_exhaust_species_j_mol(
            *species, temperature_k, REFERENCE_TEMPERATURE_K,
        )
    }).sum::<f64>();

    gas_energy + minor_gas_energy
        + parcel.soot_mass_kg * soot_sensible_enthalpy_delta_j_kg(
            temperature_k, REFERENCE_TEMPERATURE_K,
        )
        + parcel.solid_residue_mass_kg * 800.0
            * (temperature_k - REFERENCE_TEMPERATURE_K)
        + unburned_fuel_sensible_internal_energy_delta_j(
            parcel, temperature_k, REFERENCE_TEMPERATURE_K,
        )
}

fn exhaust_water_phase_internal_energy_j(
    temperature_k: f64,
    nonwater_sensible_energy_j: f64,
    vapor_moles: f64,
    liquid_moles: f64,
    ice_moles: f64,
) -> f64 {
    exhaust_water_phase_internal_energy_at_pressure_j(
        temperature_k,
        nonwater_sensible_energy_j,
        vapor_moles,
        liquid_moles,
        ice_moles,
        101_325.0,
    )
}

fn exhaust_water_phase_internal_energy_at_pressure_j(
    temperature_k: f64,
    nonwater_sensible_energy_j: f64,
    vapor_moles: f64,
    liquid_moles: f64,
    ice_moles: f64,
    pressure_pa: f64,
) -> f64 {
    const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
    const WATER_MOLAR_MASS_KG_MOL: f64 = 0.018_015;
    // At 273.15 K, use internal energies: vaporization enthalpy minus R*T,
    // then add fusion energy to obtain the ice-to-vapour sublimation energy.
    const LIQUID_VAPORIZATION_INTERNAL_ENERGY_J_MOL: f64 = 42_780.0;
    const ICE_SUBLIMATION_INTERNAL_ENERGY_J_MOL: f64 = 48_790.0;
    const REFERENCE_TEMPERATURE_K: f64 = 273.15;
    let delta_temperature = temperature_k - REFERENCE_TEMPERATURE_K;
    let vapor_internal_energy_delta = nasa9_sensible_enthalpy_extended_j_mol(
        Nasa9Gas::WaterVapor, temperature_k,
    ) - nasa9_sensible_enthalpy_extended_j_mol(
        Nasa9Gas::WaterVapor, REFERENCE_TEMPERATURE_K,
    ) - GAS_CONSTANT_J_MOL_K * delta_temperature;
    nonwater_sensible_energy_j
        + liquid_moles * WATER_MOLAR_MASS_KG_MOL
            * iapws_if97_liquid_water_sensible_energy_delta_j_kg(temperature_k, pressure_pa)
        + ice_moles * WATER_MOLAR_MASS_KG_MOL
            * iapws_ice_ih_sensible_energy_delta_j_kg(temperature_k, pressure_pa)
        + vapor_moles * vapor_internal_energy_delta
        - liquid_moles * LIQUID_VAPORIZATION_INTERNAL_ENERGY_J_MOL
        - ice_moles * ICE_SUBLIMATION_INTERNAL_ENERGY_J_MOL
}

/// Return the part of one exponential temperature-relaxation step spent in
/// the measured 273–600 K range for gas-phase NO oxidation. The rate fit is
/// only used in that range; no extrapolation is made at either boundary.
fn no_oxidation_window_during_cooling(
    initial_temperature_k: f64,
    final_temperature_k: f64,
    ambient_temperature_k: f64,
    relaxation_time_s: f64,
    dt_s: f64,
) -> (f64, f64) {
    const MAX_FIT_TEMPERATURE_K: f64 = 600.0;
    const MIN_FIT_TEMPERATURE_K: f64 = 273.0;
    if [initial_temperature_k, final_temperature_k, ambient_temperature_k,
        relaxation_time_s, dt_s].iter().any(|value| !value.is_finite())
        || initial_temperature_k <= 0.0 || final_temperature_k <= 0.0
        || ambient_temperature_k <= 0.0 || relaxation_time_s <= 0.0 || dt_s <= 0.0
    {
        return (0.0, final_temperature_k);
    }

    let initial = initial_temperature_k;
    let final_t = final_temperature_k;
    let ambient = ambient_temperature_k;
    if (final_t - initial).abs() <= f64::EPSILON * initial.max(1.0) {
        return if (MIN_FIT_TEMPERATURE_K..=MAX_FIT_TEMPERATURE_K).contains(&initial) {
            (dt_s, initial)
        } else {
            (0.0, initial)
        };
    }
    let crossing_time = |boundary_k: f64| -> Option<f64> {
        let ratio = (boundary_k - ambient) / (initial - ambient);
        if ratio > 0.0 && ratio <= 1.0 {
            let time = -relaxation_time_s * ratio.ln();
            (time.is_finite() && time >= 0.0 && time <= dt_s).then_some(time)
        } else {
            None
        }
    };

    let (start_s, start_temperature_k, end_s, end_temperature_k) = if final_t < initial {
        let start = if initial > MAX_FIT_TEMPERATURE_K {
            let Some(time) = crossing_time(MAX_FIT_TEMPERATURE_K) else {
                return (0.0, final_t);
            };
            (time, MAX_FIT_TEMPERATURE_K)
        } else {
            (0.0, initial)
        };
        let end = if final_t < MIN_FIT_TEMPERATURE_K {
            let Some(time) = crossing_time(MIN_FIT_TEMPERATURE_K) else {
                return (0.0, final_t);
            };
            (time, MIN_FIT_TEMPERATURE_K)
        } else {
            (dt_s, final_t)
        };
        (start.0, start.1, end.0, end.1)
    } else {
        let start = if initial < MIN_FIT_TEMPERATURE_K {
            let Some(time) = crossing_time(MIN_FIT_TEMPERATURE_K) else {
                return (0.0, final_t);
            };
            (time, MIN_FIT_TEMPERATURE_K)
        } else {
            (0.0, initial)
        };
        let end = if final_t > MAX_FIT_TEMPERATURE_K {
            let Some(time) = crossing_time(MAX_FIT_TEMPERATURE_K) else {
                return (0.0, final_t);
            };
            (time, MAX_FIT_TEMPERATURE_K)
        } else {
            (dt_s, final_t)
        };
        (start.0, start.1, end.0, end.1)
    };
    let active_s = (end_s - start_s).max(0.0);
    if active_s > 0.0 {
        (active_s, 0.5 * (start_temperature_k + end_temperature_k))
    } else {
        (0.0, final_t)
    }
}

fn exhaust_parcel_sensible_enthalpy_j(parcel: &ExhaustParcel, temperature_k: f64) -> f64 {
    const REFERENCE_TEMPERATURE_K: f64 = 298.15;
    let pressure_pa = f64::from(parcel.pressure_pa).max(0.0);
    let gas = parcel.gas;
    let known_species = [
        (gas.carbon_dioxide, Nasa9Gas::CarbonDioxide),
        (gas.water_vapor, Nasa9Gas::WaterVapor),
        (gas.hydrogen, Nasa9Gas::Hydrogen),
        (gas.oxygen, Nasa9Gas::Oxygen),
        (gas.nitrogen, Nasa9Gas::Nitrogen),
        (gas.nitric_oxide, Nasa9Gas::NitricOxide),
        (gas.nitrogen_dioxide, Nasa9Gas::NitrogenDioxide),
        (gas.argon, Nasa9Gas::Argon),
        (gas.carbon_monoxide, Nasa9Gas::CarbonMonoxide),
    ];
    let gas_energy = known_species.iter().map(|(moles, species)| {
        moles * nasa9_sensible_enthalpy_extended_j_mol(*species, temperature_k)
            - moles * nasa9_sensible_enthalpy_extended_j_mol(
                *species, REFERENCE_TEMPERATURE_K,
            )
    }).sum::<f64>();
    let minor_gas_energy = [
        (gas.sulfur_dioxide, ExhaustNasa9Species::SulfurDioxide),
        (gas.hydrogen_fluoride, ExhaustNasa9Species::HydrogenFluoride),
        (gas.hydrogen_chloride, ExhaustNasa9Species::HydrogenChloride),
        (gas.hydrogen_bromide, ExhaustNasa9Species::HydrogenBromide),
        (gas.hydrogen_iodide, ExhaustNasa9Species::HydrogenIodide),
        (gas.fluorine, ExhaustNasa9Species::Fluorine),
        (gas.chlorine, ExhaustNasa9Species::Chlorine),
        (gas.bromine, ExhaustNasa9Species::Bromine),
        (gas.iodine, ExhaustNasa9Species::Iodine),
    ].iter().map(|(moles, species)| {
        moles * nasa9_sensible_enthalpy_delta_for_exhaust_species_j_mol(
            *species, temperature_k, REFERENCE_TEMPERATURE_K,
        )
    }).sum::<f64>();
    let pressure_pa = f64::from(parcel.pressure_pa).max(0.0);
    gas_energy + minor_gas_energy
        + parcel.soot_mass_kg
            * soot_sensible_enthalpy_delta_j_kg(temperature_k, REFERENCE_TEMPERATURE_K)
        + parcel.solid_residue_mass_kg * 800.0
            * (temperature_k - REFERENCE_TEMPERATURE_K)
        + unburned_fuel_sensible_enthalpy_delta_j(
            parcel, temperature_k, REFERENCE_TEMPERATURE_K,
        )
        + parcel.condensed_water_mass_kg * iapws_if97_liquid_water_enthalpy_delta_j_kg(
            temperature_k, REFERENCE_TEMPERATURE_K, pressure_pa,
        )
        + parcel.ice_mass_kg * iapws_ice_ih_enthalpy_delta_j_kg(
            temperature_k, REFERENCE_TEMPERATURE_K, pressure_pa,
        )
}

/// Gas-phase `2 NO + O2 -> 2 NO2` oxidation in a finite Gaussian parcel.
/// Tsukahara et al. report `-d[NO]/dt = 2 k [NO]^2 [O2]`, with
/// `k = 1.2e3 exp(530/T)` L² mol⁻² s⁻¹ over 273–600 K. Concentrations here
/// are mol/m³, so the rate coefficient is converted to m⁶ mol⁻² s⁻¹.
/// Source: https://u-fukui.repo.nii.ac.jp/record/20520/files/Tsukahara_Gas.pdf
fn oxidize_exhaust_no(
    parcel: &mut ExhaustParcel,
    volume_m3: f64,
    temperature_k: f64,
    duration_s: f64,
) {
    if !volume_m3.is_finite() || volume_m3 <= 0.0
        || !temperature_k.is_finite() || !(273.0..=600.0).contains(&temperature_k)
        || !duration_s.is_finite() || duration_s <= 0.0
    {
        return;
    }
    let initial_no = parcel.gas.nitric_oxide;
    let initial_o2 = parcel.gas.oxygen;
    if initial_no <= 0.0 || initial_o2 <= 0.0 {
        return;
    }

    let k_m6_mol2_s = 1.2e-3 * (530.0 / temperature_k).exp();
    let mut no = initial_no;
    let mut o2 = initial_o2;
    let no2_before = parcel.gas.nitrogen_dioxide;
    // Limit each explicit midpoint step to at most 1% of the NO inventory;
    // the cap also makes depletion stable if a caller supplies a very small
    // parcel volume rather than a normal vehicle exhaust cloud.
    let initial_rate_mol_s = 2.0 * k_m6_mol2_s
        * (no / volume_m3).powi(2) * (o2 / volume_m3) * volume_m3;
    let requested_steps = (duration_s * initial_rate_mol_s / (0.01 * no))
        .ceil().max(1.0).min(4096.0) as usize;
    let step_s = duration_s / requested_steps as f64;
    for _ in 0..requested_steps {
        let rate_start = 2.0 * k_m6_mol2_s
            * (no / volume_m3).powi(2) * (o2 / volume_m3) * volume_m3;
        let predicted_no_consumption = (rate_start * step_s).min(no).min(2.0 * o2);
        let midpoint_no = no - 0.5 * predicted_no_consumption;
        let midpoint_o2 = o2 - 0.25 * predicted_no_consumption;
        let rate_midpoint = 2.0 * k_m6_mol2_s
            * (midpoint_no / volume_m3).powi(2)
            * (midpoint_o2 / volume_m3) * volume_m3;
        let consumed_no = (rate_midpoint * step_s).clamp(0.0, no.min(2.0 * o2));
        no -= consumed_no;
        o2 -= 0.5 * consumed_no;
    }
    let converted_no = initial_no - no;
    let pre_reaction = *parcel;
    let mut reacted_parcel = pre_reaction;
    reacted_parcel.gas.nitric_oxide = no;
    reacted_parcel.gas.oxygen = o2.max(0.0);
    reacted_parcel.gas.nitrogen_dioxide = no2_before + converted_no;
    if converted_no > 0.0 {
        // The parcel's sensible enthalpy already accounts for the temperature
        // dependence of every product species. Add only the standard reaction
        // enthalpy (formation enthalpies at 298.15 K), then solve the final
        // temperature from the post-reaction mixture's sensible enthalpy.
        let standard_reaction_enthalpy_j_mol = [
            (Nasa9Gas::NitrogenDioxide, 1.0),
            (Nasa9Gas::NitricOxide, -1.0),
            (Nasa9Gas::Oxygen, -0.5),
        ].iter().try_fold(0.0, |sum, (species, coefficient)| {
            Nasa9Thermo::from_common_gas(*species)
                .standard_enthalpy_j_per_mol()
                .map(|enthalpy| sum + coefficient * enthalpy)
        });
        let initial_temperature_k = f64::from(pre_reaction.temperature_k);
        let Some(reaction_enthalpy_j_mol) = standard_reaction_enthalpy_j_mol else {
            return;
        };
        let target_sensible_enthalpy_j = exhaust_parcel_sensible_enthalpy_j(
            &pre_reaction, initial_temperature_k,
        ) - converted_no * reaction_enthalpy_j_mol;
        if !target_sensible_enthalpy_j.is_finite() || !initial_temperature_k.is_finite() {
            return;
        }

        let enthalpy_at_initial_temperature_j = exhaust_parcel_sensible_enthalpy_j(
            &reacted_parcel, initial_temperature_k,
        );
        if !enthalpy_at_initial_temperature_j.is_finite()
            || enthalpy_at_initial_temperature_j >= target_sensible_enthalpy_j
        {
            return;
        }

        // NO oxidation is exothermic. Bracket the monotone mixture enthalpy
        // above the starting temperature and use bisection to avoid a fixed-Cp
        // temperature jump that changes with parcel composition.
        let mut lower_k = initial_temperature_k;
        let mut upper_k = (initial_temperature_k + 50.0)
            .max(initial_temperature_k * 1.25)
            .min(6_000.0);
        let mut upper_enthalpy_j = exhaust_parcel_sensible_enthalpy_j(&reacted_parcel, upper_k);
        while upper_enthalpy_j < target_sensible_enthalpy_j && upper_k < 6_000.0 {
            upper_k = (upper_k * 1.5).min(6_000.0);
            upper_enthalpy_j = exhaust_parcel_sensible_enthalpy_j(&reacted_parcel, upper_k);
        }
        if !upper_enthalpy_j.is_finite() || upper_enthalpy_j < target_sensible_enthalpy_j {
            return;
        }
        for _ in 0..48 {
            let midpoint_k = 0.5 * (lower_k + upper_k);
            let midpoint_enthalpy_j = exhaust_parcel_sensible_enthalpy_j(&reacted_parcel, midpoint_k);
            if !midpoint_enthalpy_j.is_finite() {
                return;
            }
            if midpoint_enthalpy_j < target_sensible_enthalpy_j {
                lower_k = midpoint_k;
            } else {
                upper_k = midpoint_k;
            }
        }
        reacted_parcel.temperature_k = (0.5 * (lower_k + upper_k)) as f32;
        *parcel = reacted_parcel;
    }
}

/// Calculate complete/incomplete oxidation products for one cylinder cycle.
/// The requested CO and soot shares are input assumptions, not predictions of
/// a flame. Any oxygen-starved remainder exits as unburned fuel. Fuel nitrogen
/// is sent to N2; sulfur is sent to SO2. Halogens use a balanced HX/X2 rule,
/// not predicted equilibrium or reaction rates. NOx and other fuel species
/// outside C/H/O/N/S/F/Cl/Br/I need expanded chemistry. Explicit residue mode
/// preserves remaining extra atoms as ash without oxidizing them.
pub fn calculate_combustion_cycle(
    input: CombustionCycleInput,
) -> Result<CombustionCycleOutput, &'static str> {
    calculate_combustion_cycle_with_burned_override(input, None)
}

fn calculate_combustion_cycle_with_burned_override(
    input: CombustionCycleInput,
    burned_override_moles: Option<f64>,
) -> Result<CombustionCycleOutput, &'static str> {
    let molar_mass = input.fuel.molar_mass_kg_per_mol()?;
    let scalar_inputs = [input.fuel_mass_kg, input.oxygen_moles, input.nitrogen_moles,
        input.argon_moles, input.requested_burn_fraction, input.carbon_to_co_fraction,
        input.carbon_to_soot_fraction];
    if scalar_inputs.iter().any(|value| !value.is_finite())
        || input.fuel_mass_kg < 0.0 || input.oxygen_moles < 0.0
        || input.nitrogen_moles < 0.0 || input.argon_moles < 0.0
        || !(0.0..=1.0).contains(&input.requested_burn_fraction)
        || !(0.0..=1.0).contains(&input.carbon_to_co_fraction)
        || !(0.0..=1.0).contains(&input.carbon_to_soot_fraction)
        || input.carbon_to_co_fraction + input.carbon_to_soot_fraction > 1.0
        || (input.fuel.carbon == 0.0
            && (input.carbon_to_co_fraction > 0.0 || input.carbon_to_soot_fraction > 0.0))
    {
        return Err("combustion cycle inventory or product split is invalid");
    }
    let total_fuel_moles = input.fuel_mass_kg / molar_mass;
    let co2_fraction = 1.0 - input.carbon_to_co_fraction - input.carbon_to_soot_fraction;
    let oxygen_demand_per_fuel_mol = input.fuel.oxygen_demand_moles_per_mole(
        input.carbon_to_co_fraction,
        input.carbon_to_soot_fraction,
    )?;
    if oxygen_demand_per_fuel_mol <= 0.0 && input.requested_burn_fraction > 0.0 {
        return Err("fuel needs a positive oxygen demand for this oxidation model");
    }
    let requested_fuel_moles = total_fuel_moles * input.requested_burn_fraction;
    let oxygen_limited_moles = if oxygen_demand_per_fuel_mol > 0.0 {
        input.oxygen_moles / oxygen_demand_per_fuel_mol
    } else {
        requested_fuel_moles
    };
    let maximum_burned = requested_fuel_moles.min(oxygen_limited_moles);
    let burned = if let Some(value) = burned_override_moles {
        if !value.is_finite() || value < 0.0
            || value > maximum_burned + 2.0e-9 * maximum_burned.max(1.0e-12)
        {
            return Err("Fortran combustion result exceeds the fuel or oxygen inventory");
        }
        value.min(maximum_burned)
    } else {
        maximum_burned
    };
    let unburned = total_fuel_moles - burned;
    let oxygen_consumed = burned * oxygen_demand_per_fuel_mol;

    let gas = ExhaustGasMoles {
        carbon_dioxide: burned * input.fuel.carbon * co2_fraction,
        water_vapor: burned * (input.fuel.hydrogen
            - input.fuel.fluorine - input.fuel.chlorine
            - input.fuel.bromine - input.fuel.iodine).max(0.0) * 0.5,
        hydrogen: 0.0,
        oxygen: (input.oxygen_moles - oxygen_consumed).max(0.0),
        nitrogen: input.nitrogen_moles + burned * input.fuel.nitrogen * 0.5,
        nitric_oxide: 0.0,
        nitrogen_dioxide: 0.0,
        argon: input.argon_moles,
        carbon_monoxide: burned * input.fuel.carbon * input.carbon_to_co_fraction,
        sulfur_dioxide: burned * input.fuel.sulfur,
        hydrogen_fluoride: burned * input.fuel.fluorine.min(input.fuel.hydrogen),
        hydrogen_chloride: burned * input.fuel.chlorine.min(
            (input.fuel.hydrogen - input.fuel.fluorine).max(0.0)),
        hydrogen_bromide: burned * input.fuel.bromine.min(
            (input.fuel.hydrogen - input.fuel.fluorine - input.fuel.chlorine).max(0.0)),
        hydrogen_iodide: burned * input.fuel.iodine.min(
            (input.fuel.hydrogen - input.fuel.fluorine - input.fuel.chlorine
                - input.fuel.bromine).max(0.0)),
        fluorine: burned * (input.fuel.fluorine - input.fuel.hydrogen).max(0.0) * 0.5,
        chlorine: burned * (input.fuel.chlorine
            - (input.fuel.hydrogen - input.fuel.fluorine).max(0.0)).max(0.0) * 0.5,
        bromine: burned * (input.fuel.bromine
            - (input.fuel.hydrogen - input.fuel.fluorine - input.fuel.chlorine).max(0.0)).max(0.0) * 0.5,
        iodine: burned * (input.fuel.iodine
            - (input.fuel.hydrogen - input.fuel.fluorine - input.fuel.chlorine
                - input.fuel.bromine).max(0.0)).max(0.0) * 0.5,
    };
    let soot_mass = burned * input.fuel.carbon * input.carbon_to_soot_fraction * 0.012_011;
    let unburned_mass = unburned * molar_mass;
    let solid_residue_mass = burned * (input.fuel.inert_residue_molar_mass_kg_per_mol
        + input.fuel.oxide_forming_element_mass_kg_per_mol
        + input.fuel.oxide_oxygen_demand_moles_per_mole * 0.031_998);

    // Infer the pseudo-fuel standard formation enthalpy from its declared LHV
    // and complete gas-product reference, then evaluate the selected products.
    const HF_CO2: f64 = -393_510.0;
    const HF_H2O_VAPOR: f64 = -241_826.0;
    const HF_CO: f64 = -110_530.0;
    const HF_SO2: f64 = -296_840.0;
    // Gas-phase standard formation enthalpies at 298.15 K, J/mol.
    // Values follow NIST TN 2126 / Chemistry WebBook reviews.
    const HF_HF: f64 = -272_721.0;
    const HF_HCL: f64 = -92_173.0;
    const HF_HBR: f64 = -36_290.0;
    const HF_HI: f64 = 26_500.0;
    let lhv_per_mol = input.fuel.lower_heating_value_j_kg * molar_mass;
    let hydrogen_for_water = (input.fuel.hydrogen
        - input.fuel.fluorine - input.fuel.chlorine
        - input.fuel.bromine - input.fuel.iodine).max(0.0);
    let fuel_formation_enthalpy = input.fuel.carbon * HF_CO2
        + 0.5 * hydrogen_for_water * HF_H2O_VAPOR
        + input.fuel.sulfur * HF_SO2
        + input.fuel.fluorine.min(input.fuel.hydrogen) * HF_HF
        + input.fuel.chlorine.min((input.fuel.hydrogen - input.fuel.fluorine).max(0.0)) * HF_HCL
        + input.fuel.bromine.min((input.fuel.hydrogen - input.fuel.fluorine - input.fuel.chlorine).max(0.0)) * HF_HBR
        + input.fuel.iodine.min((input.fuel.hydrogen - input.fuel.fluorine
            - input.fuel.chlorine - input.fuel.bromine).max(0.0)) * HF_HI
        + lhv_per_mol;
    // Formation enthalpies above describe one mole of fuel. `gas` stores
    // products for the whole firing event, so normalize its mole counts
    // before comparing the two reference states. Without this, the energy
    // error scaled with cylinder fuel quantity and substantially understated
    // the released heat at normal engine loads.
    let product_formation_enthalpy = if burned > 0.0 {
        (input.fuel.carbon * co2_fraction * HF_CO2
            + input.fuel.carbon * input.carbon_to_co_fraction * HF_CO
            + gas.water_vapor / burned * HF_H2O_VAPOR
            + input.fuel.sulfur * HF_SO2
            + gas.hydrogen_fluoride / burned * HF_HF
            + gas.hydrogen_chloride / burned * HF_HCL
            + gas.hydrogen_bromide / burned * HF_HBR
            + gas.hydrogen_iodide / burned * HF_HI)
    } else {
        0.0
    };
    let heat_per_mol_burned = fuel_formation_enthalpy - product_formation_enthalpy;
    let chemical_heat = burned * heat_per_mol_burned;

    let input_mass = input.fuel_mass_kg
        + input.oxygen_moles * 0.031_998
        + input.nitrogen_moles * 0.028_014
        + input.argon_moles * 0.039_948;
    let exhaust_mass = gas.mass_kg() + soot_mass + solid_residue_mass + unburned_mass;
    let mass_error = exhaust_mass - input_mass;
    let output_values = [burned, unburned, oxygen_consumed, soot_mass,
        solid_residue_mass, unburned_mass,
        chemical_heat, input_mass, exhaust_mass, mass_error];
    if output_values.iter().any(|value| !value.is_finite())
        || !gas.total().is_finite()
        || mass_error.abs() > 2.0e-6 * input_mass.max(1.0e-9)
    {
        return Err("combustion product mass balance failed");
    }
    Ok(CombustionCycleOutput {
        gas,
        fuel: input.fuel,
        burned_fuel_moles: burned,
        unburned_fuel_moles: unburned,
        oxygen_consumed_moles: oxygen_consumed,
        soot_mass_kg: soot_mass,
        solid_residue_mass_kg: solid_residue_mass,
        unburned_fuel_mass_kg: unburned_mass,
        fuel_molar_mass_kg_per_mol: molar_mass,
        chemical_heat_released_j: chemical_heat,
        input_mass_kg: input_mass,
        exhaust_mass_kg: exhaust_mass,
        mass_balance_error_kg: mass_error,
        oxygen_limited: burned + f64::EPSILON < requested_fuel_moles,
    })
}

/// Calculate primary oxidation products, then equilibrate CO2/CO, H2O/H2,
/// and N2/O2/NO/NO2 with NASA Glenn thermochemistry. The supplied CO split is
/// replaced by equilibrium; soot remains a caller input because soot
/// nucleation needs a richer fuel-kinetics model.
pub fn calculate_equilibrium_combustion_cycle(
    mut input: CombustionCycleInput,
    conditions: CombustionEquilibriumConditions,
) -> Result<CombustionCycleOutput, &'static str> {
    prepare_equilibrium_primary_input(&mut input)?;
    let output = calculate_combustion_cycle(input)?;
    calculate_equilibrium_from_primary_products(output, conditions)
}

/// Choose the minimum CO share that lets the requested burn fraction consume
/// the available oxygen in a rich charge. This is only an atom-balance seed;
/// the hot-product equilibrium solver determines the final CO/H2 composition.
fn prepare_equilibrium_primary_input(
    input: &mut CombustionCycleInput,
) -> Result<(), &'static str> {
    input.carbon_to_co_fraction = 0.0;
    let molar_mass = input.fuel.molar_mass_kg_per_mol()?;
    let requested_burned_moles = input.fuel_mass_kg / molar_mass
        * input.requested_burn_fraction;
    if requested_burned_moles <= 0.0 || input.fuel.carbon <= 0.0 {
        return Ok(());
    }
    let complete_products_demand = input.fuel
        .oxygen_demand_moles_per_mole(0.0, input.carbon_to_soot_fraction)?;
    let available_oxygen_per_fuel = input.oxygen_moles / requested_burned_moles;
    let co_reduction_per_fuel = 0.5 * input.fuel.carbon;
    if co_reduction_per_fuel > 0.0 && available_oxygen_per_fuel < complete_products_demand {
        input.carbon_to_co_fraction = ((complete_products_demand - available_oxygen_per_fuel)
            / co_reduction_per_fuel)
            .clamp(0.0, 1.0 - input.carbon_to_soot_fraction);
    }
    Ok(())
}

fn calculate_equilibrium_from_primary_products(
    mut output: CombustionCycleOutput,
    conditions: CombustionEquilibriumConditions,
) -> Result<CombustionCycleOutput, &'static str> {
    if !conditions.temperature_k.is_finite()
        || conditions.temperature_k <= 0.0
        || !conditions.pressure_pa.is_finite()
        || conditions.pressure_pa <= 0.0
    {
        return Err("combustion equilibrium needs positive finite temperature and pressure");
    }
    let carbon_base = output.gas.carbon_dioxide + output.gas.carbon_monoxide;
    let hydrogen_base = output.gas.water_vapor + output.gas.hydrogen;
    let co_base = output.gas.carbon_monoxide;
    let h2_base = output.gas.hydrogen;
    let input_oxygen_moles = output.gas.oxygen + output.oxygen_consumed_moles;
    let has_co_h2_equilibrium = carbon_base > 0.0 || hydrogen_base > 0.0;
    let has_no_equilibrium = output.gas.nitrogen > 0.0 && output.gas.oxygen > 0.0;
    if !has_co_h2_equilibrium && !has_no_equilibrium {
        return Ok(output);
    }

    let nasa_species = [
        Nasa9Gas::CarbonDioxide,
        Nasa9Gas::CarbonMonoxide,
        Nasa9Gas::Oxygen,
        Nasa9Gas::WaterVapor,
        Nasa9Gas::Hydrogen,
        Nasa9Gas::Nitrogen,
        Nasa9Gas::NitricOxide,
        Nasa9Gas::NitrogenDioxide,
    ];
    let mut thermo = [None; 8];
    for (index, gas) in nasa_species.into_iter().enumerate() {
        thermo[index] = Some(Nasa9Thermo::from_common_gas(gas));
    }
    let mut reactants_co = [0.0; 8];
    let mut products_co = [0.0; 8];
    reactants_co[0] = 1.0;
    products_co[1] = 1.0;
    products_co[2] = 0.5;
    let log_k_co = nasa9_gas_log_equilibrium_kp(
        conditions.temperature_k,
        5,
        &thermo,
        &reactants_co,
        &products_co,
    )?;
    let mut reactants_h2o = [0.0; 8];
    let mut products_h2o = [0.0; 8];
    reactants_h2o[3] = 1.0;
    products_h2o[4] = 1.0;
    products_h2o[2] = 0.5;
    let log_k_h2o = nasa9_gas_log_equilibrium_kp(
        conditions.temperature_k,
        5,
        &thermo,
        &reactants_h2o,
        &products_h2o,
    )?;
    let mut reactants_no = [0.0; 8];
    let mut products_no = [0.0; 8];
    reactants_no[2] = 1.0;
    reactants_no[5] = 1.0;
    products_no[6] = 2.0;
    let log_k_no = nasa9_gas_log_equilibrium_kp(
        conditions.temperature_k,
        7,
        &thermo,
        &reactants_no,
        &products_no,
    )?;
    let mut reactants_no2 = [0.0; 8];
    let mut products_no2 = [0.0; 8];
    reactants_no2[6] = 1.0;
    reactants_no2[2] = 0.5;
    products_no2[7] = 1.0;
    let log_k_no2 = nasa9_gas_log_equilibrium_kp(
        conditions.temperature_k,
        8,
        &thermo,
        &reactants_no2,
        &products_no2,
    )?;

    let carbon_extent = carbon_base;
    let hydrogen_extent = hydrogen_base;
    // Reconstruct the all-CO2/H2O reference mixture from the atom-balanced
    // primary products. This lets a nonzero primary CO seed be equilibrated
    // without double-counting its dissociation oxygen.
    let base_oxygen = output.gas.oxygen - 0.5 * (co_base + h2_base);
    let base_nitrogen = output.gas.nitrogen;
    let base_total_moles = output.gas.total() - 0.5 * (co_base + h2_base);
    let pressure_ratio_log =
        (conditions.pressure_pa / super::NASA9_GAS_STANDARD_PRESSURE_PA).ln();
    let equilibrium_residual = |log_common_factor: f64| {
        let carbon_fraction = if carbon_extent > 0.0 {
            stable_logistic(log_k_co - log_common_factor)
        } else { 0.0 };
        let hydrogen_fraction = if hydrogen_extent > 0.0 {
            stable_logistic(log_k_h2o - log_common_factor)
        } else { 0.0 };
        let co = carbon_extent * carbon_fraction;
        let h2 = hydrogen_extent * hydrogen_fraction;
        let oxygen_before_no = base_oxygen + 0.5 * (co + h2);
        let (_, _, nitrogen_dioxide, oxygen) = equilibrium_nitrogen_oxide_species(
            log_k_no, log_k_no2, log_common_factor, base_nitrogen, oxygen_before_no,
        );
        let total = base_total_moles + 0.5 * (co + h2) - 0.5 * nitrogen_dioxide;
        let common_factor = 0.5
            * ((oxygen.max(f64::MIN_POSITIVE) / total.max(f64::MIN_POSITIVE)).ln()
                + pressure_ratio_log);
        common_factor - log_common_factor
    };
    let mut lower = -700.0_f64;
    let mut upper = 700.0_f64;
    let residual_lower = equilibrium_residual(lower);
    let residual_upper = equilibrium_residual(upper);
    if !residual_lower.is_finite()
        || !residual_upper.is_finite()
        || residual_lower < 0.0
        || residual_upper > 0.0
    {
        return Err("CO/H2 equilibrium solver could not bracket a physical composition");
    }
    for _ in 0..100 {
        let midpoint = 0.5 * (lower + upper);
        if equilibrium_residual(midpoint) > 0.0 {
            lower = midpoint;
        } else {
            upper = midpoint;
        }
    }
    let common_factor = 0.5 * (lower + upper);
    let co_moles = carbon_extent * if carbon_extent > 0.0 {
        stable_logistic(log_k_co - common_factor)
    } else { 0.0 };
    let hydrogen_moles = hydrogen_extent * if hydrogen_extent > 0.0 {
        stable_logistic(log_k_h2o - common_factor)
    } else { 0.0 };
    let oxygen_released_moles = 0.5 * (co_moles + hydrogen_moles);
    let oxygen_before_no = base_oxygen + oxygen_released_moles;
    let (nitrogen_moles, nitric_oxide_moles, nitrogen_dioxide_moles, oxygen_moles) =
        equilibrium_nitrogen_oxide_species(
            log_k_no, log_k_no2, common_factor, base_nitrogen, oxygen_before_no,
        );
    if ![co_moles, hydrogen_moles, oxygen_released_moles, nitrogen_moles,
        nitric_oxide_moles, nitrogen_dioxide_moles, oxygen_moles]
        .iter().all(|value| value.is_finite() && *value >= 0.0)
    {
        return Err("CO/H2 equilibrium produced an invalid species amount");
    }

    output.gas.carbon_dioxide = carbon_extent - co_moles;
    output.gas.carbon_monoxide = co_moles;
    output.gas.water_vapor = hydrogen_extent - hydrogen_moles;
    output.gas.hydrogen = hydrogen_moles;
    output.gas.nitric_oxide = nitric_oxide_moles;
    output.gas.nitrogen = nitrogen_moles;
    output.gas.nitrogen_dioxide = nitrogen_dioxide_moles;
    output.gas.oxygen = oxygen_moles;
    output.oxygen_consumed_moles = (input_oxygen_moles - output.gas.oxygen).max(0.0);
    // Product dissociation and nitrogen-oxide formation change the chemical
    // enthalpy; deduct formation enthalpy from released heat.
    let no_formation_enthalpy = thermo[6]
        .and_then(|species| species.standard_enthalpy_j_per_mol())
        .ok_or("NO thermochemistry does not cover the reference state")?;
    let no2_formation_enthalpy = thermo[7]
        .and_then(|species| species.standard_enthalpy_j_per_mol())
        .ok_or("NO2 thermochemistry does not cover the reference state")?;
    output.chemical_heat_released_j -= (co_moles - co_base) * 282_980.0
        + (hydrogen_moles - h2_base) * 241_826.0
        + nitric_oxide_moles * no_formation_enthalpy
        + nitrogen_dioxide_moles * no2_formation_enthalpy;
    output.exhaust_mass_kg = output.gas.mass_kg()
        + output.soot_mass_kg
        + output.solid_residue_mass_kg
        + output.unburned_fuel_mass_kg;
    output.mass_balance_error_kg = output.exhaust_mass_kg - output.input_mass_kg;
    if !output.exhaust_mass_kg.is_finite()
        || !output.chemical_heat_released_j.is_finite()
        || output.mass_balance_error_kg.abs() > 2.0e-6 * output.input_mass_kg.max(1.0e-9)
    {
        return Err("equilibrium combustion failed its mass/energy validation");
    }
    Ok(output)
}

fn stable_logistic(value: f64) -> f64 {
    if value >= 0.0 {
        1.0 / (1.0 + (-value).exp())
    } else {
        let exponential = value.exp();
        exponential / (1.0 + exponential)
    }
}

fn equilibrium_nitrogen_oxide_species(
    log_k_no: f64,
    log_k_no2: f64,
    log_oxygen_pressure_factor: f64,
    nitrogen_moles: f64,
    oxygen_before_oxides_moles: f64,
) -> (f64, f64, f64, f64) {
    if [log_k_no, log_k_no2, log_oxygen_pressure_factor, nitrogen_moles,
        oxygen_before_oxides_moles].iter().any(|value| !value.is_finite())
        || nitrogen_moles <= 0.0 || oxygen_before_oxides_moles <= 0.0
    {
        return (nitrogen_moles, 0.0, 0.0, oxygen_before_oxides_moles);
    }
    // At a fixed oxygen partial pressure, NO2/NO = Kp * sqrt(pO2/P°).
    // The remaining scalar extent is solved from N2 + O2 <=> 2 NO.
    let nitrogen_atoms = 2.0 * nitrogen_moles;
    let nitrogen_dioxide_fraction =
        stable_logistic(log_k_no2 + log_oxygen_pressure_factor);
    let nitric_oxide_fraction = 1.0 - nitrogen_dioxide_fraction;
    let mut lower = 0.0_f64;
    let mut upper = nitrogen_atoms * (1.0 - 1.0e-14);
    for _ in 0..100 {
        let nitrogen_oxide_atoms = 0.5 * (lower + upper);
        let nitric_oxide = nitric_oxide_fraction * nitrogen_oxide_atoms;
        let nitrogen_dioxide = nitrogen_dioxide_fraction * nitrogen_oxide_atoms;
        let remaining_nitrogen = 0.5 * (nitrogen_atoms - nitrogen_oxide_atoms);
        let remaining_oxygen = oxygen_before_oxides_moles
            - 0.5 * nitric_oxide - nitrogen_dioxide;
        let log_quotient = if nitric_oxide <= 0.0 || remaining_nitrogen <= 0.0 {
            f64::NEG_INFINITY
        } else if remaining_oxygen <= 0.0 {
            f64::INFINITY
        } else {
            2.0 * nitric_oxide.ln() - remaining_nitrogen.ln() - remaining_oxygen.ln()
        };
        if log_quotient < log_k_no {
            lower = nitrogen_oxide_atoms;
        } else {
            upper = nitrogen_oxide_atoms;
        }
    }
    let nitrogen_oxide_atoms = 0.5 * (lower + upper);
    let nitric_oxide = nitric_oxide_fraction * nitrogen_oxide_atoms;
    let nitrogen_dioxide = nitrogen_dioxide_fraction * nitrogen_oxide_atoms;
    let remaining_nitrogen = 0.5 * (nitrogen_atoms - nitrogen_oxide_atoms);
    let remaining_oxygen = (oxygen_before_oxides_moles
        - 0.5 * nitric_oxide - nitrogen_dioxide).max(0.0);
    (remaining_nitrogen, nitric_oxide, nitrogen_dioxide, remaining_oxygen)
}

impl AlkashEngine {
    /// Register an engine so its cylinder firings are calculated during each
    /// engine update. Tailpipe offset is local to `source` and follows its
    /// scene transform; a linked physics body's velocity is copied to packets.
    pub fn register_combustion_engine(
        &mut self,
        source: EntityId,
        parameters: EngineCycleParameters,
        tailpipe_offset_m: [f32; 3],
        exhaust_temperature_k: f32,
        exhaust_pressure_pa: f32,
    ) -> Result<(), &'static str> {
        if !self.scene.is_alive(source)
            || self.combustion_engines.iter().any(|engine| engine.source == source)
            || tailpipe_offset_m.iter().any(|value| !value.is_finite())
            || !exhaust_temperature_k.is_finite() || exhaust_temperature_k <= 0.0
            || !exhaust_pressure_pa.is_finite() || exhaust_pressure_pa <= 0.0
        {
            return Err("combustion engine needs a live unique entity and finite tailpipe state");
        }
        calculate_engine_cylinder_cycle(parameters)?;
        self.combustion_engines.push(CombustionEngineRuntime {
            source,
            parameters,
            tailpipe_offset_m,
            manual_velocity_m_s: None,
            outlet_diameter_m: 0.05,
            wake_width_m: 0.0,
            wake_length_m: 0.0,
            source_velocity_m_s: [0.0; 3],
            exhaust_temperature_k,
            exhaust_pressure_pa,
            equilibrium_conditions: None,
            kinetics_conditions: None,
            fractional_cycle_phase: 0.0,
            simulation_time_s: 0.0,
        });
        Ok(())
    }

    pub fn set_combustion_engine_parameters(
        &mut self,
        source: EntityId,
        parameters: EngineCycleParameters,
    ) -> Result<(), &'static str> {
        calculate_engine_cylinder_cycle(parameters)?;
        let Some(engine) = self.combustion_engines.iter_mut()
            .find(|engine| engine.source == source) else {
            return Err("combustion engine is not registered");
        };
        engine.parameters = parameters;
        Ok(())
    }

    /// Calculate the current registered engine's per-cycle products and
    /// steady exhaust rates from its latest operating point. This is the
    /// readback games can use for fuel-use displays, emissions, or coupling
    /// engine heat release to another subsystem.
    pub fn combustion_engine_exhaust_flow(
        &self,
        source: EntityId,
    ) -> Result<EngineExhaustFlow, &'static str> {
        let Some(engine) = self.combustion_engines.iter()
            .find(|engine| engine.source == source) else {
            return Err("combustion engine is not registered");
        };
        calculate_engine_exhaust_flow_with_kinetics(
            engine.parameters,
            engine.equilibrium_conditions,
            engine.kinetics_conditions,
            self.physics.as_ref(),
        )
    }

    /// Configure finite-residence hot-gas NO formation. Set `None` to disable
    /// the kinetics model. An equilibrium temperature/pressure must also be set.
    pub fn set_combustion_kinetics_conditions(
        &mut self,
        source: EntityId,
        conditions: Option<CombustionKineticsConditions>,
    ) -> Result<(), &'static str> {
        if conditions.is_some_and(|value| !value.hot_residence_time_s.is_finite()
            || !(0.0..=0.1).contains(&value.hot_residence_time_s))
        {
            return Err("thermal NO hot residence time must be finite and between 0 and 0.1 seconds");
        }
        let Some(engine) = self.combustion_engines.iter_mut()
            .find(|engine| engine.source == source) else {
            return Err("combustion engine is not registered");
        };
        if conditions.is_some() && engine.equilibrium_conditions.is_none() {
            return Err("thermal NO kinetics requires hot-product temperature and pressure");
        }
        engine.kinetics_conditions = conditions;
        Ok(())
    }

    /// Enable or disable hot-product equilibrium for each emitted cycle.
    /// Conditions describe the in-cylinder reaction state; tailpipe state is
    /// configured separately because expansion and cooling happen afterward.
    pub fn set_combustion_equilibrium_conditions(
        &mut self,
        source: EntityId,
        conditions: Option<CombustionEquilibriumConditions>,
    ) -> Result<(), &'static str> {
        let Some(engine) = self.combustion_engines.iter_mut()
            .find(|engine| engine.source == source) else {
            return Err("combustion engine is not registered");
        };
        if let Some(conditions) = conditions {
            let sample = calculate_engine_cylinder_cycle(engine.parameters)?;
            calculate_equilibrium_combustion_cycle(sample.combustion, conditions)?;
        }
        engine.equilibrium_conditions = conditions;
        if conditions.is_none() {
            engine.kinetics_conditions = None;
        }
        Ok(())
    }

    pub fn set_combustion_engine_tailpipe(
        &mut self,
        source: EntityId,
        local_offset_m: [f32; 3],
        velocity_m_s: Option<[f32; 3]>,
        exhaust_temperature_k: f32,
        exhaust_pressure_pa: f32,
    ) -> Result<(), &'static str> {
        if local_offset_m.iter().any(|value| !value.is_finite())
            || velocity_m_s.is_some_and(|velocity| velocity.iter().any(|value| !value.is_finite()))
            || !exhaust_temperature_k.is_finite() || exhaust_temperature_k <= 0.0
            || !exhaust_pressure_pa.is_finite() || exhaust_pressure_pa <= 0.0
        {
            return Err("tailpipe transform, velocity, temperature, or pressure is invalid");
        }
        let Some(engine) = self.combustion_engines.iter_mut()
            .find(|engine| engine.source == source) else {
            return Err("combustion engine is not registered");
        };
        engine.tailpipe_offset_m = local_offset_m;
        engine.manual_velocity_m_s = velocity_m_s;
        engine.exhaust_temperature_k = exhaust_temperature_k;
        engine.exhaust_pressure_pa = exhaust_pressure_pa;
        if let Some(velocity) = velocity_m_s {
            engine.manual_velocity_m_s = Some(velocity);
        }
        Ok(())
    }

    /// Configure outlet scale and the moving body's wake. Zero wake width and
    /// length disable vehicle-induced mixing for stationary machinery.
    pub fn set_combustion_engine_exhaust_geometry(
        &mut self,
        source: EntityId,
        outlet_diameter_m: f32,
        wake_width_m: f32,
        wake_length_m: f32,
        source_velocity_m_s: [f32; 3],
    ) -> Result<(), &'static str> {
        if !outlet_diameter_m.is_finite() || outlet_diameter_m <= 0.0
            || !wake_width_m.is_finite() || wake_width_m < 0.0
            || !wake_length_m.is_finite() || wake_length_m < 0.0
            || source_velocity_m_s.iter().any(|value| !value.is_finite())
        {
            return Err("exhaust geometry needs a positive outlet diameter and finite wake state");
        }
        let Some(engine) = self.combustion_engines.iter_mut()
            .find(|engine| engine.source == source) else {
            return Err("combustion engine is not registered");
        };
        engine.outlet_diameter_m = outlet_diameter_m;
        engine.wake_width_m = wake_width_m;
        engine.wake_length_m = wake_length_m;
        engine.source_velocity_m_s = source_velocity_m_s;
        Ok(())
    }

    /// Route each emitted gas parcel from this engine into one explicitly
    /// configured finite-volume atmosphere cell. The cell must already be
    /// registered with dynamic species heat capacity. Pass `None` to disable
    /// automatic cell routing while keeping normal plume exhaust enabled.
    pub fn set_combustion_exhaust_gas_cell(
        &mut self,
        source: EntityId,
        body_id: Option<i32>,
    ) -> Result<(), &'static str> {
        if !self.combustion_engines.iter().any(|engine| engine.source == source) {
            return Err("combustion engine is not registered");
        }
        if let Some(body_id) = body_id {
            let Some(cell) = self.reactive_heat_cells.iter().find(|cell| {
                cell.body_id == body_id && cell.enabled
            }) else {
                return Err("exhaust destination reactive gas cell is missing or disabled");
            };
            if !cell.dynamic_species_heat_capacity {
                return Err("exhaust destination needs dynamic species heat capacity");
            }
            self.exhaust_gas_cell_routes.insert(source, body_id);
        } else {
            self.exhaust_gas_cell_routes.remove(&source);
        }
        Ok(())
    }

    pub fn unregister_combustion_engine(&mut self, source: EntityId) -> bool {
        let before = self.combustion_engines.len();
        self.combustion_engines.retain(|engine| engine.source != source);
        self.exhaust_gas_cell_routes.remove(&source);
        before != self.combustion_engines.len()
    }

    pub(super) fn update_combustion_engines(&mut self, dt_s: f32) {
        if !dt_s.is_finite() || dt_s <= 0.0 {
            return;
        }
        let scene = &self.scene;
        self.combustion_engines.retain(|engine| scene.is_alive(engine.source));
        self.exhaust_gas_cell_routes
            .retain(|source, _| scene.is_alive(*source));
        if self.combustion_engines.is_empty() {
            return;
        }

        let sources: std::collections::HashSet<_> =
            self.combustion_engines.iter().map(|engine| engine.source).collect();
        let mut world_transforms = std::collections::HashMap::new();
        self.scene.for_each_world_transform(|id, world| {
            if sources.contains(&id) {
                world_transforms.insert(id, world);
            }
        });
        let mut source_velocities = std::collections::HashMap::new();
        if let Some(physics) = self.physics.as_ref() {
            for (body_id, entity) in &self.physics_links {
                if sources.contains(entity) {
                    source_velocities.insert(*entity, physics.get_body(*body_id).velocity);
                }
            }
        }

        let mut pending = Vec::new();
        for engine in &mut self.combustion_engines {
            let Some(world) = world_transforms.get(&engine.source) else {
                continue;
            };
            let Ok(sample) = calculate_engine_cylinder_cycle(engine.parameters) else {
                continue;
            };
            let starting_phase = engine.fractional_cycle_phase;
            let frame_start_time_s = engine.simulation_time_s;
            let accumulated = starting_phase
                + sample.firing_events_per_second * f64::from(dt_s);
            if !accumulated.is_finite() || accumulated < 0.0 {
                continue;
            }
            let firing_events = accumulated.floor();
            engine.fractional_cycle_phase = accumulated - firing_events;
            engine.simulation_time_s += f64::from(dt_s);
            if firing_events < 1.0 {
                continue;
            }

            let position = crate::math::transform_point(world, &engine.tailpipe_offset_m);
            let velocity = engine.manual_velocity_m_s
                .or_else(|| source_velocities.get(&engine.source).copied())
                .unwrap_or([0.0; 3]);

            // Keep firing pulses separate for a smooth exhaust trail. If a
            // paused/slow frame contains many events, distribute them over a
            // bounded number of parcels while preserving their total mass.
            const MAX_EXHAUST_PARCELS_PER_ENGINE_UPDATE: usize = 128;
            let parcel_count = (firing_events as usize)
                .min(MAX_EXHAUST_PARCELS_PER_ENGINE_UPDATE);
            let events_per_parcel = (firing_events / parcel_count as f64).floor().max(1.0);
            let mut events_emitted = 0.0;
            for parcel_index in 0..parcel_count {
                let events_in_parcel = if parcel_index + 1 == parcel_count {
                    firing_events - events_emitted
                } else {
                    events_per_parcel
                };
                let mut input = sample.combustion;
                input.fuel_mass_kg *= events_in_parcel;
                input.oxygen_moles *= events_in_parcel;
                input.nitrogen_moles *= events_in_parcel;
                input.argon_moles *= events_in_parcel;

                let last_event_phase = 1.0 - starting_phase
                    + events_emitted + events_in_parcel - 1.0;
                let emitted_at_s = frame_start_time_s
                    + last_event_phase / sample.firing_events_per_second;
                pending.push(PendingEngineExhaust {
                    source: engine.source,
                    emitted_at_s: emitted_at_s.min(engine.simulation_time_s),
                    position_m: [position[0], position[1], position[2]],
                    velocity_m_s: velocity,
                    temperature_k: engine.exhaust_temperature_k,
                    pressure_pa: engine.exhaust_pressure_pa,
                    input,
                });
                events_emitted += events_in_parcel;
            }
        }
        for exhaust in pending {
            if let Err(error) = self.emit_combustion_cycle(
                exhaust.source,
                exhaust.emitted_at_s,
                exhaust.position_m,
                exhaust.velocity_m_s,
                exhaust.temperature_k,
                exhaust.pressure_pa,
                exhaust.input,
            ) {
                eprintln!("[ENGINE] Combustion cycle emission failed: {error}");
            }
        }
    }

    pub(super) fn update_exhaust_plume(&mut self, dt_s: f32) {
        const UPDATE_INTERVAL_S: f32 = 0.1;
        const MIN_BACKGROUND_TRANSPORT_INTERVAL_S: f32 = 0.5;
        const MAX_BACKGROUND_TRANSPORT_INTERVAL_S: f32 = 30.0;
        if !dt_s.is_finite() || dt_s <= 0.0 {
            return;
        }
        self.exhaust_update_accumulator_s += dt_s;
        if self.exhaust_update_accumulator_s < UPDATE_INTERVAL_S {
            return;
        }
        let plume_dt_s = std::mem::take(&mut self.exhaust_update_accumulator_s);
        self.exhaust_background_accumulator_s += plume_dt_s;
        let env = self.exhaust_environment;
        let phase_started = std::time::Instant::now();
        if let Err(error) = self.exhaust.advance_plume_with_aerosol_settling(
            plume_dt_s,
            env.wind_velocity_m_s,
            env.temperature_k,
            env.pressure_pa,
            env.relative_humidity,
            env.turbulent_diffusivity_m2_s,
            env.velocity_relaxation_time_s,
            env.thermal_relaxation_time_s,
            env.soot_particle_diameter_m,
            env.ash_particle_diameter_m,
            env.water_droplet_diameter_m,
        ) {
            eprintln!("[ENGINE] Exhaust plume update skipped: {error}");
        }
        self.update_breakdown_ms.exhaust_integrated_parcels = self
            .update_breakdown_ms
            .exhaust_integrated_parcels
            .max(self.exhaust.last_integrated_parcel_count());
        let elapsed_ms = phase_started.elapsed().as_secs_f32() * 1000.0;
        self.update_breakdown_ms.exhaust_plume_ms =
            self.update_breakdown_ms.exhaust_plume_ms.max(elapsed_ms);
        let phase_started = std::time::Instant::now();
        match self.exhaust.discard_aged(env.maximum_age_s) {
            Ok(retired) => {
                self.update_breakdown_ms.exhaust_retired_parcels = self
                    .update_breakdown_ms.exhaust_retired_parcels.max(retired);
            }
            Err(error) => eprintln!("[ENGINE] Exhaust plume cleanup skipped: {error}"),
        }
        let elapsed_ms = phase_started.elapsed().as_secs_f32() * 1000.0;
        self.update_breakdown_ms.exhaust_retire_ms =
            self.update_breakdown_ms.exhaust_retire_ms.max(elapsed_ms);
        let phase_started = std::time::Instant::now();
        let cell_size_m = f64::from(self.exhaust.background_cell_size_m()).max(1.0e-3);
        let wind_rate_per_s: f64 = env.wind_velocity_m_s.iter()
            .map(|speed| f64::from(speed.abs()) / cell_size_m)
            .sum();
        let diffusion_rate_per_s = 6.0 * f64::from(env.turbulent_diffusivity_m2_s)
            / cell_size_m.powi(2);
        let settling_speed_m_s = background_aerosol_settling_speeds(env);
        let settling_rate_per_s = settling_speed_m_s.iter().copied()
            .fold(0.0_f64, f64::max) / cell_size_m;
        let transport_rate_per_s = wind_rate_per_s + diffusion_rate_per_s + settling_rate_per_s;
        let transport_interval_s = if transport_rate_per_s > 0.0 {
            (0.1 / transport_rate_per_s).clamp(
                f64::from(MIN_BACKGROUND_TRANSPORT_INTERVAL_S),
                f64::from(MAX_BACKGROUND_TRANSPORT_INTERVAL_S),
            ) as f32
        } else {
            MAX_BACKGROUND_TRANSPORT_INTERVAL_S
        };
        if self.exhaust_background_accumulator_s >= transport_interval_s {
            let background_dt_s = std::mem::take(&mut self.exhaust_background_accumulator_s);
            if let Err(error) = self.exhaust
                .advance_background_transport_with_environment(background_dt_s, env)
            {
                eprintln!("[ENGINE] Background exhaust transport skipped: {error}");
            }
        }
        let elapsed_ms = phase_started.elapsed().as_secs_f32() * 1000.0;
        self.update_breakdown_ms.exhaust_background_ms =
            self.update_breakdown_ms.exhaust_background_ms.max(elapsed_ms);
        let has_cell_water_aerosol = self.reactive_heat_cells.iter().any(|cell| {
            cell.enabled && cell.condensed_water_moles > 0.0
        });
        if (!self.exhaust.is_empty() || has_cell_water_aerosol)
            && self.exhaust_smoke_mesh_index.is_none()
        {
            match super::Mesh::smoke_puff() {
                Ok(mesh) => self.exhaust_smoke_mesh_index = Some(self.add_mesh(mesh)),
                Err(error) => eprintln!("[ENGINE] Exhaust smoke mesh unavailable: {error:?}"),
            }
        }
    }

    /// Calculate one engine cylinder cycle and queue its exhaust at the
    /// tailpipe. Call this once per simulated exhaust event; the returned
    /// products are also available to the vehicle model for heat/torque work.
    /// The engine layer owns the emitted packet so scene code does not need
    /// to maintain a separate exhaust list.
    pub fn emit_combustion_cycle(
        &mut self,
        source: EntityId,
        emitted_at_s: f64,
        position_m: [f32; 3],
        velocity_m_s: [f32; 3],
        temperature_k: f32,
        pressure_pa: f32,
        input: CombustionCycleInput,
    ) -> Result<CombustionCycleOutput, &'static str> {
        let equilibrium_conditions = self.combustion_engines
            .iter()
            .find(|engine| engine.source == source)
            .and_then(|engine| engine.equilibrium_conditions);
        let kinetics_conditions = self.combustion_engines
            .iter()
            .find(|engine| engine.source == source)
            .and_then(|engine| engine.kinetics_conditions);
        let mut products = if let Some(conditions) = equilibrium_conditions {
            calculate_equilibrium_combustion_cycle(input, conditions)?
        } else {
            calculate_combustion_cycle(input)?
        };
        if let Some(kinetics) = kinetics_conditions {
            let equilibrium = equilibrium_conditions
                .ok_or("thermal NO kinetics requires hot-product temperature and pressure")?;
            let physics = self.physics.as_ref()
                .ok_or("thermal NO kinetics requires the Inertial physics plugin")?;
            apply_thermal_nox(&mut products, equilibrium, kinetics, physics)?;
        }
        self.exhaust.emit_cycle(
            source,
            emitted_at_s,
            position_m,
            velocity_m_s,
            temperature_k,
            pressure_pa,
            products,
        )?;
        if let Some(engine) = self.combustion_engines.iter()
            .find(|engine| engine.source == source)
        {
            if let Some(parcel) = self.exhaust.parcels.back_mut() {
                parcel.outlet_diameter_m = engine.outlet_diameter_m;
                parcel.dispersion_sigma_m = 0.5 * engine.outlet_diameter_m;
                parcel.ambient_dispersion_variance_m2 = parcel.dispersion_sigma_m.powi(2);
                parcel.source_velocity_m_s = engine.source_velocity_m_s;
                parcel.jet_initial_velocity_m_s = [0, 1, 2].map(|axis| {
                    velocity_m_s[axis] - engine.source_velocity_m_s[axis]
                });
                parcel.wake_width_m = engine.wake_width_m;
                parcel.wake_length_m = engine.wake_length_m;
                parcel.wake_relative_speed_m_s = engine.source_velocity_m_s.iter()
                    .zip(self.exhaust_environment.wind_velocity_m_s)
                    .map(|(source_velocity, wind_velocity)| {
                        (*source_velocity - wind_velocity).powi(2)
                    })
                    .sum::<f32>()
                    .sqrt();
            }
        }
        if let Some(&body_id) = self.exhaust_gas_cell_routes.get(&source) {
            let parcel_index = self.exhaust.parcels().count().saturating_sub(1);
            if let Err(error) =
                self.transfer_exhaust_gases_to_reactive_cell(parcel_index, body_id)
            {
                eprintln!("[ENGINE] Exhaust gas-cell transfer kept in plume queue: {error}");
            }
        }
        Ok(products)
    }

    /// Convenience path for ordinary engine models: provide fuel and intake
    /// air masses per cycle; stoichiometry and oxygen limitation determine
    /// the resulting exhaust mass and composition.
    pub fn emit_fuel_air_cycle(
        &mut self,
        source: EntityId,
        emitted_at_s: f64,
        position_m: [f32; 3],
        velocity_m_s: [f32; 3],
        temperature_k: f32,
        pressure_pa: f32,
        fuel: ElementalFuelFormula,
        fuel_mass_kg: f64,
        dry_air_mass_kg: f64,
        requested_burn_fraction: f64,
    ) -> Result<CombustionCycleOutput, &'static str> {
        self.emit_fuel_air_cycle_with_product_split(
            source, emitted_at_s, position_m, velocity_m_s, temperature_k,
            pressure_pa, fuel, fuel_mass_kg, dry_air_mass_kg,
            requested_burn_fraction, 0.0, 0.0,
        )
    }

    /// Same fuel/air convenience path with caller-provided carbon shares for
    /// CO and soot. Those two values are combustion-model outputs or
    /// calibration inputs; they are not inferred by the stoichiometric solver.
    pub fn emit_fuel_air_cycle_with_product_split(
        &mut self,
        source: EntityId,
        emitted_at_s: f64,
        position_m: [f32; 3],
        velocity_m_s: [f32; 3],
        temperature_k: f32,
        pressure_pa: f32,
        fuel: ElementalFuelFormula,
        fuel_mass_kg: f64,
        dry_air_mass_kg: f64,
        requested_burn_fraction: f64,
        carbon_to_co_fraction: f64,
        carbon_to_soot_fraction: f64,
    ) -> Result<CombustionCycleOutput, &'static str> {
        let input = CombustionCycleInput::from_fuel_and_dry_air(
            fuel,
            fuel_mass_kg,
            dry_air_mass_kg,
            requested_burn_fraction,
        )?;
        let input = CombustionCycleInput {
            carbon_to_co_fraction,
            carbon_to_soot_fraction,
            ..input
        };
        self.emit_combustion_cycle(
            source,
            emitted_at_s,
            position_m,
            velocity_m_s,
            temperature_k,
            pressure_pa,
            input,
        )
    }

    /// Calculate and emit the products of one firing event using a cylinder's
    /// geometry, rpm, intake state, and air/fuel ratio.
    pub fn emit_engine_cylinder_cycle(
        &mut self,
        source: EntityId,
        emitted_at_s: f64,
        tailpipe_position_m: [f32; 3],
        tailpipe_velocity_m_s: [f32; 3],
        exhaust_temperature_k: f32,
        exhaust_pressure_pa: f32,
        parameters: EngineCycleParameters,
    ) -> Result<(EngineCycleSample, CombustionCycleOutput), &'static str> {
        let sample = calculate_engine_cylinder_cycle(parameters)?;
        let output = self.emit_combustion_cycle(
            source,
            emitted_at_s,
            tailpipe_position_m,
            tailpipe_velocity_m_s,
            exhaust_temperature_k,
            exhaust_pressure_pa,
            sample.combustion,
        )?;
        Ok((sample, output))
    }
}

#[cfg(test)]
mod plume_transport_tests {
    use super::*;

    #[test]
    fn water_saturation_pressure_matches_iapws_phase_boundaries() {
        // IAPWS R14-08 verification point for ice Ih sublimation.
        let sublimation_230_k = saturation_vapor_pressure_pa(230.0);
        assert!((sublimation_230_k - 8.947_35).abs() < 1.0e-5,
            "IAPWS sublimation pressure at 230 K: {sublimation_230_k} Pa");
        assert!(saturation_vapor_pressure_pa(50.0).is_finite());

        let triple_point = saturation_vapor_pressure_pa(273.16);
        assert!((triple_point - 611.657).abs() < 1.0e-6,
            "triple-point pressure: {triple_point} Pa");

        let boiling_point = saturation_vapor_pressure_pa(373.15);
        assert!((boiling_point - 101_418.0).abs() < 3.0,
            "saturation pressure at 100 °C: {boiling_point} Pa");

        let critical_point = saturation_vapor_pressure_pa(647.096);
        assert!((critical_point - 22.064e6).abs() < 1.0e-6);
        assert_eq!(saturation_vapor_pressure_pa(700.0), critical_point);

        let supercritical_water = exhaust_water_equilibrium_moles_at(
            700.0, 100.0, 1.0e-6, 1.0,
        );
        assert_eq!(supercritical_water, (100.0, 0.0, 0.0));
    }

    #[test]
    fn water_vapor_phase_energy_uses_temperature_dependent_cv() {
        const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
        // Stay within one NASA polynomial range for a clean numerical derivative.
        let temperature_k = 900.0;
        let delta_k = 0.01;
        let energy_above = exhaust_water_phase_internal_energy_j(
            temperature_k + delta_k, 0.0, 1.0, 0.0, 0.0,
        );
        let energy_below = exhaust_water_phase_internal_energy_j(
            temperature_k - delta_k, 0.0, 1.0, 0.0, 0.0,
        );
        let cv_from_energy = (energy_above - energy_below) / (2.0 * delta_k);
        let expected_cv = Nasa9Thermo::from_common_gas(Nasa9Gas::WaterVapor)
            .cp(temperature_k).unwrap() - GAS_CONSTANT_J_MOL_K;
        assert!((cv_from_energy - expected_cv).abs() < 1.0e-5,
            "water-vapour Cv mismatch: energy derivative={cv_from_energy}, NASA9={expected_cv}");
    }

    #[test]
    fn humid_air_density_uses_water_vapor_partial_pressure() {
        let temperature_k = 293.15;
        let pressure_pa = 101_325.0;
        let vapor_pressure_pa = saturation_vapor_pressure_pa(temperature_k);
        let dry_density = humid_air_density_kg_m3(temperature_k, pressure_pa, 0.0);
        let humid_density = humid_air_density_kg_m3(
            temperature_k, pressure_pa, vapor_pressure_pa,
        );
        let expected = ((pressure_pa - vapor_pressure_pa) * 0.028_965_2
            + vapor_pressure_pa * 0.018_015_28)
            / (8.314_462_618_153_24 * temperature_k);
        assert!(humid_density < dry_density);
        assert!((humid_density - expected).abs() < 1.0e-12);

        let pressure_limited = humid_air_density_kg_m3(temperature_k, 10_000.0, 20_000.0);
        let pure_vapor_density = 10_000.0 * 0.018_015_28
            / (8.314_462_618_153_24 * temperature_k);
        assert!((pressure_limited - pure_vapor_density).abs() < 1.0e-12);
    }

    #[test]
    fn phase_solver_uses_ambient_temperature_for_entrained_air_mass() {
        const GAS_CONSTANT_J_MOL_K: f64 = 8.314_462_618_153_24;
        let products = calculate_combustion_cycle(
            CombustionCycleInput::from_fuel_and_dry_air(
                ElementalFuelFormula::isooctane(), 1.0e-5, 2.0e-4, 1.0,
            ).unwrap(),
        ).unwrap();
        let mut store = ExhaustStore::default();
        store.emit_cycle(
            EntityId::INVALID, 0.0, [0.0; 3], [0.0; 3], 900.0, 101_325.0, products,
        ).unwrap();
        let parcel = store.parcels.back().unwrap();
        let volume_m3 = 0.002;
        let ambient_temperature_k = 280.0;
        let ambient_pressure_pa = 101_325.0;
        let ambient_vapor_pressure_pa = 0.7 * saturation_vapor_pressure_pa(ambient_temperature_k);

        let energy_with_air = exhaust_nonwater_sensible_energy_j(
            parcel, volume_m3, ambient_vapor_pressure_pa,
            ambient_pressure_pa, ambient_temperature_k, f64::from(parcel.temperature_k),
        );
        let parcel_energy = exhaust_nonwater_sensible_energy_j(
            parcel, 0.0, ambient_vapor_pressure_pa,
            ambient_pressure_pa, ambient_temperature_k, f64::from(parcel.temperature_k),
        );
        let dry_air_moles = (ambient_pressure_pa - ambient_vapor_pressure_pa) * volume_m3
            / (GAS_CONSTANT_J_MOL_K * ambient_temperature_k);
        let water_vapor_moles = ambient_vapor_pressure_pa * volume_m3
            / (GAS_CONSTANT_J_MOL_K * ambient_temperature_k);
        let temperature_k = f64::from(parcel.temperature_k);
        let reference_temperature_k = 273.15;
        let expected_ambient_energy = dry_air_moles * (
            0.7812 * nasa9_sensible_internal_energy_delta_j_mol(
                Nasa9Gas::Nitrogen, temperature_k, reference_temperature_k,
            ) + 0.2095 * nasa9_sensible_internal_energy_delta_j_mol(
                Nasa9Gas::Oxygen, temperature_k, reference_temperature_k,
            ) + 0.0093 * nasa9_sensible_internal_energy_delta_j_mol(
                Nasa9Gas::Argon, temperature_k, reference_temperature_k,
            )
        ) + water_vapor_moles * nasa9_sensible_internal_energy_delta_j_mol(
            Nasa9Gas::WaterVapor, temperature_k, reference_temperature_k,
        );
        assert!((energy_with_air - parcel_energy - expected_ambient_energy).abs() < 1.0e-8,
            "ambient gas sensible energy must use its fixed moles from ambient T");
    }

    #[test]
    fn water_phase_solver_tracks_liquid_ice_and_triple_point_energy() {
        const WATER_MOLAR_MASS_KG_MOL: f64 = 0.018_015;
        let input = CombustionCycleInput::from_fuel_and_dry_air(
            ElementalFuelFormula::isooctane(), 1.0e-5, 2.0e-4, 1.0,
        ).unwrap();
        let products = calculate_combustion_cycle(input).unwrap();

        let mut warm_store = ExhaustStore::default();
        warm_store.emit_cycle(
            EntityId::INVALID, 0.0, [0.0; 3], [0.0; 3], 290.0, 101_325.0, products,
        ).unwrap();
        let warm = warm_store.parcels.back_mut().unwrap();
        warm.gas.water_vapor = 3.5e-4;
        let warm_volume_m3 = 0.002;
        let warm_ambient_vapor_pa = 0.8 * saturation_vapor_pressure_pa(290.0);
        let warm_snapshot = *warm;
        let warm_nonwater_energy_at = |temperature_k| exhaust_nonwater_sensible_energy_j(
            &warm_snapshot, warm_volume_m3, warm_ambient_vapor_pa,
            101_325.0, 290.0, temperature_k,
        );
        let warm_energy_before = exhaust_water_phase_internal_energy_j(
            f64::from(warm.temperature_k), warm_nonwater_energy_at(f64::from(warm.temperature_k)),
            warm.gas.water_vapor, 0.0, 0.0,
        );
        equilibrate_exhaust_water_phase(
            warm, warm_volume_m3, warm_ambient_vapor_pa, 101_325.0, 290.0,
        ).unwrap();
        assert!(warm.condensed_water_mass_kg > 0.0);
        assert_eq!(warm.ice_mass_kg, 0.0);
        let warm_energy_after = exhaust_water_phase_internal_energy_j(
            f64::from(warm.temperature_k), warm_nonwater_energy_at(f64::from(warm.temperature_k)),
            warm.gas.water_vapor,
            warm.condensed_water_mass_kg / WATER_MOLAR_MASS_KG_MOL,
            warm.ice_mass_kg / WATER_MOLAR_MASS_KG_MOL,
        );
        assert!((warm_energy_after - warm_energy_before).abs()
            < 1.0e-5 * warm_energy_before.abs().max(1.0));

        let mut triple_store = ExhaustStore::default();
        triple_store.emit_cycle(
            EntityId::INVALID, 0.0, [0.0; 3], [0.0; 3], 273.15, 101_325.0, products,
        ).unwrap();
        let triple = triple_store.parcels.back_mut().unwrap();
        let triple_volume_m3 = 0.002;
        let triple_vapor_moles = saturation_vapor_pressure_pa(273.15) * triple_volume_m3
            / (8.314_462_618_153_24 * 273.15);
        let condensed_moles = 0.01 - triple_vapor_moles;
        triple.gas.water_vapor = triple_vapor_moles;
        triple.condensed_water_mass_kg = 0.5 * condensed_moles * WATER_MOLAR_MASS_KG_MOL;
        triple.ice_mass_kg = triple.condensed_water_mass_kg;
        let triple_snapshot = *triple;
        let triple_nonwater_energy_at = |temperature_k| exhaust_nonwater_sensible_energy_j(
            &triple_snapshot, triple_volume_m3, 0.0, 101_325.0, 273.15, temperature_k,
        );
        let triple_energy_before = exhaust_water_phase_internal_energy_j(
            f64::from(triple.temperature_k), triple_nonwater_energy_at(f64::from(triple.temperature_k)),
            triple.gas.water_vapor,
            triple.condensed_water_mass_kg / WATER_MOLAR_MASS_KG_MOL,
            triple.ice_mass_kg / WATER_MOLAR_MASS_KG_MOL,
        );
        equilibrate_exhaust_water_phase(
            triple, triple_volume_m3, 0.0, 101_325.0, 273.15,
        ).unwrap();
        assert!((f64::from(triple.temperature_k) - 273.15).abs() < 1.0e-4);
        assert!((triple.condensed_water_mass_kg - triple.ice_mass_kg).abs() < 1.0e-10);
        let triple_water_after = triple.gas.water_vapor
            + (triple.condensed_water_mass_kg + triple.ice_mass_kg)
                / WATER_MOLAR_MASS_KG_MOL;
        assert!((triple_water_after - 0.01).abs() < 1.0e-12);
        let triple_energy_after = exhaust_water_phase_internal_energy_j(
            f64::from(triple.temperature_k), triple_nonwater_energy_at(f64::from(triple.temperature_k)),
            triple.gas.water_vapor,
            triple.condensed_water_mass_kg / WATER_MOLAR_MASS_KG_MOL,
            triple.ice_mass_kg / WATER_MOLAR_MASS_KG_MOL,
        );
        assert!((triple_energy_after - triple_energy_before).abs()
            < 1.0e-5 * triple_energy_before.abs().max(1.0));

        let stable_liquid = triple.condensed_water_mass_kg;
        let stable_ice = triple.ice_mass_kg;
        equilibrate_exhaust_water_phase(
            triple, triple_volume_m3, 0.0, 101_325.0, 273.15,
        ).unwrap();
        assert!((triple.condensed_water_mass_kg - stable_liquid).abs() < 1.0e-10);
        assert!((triple.ice_mass_kg - stable_ice).abs() < 1.0e-10);
    }

    #[test]
    fn plume_mixing_conserves_sensible_enthalpy_then_relaxes_it() {
        let input = CombustionCycleInput::from_fuel_and_dry_air(
            ElementalFuelFormula::isooctane(), 1.0e-5, 2.0e-4, 1.0,
        ).unwrap();
        let products = calculate_combustion_cycle(input).unwrap();
        let mut store = ExhaustStore::default();
        store.emit_cycle(
            EntityId::INVALID, 0.0, [0.0; 3], [0.0; 3], 900.0, 101_325.0, products,
        ).unwrap();
        let parcel = *store.parcels().next().unwrap();
        let ambient_temperature_k = 285.15;
        let pressure_pa = 101_325.0;
        let ambient_vapor_pa = 0.65 * saturation_vapor_pressure_pa(ambient_temperature_k);
        let volume_before_m3 = 0.01;
        let volume_after_m3 = 0.06;
        let initial_energy = plume_sensible_enthalpy_anomaly_j(
            &parcel, f64::from(parcel.temperature_k), ambient_temperature_k,
            volume_before_m3, pressure_pa, ambient_vapor_pa,
        );
        let dt_s = 0.25;

        let mixed_temperature_k = f64::from(mixed_plume_temperature_k(
            &parcel,
            f64::from(parcel.temperature_k),
            ambient_temperature_k,
            volume_before_m3,
            volume_after_m3,
            pressure_pa,
            ambient_vapor_pa,
            dt_s,
            1.0e12,
        ));
        let energy_after_adiabatic_mixing = plume_sensible_enthalpy_anomaly_j(
            &parcel, mixed_temperature_k, ambient_temperature_k,
            volume_after_m3, pressure_pa, ambient_vapor_pa,
        );
        assert!(mixed_temperature_k > ambient_temperature_k);
        assert!(mixed_temperature_k < f64::from(parcel.temperature_k));
        assert!((energy_after_adiabatic_mixing / initial_energy - 1.0).abs() < 1.0e-5);

        let relaxation_time_s = 2.0;
        let cooled_temperature_k = f64::from(mixed_plume_temperature_k(
            &parcel,
            f64::from(parcel.temperature_k),
            ambient_temperature_k,
            volume_before_m3,
            volume_after_m3,
            pressure_pa,
            ambient_vapor_pa,
            dt_s,
            relaxation_time_s,
        ));
        let energy_after_relaxation = plume_sensible_enthalpy_anomaly_j(
            &parcel, cooled_temperature_k, ambient_temperature_k,
            volume_after_m3, pressure_pa, ambient_vapor_pa,
        );
        let expected_energy = initial_energy * (-dt_s / relaxation_time_s).exp();
        assert!((energy_after_relaxation / expected_energy - 1.0).abs() < 1.0e-5);
        assert!(cooled_temperature_k < mixed_temperature_k);
    }

    #[test]
    fn rich_equilibrium_burns_fuel_as_co_and_closes_elements() {
        let fuel = ElementalFuelFormula::isooctane();
        let input = CombustionCycleInput {
            fuel,
            fuel_mass_kg: fuel.molar_mass_kg_per_mol().unwrap(),
            oxygen_moles: 10.0,
            nitrogen_moles: 37.6,
            argon_moles: 0.4,
            requested_burn_fraction: 1.0,
            ..Default::default()
        };
        let products = calculate_equilibrium_combustion_cycle(
            input,
            CombustionEquilibriumConditions {
                temperature_k: 2200.0,
                pressure_pa: 101_325.0,
            },
        ).expect("rich isooctane equilibrium");
        let gas = products.gas;

        assert!(products.unburned_fuel_moles < 1.0e-10);
        assert!(gas.carbon_monoxide > 0.0);
        assert!(gas.hydrogen > 0.0);
        assert!((gas.carbon_dioxide + gas.carbon_monoxide - 8.0).abs() < 1.0e-9);
        assert!((2.0 * (gas.water_vapor + gas.hydrogen) - 18.0).abs() < 1.0e-9);
        let oxygen_atoms = 2.0 * gas.oxygen + gas.carbon_monoxide
            + 2.0 * gas.carbon_dioxide + gas.water_vapor
            + gas.nitric_oxide + 2.0 * gas.nitrogen_dioxide;
        assert!((oxygen_atoms - 20.0).abs() < 1.0e-8);
        assert!((2.0 * gas.nitrogen + gas.nitric_oxide
            + gas.nitrogen_dioxide - 75.2).abs() < 1.0e-8);
        assert!((products.mass_balance_error_kg).abs() < 1.0e-9);
    }

    #[test]
    fn vehicle_motion_does_not_turn_into_outlet_jet_distance() {
        let input = CombustionCycleInput::from_fuel_and_dry_air(
            ElementalFuelFormula::isooctane(), 1.0e-5, 2.0e-4, 1.0,
        ).unwrap();
        let products = calculate_combustion_cycle(input).unwrap();
        let mut moving = ExhaustStore::default();
        moving.emit_cycle(EntityId::INVALID, 0.0, [0.0; 3], [20.0, 0.0, 0.0],
            293.15, 101_325.0, products).unwrap();
        let parcel = moving.parcels.back_mut().unwrap();
        parcel.source_velocity_m_s = [20.0, 0.0, 0.0];
        parcel.jet_initial_velocity_m_s = [0.0; 3];
        parcel.wake_width_m = 1.7;
        parcel.wake_length_m = 3.8;
        parcel.wake_relative_speed_m_s = 20.0;
        moving.advance_plume(0.1, [0.0; 3], 293.15, 101_325.0,
            0.0, 1.5, 4.0).unwrap();
        let moved = moving.parcels().next().unwrap();
        assert_eq!(moved.jet_travel_m, 0.0);
        assert!(moved.position_m[0] > 1.0);
        assert!(moved.dispersion_sigma_m > 0.5);

        let mut jet = ExhaustStore::default();
        jet.emit_cycle(EntityId::INVALID, 0.0, [0.0; 3], [20.0, 0.0, 0.0],
            293.15, 101_325.0, products).unwrap();
        jet.advance_plume(0.1, [0.0; 3], 293.15, 101_325.0,
            0.0, 1.5, 4.0).unwrap();
        let emitted = jet.parcels().next().unwrap();
        assert!(emitted.jet_travel_m > 0.3);
        assert!(emitted.jet_travel_m < 1.5);

        let mut jet_small_steps = ExhaustStore::default();
        jet_small_steps.emit_cycle(EntityId::INVALID, 0.0, [0.0; 3],
            [20.0, 0.0, 0.0], 293.15, 101_325.0, products).unwrap();
        for _ in 0..10 {
            jet_small_steps.advance_plume(0.01, [0.0; 3], 293.15,
                101_325.0, 0.0, 1.5, 4.0).unwrap();
        }
        let subdivided = jet_small_steps.parcels().next().unwrap();
        assert!((subdivided.position_m[0] - emitted.position_m[0]).abs() < 1.0e-3);
        assert!((subdivided.dispersion_sigma_m - emitted.dispersion_sigma_m).abs() < 1.0e-3);

        let mut hot = ExhaustStore::default();
        hot.emit_cycle(EntityId::INVALID, 0.0, [0.0; 3], [20.0, 0.0, 0.0],
            900.0, 101_325.0, products).unwrap();
        hot.advance_plume(0.1, [0.0; 3], 293.15, 101_325.0,
            0.03, 1.5, 4.0).unwrap();
        let cooled = hot.parcels().next().unwrap();
        assert!(cooled.temperature_k > 293.15);
        assert!(cooled.temperature_k < 800.0);

        let mut winter = ExhaustStore::default();
        winter.emit_cycle(EntityId::INVALID, 0.0, [0.0; 3], [0.0; 3],
            263.15, 101_325.0, products).unwrap();
        let winter_parcel = winter.parcels.back_mut().unwrap();
        let winter_snapshot = *winter_parcel;
        let water_before_moles = winter_parcel.gas.water_vapor;
        let ambient_vapor_pa = 0.9 * saturation_vapor_pressure_pa(263.15);
        let phase_volume_m3 = 0.002;
        let winter_nonwater_energy_at = |temperature_k| exhaust_nonwater_sensible_energy_j(
            &winter_snapshot, phase_volume_m3, ambient_vapor_pa,
            101_325.0, 263.15, temperature_k,
        );
        let energy_before_phase_change = exhaust_water_phase_internal_energy_j(
            f64::from(winter_parcel.temperature_k),
            winter_nonwater_energy_at(f64::from(winter_parcel.temperature_k)),
            winter_parcel.gas.water_vapor,
            winter_parcel.condensed_water_mass_kg / 0.018_015,
            winter_parcel.ice_mass_kg / 0.018_015,
        );
        equilibrate_exhaust_water_phase(winter_parcel, phase_volume_m3,
            ambient_vapor_pa, 101_325.0, 263.15).unwrap();
        assert!(winter_parcel.ice_mass_kg > 0.0);
        let water_after_moles = winter_parcel.gas.water_vapor
            + winter_parcel.condensed_water_mass_kg / 0.018_015
            + winter_parcel.ice_mass_kg / 0.018_015;
        assert!((water_after_moles - water_before_moles).abs() < 1.0e-12);
        let energy_after_phase_change = exhaust_water_phase_internal_energy_j(
            f64::from(winter_parcel.temperature_k),
            winter_nonwater_energy_at(f64::from(winter_parcel.temperature_k)),
            winter_parcel.gas.water_vapor,
            winter_parcel.condensed_water_mass_kg / 0.018_015,
            winter_parcel.ice_mass_kg / 0.018_015,
        );
        assert!(
            (energy_after_phase_change - energy_before_phase_change).abs()
                < 1.0e-4 * energy_before_phase_change.abs().max(1.0),
            "phase change energy residual: before={energy_before_phase_change}, after={energy_after_phase_change}"
        );
        let mut winter_inventory = ExhaustInventory::default();
        winter_inventory.absorb(*winter_parcel);
        assert!(winter_inventory.mass_balance_error_kg().abs() < 1.0e-12);
    }

    #[test]
    fn aerosol_settling_reduces_stokes_speed_at_finite_reynolds_number() {
        let temperature = 293.15_f64;
        let pressure = 101_325.0_f64;
        let air_density = pressure * 0.028_965_2
            / (8.314_462_618_153_24 * temperature);
        let viscosity = dynamic_air_viscosity_pa_s(temperature);
        let diameter = 100.0e-6_f64;
        let particle_density = 997.0_f64;
        let slip = 1.0 + (2.0 * 66.0e-9 / diameter)
            * (1.257 + 0.4 * (-1.1 / (2.0 * 66.0e-9 / diameter)).exp());
        let stokes_speed = (particle_density - air_density) * 9.806_65
            * diameter.powi(2) * slip / (18.0 * viscosity);
        let terminal = aerosol_terminal_settling_speed_m_s(
            diameter, particle_density, air_density, viscosity, temperature, pressure,
        );
        let reynolds = air_density * terminal * diameter / viscosity;
        let drag_multiplier = 1.0 + 0.15 * reynolds.powf(0.687);
        assert!(terminal < stokes_speed);
        assert!((0.24..=0.26).contains(&terminal));
        assert!(((terminal * drag_multiplier / stokes_speed) - 1.0).abs() < 1.0e-10);

        let fine_particle = aerosol_terminal_settling_speed_m_s(
            100.0e-9, 1_800.0, air_density, viscosity, temperature, pressure,
        );
        assert!(fine_particle.is_finite() && fine_particle > 0.0);
    }

    #[test]
    fn subcell_background_wind_accumulates_without_losing_exhaust_mass() {
        let input = CombustionCycleInput::from_fuel_and_dry_air(
            ElementalFuelFormula::isooctane(), 1.0e-5, 2.0e-4, 1.0,
        ).unwrap();
        let products = calculate_combustion_cycle(input).unwrap();
        let mut store = ExhaustStore::with_capacity(1);
        store.emit_cycle(EntityId::INVALID, 0.0, [1.0; 3], [0.0; 3],
            293.15, 101_325.0, products).unwrap();
        store.emit_cycle(EntityId::INVALID, 1.0, [20.0; 3], [0.0; 3],
            293.15, 101_325.0, products).unwrap();

        let mass_before = store.background_cells.values()
            .map(|cell| cell.total_mass_kg).sum::<f64>();
        assert!(store.background_cell_at([1.0; 3]).unwrap().gas.mass_kg() > 0.0);
        assert!(store.background_cell_at([3.0, 1.0, 1.0]).is_none());

        // Each step is below the grid's 1e-4 Courant cutoff by itself.
        for _ in 0..3 {
            store.advance_background_transport(0.01, [0.01, 0.0, 0.0], 0.0).unwrap();
        }

        let downstream = store.background_cell_at([3.0, 1.0, 1.0]).unwrap();
        assert!(downstream.gas.mass_kg() > 0.0);
        let mass_after = store.background_cells.values()
            .map(|cell| cell.total_mass_kg).sum::<f64>();
        assert!((mass_after - mass_before).abs() <= 1.0e-12 * mass_before.max(1.0e-12));
    }

    #[test]
    fn archived_aerosols_settle_downward_and_conserve_each_species() {
        let mut store = ExhaustStore::with_capacity(1);
        let source_key = [0, 5, 0];
        let initial = ExhaustInventory {
            soot_mass_kg: 1.0e-6,
            solid_residue_mass_kg: 2.0e-6,
            condensed_water_mass_kg: 3.0e-6,
            ice_mass_kg: 4.0e-6,
            total_mass_kg: 10.0e-6,
            ..ExhaustInventory::default()
        };
        store.background_cells.insert(source_key, initial);
        let before = store.background_cells.values().copied()
            .fold(ExhaustInventory::default(), |mut sum, cell| {
                sum.add_inventory(cell);
                sum
            });
        let mut environment = ExhaustPlumeEnvironment::default();
        environment.turbulent_diffusivity_m2_s = 0.0;
        environment.soot_particle_diameter_m = 1.0e-4;
        environment.ash_particle_diameter_m = 1.0e-4;
        environment.water_droplet_diameter_m = 1.0e-4;
        store.advance_background_transport_with_environment(10.0, environment).unwrap();

        let after = store.background_cells.values().copied()
            .fold(ExhaustInventory::default(), |mut sum, cell| {
                sum.add_inventory(cell);
                sum
            });
        assert!(store.background_cells.iter().any(|(key, cell)| {
            key[1] < source_key[1]
                && (cell.soot_mass_kg + cell.solid_residue_mass_kg
                    + cell.condensed_water_mass_kg + cell.ice_mass_kg) > 0.0
        }), "settling should move aerosol mass into lower cells");
        for (name, initial_mass, final_mass) in [
            ("soot", before.soot_mass_kg, after.soot_mass_kg),
            ("ash", before.solid_residue_mass_kg, after.solid_residue_mass_kg),
            ("liquid water", before.condensed_water_mass_kg, after.condensed_water_mass_kg),
            ("ice", before.ice_mass_kg, after.ice_mass_kg),
        ] {
            assert!((final_mass - initial_mass).abs() <= 1.0e-12,
                "{name} mass changed from {initial_mass} to {final_mass}");
        }
        assert!((after.total_mass_kg - before.total_mass_kg).abs() <= 1.0e-12);
    }

    #[test]
    fn aerosol_crossing_deposition_plane_is_captured_without_mass_loss() {
        let mut store = ExhaustStore::with_capacity(1);
        store.background_cells.insert([0, 1, 0], ExhaustInventory {
            soot_mass_kg: 1.0e-6,
            solid_residue_mass_kg: 2.0e-6,
            condensed_water_mass_kg: 3.0e-6,
            ice_mass_kg: 4.0e-6,
            total_mass_kg: 10.0e-6,
            ..ExhaustInventory::default()
        });
        let initial_mass = store.background_cells.values()
            .map(|cell| cell.total_mass_kg).sum::<f64>();
        let mut environment = ExhaustPlumeEnvironment::default();
        environment.turbulent_diffusivity_m2_s = 0.0;
        environment.soot_particle_diameter_m = 1.0e-4;
        environment.ash_particle_diameter_m = 1.0e-4;
        environment.water_droplet_diameter_m = 1.0e-4;
        environment.deposition_plane = Some(
            ExhaustDepositionPlane::new([0.0, 4.0, 0.0], [0.0, 1.5, 0.0]).unwrap(),
        );
        store.advance_background_transport_with_environment(10.0, environment).unwrap();

        let deposited = store.surface_deposition();
        assert!(deposited.total_mass_kg > 0.0);
        assert!(deposited.soot_mass_kg > 0.0);
        assert!(deposited.solid_residue_mass_kg > 0.0);
        assert!(deposited.condensed_water_mass_kg > 0.0);
        assert!(deposited.ice_mass_kg > 0.0);
        let airborne_mass = store.background_cells.values()
            .map(|cell| cell.total_mass_kg).sum::<f64>();
        assert!((airborne_mass + deposited.total_mass_kg - initial_mass).abs() < 1.0e-12);
        let deposition_plane = environment.deposition_plane.unwrap();
        assert!(store.background_cells.iter().all(|(key, cell)| {
            let aerosol_mass = cell.soot_mass_kg + cell.solid_residue_mass_kg
                + cell.condensed_water_mass_kg + cell.ice_mass_kg;
            let center = key.map(|coordinate| {
                (f64::from(coordinate) + 0.5) * f64::from(store.background_cell_size_m)
            });
            let signed_distance = (0..3).map(|axis| {
                f64::from(deposition_plane.normal[axis])
                    * (center[axis] - f64::from(deposition_plane.point_m[axis]))
            }).sum::<f64>();
            aerosol_mass == 0.0 || signed_distance > 0.0
        }));
        assert!(ExhaustDepositionPlane::new([0.0; 3], [0.0; 3]).is_err());
    }
}

#[cfg(test)]
mod thermal_nox_species_tests {
    use super::{
        apply_thermal_nox, apply_thermal_nox_products, thermal_nox_initial_inventory,
        nasa9_gas_log_equilibrium_kp, CombustionCycleOutput,
        ExhaustGasMoles, Nasa9Gas, Nasa9Thermo,
    };

    #[test]
    fn nasa9_oxygen_dissociation_equilibrium_rises_with_temperature() {
        let mut thermo = [None; 8];
        thermo[0] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Oxygen));
        thermo[1] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::AtomicOxygen));
        let mut reactants = [0.0_f32; 8];
        let mut products = [0.0_f32; 8];
        reactants[0] = 1.0;
        products[1] = 2.0;
        let log_kp = |temperature| {
            nasa9_gas_log_equilibrium_kp(
                temperature, 2, &thermo, &reactants, &products,
            ).unwrap()
        };
        let k1800 = log_kp(1800.0);
        let k2200 = log_kp(2200.0);
        let k2500 = log_kp(2500.0);
        println!("NASA9 log(Kp O2 <=> 2 O): 1800 K={k1800:.6}, 2200 K={k2200:.6}, 2500 K={k2500:.6}");
        assert!(k1800.is_finite() && k2200.is_finite() && k2500.is_finite());
        assert!(k1800 < k2200 && k2200 < k2500,
            "oxygen dissociation equilibrium should increase with temperature");

        let mut nox_thermo = [None; 8];
        nox_thermo[0] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Nitrogen));
        nox_thermo[1] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Oxygen));
        nox_thermo[2] = Some(Nasa9Thermo::from_common_gas(Nasa9Gas::NitricOxide));
        let nox_reactants = [1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let nox_products = [0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let log_kp_no = |temperature| {
            nasa9_gas_log_equilibrium_kp(
                temperature, 3, &nox_thermo, &nox_reactants, &nox_products,
            ).unwrap()
        };
        let no_1800 = log_kp_no(1800.0);
        let no_2500 = log_kp_no(2500.0);
        assert!(no_1800.is_finite() && no_2500.is_finite() && no_1800 < no_2500);
        // For this fixture, Qp = xNO²/(xN2*xO2); Δν=0 means the total
        // mixture amount cancels. Its initial NO is above equilibrium at
        // 1800 K and below equilibrium at 2500 K, so the net rate must
        // reverse direction as temperature crosses these conditions.
        let log_quotient = (0.01_f64 * 0.01 / (0.8 * 0.2)).ln();
        assert!(log_quotient > no_1800 && log_quotient < no_2500,
            "test mixture must be NO-rich at 1800 K and NO-lean at 2500 K");
    }

    #[test]
    fn existing_nox_species_are_not_rewritten_at_zero_residence() {
        let gas = ExhaustGasMoles {
            nitrogen: 0.8,
            oxygen: 0.2,
            nitric_oxide: 0.01,
            nitrogen_dioxide: 0.03,
            carbon_dioxide: 0.5,
            water_vapor: 0.7,
            ..Default::default()
        };
        let (state, other) = thermal_nox_initial_inventory(gas);
        let expected_other = gas.total() - gas.nitrogen - gas.oxygen - gas.nitric_oxide;
        assert!((other - expected_other).abs() < 1e-12);
        assert_eq!(state.nitrogen_moles, gas.nitrogen);
        assert_eq!(state.oxygen_moles, gas.oxygen);
        assert_eq!(state.nitric_oxide_moles, gas.nitric_oxide);

        let mut products = CombustionCycleOutput { gas, input_mass_kg: gas.mass_kg(), ..Default::default() };
        let before = products;
        apply_thermal_nox_products(&mut products, state, 90_000.0);
        assert_eq!(products.gas, before.gas, "zero-time update changed the gas inventory");
        assert_eq!(products.chemical_heat_released_j, before.chemical_heat_released_j);
        assert!(products.mass_balance_error_kg.abs() < 1e-12);
    }

    #[test]
    fn thermal_no_formation_preserves_no2_and_elemental_inventory() {
        let gas = ExhaustGasMoles {
            nitrogen: 0.8,
            oxygen: 0.2,
            nitric_oxide: 0.01,
            nitrogen_dioxide: 0.03,
            carbon_dioxide: 0.5,
            water_vapor: 0.7,
            ..Default::default()
        };
        let (mut state, _) = thermal_nox_initial_inventory(gas);
        // Net N2 + O2 -> 2 NO extent of 0.01 mol.
        state.nitrogen_moles -= 0.01;
        state.oxygen_moles -= 0.01;
        state.nitric_oxide_moles += 0.02;
        let initial_nitrogen_atoms = 2.0 * gas.nitrogen + gas.nitric_oxide
            + gas.nitrogen_dioxide;
        let initial_oxygen_atoms = 2.0 * gas.oxygen + gas.nitric_oxide
            + 2.0 * gas.nitrogen_dioxide;

        let mut products = CombustionCycleOutput { gas, input_mass_kg: gas.mass_kg(), ..Default::default() };
        apply_thermal_nox_products(&mut products, state, 90_000.0);
        assert_eq!(products.gas.nitrogen_dioxide, gas.nitrogen_dioxide);
        assert!((2.0 * products.gas.nitrogen + products.gas.nitric_oxide
            + products.gas.nitrogen_dioxide - initial_nitrogen_atoms).abs() < 1e-12);
        assert!((2.0 * products.gas.oxygen + products.gas.nitric_oxide
            + 2.0 * products.gas.nitrogen_dioxide - initial_oxygen_atoms).abs() < 1e-12);
        assert!((products.oxygen_consumed_moles - 0.01).abs() < 1e-12);
        assert!(products.chemical_heat_released_j < 0.0,
            "endothermic NO formation must consume chemical energy");
        assert!(products.mass_balance_error_kg.abs() < 1e-12);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires locally built Inertial release DLL"]
    fn thermal_nox_pipeline_keeps_no2_with_real_inertial_plugin() {
        use crate::plugin::{PhysicsConfig, PhysicsPlugin};

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let dll = root.join("alkash3d-inertial/target/x86_64-pc-windows-gnu/release/inertial.dll");
        let runtime_dir = dll.parent().unwrap().join("build");
        let staged = std::env::temp_dir().join(format!(
            "alkash3d-inertial-nox-test-{}", std::process::id(),
        ));
        std::fs::create_dir(&staged).expect("create temporary plugin directory");
        std::fs::copy(&dll, staged.join("inertial.dll")).expect("stage Inertial DLL");
        for runtime in [
            "libgfortran-5.dll",
            "libgomp-1.dll",
            "libgcc_s_seh-1.dll",
            "libquadmath-0.dll",
            "libwinpthread-1.dll",
        ] {
            std::fs::copy(runtime_dir.join(runtime), staged.join(runtime))
                .unwrap_or_else(|error| panic!("stage {runtime}: {error}"));
        }
        let physics = PhysicsPlugin::load(
            staged.join("inertial.dll").to_str().unwrap(),
            PhysicsConfig {
                max_bodies: 8,
                world_size: 100.0,
                cell_size: 5.0,
                solver_iterations: 4,
                use_simd: 0,
            },
        ).expect("load Inertial");

        let gas = ExhaustGasMoles {
            nitrogen: 0.8,
            oxygen: 0.2,
            nitric_oxide: 0.01,
            nitrogen_dioxide: 0.03,
            carbon_dioxide: 0.5,
            water_vapor: 0.7,
            ..Default::default()
        };
        let mut products = CombustionCycleOutput {
            gas,
            input_mass_kg: gas.mass_kg(),
            ..Default::default()
        };
        let original = products;
        apply_thermal_nox(
            &mut products,
            super::CombustionEquilibriumConditions {
                temperature_k: 1800.0,
                pressure_pa: 101_325.0,
            },
            super::CombustionKineticsConditions {
                hot_residence_time_s: 0.0,
            },
            &physics,
        ).expect("zero-time NO step");

        assert_eq!(products.gas, original.gas);
        assert_eq!(products.chemical_heat_released_j, original.chemical_heat_released_j);
        assert!(products.mass_balance_error_kg.abs() < 1e-12);

        let mut threshold_products = original;
        apply_thermal_nox(
            &mut threshold_products,
            super::CombustionEquilibriumConditions {
                temperature_k: 1800.0,
                pressure_pa: 101_325.0,
            },
            super::CombustionKineticsConditions {
                hot_residence_time_s: 0.01,
            },
            &physics,
        ).expect("1800 K NO step");
        assert!(threshold_products.gas.nitric_oxide < original.gas.nitric_oxide,
            "NO-rich mixture above its 1800 K equilibrium should consume NO");

        products = original;
        apply_thermal_nox(
            &mut products,
            super::CombustionEquilibriumConditions {
                temperature_k: 2500.0,
                pressure_pa: 101_325.0,
            },
            super::CombustionKineticsConditions {
                hot_residence_time_s: 0.01,
            },
            &physics,
        ).expect("finite-residence NO step");
        assert!(products.gas.nitric_oxide > original.gas.nitric_oxide,
            "hot residence should form thermal NO");
        assert_eq!(products.gas.nitrogen_dioxide, original.gas.nitrogen_dioxide);
        let initial_nitrogen_atoms = 2.0 * original.gas.nitrogen
            + original.gas.nitric_oxide + original.gas.nitrogen_dioxide;
        let final_nitrogen_atoms = 2.0 * products.gas.nitrogen
            + products.gas.nitric_oxide + products.gas.nitrogen_dioxide;
        let initial_oxygen_atoms = 2.0 * original.gas.oxygen
            + original.gas.nitric_oxide + 2.0 * original.gas.nitrogen_dioxide;
        let final_oxygen_atoms = 2.0 * products.gas.oxygen
            + products.gas.nitric_oxide + 2.0 * products.gas.nitrogen_dioxide;
        assert!((initial_nitrogen_atoms - final_nitrogen_atoms).abs() < 1e-12);
        assert!((initial_oxygen_atoms - final_oxygen_atoms).abs() < 1e-12);
        assert!((products.oxygen_consumed_moles
            - (original.gas.oxygen - products.gas.oxygen)).abs() < 1e-12);
        assert!(products.chemical_heat_released_j < original.chemical_heat_released_j,
            "endothermic NO formation should consume chemical energy");
        assert!(products.mass_balance_error_kg.abs() < 1e-10);
        drop(physics);
        std::fs::remove_dir_all(staged).expect("remove temporary plugin directory");
    }
}
