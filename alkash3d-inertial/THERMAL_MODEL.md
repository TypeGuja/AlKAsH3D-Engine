# Thermal environment model

`inertial_step_thermal` advances one object's lumped temperature, fuel mass,
and ignition state. It exports a C ABI; the simulation lives in Fortran.
The caller owns all structures and calls it on each simulation step.

Inputs use SI units: drag reference area m², density kg/m³, relative velocity m/s, heat
capacity J/(kg K), heat transfer W/(m² K), temperatures K, fuel burn rate
kg/s, combustion energy J/kg, and oxygen-per-fuel kg/kg. The heating
coefficient is the fraction of aerodynamic drag power deposited in the object.
Drag and emissivity are dimensionless. Mass and fuel mass are in kg.

`ThermalParams::area` is the projected reference area used for aerodynamic
drag. `ThermalBody::thermal_surface_area_m2` is the total exposed area used
for convection and thermal radiation; if omitted, it defaults to the drag
area for old scenes. For a sphere, surface area is four times its projected
drag area. Set both from the object's actual shape when thermal losses or
radiative links matter.

`ThermalBody::forced_convection_diameter_m` enables size-based convection
estimates. Set it to an equivalent cylinder diameter in metres. Natural
convection uses the Churchill–Chu horizontal-cylinder correlation; forced
cross-flow uses Nakai–Okazaki for `Re·Pr ≤ 0.2` and Churchill–Bernstein above
that threshold. In the low-Péclet branch, `Nu = 1 / (0.8237 - ln(sqrt(Re·Pr)))`;
at exactly zero flow the forced contribution is zero. Both use dry-air
properties at the film temperature. The
optional `AlkashEngine::set_thermal_convection_axis_local` setting defines
the cylinder's long axis in body-local coordinates; the engine rotates it by
the rigid-body orientation and removes the along-axis component of relative
airflow before evaluating forced cross-flow. If unset, the full relative
speed is used for compatibility. Natural convection still uses the
horizontal-cylinder correlation and does not infer axis-to-gravity angle.
configured `ThermalParams::heat_transfer` is kept as a lower
bound on natural convection, rather than added a second time. Omit the diameter
to keep the configured coefficient unchanged. The model assumes an equivalent
horizontal cylinder and does not infer orientation or solve airflow around
geometry, boundary layers, turbulence, or compressibility. With a diameter,
the continuum estimate is limited by a Kennard free-molecular gas-surface
coefficient as pressure falls. `ThermalBody::gas_surface_accommodation` is the
dimensionless 0–1 accommodation factor; 1 assumes full energy accommodation,
while actual values depend on the gas and surface material/finish. The
transition is a lumped resistance interpolation, not a rarefied-flow solver.
Air heat capacity is temperature-dependent: the engine evaluates NASA9 ideal-gas
fits for nitrogen, oxygen and argon using their dry-air mole fractions, then
converts the mixture molar heat capacity to a mass basis. Thermal conductivity
uses `k = μ cp / Pr`, Sutherland viscosity and a constant `Pr = 0.71`. The
NASA9 property evaluation is limited to 200–2000 K; colder film temperatures
use the 200 K heat capacity, while the viscosity and convection correlations
still use the clamped film temperature. This is a dry-air property estimate,
not a humid combustion-product mixture model.
The horizontal-cylinder correlation retains its low-Rayleigh asymptote
`Nu = 0.36`; the engine does not impose an extra `Nu >= 1` floor. The
correlation smooths across laminar and turbulent regimes, but it estimates a
shape-averaged coefficient and does not resolve the actual transition or the
local flow field.
The standard atmosphere supplies local pressure and, where continuum sound
speed is defined, the mixture heat-capacity ratio; above the exobase this
limit assumes monatomic neutral gas. Custom and fixed atmospheres use dry-air
pressure and heat-capacity assumptions.
The natural-convection correlation follows [Churchill and Chu (1975)](https://doi.org/10.1016/0017-9310(75)90222-7); the low-Péclet forced-flow limit follows [Nakai and Okazaki (1975)](https://doi.org/10.1016/0017-9310(75)90028-9), with the Churchill–Bernstein condition cross-checked against the [original range discussion](https://doi.org/10.1115/1.3450685) and [heat-transfer textbook derivation](https://bpb-us-e1.wpmucdn.com/sites.mit.edu/dist/6/1810/files/2024/04/AHTTv600.pdf#page=405). The rarefied limit follows the [NASA Kennard residual-gas relation](https://ntrs.nasa.gov/api/citations/19680014241/downloads/19680014241.pdf).

`ThermalBody::combustion_activation_energy_j_per_mol` optionally makes the
lumped fuel-consumption rate temperature-dependent. The configured
`ThermalParams::burn_rate` is the effective rate at the ignition temperature;
above or below it, the engine applies the Arrhenius ratio
`exp(Ea/R * (1/T_ignition - 1/T))`. Fuel inventory, oxygen supply, and the
configured maximum rate still cap consumption. The version 5 thermal export
recalculates this rate from the live material temperature in each 10 ms kernel
substep, reducing frame-rate dependence. Older exports remain available and
use their previous frame-level approximation. This provides a calibrated
temperature response, not a substitute for species-resolved reaction kinetics;
leave the option unset when the rate is already supplied by a reactive cell.

`oxygen_available` is the mass of oxygen made available to this object for
this call, not a global concentration or an automatically replenished source.
When several bodies share a finite atmosphere, the caller must allocate this
budget and subtract `oxygen_consumed` after each call. `oxygen_consumed` and
`fuel_consumed` are masses for the whole step. Force is in N, heating,
combustion and heat loss are in W. `heat_loss` is signed, so a hotter ambient
can transfer heat into the body. Return 0 means the call was rejected.

This lumped burner tracks fuel and oxygen consumption and releases the
configured lower heating value. It does not create or retain CO2, H2O, CO,
soot, or other product species; consumed fuel leaves the thermal body's mass,
while oxygen is only debited from the caller's budget. Treat the products as
untracked exhaust in an open-scene approximation. For species inventories,
element balances, CO afterburning, soot, or a finite well-mixed gas volume, use
the Rust `ReactiveHeatCell` reaction-network path and configure its balanced
reactions instead of burning the same fuel through both models.

`inertial_step_thermal_body_v3` and
`PhysicsPlugin::step_thermal_body_with_radiative_ambient` accept a separate
radiative-background temperature and total thermal surface area. Convection
uses air temperature; gray-body radiation uses radiative temperature. The
surface area is separate from projected drag area. Older exports keep their
original ABI and use drag area for both roles, with air temperature for both
thermal terms.

The engine defaults radiative background to air temperature. The built-in
standard-atmosphere mode uses 2.725 K when it reaches its zero-density vacuum
boundary. For an outdoor body exposed to a clear night sky, use
`AlkashEngine::set_thermal_radiative_background_temperature(body_id, Some(T))`
with an effective sky temperature; for a room, use the effective temperature
of the walls and other surfaces in view. This is a single hemispherical
effective temperature, not a sky-view-factor or surface-by-surface radiation
solver. Pass `None` to restore the default.

This is a deliberately simplified, parameter-driven 0D model: temperature is
uniform, combustion rate and oxygen budget are supplied by the caller, and
there is no spatial airflow, flame geometry or material database. The optional
forced-convection estimate uses bulk relative speed and an equivalent
diameter; it is not a flow solver. During burning, the kernel uses the
logarithmic mean of starting and ending body mass for each short substep's
effective heat capacity. This follows the energy equation for continuously
shrinking mass more closely than an arithmetic average when a large fraction
burns in one step. A substep that consumes the entire body keeps a finite
transient capacity before the body is removed. All remaining material still
shares one configured specific heat. Radiation assumes gray-body emission.
Aerodynamic heating uses a
specified fraction of drag energy; it is not a re-entry heat-flux prediction.
Quadratic drag is integrated over the same short substeps as fuel burn. During
combustion, body mass is assumed to decrease linearly within each substep; the
relative-speed update integrates that mass history, and drag work for heating
uses two-point Gaussian quadrature. Wind direction is fixed during a call.
For a fuel body, `ThermalParams::ignition_temperature` starts combustion.
`ThermalBody::extinction_temperature = Some(T)` optionally gives an already
burning body a lower extinction threshold; T must be below the ignition
temperature. This hysteresis models flame persistence through short cooling
dips. It is a single lumped threshold, not a flame stability or quenching
calculation. `None` preserves the older shared ignition/extinction threshold.
For the split-step rigid-body update, the reported mean drag force is chosen so
that applying it once with the final mass reproduces the integrated change in
relative speed over the call.

`inertial_sample_atmosphere` supplies an optional isothermal hydrostatic
profile: density changes exponentially with altitude relative to a caller-given
reference. `inertial_us_standard_atmosphere` and
`PhysicsPlugin::sample_standard_atmosphere` instead provide the U.S. Standard
Atmosphere 1976 lower layers and its species-based extension through 1000 km,
returning temperature, pressure, density, molecular-oxygen partial pressure
and mass density, and speed of sound. `ThermalBody`
can opt into that profile with `standard_atmosphere = true`; the engine samples
it at the body's world Y each frame. The standard model accepts geometric
altitudes from −500 m through 1000 km; lower inputs clamp to −500 m, and higher
altitudes return a vacuum boundary condition. From 86 to 200 km, the upper
model log-interpolates the published N₂, O, O₂, Ar and He number densities at
86, 90, 95, 100, 105, 110, 115, 120, 130, 140, 150, 160, 170, 180, 190 and
200 km. Above 200 km, it uses Table VIII number densities for N₂, O, O₂, Ar,
He and H at 50 km intervals through 1000 km. Species are interpolated in
log-space; atomic hydrogen is included from 150 km, where the standard first
defines it. It derives total density, pressure and molecular O₂ availability
from the mixture, and computes sound speed using ideal-mixture heat capacities
with diatomic vibrational contributions. Sound speed is zero above 500 km and
in vacuum, where continuum acoustics is undefined. The public sample API
accepts that zero sound speed as a valid indication that the continuum value
is undefined. Beyond 1000 km, the vacuum result keeps the 1000 km thermosphere
boundary temperature while returning zero density, pressure and oxygen
fields; that temperature does not imply a remaining gas medium.
This standard profile assumes the reference 1976 mean-solar condition; it does
not model ionization, latitude, local time or changing solar activity. Below
86 km it holds dry-air
oxygen fractions constant through the lower standard-atmosphere layers. The
upper profile values come from [U.S. Standard Atmosphere 1976, Table VIII and
temperature equations](https://www.ngdc.noaa.gov/stp/space-weather/online-publications/miscellaneous/us-standard-atmosphere-1976/us-standard-atmosphere_st76-1562_noaa.pdf).
The engine scales the configured convection coefficient by local density relative to its
reference density for standard, custom and fixed atmospheres; it reaches zero
at zero gas density. Forced cross-flow additionally uses the local density in
its Reynolds-number estimate. The low-level Fortran kernel also disables
convection at zero density for callers that use Inertial directly. Oxygen
supply still needs a finite
budget or caller-provided exchange rate; the atmospheric sample does not
simulate airflow or automatically refill a local gas volume. Above the model
boundary the engine uses 2.725 K as a simple radiative background; it does not
model solar heating or the planet's infrared view factor, so this is not an
orbital thermal model.
For a fixed gas mixture or custom `AtmosphereProfile`, set
`ThermalBody::oxygen_mass_fraction` to the oxygen mass fraction of that gas
(0 for oxygen-free gas, about 0.2314 for dry air). The engine combines it with
the local total gas density when scaling combustion oxygen supply. Enriched
mixtures may scale supply above the sea-level-air reference. The standard
Earth atmosphere uses its sampled oxygen mass density instead and ignores this
override. This assumes a well-mixed gas; it does not model oxygen diffusion or
fuel/air mixing.
The host's `PhysicsPlugin::step_thermal_body` can pass the returned drag force
to a rigid body for its next physics update. The caller supplies velocity
relative to air and must call it once per physics step. Initial thermal mass
must match the dynamic rigid body's mass. A static collider instead uses a
separate positive thermal mass; it remains fixed and does not receive drag.
Remaining dynamic-body mass and inertia are
updated together; fully consumed bodies are removed from physics and the
returned consumed flag tells the caller to remove the scene representation.
The inertia update assumes unchanged shape and uniform mass scaling.
FirstFires exposes
`firstfires_flame_light`; `LightPlugin::update_flame_light` applies its result
to an existing light, using a caller-supplied intensity scale and color.
`set_thermal_flame_color_from_temperature(body_id, true)` optionally derives
that color from a 41-sample Planck spectrum converted through Inertial's CIE
photometry. A linked reactive cell supplies its current gas-cell temperature;
otherwise the body temperature is used. This is a soot-incandescence
approximation for the light color, not a gas-line spectrum or a prediction of
soot emissivity. Keep a fixed `flame_color` for clean gas flames or when
measured color data is known.
The engine can opt in linked scene bodies through `register_thermal_body`;
it supplies relative wind, applies drag, updates an owned flame light and
removes the visible mesh and physics link once fully consumed. The configured
oxygen supply is a per-body maximum rate. Bodies may opt into a single finite,
well-mixed engine reservoir, with allocation proportional to each eligible
body's demand; only consumed oxygen is deducted. The caller sets or refills
the reservoir explicitly. The model does not simulate rooms, flow or diffusion.
Cold objects begin requesting shared oxygen on the following frame after they
heat past their ignition threshold. Components are
not automatically created from materials and no particle system is attached.
Values require material- and geometry-specific calibration.

The standard-atmosphere layers and equations follow the [NASA U.S. Standard
Atmosphere 1976 reference](https://ntrs.nasa.gov/archive/nasa/casi.ntrs.nasa.gov/19770009539.pdf).

The Rust `ThermalParams::set_fuel` helper supplies stoichiometric oxygen
requirement and lower heating value for hydrogen, methane, propane, ethanol,
gasoline, dry wood, or carbon. It does not guess burn rate, ignition
temperature, airflow, or heat transfer; those remain caller inputs. These
presets support the lumped energy/oxygen model and are separate from the
species-resolved `ReactionParams` chemistry. A `ReactiveHeatCell` may be
registered to a `ThermalBody` for automatic chemistry and gas-to-solid heat
exchange each engine frame. Keep a given fuel in only one combustion model;
applying both heat outputs to the same fuel double-counts its energy. Reactive
cell oxygen is stored in its configured O2 species slot. A cell can receive a
caller-limited local feed, or use `uses_shared_oxygen` to draw allocated O2 from
the same finite engine reservoir as thermal bodies. Shared oxygen is charged
when it enters the cell; unused O2 stays in the cell for later reactions and
can move through explicitly configured reactive-cell links. The reservoir is
not refilled automatically, and these feeds do not simulate room airflow or
diffusion outside those links.

An optional single-material ablation approximation removes mass when the
uniform temperature exceeds a configured phase-change threshold. Excess
sensible energy pays the configured latent energy per kg; mass, fuel fraction
and inertia are updated together. Remaining energy is reported when the
whole object is consumed. This does not model surface recession, plasma,
fragmentation, phase-specific heat capacities or real material chemistry.
For engine-managed bodies, the final removed mass, latent energy and residual
energy are available through `AlkashEngine::take_thermal_ablation_events()`
after a body is consumed. Active bodies expose the latest result as
`ThermalBody::last_ablation`. The caller must route those values into gas,
debris or another energy model; ablation does not create vapor species itself.

Contact conduction is available through `inertial_exchange_heat` and the
engine's thermal component. Each registered body specifies a half-contact
conductance in W/K; the two resistances are combined in series. The engine
exchanges heat for unique body-to-body contacts after a physics step. Plane
contacts and heat transfer to unregistered bodies are not covered.
`inertial_exchange_radiation` supports a standalone pair. Engine-managed links
use `inertial_exchange_radiation_network`: all linked pairs read a shared
temperature snapshot, exchange energy together, and use adaptive substeps.
This avoids link-order bias and conserves energy across the network. The caller
supplies effective areas incorporating emissivity and view factor; the kernel
does not calculate geometry or occlusion. The engine reserves linked effective
area from each body's `area * emissivity` budget and reduces its ambient
radiation by the reserved amount, so linked area is not counted twice. The
caller must choose reciprocal, calibrated effective areas and account for
geometry and visibility. Both approaches assume each body has a uniform temperature.
