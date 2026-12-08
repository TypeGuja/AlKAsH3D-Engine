# Chemical kinetics cell

`inertial_step_reaction` advances a single caller-specified irreversible
reaction in a uniform, fixed-volume cell. Species are stored in fixed arrays
of eight, with `species_count` selecting the active prefix. Amounts are mol,
molar masses kg/mol, volume m³, temperature K, activation energy J/mol,
reaction heat J/mol of reaction extent, and total cell heat capacity J/K.
Positive reaction heat warms the cell; negative values cool it. The units of
the rate coefficient depend on the sum of the reactant reaction orders. For a
closed, fixed-volume gas cell, a thermochemically consistent `reaction_heat`
represents released internal energy (−ΔU) per extent; the kernel does not derive
it from formation enthalpies or gas-phase species data.

The Fortran kernel uses mass-action kinetics and an Arrhenius temperature
factor, `k(T) = A exp(-Ea/(R T))`, bounded by available reactants and a 1 K
energy floor. `ReactionParams::rate_coefficient` is the pre-exponential factor
`A`, not the rate at a reference temperature. Concentrations are mol/m³ and
the extent rate is multiplied by cell volume, so `A` has units
`(mol/m³)^(1−n) s⁻¹` for total kinetic order `n` (for a first-order step, s⁻¹).
Parameters are not a built-in chemical mechanism. The wrapper rejects negative and nonfinite
inputs, nonpositive capacity/volume, and stoichiometry that fails molar-mass
balance. Rejection does not alter state or output. Each species' elemental
composition is not represented, so mass balance alone does not prove a
chemically valid equation. In Rust, prefer
`PhysicsPlugin::step_reaction_with_composition` for one reaction; it routes the
step through the network validator with one reaction and a complete element
table. Numerical substeps are at most 0.01 seconds and reactant-limited;
fast/stiff mechanisms can be inaccurate and require a
suitable stiff integrator and convergence testing.

`inertial_step_reaction_network` and `PhysicsPlugin::step_reaction_network`
add up to 16 irreversible reactions sharing one cell and up to eight species.
The caller supplies up to four element counts per species, laid out as
`atoms[species * 4 + element]`. Each reaction must conserve the supplied
elements as well as mass and use the same species, volume and heat capacity.
The caller must list every relevant element: omitted elements cannot be
checked. Entries outside the declared element/species ranges must be zero. A
species with an all-zero composition row is allowed only when it is unchanged
in every reaction, which supports inert carriers such as argon. The network
uses symmetric operator splitting with a maximum 0.01 s
step. This is not a stiff integrator and should be checked for convergence;
intermediate cell states use single precision.

By default, each network reaction uses its reactant stoichiometric
coefficients as its concentration orders. The adaptive API also has an
`..._with_orders` variant. In the engine, register the cell first, then call
`set_reactive_cell_kinetic_orders(body_id, rows)` with one eight-species row
per reaction. These empirical orders change only the rate law; reactant
consumption and element balance still use the stoichiometric coefficients.
This lets a calibrated global reaction use a fitted rate law without changing
its balanced equation. The rate coefficient's units depend on the sum of the
chosen orders. Older Inertial DLLs continue to work with the default orders;
custom orders require the updated DLL.

`inertial_step_reaction_network_adaptive` provides an alternative with
float64 internal work and step-doubling error estimates. The caller specifies
relative tolerance, absolute tolerances for mol and K, and a maximum number of
attempted substeps. The result reports accepted/rejected counts. A failed
solve leaves the cell and reaction outputs unchanged. A trial that exhausts a
reactant is refined instead of accepting two falsely matching clipped trials.
The error estimate also compares each reaction's extent and released heat, so
parallel or cyclic pathways cannot pass solely because their net species
changes cancel.
The public state remains float32. Local error control does not guarantee a
global error bound, and this explicit method is not a substitute for a stiff
implicit solver; some mechanisms will exceed the configured step limit.

An isolated first-order reaction step uses an analytical exponential solution
when its rate is constant during that step (zero activation energy or zero
reaction heat). This avoids artificial clipping and excessive refinement for
very fast reactions of that form. Endothermic steps are still limited by the
temperature floor. Coupled networks retain operator-splitting error, and this
shortcut does not make general nonlinear or temperature-dependent mechanisms
into a stiff solver.

The low-level path is `PhysicsPlugin::step_reaction_network_with_body_heat_transfer`.
For automatic scene updates, register a `ReactiveHeatCell` against a
`ThermalBody`; the engine advances it each frame and includes its exothermic
power in that body's optional FirstFires flame light. The cell is well-mixed;
the body's mass and specific heat and the gas-to-body conductance are supplied
by the caller. By default, species and oxygen are initialized in the cell. To
replenish oxygen from the surrounding air, set `oxygen_species_index` to the
O2 slot (molar mass 0.031998 kg/mol) and configure
`oxygen_supply_per_second` in kg/s at sea-level dry-air oxygen density. The
feed is scaled by local oxygen mass density. For custom profiles and fixed
ambient values, `ThermalBody::oxygen_mass_fraction` supplies the gas mixture's
oxygen mass fraction; the standard atmosphere provides it directly. This is a
caller-defined transport limit, not a calculated
diffusion or airflow rate. With `complete_combustion_reaction`, O2 is species
slot 1. For a finite scene-wide oxygen
budget, enable `uses_shared_oxygen` and set the engine's shared reservoir; its
allocation is shared fairly with thermal-body burners. Oxygen transferred into
a cell is removed from the shared reservoir immediately; unreacted O2 remains
in that cell for later steps. Standard-atmosphere cells scale their feed with
local oxygen density. Keep the same fuel out of the legacy `ThermalState::fuel_mass` burner,
or its heat would be counted twice. There are no automatic reverse
reactions. Within-cell spatial gradients are not resolved, and
the caller must provide calibrated mechanisms; this is not a validated physical
or engineering chemistry solver.

For a ventilated, atmosphere-fed cell, call
`set_reactive_cell_vent_species_mask(body_id, mask)` after registering it.
Set bits for every gas-phase species allowed to leave the cell, including its
O2 and N2 slots, plus Ar when configured; leave solid fuels and char unset.
The cell must use dynamic species heat capacity and atmospheric O2/N2 feed.
After reactions, each update
removes a well-mixed quantity of gas with the same total moles as the fresh-air
feed. If reactions leave fewer ventable gas moles than the inlet amount, the
outlet is limited to the available inventory. Gas leaves at cell temperature
and carries sensible enthalpy using `Cp = Cv + R`. This operator-split flow
prevents feed alone from accumulating gas indefinitely. It remains an ideal
constant-volume ventilation approximation: it does not solve pressure-driven
flow, buoyancy or a flame front. Reaction stoichiometry can still change total
gas moles because pressure is not solved. `ReactiveHeatCell::ideal_gas_pressure_pa`
reports the ideal-gas pressure for a caller-selected mask of gas species, using
the cell's current temperature, volume and mole amounts. Exclude condensed
fuels and solids from the mask. This diagnostic makes pressure rise visible,
but it does not change the fixed-volume model or add pressure-driven flow. A
zero mask disables the exhaust and restores closed-cell behavior. If the post-exhaust energy inversion fails,
the cell/body heat exchange for that reaction step is rolled back and the cell
is disabled; any already-fed shared oxygen remains in the disabled cell's
species inventory and stays removed from the shared reservoir.

To prescribe ventilation independently of the reaction demand, set
`oxygen_supply_per_second` to zero and call
`set_reactive_cell_air_flow(body_id, air_volume_flow_m3_s, mask)`. The volume
rate is measured at local ambient conditions; the engine derives incoming
O2/N2 molar flow from local air density, the atmosphere's O2 mass fraction,
and the configured N2/O2 mass ratio. To include argon, reserve an inert Ar
species slot, set `argon_species_index`, assign
`Nasa9Thermo::from_common_gas(Nasa9Gas::Argon)`, and set
`argon_to_oxygen_mass_ratio` to
`STANDARD_DRY_AIR_ARGON_TO_OXYGEN_MASS_RATIO`; include Ar in the exhaust mask.
The matching N2/O2 ratio constant is
`STANDARD_DRY_AIR_NITROGEN_TO_OXYGEN_MASS_RATIO`. These mass ratios derive
from [NOAA's dry-air volume composition](https://www.noaa.gov/jetstream/atmosphere)
(78.084% N2, 20.946% O2, 0.934% Ar).
Other trace gases and variable water vapour are omitted. This continues to
exchange gas while the fuel reaction is paused and uses the same species mask
for exhaust. Disable it with
`set_reactive_cell_air_flow(body_id, 0.0, 0)`.

After registering a reaction cell, configure an automatic liquid source with
`set_reactive_cell_liquid_vapor_source(body_id, Some(source))`. The source
selects a gas species slot and supplies an Antoine fit, surface area, gas-film
mass-transfer coefficient, molar mass, and latent heat. Each thermal update
then computes local vapour partial pressure, transfers mass before chemistry,
updates the cell temperature from sensible internal energy, adjusts the
parent `ThermalBody::fuel_mass` and collider mass, and balances the latent
energy against the body. This uses the body's bulk heat capacity for the
remaining material; a fuel-specific liquid heat capacity is not yet modeled.
Use an Antoine fit only within its tabulated temperature interval, and supply
a gas-film coefficient appropriate for the geometry and airflow. The model
does not infer that coefficient or create new species slots. The manual
`ReactiveHeatCell::step_liquid_vapor_exchange` method is also available; it
updates the cell and returns mass and vaporization enthalpy for callers that
manage their own liquid inventory. Its paired-body variant converts this to
the fixed-volume internal-energy phase change, `ΔU_vap = ΔH_vap - R T`, when
updating body temperature.

By default the source uses a linear gas-film concentration difference. For a
binary vapour/carrier-gas film, set
`stefan_carrier_molar_mass_kg_mol: Some(0.02896546)` for dry air. The engine
then uses local total pressure and applies the Spalding logarithmic driving
term to the mass fractions. A standard-atmosphere sample supplies pressure
directly; density-only custom profiles infer it from the ideal-gas equation
using the configured carrier molar mass. The supplied `mass_transfer_coefficient_m_s`
still comes from the caller or the spherical Ranz–Marshall estimate. The
carrier mass is the non-vapour gas mixture's mean molar mass; this option is
not a multicomponent diffusion solver. The correction rejects states where
Antoine saturation pressure reaches the total pressure, because boiling is
not modeled. `None` keeps the legacy dilute-film calculation; the engine also
stops that path at the same boiling boundary. NASA's droplet
equations describe the Spalding mass-transfer correction:
[NASA CR 1994-14072](https://ntrs.nasa.gov/api/citations/19940014072/downloads/19940014072.pdf).

For a spherical droplet or particle in a gas stream, Rust provides
`ranz_marshall_sphere_mass_transfer(...)`. Give it relative speed, diameter,
gas density, dynamic viscosity, and binary diffusivity; it returns Re, Sc, Sh,
and `k_m = Sh D_AB / d`. To update this estimate automatically, set
`ReactiveCellLiquidVaporSource::spherical_gas_film_model` to
`Some(SphericalGasFilmModel { diameter_m, dynamic_viscosity_pa_s,
binary_diffusivity_m2_s, reference_temperature_k, reference_pressure_pa,
mass_accommodation_coefficient })`.
The engine then recomputes `k_m` each update from the linked body's air-relative
speed and sampled air density. It adjusts viscosity with Sutherland's air law
and diffusivity approximately with `T^1.5/P`, then applies a Fuchs–Sutugin
transition correction using vapour molar mass and the configured mass
accommodation coefficient. This coefficient is the probability that a
molecule striking the liquid surface enters it; the water preset assumes an
ideal interface with value 1.0. Use measured data for other liquids when
available. Reference inputs should match the
gas pair at the stated reference conditions. These are dilute-gas air
approximations. This geometry-specific empirical correlation is not a model
for a flat liquid pool or arbitrary surface. The Sherwood and gas-diffusion
relations are documented in the [NASA Lewis report](https://ntrs.nasa.gov/api/citations/19840021806/downloads/19840021806.pdf); the air-viscosity law appears in [NACA Report 1135](https://www.nasa.gov/wp-content/uploads/2023/03/equations-tables-charts-compressibleflow-report-1135.pdf).

For a water droplet in air, use
`SphericalGasFilmModel::water_vapor_in_air(diameter_m, reference_temperature_k,
reference_pressure_pa)`. It derives reference air viscosity from Sutherland's
law and water-air binary diffusivity from the NASA Lewis correlation, then the
engine adjusts them for the live film temperature and pressure. This preset is
specific to water vapor in air and assumes mass accommodation 1.0 by default.
Set a measured value with
`.with_mass_accommodation_coefficient(alpha)` when constructing the preset.
For another gas pair, provide measured or
validated reference properties with the struct fields above.

Set `derive_latent_heat_from_antoine: true` to derive latent heat at the live
surface temperature from the Antoine pressure slope using the ideal-vapour
Clausius–Clapeyron relation. This follows the configured pressure fit and
neglects liquid molar volume. The default `false` keeps the configured
constant latent heat. For combustion with a `*_for_vapor` reaction builder,
keep the constant mode and use the same latent heat in both places; the
reaction builder's phase correction is a reference-temperature value.

For pure ethanol, Rust provides
`AntoineMassTransferParams::ethanol(surface_area_m2, k_m, latent_heat_j_kg)`.
It uses the NIST Antoine fit from 273.0 to 351.70 K and converts the published
bar pressure coefficients to Pa. The caller still chooses `k_m`; the provided
latent heat is used in constant mode. This fit is for pure ethanol and is not
a gasoline mixture model. Coefficients are from the [NIST Chemistry WebBook
ethanol entry](https://webbook.nist.gov/cgi/cbook.cgi?ID=C64175&Type=ANTOINE).
For liquid water, `AntoineMassTransferParams::water(...)` provides the NIST
fit over 255.9–373.0 K. It is suitable for water-vapour exchange, including
wood-moisture scenarios; it does not model dissolved water or humidity effects
on a fuel's vapor pressure. The same area, film-coefficient, and latent-heat
inputs are required. See the [NIST water fit](https://webbook.nist.gov/cgi/cbook.cgi?Mask=E&Source=1964BRI/ALD279-286).

```rust
engine.set_reactive_cell_liquid_vapor_source(
    body_id,
    Some(ReactiveCellLiquidVaporSource {
        species_index: fuel_vapour_slot,
        params: AntoineMassTransferParams {
            a: antoine_a_pa,
            b: antoine_b_k,
            c_k: antoine_c_k,
            minimum_k: fit_minimum_k,
            maximum_k: fit_maximum_k,
            molar_mass_kg_mol: fuel_molar_mass,
            surface_area_m2: liquid_surface_area,
            mass_transfer_coefficient_m_s: gas_film_coefficient,
            latent_heat_j_kg: vaporization_heat,
        },
        spherical_gas_film_model: None,
        // Some(0.02896546) enables binary vapour-in-air Stefan correction.
        stefan_carrier_molar_mass_kg_mol: None,
        derive_latent_heat_from_antoine: false,
    }),
)?;
```

`last_vapor_transfer` on the cell exposes the previous accepted transfer for
inspection. In spherical mode, `last_mass_transfer_estimate` exposes the most
recent Re, Sc, Sh, corrected `k_m`, Knudsen number, and transition factor used
by the source. Keep the same liquid fuel out
of any separate burner or reaction inventory so its mass and heat are not
counted twice.
For `dry_wood_pyrolysis_network`, whose slots are `[wood, volatiles, O2, CO,
CO2, H2O, char, N2]`, use `0b10111110` to vent all listed gas species while
retaining the solid wood and char.

With `dynamic_species_heat_capacity` enabled, `species_molar_heat_capacity_j_per_mol_k`
supplies constant-volume molar heat capacities (`Cv`) and
`ReactionParams::heat_capacity` is fixed wall/hardware capacity. Optional
`species_thermo_nasa9` entries override those constants with NASA Glenn
temperature-dependent species data. This updates mixture energy, reaction
heat, oxygen/nitrogen feed, exhaust enthalpy and cell-to-cell heat transfer
from the same species thermochemistry. The table must cover 298.15 K and the
cell's operating range; temperatures outside its fitted range reject that
step. Condensed pseudo-species can keep using a constant `Cv`. These remain
ideal-gas, fixed-volume cell models and do not calculate equilibrium or
pressure-driven flow by default. The optional NASA9 reversible gas-network
helper below derives ideal-gas equilibrium for elementary mass-action reactions.
NASA coefficient rows are `[a1..a7, b1, b2]` for each
low/high temperature interval; use data for the same species and temperature
range as the reaction mechanism.

The engine includes NASA Glenn profiles for common combustion gases and
intermediates: molecular H2, CH4, O2, N2, Ar, CO, CO2, H2O, atomic H/O, OH,
CH3, HCO, HO2, H2O2, NO and NO2. These additional hydrocarbon and peroxide
radicals support balanced global or elementary reaction networks for fuel
oxidation; the profiles provide thermodynamics, not reaction rates. They cover
200–6000 K with a 1000 K interval split. Assign a
profile to each matching gas slot; leave condensed fuels on their constant
`Cv` values:

```rust
cell.dynamic_species_heat_capacity = true;
cell.species_thermo_nasa9[oxygen_slot] =
    Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Oxygen));
cell.species_thermo_nasa9[nitrogen_slot] =
    Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Nitrogen));
cell.species_thermo_nasa9[water_slot] =
    Some(Nasa9Thermo::from_common_gas(Nasa9Gas::WaterVapor));
cell.argon_species_index = Some(argon_slot);
cell.argon_to_oxygen_mass_ratio = STANDARD_DRY_AIR_ARGON_TO_OXYGEN_MASS_RATIO;
cell.species_thermo_nasa9[argon_slot] =
    Some(Nasa9Thermo::from_common_gas(Nasa9Gas::Argon));
```

These profiles supply thermodynamic properties only. Radical reactions still
need a chemically balanced mechanism and calibrated kinetic rates. Custom
`Nasa9Thermo::new` profiles are checked for positive `Cv` at 129 samples per
interval and for a continuous midpoint join: the Cp jump must stay below 5%
and the enthalpy jump below 100 J/mol. This prevents a temperature crossing
the interval boundary from creating a numerical heat or energy step.

The bundled gas profiles come from NASA Glenn's [ThermoBuild database](https://cearun.grc.nasa.gov/ThermoBuild/) and
NASA/TP-2002-211556; coefficients are in its nine-constant format, with the
unused zero column in ThermoBuild's fixed-width output omitted. The newly added
CH3, HCO, HO2, and H2O2 rows are transcribed from Appendix D of the NASA report.

The NASA Glenn CEA nine-coefficient fits and thermodynamic functions are
documented in [NASA/TP-2002-211556](https://ntrs.nasa.gov/citations/20020085330).
The source data are available through [NASA Glenn ThermoBuild](https://cearun.grc.nasa.gov/ThermoBuild/).

For example, complete methane oxidation can be represented with species
`[CH4, O2, CO2, H2O]`, reactants `[1, 2, 0, 0]`, products `[0, 0, 1, 2]`,
molar masses `[0.016043, 0.031998, 0.044009, 0.018015] kg/mol`, and elemental
counts `C=[1,0,1,0]`, `H=[4,0,0,2]`, `O=[0,2,2,1]`. Use a reaction heat near
`802 kJ/mol` for water vapour (lower heating value); the value is about
`890 kJ/mol` if product water is liquid. The global rate coefficient and
activation energy must be calibrated for the intended conditions. This single
reaction is a stoichiometric example, not a flame mechanism; it omits radicals,
intermediate products, transport, ignition physics and heat loss.

For reactions made entirely of gaseous species with NASA profiles, use
`nasa9_gas_reaction_heat(species_count, profiles, reactants, products)` to
derive the fixed-volume `reaction_heat` (`-ΔU`) at 298.15 K from the standard
formation enthalpies. It rejects any participating gas without a profile.
It does not verify elemental or mass balance; register the network with its
element table for those checks. Condensed fuels still need a thermochemical
reference for their solid or liquid phase.

`nasa9_gas_reaction` is the convenience builder for the bundled gases. It
returns both a `ReactionParams` and matching C/H/O/N composition, and rejects
unbalanced mass or atoms before registration:

```rust
let species = [
    Some(Nasa9Gas::Methane),
    Some(Nasa9Gas::Oxygen),
    Some(Nasa9Gas::CarbonDioxide),
    Some(Nasa9Gas::WaterVapor),
    None, None, None, None,
];
let reactants = [1.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
let products = [0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 0.0, 0.0];
let (reaction, composition) = nasa9_gas_reaction(
    &species, reactants, products, volume_m3, rate, activation_energy_j_per_mol,
    wall_heat_capacity_j_per_k,
)?;
```

The returned methane reaction heat is about 802.6 kJ/mol at 298.15 K. The rate
coefficient still needs calibration; this builder checks stoichiometry and
thermochemistry, not reaction kinetics.

`nasa9_gas_log_equilibrium_kp(T, species_count, profiles, reactants,
products)` returns `ln(Kp) = -ΔG°/(R T)` for the ideal-gas standard state. It
keeps very large or small equilibrium constants representable in log form.
This supplies equilibrium thermodynamics for reversible-rate logic. The
engine-level `step_nasa9_reversible_gas_network` helper below derives paired
forward and reverse channels around the existing adaptive reaction solver.

For a reversible elementary gas reaction, `nasa9_gas_reverse_rate_coefficient`
combines that equilibrium constant with a forward Arrhenius law and converts
`Kp` to concentration form using the NASA Glenn 1 bar gas standard state. It
returns the instantaneous reverse coefficient `k_r(T)`. Its pressure
constant is exposed as `NASA9_GAS_STANDARD_PRESSURE_PA` by the engine API.
The forward and reverse mass-action orders must match their stoichiometric
coefficients. This does not apply to fitted global rates, third-body/falloff reactions, or
nonideal gases. The coefficient depends on temperature; the actual reverse
rate also depends on the current product concentrations in the mass-action
law. In a fixed-volume ideal-gas cell, those concentrations already capture
the effect of composition and pressure. Do not multiply the rate by total
pressure a second time. Fugacity corrections for nonideal mixtures are not
implemented.

`step_nasa9_reversible_gas_network` automates this for up to eight input
directions (sixteen paired solver channels). It refreshes the forward
Arrhenius rate, equilibrium-derived reverse rate, and NASA9 reaction heat at
the current cell temperature every 0.01 s or less, then advances each slice
with Inertial's adaptive solver. It checks the reference heat against the
provided NASA9 profiles, treats `ReactionParams::heat_capacity` as the fixed
wall/hardware capacity, adds the current gas-mixture `Cv`, and solves the
post-reaction temperature from the sensible-energy balance. Returned outputs
alternate forward and reverse for each input reaction. State changes are
committed only if every slice succeeds. Use a short simulation timestep and
provide NASA9 profiles for all active gas slots; the energy solve rejects
temperatures outside their overlapping fitted range. The method assumes ideal
gases and elementary stoichiometric mass-action kinetics. The caller still has
to calibrate the forward rate constants.

For mechanism data using the modified Arrhenius law
`k(T) = A * T^b * exp(-Ea / (R*T))`, use
`step_nasa9_reversible_gas_network_with_rate_models` and supply one
`Nasa9ReactionRateModel` per direction. `temperature_exponent` is `b`; the
reaction's `ReactionParams::rate_coefficient` and `activation_energy` remain
`A` and `Ea`. In a falloff row, the low-pressure parameters have their own
`low_pressure_temperature_exponent`, while the reaction parameters specify the
high-pressure limit. The units of `A` include `K^-b` and depend on the total
concentration order, including the extra collider order for third-body
reactions. Existing helpers use `b = 0`.

For low-pressure third-body reactions, use
`step_nasa9_reversible_gas_network_with_third_body_efficiencies` and provide
one optional eight-species efficiency row per forward reaction. `None` means
elementary kinetics; `Some([..])` multiplies both forward and reverse rates by
`[M] = sum(efficiency[i] * concentration[i])`. Set efficiencies to zero for
species that do not act as colliders. The pre-exponential factor then has units
for one extra concentration order. This implements the simple three-body limit
without pressure saturation. Pressure-dependent multi-path rates and
temperature-dependent efficiencies still need a richer mechanism. The reverse
rate uses the same collider factor, so the equilibrium constant remains unchanged.

For reactions that approach a high-pressure rate limit, use
`step_nasa9_reversible_gas_network_with_lindemann_falloff`. Put the high-
pressure Arrhenius parameters in `ReactionParams`; provide one optional
`Nasa9LindemannFalloff` per reaction for its low-pressure limit and collider
efficiencies. Exactly one broadening model may be supplied: `troe` or `sri`.
Without either, `F = 1` (Lindemann). The effective rate is
`k = kinf(T) * Pr / (1 + Pr) * F`, where `Pr = k0(T)[M] / kinf(T)`. The reverse
rate is derived from that same effective forward coefficient. Chemically
activated reactions and multi-path pressure-dependent mechanisms are not
included. Calibrate both pressure limits, broadening parameters and
collider efficiencies for the reaction of interest.

`nasa9_gas_reaction_heat_at_temperature` adjusts a reaction's reference
`-ΔU` using NASA9 sensible internal energies. The reversible network helper
applies this same heat with opposite signs to its paired directions.

The fuel-reaction helpers convert lower heating values to fixed-volume internal
energy using the ideal-gas mole change at 298.15 K. Hydrogen, methane, and
propane fuels are treated as gas-phase reactants. Ethanol, gasoline, dry wood,
and carbon use condensed-phase fuel enthalpy in the base builders; their
formulas remain effective pseudo-species in the rate law. The optional
`ReactiveCellLiquidVaporSource` models liquid-to-gas transfer with a caller
supplied film coefficient and latent heat. When the reaction consumes the
generated ethanol or gasoline vapor, use a corresponding `*_for_vapor` builder
and pass the same molar vaporization enthalpy. These builders correct all
fuel-consuming channels for the gas-phase fuel reference and fixed-volume
gas-mole change. Convert source latent heat in J/kg to J/mol by multiplying it
by the fuel molar mass in kg/mol. Dry wood and carbon are not accepted by these
vapor-specific reaction builders.

The engine plugin exposes `complete_combustion_reaction(FuelKind, volume,
heat_capacity, rate_coefficient, activation_energy)` for these balanced global
reactions. It returns both `ReactionParams` and the matching C/H/O atom table,
so the normal element and mass checks can run. Gasoline uses an octane
approximation and dry wood uses a pseudo-formula; their elemental ratios vary
by real fuel batch. The shared `FuelKind` formula now supplies both these
reaction builders and the lumped thermal burner; its oxygen demand is derived
from the same stoichiometry and molar masses used to build the reaction. The
helper deliberately does not choose kinetic constants.

For liquid ethanol/gasoline vapor, use
`complete_combustion_reaction_for_vapor` or the matching
`fuel_oxidation_channels_for_vapor` / `fuel_oxidation_channels_with_soot_for_vapor`
helper. The vaporization enthalpy must match the liquid-vapor source setting;
otherwise the coupled energy balance will not match the chosen phase-change
model.

`fuel_oxidation_channels` returns balanced fuel-to-CO2 and fuel-to-CO pathways
plus CO-to-CO2 afterburning where the fuel contains carbon. Its species order
is `[fuel, O2, CO, CO2, H2O]`, so atmospheric oxygen is slot 1. The two fuel
pathways compete for fuel and oxygen using separate caller-calibrated rates;
CO afterburning uses a third rate. The CO pathway releases the complete-fuel
LHV less about 283 kJ per mole of CO retained. This difference follows from
the standard gas-phase formation enthalpies of [CO](https://webbook.nist.gov/cgi/cbook.cgi?ID=C630080&Mask=1)
and [CO2](https://webbook.nist.gov/cgi/cbook.cgi?ID=C124389&Mask=1) in the NIST
Chemistry WebBook. This is
still a global lumped mechanism: it does not predict pathway rates, equilibrium,
radicals, soot or flame propagation without calibrated parameters and added
species/reactions.

`fuel_oxidation_channels_with_soot` adds a user-selected carbon fraction to a
soot species and a soot-to-CO2 oxidation channel. Its species order is
`[fuel, O2, CO, CO2, H2O, soot]`. The requested soot fraction is a fraction of
fuel carbon; it is a scenario input, not a prediction from local oxygen or
temperature. CO and soot compete with complete oxidation for fuel and oxygen.
The CO and soot oxidation reactions can consume those products later when
oxygen is available. Soot-path heat is derived from the configured fuel LHV
and standard formation enthalpies for CO, CO2 and water vapour; the reaction
can be endothermic for some pseudo-fuel formulas and soot fractions. These
species are chemical bookkeeping only: a renderer must use the soot amount
separately to draw smoke or deposits. Standard enthalpies are from the [NIST
Chemistry WebBook CO](https://webbook.nist.gov/cgi/cbook.cgi?ID=C630080&Mask=1),
[CO2](https://webbook.nist.gov/cgi/cbook.cgi?ID=C124389&Mask=1), and
[water-vapour](https://webbook.nist.gov/cgi/cbook.cgi?ID=C7732185&Mask=1)
entries. The fuel formulas and LHVs remain the existing pure-fuel or pseudo-fuel
approximations, and all four rates still require calibration.

`wood_pyrolysis_network(params, moisture_mass_fraction)` builds a
five-reaction, eight-species network using the dry-wood pseudo-formula
`CH1.44O0.66`. The existing `dry_wood_pyrolysis_network(params)` call remains
available and uses zero moisture. The species order is
`[solid wood, volatile mix, O2, CO, CO2, H2O, char, N2]`, so atmospheric oxygen
feed targets slot 2 and inert nitrogen is slot 7. Set the cell's
`nitrogen_species_index` to `Some(7)` and its
`nitrogen_to_oxygen_mass_ratio` to the measured dry-air mass ratio (about
`0.7552 / 0.2314 = 3.26`). This eight-slot mechanism has no free slot for Ar.
With dynamic
species heat capacity, include the N2 molar Cv (about 20.8 J/(mol K)); even in
fixed-capacity mode, the feed uses this value to account for incoming nitrogen
sensible energy. Shared pure-O2 reservoirs do not co-feed nitrogen. This
air-carrier option lets inert gas contribute to the cell's thermal capacity
instead of treating replenished oxygen as the whole atmosphere. The first
reaction converts the solid pseudo-wood into a gas-phase volatile mix, solid
char, and its moisture as water vapour. The next two reactions oxidize the
volatiles completely or to CO, followed by CO and char oxidation.

For an open, ventilated wood cell, set `oxygen_species_index = Some(2)`,
`nitrogen_species_index = Some(7)`, enable dynamic species heat capacity, and
leave `oxygen_supply_per_second` at zero. Then configure the ambient air flow
and the outlet species:

```rust
engine.set_reactive_cell_air_flow(body_id, 0.01, 0b1011_1110)?;
```

For this species order, the mask vents volatile mix, O2, CO, CO2, H2O and N2,
while retaining solid wood and char. `0.01 m³/s` is only an example flow rate;
choose a measured or scene-calibrated ventilation rate. The engine samples the
body's local air density, temperature and oxygen fraction, feeds O2/N2, then
removes a well-mixed gas quantity with its sensible enthalpy. This ideal-cell
flow does not calculate a fan curve, pressure drop or room-scale circulation.
`moisture_mass_fraction` is water mass divided by total wet-wood mass (wet
basis, 0–0.9). `char_carbon_fraction` remains a fraction of the dry wood's
carbon retained as char. `pyrolysis_enthalpy_j_per_mol` is the endothermic
decomposition enthalpy per mole of dry pseudo-wood at 298.15 K; the model adds
the water-vaporization penalty from liquid-water and water-vapour formation
enthalpies (about 44.0 kJ/mol H2O) to that first reaction. [NIST lists the
liquid-water formation enthalpy](https://webbook.nist.gov/cgi/cbook.cgi?ID=C7732185&Mask=F);
the vapour value is in its [gas-phase data](https://webbook.nist.gov/cgi/cbook.cgi?ID=C7732185&Mask=1).
The parent dry-wood LHV is 15 MJ/kg dry wood; the volatile formation enthalpy
is derived so dry decomposition, volatile oxidation and char oxidation
conserve that energy at the reference temperature. The added moisture energy
then reduces the net heat available to warm the cell. For dynamic species heat
capacity, set the wood-slot molar `Cv` to include both dry wood and liquid
water. The lumped model releases the moisture when decomposition starts; it
does not resolve a separate boiling plateau, surface drying front, or moisture
transport inside the wood. As in other global mechanisms, the pseudo-species
is not a measured volatile blend, and all five rates and the char fraction
need calibration for the intended wood and conditions. Use one model for the
solid fuel inventory; do not also burn the same wood through
`ThermalState::fuel_mass`.

Wood moisture measurements are also commonly reported on a dry basis as kg of
water per kg of oven-dry wood. Convert that value before passing it to the
network: `wood_moisture_wet_basis_from_dry_basis(0.20)` returns about `0.167`,
meaning 16.7% of the wet sample mass is water. The helper accepts up to
9 kg/kg dry basis, corresponding to the network's 0.9 wet-basis limit.

The pyrolysis rate uses the generic concentration-based reaction law for the
solid-fuel slot. Its default order is one, so its pre-exponential factor is in
s⁻¹ and can be compared to first-order thermogravimetric fits when the sample
and heating conditions match. This is an empirical lumped conversion rate, not a surface
reaction or a transport-limited particle model. The network tracks chemical
species and energy only; char does not automatically alter a mesh, and the
volatile pseudo-species does not generate visible smoke without a separate
rendering effect.

Published values are strongly tied to the specimen and heating program. For
example, a study of 150 μm beech-wood powder heated at 1000 K/min reported a
one-step fit with `E = 141.2 ± 15.8 kJ/mol` and `ln(A / s⁻¹) = 22.2 ± 2.9`;
measured final char yield varied from 37% to 11% across final temperatures of
573–708 K. Those values are useful calibration references for that experiment,
not defaults for logs or arbitrary wood. The current network has one fixed char
carbon fraction, so it cannot reproduce the measured temperature-dependent
yield without replacing the single pyrolysis step with competing pathways.
The paper reports char yield by mass, while `char_carbon_fraction` is a carbon
atom fraction. Convert a measured mass yield with
`dry_wood_char_carbon_fraction_from_mass_yield` before configuring the network;
the helper assumes the char is pure carbon and uses the pseudo-wood formula.
Reference: Di Blasi and Branca, [“Kinetics of Primary Product Formation from
Wood Pyrolysis”](https://doi.org/10.1021/ie000997e), *Industrial & Engineering
Chemistry Research* 40 (2001), 5547–5556.

Two registered reactive cells can exchange species and heat through an explicit
`ReactiveCellLink`; the caller chooses which adjacent cells to connect.
`species_conductance_m3_s[i]` is an effective `D_i*A/L` in m³/s for species
slot `i`; zero disables diffusion for that species. Each species conserves its
amount while diffusing toward equal concentrations. The link's
`heat_conductance` is W/K and exchanges lumped sensible heat conservatively.
`ReactiveCellLink::through_porous_medium` derives the species conductance from
gas diffusivity, open area, path length, porosity, and tortuosity. Adding
`with_darcy_flow` enables pressure-driven bulk motion through the same path
using permeability and gas viscosity. Darcy transfer carries the donor mixture
and sensible energy together; a per-step cap prevents transfer past pressure
equalization for the cells' current volumes and temperatures. Temperature
changes during that transfer are still a short-step approximation, not a
compressible pore-flow solver.
For smaller pores, `through_porous_medium_with_knudsen` combines molecular and
wall-collision diffusivities using Bosanquet resistances, then applies
porosity/tortuosity. It uses one mean cylindrical pore radius and a supplied
reference temperature, so it does not resolve pore-size distributions or the
coupled multicomponent dusty-gas equations. Background: [Knudsen transport in
porous media](https://www.osti.gov/servlets/purl/1113858) and [Bosanquet model
assessment](https://link.springer.com/article/10.1007/s10450-021-00314-y).
The engine's tailpipe-to-cell route transfers each exhaust species that the
destination cell declares. C/H/O/N species are matched against their elemental
rows. Additional gases such as Ar, SO2, and halides can be declared as passive
carriers with a zero elemental row only when every cell reaction leaves that
species unchanged; they still contribute moles, pressure, sensible heat, and
diffusion/Darcy transport. Species not declared in the cell remain in the
world exhaust plume. A cell still has an eight-species limit.
For species transport, configure positive `species_molar_heat_capacity_j_per_mol_k`
values on both cells; the link then carries sensible energy relative to
298.15 K along with the diffusing moles. Use molar Cv for gaseous species in
the fixed-volume model, and condensed-phase molar heat capacity for pseudo-fuel
species representing solids or liquids. Incoming atmospheric O2 uses the same heat-capacity value
and the local air temperature. By default, each cell keeps the configured
`ReactionParams::heat_capacity` fixed. Set
`ReactiveHeatCell::dynamic_species_heat_capacity` to include
`sum(n_i * Cv_i)` in the cell's capacity; in that mode the reaction parameter's
capacity is the fixed wall/hardware contribution (zero is allowed if the gas
mixture supplies positive capacity). Total capacity is recalculated
every 0.01 s, and the temperature is corrected for composition changes while
conserving sensible energy plus reaction heat. The reaction heat is also
adjusted with temperature using the configured species Cv values:
`Q(T) = Q(298.15 K) - ΔCv * (T - 298.15 K)`. Capacity and reaction heat are
constant within an individual reaction slice, so very fast changes still use a
short-step approximation. The model does not
distinguish each species' diffusion coefficient. Cells must use
the same species order, elemental table and oxygen source. These links do not
calculate bulk airflow or resolve a flame front.

In the default fixed-capacity mode, `ReactionParams::heat_capacity` is the
entire stored thermal node. Per-species sensible energy is not retained in the
cell inventory; the temperature-corrected reaction heat is applied directly
to that node. Enable `dynamic_species_heat_capacity` when gas or condensed
species' changing inventories must contribute their own sensible-energy
storage.

The separate lumped thermal-body kernel solves convection and Stefan-Boltzmann
radiation together with each short-step energy balance using a bracketed,
double-precision implicit temperature solve. This improves stability at high
temperatures, but assumes uniform body temperature and does not model surface
layers or gas flow.

References: [Cantera reaction-rate model](https://testing.cantera.org/stable/reference/kinetics/reaction-rates.html)
and [NASA discussion of mass-based one-step combustion models](https://www1.grc.nasa.gov/wp-content/uploads/SRD-BRE-20130606-with-appendices.pdf).

## Finite-residence engine-out thermal NO

`inertial_step_thermal_nox` is a separate reduced model for lean hot engine
products. Rust supplies the cylinder-product inventory, NASA9 equilibrium
constant for `O2 <=> 2 O`, pressure, temperature, and hot residence time. The
Fortran kernel integrates the extended Zeldovich reactions with a bounded
midpoint method. Atomic oxygen follows dissociation equilibrium; atomic
nitrogen uses a quasi-steady approximation. The kernel conserves nitrogen and
oxygen atoms and returns the NO inventory after the selected residence time.

The demo estimates residence time as 40 crank-angle degrees divided by engine
speed. This is a tunable example assumption, not a measured engine calibration.
The reduced path represents engine-out NO: it omits rich prompt-NO chemistry,
spatial gradients, and conversion between NO and NO2 while exhaust cools.
Use the full equilibrium model only for equilibrium comparisons; an engine's
actual NO depends strongly on temperature history and residence time, so this
compact path is not an emissions certification model. The reaction mechanism
and its temperature dependence follow the extended-Zeldovich rate set
summarized in [OSTI combustion kinetics notes](https://www.osti.gov/servlets/purl/883088).
