# Gas-discharge lamp model

Inertial exposes a small stateful Fortran kernel for a lamp connected to the
engine's light plugin. It tracks a normalized ionization state, ballast
current, gas temperature, and three excited-energy reservoirs. The reservoirs
emit energy over time, including after switch-off, so the output conserves the
energy stored in those three bands.

`line_rgb` contains three linear-sRGB color hints, one per reservoir. The
kernel normalizes each triplet before weighting it by that reservoir's
radiant watts, so changing the RGB values changes hue without accidentally
changing emitted energy. The fallback lumen estimate applies the standard
linear-sRGB Y weights and is capped by the resulting radiometric scale; it is
only approximate because an RGB hint is not a measured spectrum. Use a
`DischargeLineProfile` or `SampledLampSpectrum` for CIE-based output.

The thermal node uses SI-compatible units: temperature K, thermal capacity
J/K, cooling conductance W/K, voltage V, current A, and time s. `thermal_mass`
is the effective heat capacity of the lamp hardware; the kernel adds the
sealed fill-gas heat capacity from the ideal-gas inventory at `gas_pressure`,
`volume_l`, and ambient temperature. It approximates the gas as monatomic
(`Cv = 3R/2`), suitable as a first estimate for an argon fill. The default
ambient temperature is 293.15 K. Cooling with constant input power is solved
analytically over each substep, so a large cooling coefficient does not make
the explicit temperature update oscillate. The default mains ripple represents
100 Hz modulation from a 50 Hz supply; the kernel integrates the ripple over
each time step to avoid frame-rate aliasing.

For a caller-supplied narrow-line spectrum, `DischargeLamp::with_spectrum`
uses Inertial's separate spectral photometry export. It evaluates the CIE 1931
2° matching functions, converts spectral radiant watts to photopic lumens with
`683 × Σ(Pᵢ ȳ(λᵢ))`, and converts the same XYZ values to linear sRGB. The
`sodium_d_doublet()` profile uses the neutral-sodium lines at 588.995 and
589.592 nm with a 2:1 relative intensity. This is a narrow-doublet profile;
high-pressure sodium broadening and continuum require a measured lamp
spectrum and a calibrated profile.

For measured or high-resolution spectra, `SampledLampSpectrum::new` accepts
the loaded `PhysicsPlugin`, ordered wavelengths, and integrated radiant-power
fractions per sample or bin. It calculates the CIE 1931 color and lumens per
radiant watt once when the profile is created, then reuses those values at
each frame. The kernel accepts up to 4096 samples. Fractions are normalized
by the constructor. This supports custom HPS continuum data that cannot be
represented by the built-in three-line profile.

```rust
let spectrum = SampledLampSpectrum::new(
    &physics,
    measured_wavelength_nm,
    measured_bin_power_w,
)?;
lamp.step_with_sampled_spectrum(&physics, &mut lights, dt, &spectrum);
```

`measured_bin_power_w` contains radiant watts per sample/bin. It is normalized
as relative shape; the lamp model supplies the current total radiant power.

When a lamp's spectrum changes during warm-up, build cold and hot
`SampledLampSpectrum` profiles from measured data and combine them in the
engine with `TemperatureBlendedLampSpectrum::new(cold, hot, T_cold, T_hot)`.
Call `DischargeLamp::step_with_temperature_spectrum` each frame. The engine
interpolates their XYZ contributions from the modeled gas temperature, so both
color and lumens per radiant watt move between the measured endpoints while
the Fortran lamp kernel continues to determine total radiant power and stored
afterglow energy. This is endpoint interpolation; it does not predict the
intermediate spectrum or the plasma chemistry. If only one spectrum is
available, use `step_with_sampled_spectrum` instead.

High-pressure sodium starts with a xenon-dominated blue-white discharge; as
the arc tube heats, mercury and sodium contribute more and the light moves
toward golden-white. A NIST characterization reports about 118 W of visible
radiant output from a representative 400 W HPS lamp, roughly 30% of its input
power. The interactive `thermal_demo` uses 30% as an illustrative hot-state
visible-efficiency ceiling, with a temperature-dependent ramp. It is not a
universal lamp constant: a product-specific model needs its measured spectrum,
input power, and ballast data. The demo's three-band RGB coloring is a visual
approximation of the broad HPS spectrum, not a measured spectral profile.

This is a real-time phenomenological model, not a predictive plasma solver.
Electron density is normalized rather than measured in m⁻³; the ionization and
recombination coefficients are fitted placeholders. Fill pressure scales the
normalized recombination term linearly as a coarse proxy for gas number density;
the coefficient is calibrated model data at 1 atm, not a universal rate
constant. Pressure means the fill pressure at ambient temperature in the sealed
volume. It does not calculate electron energy distribution,
collision cross sections, detailed atomic populations, self-absorption,
pressure broadening, or electrode/ballast circuit waveforms. The built-in
three-band RGB path remains an approximation and does not represent specific
lamp lines. The separate CIE conversion improves color and photometry when a
line profile is supplied; it does not make the plasma model predictive. Use
measured lamp curves or a collisional-radiative model for engineering values.

`inertial_step_discharge_lamp` rejects invalid parameters and state without
changing the caller's state or output. Configure custom lamp profiles with
measured electrical and thermal parameters; the defaults are illustrative.

In this legacy parameter layout, `electrical_power` is calculated as
`supply_voltage × arc_current`. For positive `dt`, it is averaged over the
whole step, like `line_power`; with `dt = 0` it reports the instantaneous
value. Arc energy not injected into the light reservoirs heats the lamp's
thermal node. There is no separate arc-tube voltage or external ballast
loss parameter. Treat this as a lumped input model: it is suitable for a
visual warm-up approximation, but it cannot predict arc-tube temperature from
mains voltage and ballast data. The default 230 V × 0.43 A corresponds to
about 99 W in this model; the cited 400 W HPS figure is a reference for
visible-efficiency scale, not the demo's rated input.

For circuit-aware lamp power, `DischargeLampParamsV2` adds `arc_voltage` and
`ballast_efficiency` while
preserving the old C layout and exports. The V2 step uses `arc_voltage × I`
for arc heating and light generation, estimates total active input as arc
power divided by `ballast_efficiency`, and exposes the difference as ballast
loss. Supply voltage still controls ignition. Arc voltage is clamped to the
available supply. This is a lumped efficiency model: it does not predict
input current or power factor, a ballast waveform, or arc voltage as a
function of current and temperature. Ballast loss is reported separately and
is not added to the lamp's gas temperature; a scene that models the ballast
as an object can transfer that power to its own thermal body. The Rust engine
wrapper is `DischargeLampV2`:

```rust
let mut params = DischargeLampParamsV2::default();
params.base.supply_voltage = 230.0;
params.arc_voltage = 90.0;
params.ballast_efficiency = 0.90;
let mut lamp = DischargeLampV2::new(light_id, params);
lamp.state.powered = 1;
{
    let physics = engine.physics.as_ref().unwrap();
    let lights = engine.lights.as_mut().unwrap();
    lamp.step(physics, lights, dt);
}
// After the step, send ballast heat to its registered ThermalBody:
lamp.queue_ballast_heat(&mut engine, ballast_body_id)?;
```

The HPS optical-power example is based on [NIST Technical Note 594-14](https://nvlpubs.nist.gov/nistpubs/Legacy/TN/nbstechnicalnote594-14.pdf),
which describes lamp starting, spectral changes during warm-up, and measured
visible radiant output. The demo uses its three-band approximation; provide
measured wavelength/power samples through `SampledLampSpectrum` for a closer
color and lumen calculation of a specific fixture.

## Sodium D-line collisional-radiative model

`SodiumPhotonLamp` selects a separate Fortran model for the neutral-sodium
D doublet. Its state tracks the 3p ²P₁/₂ and 3p ²P₃/₂ populations in m⁻³;
the remaining neutral-sodium inventory is assigned to the 3s ground state.
Given electron temperature in eV, electron density and sodium density in m⁻³,
and the active volume in m³, the kernel computes Maxwellian electron-impact
excitation, collisional de-excitation by detailed balance, spontaneous decay,
and the escaping photon rate and radiant watts for each line. A matrix
exponential advances the two coupled upper-level populations, so the
nanosecond-scale 3p lifetimes remain stable at ordinary frame intervals.
FirstFires receives the resulting CIE color and photopic lumens directly.

If a sodium partial pressure is available, call
`PhysicsPlugin::sodium_number_density_from_partial_pressure(p_pa, t_k)` to
obtain the neutral-particle density for `SodiumPhotonParams::sodium_density_m3`.
The Fortran kernel uses `n = p/(k_B T)` in SI units. The helper only converts a
pressure supplied by the caller; it does not predict the pressure from lamp
temperature, and total fill pressure must not be passed as sodium partial
pressure. This distinction matters for amalgam lamps, where sodium shares the
gas phase with mercury and starter gas. If partial pressure is unknown, keep
the density as an explicit calibrated input rather than deriving one from an
unsupported vapour-pressure extrapolation.

The Fortran export `inertial_antoine_saturation_pressure_pa` evaluates a
caller-supplied Antoine fit in the normalized form
`log10(P_sat / Pa) = A - B / (T_K + C_K)`. Its min/max temperature bounds are
mandatory, and the kernel rejects temperatures outside them. Convert the
source's pressure unit into Pa by adding `log10(Pa per source unit)` to `A`;
keep the source temperature scale consistent when converting `C`. For
example, NIST's water fit `log10(P_bar) = 4.6543 - 1435.264/(T_K - 64.848)` is
listed for 255.9–373 K, so its normalized `A` is 9.6543 and `C_K` is -64.848.
This evaluates saturation pressure only; it does not estimate evaporation
rate or account for gas-side diffusion. The coefficients and their valid
range come from the [NIST Chemistry WebBook](https://webbook.nist.gov/cgi/cbook.cgi?Mask=E&Source=1964BRI/ALD279-286).

`PhysicsPlugin::step_antoine_mass_transfer` adds a gas-film-limited source
term. It uses `m_dot = A_s k_m M/R (P_sat/T_l - p_v/T_v)`, where `A_s` is
surface area, `k_m` is a caller-supplied gas-film coefficient in m/s, `M` is
molar mass, `P_sat` is the Antoine saturation pressure, and `p_v` is the
vapour partial pressure next to the surface. Positive transferred mass means
evaporation; negative means condensation. The output also reports signed
latent energy (`mass × latent_heat`). Transfer is limited by the liquid and
vapour inventories supplied for the step. This is a well-mixed gas-film model:
the caller must determine `k_m` for its geometry and airflow. The low-level
export returns mass and latent-energy changes without owning a liquid or gas
inventory. At engine level, `ReactiveHeatCell::step_liquid_vapor_exchange`
applies the transfer to the gas-species inventory and conserves its sensible
energy. `step_liquid_vapor_exchange_with_body` additionally updates the
attached `ThermalBody` fuel inventory, temperature, and rigid-body mass while
accounting for the gas sensible energy and fixed-volume phase energy. The
low-level export reports `mass × ΔH_vap`; the coupled path applies and returns
`ΔU_vap = ΔH_vap - R T` per mole of ideal-gas vapour. The automatic engine
source uses this coupled path before chemistry each update. The liquid body's
remaining material still uses its configured bulk specific heat; a separate
fuel-specific liquid heat-capacity model is not yet included.

The D1/D2 wavelengths, upper energies, statistical weights and transition
probabilities use the NIST Atomic Spectra Database values for Na I. Oscillator
strengths are derived from those transition probabilities using NIST's
conversion formula. Electron-impact excitation now integrates a fitted total
Na(3s→3p) cross section over the Maxwellian electron-energy distribution to
obtain `<σv>`. The fit is based on Phelps and Lin's measurements and is
tabulated by Igenbergs (2007). Because the fit is for the unresolved 3p
multiplet, it is split into D1/D2 rates by their oscillator strengths; the
fine-structure collision rates are therefore still an approximation. Reverse
rates follow Maxwellian detailed balance. The `escape_probability` parameter
sets the fraction of spontaneous D-line decay
that escapes the cell. The rate equations use the same fraction for effective
radiative decay, so retained photons do not immediately vanish from the
excited-state energy reservoir. Set it to one for an optically thin lamp
volume. This escape-probability approximation does not track the trapped
photon field or its spatial redistribution.

`electron_energy_loss_w` is the net electron-to-atomic-excitation transfer;
it is not the lamp's electrical input power. This sodium-line kernel does not
solve the ballast circuit or the bulk gas temperature. The engine's light
adapter therefore leaves those unrelated telemetry fields unset instead of
presenting electron energy transfer as electrical watts or inventing a gas
temperature. For positive `dt`, the kernel checks the energy ledger
`electron_energy_loss = escaped line radiation + quenching heat + change in
stored 3p excitation energy`. The electron transfer is signed and can become
negative during afterglow when collisional de-excitation returns energy to the
electron population.

For optional non-radiative quenching, use
`SodiumPhotonLamp::quench_rate_s`, the sum of the first-order rates for the
actual collision partners. The solver removes upper-state population at this
rate and reports the corresponding energy returned to the gas as
`gas_heating_w`; it does not emit those transitions as photons. This assumes
the collision partner's product states thermalize within the modeled step. If
they store energy or emit later, model those states separately. The default is
zero. Do not copy a generic value into it: calculate it from the lamp's gas
composition, number densities, temperature-dependent collision data, and
relative-speed distribution. Published sodium–argon measurements put the
quenching cross section below `1e-18 cm²` and found it negligible in their
tested conditions, while measured sodium–nitrogen values are much larger and
vary across studies. For example, one experiment reports `40 ± 3 Å²` for Na(3P)
quenching by N₂ at 370 K. That flame measurement is not a sodium-lamp constant.
The rate is caller supplied instead of inferred from total fill pressure.
See [Colbert et al. on Na–noble-gas radiation trapping and quenching](https://doi.org/10.1103/PhysRevA.35.2892)
and [Takubo et al. on Na(3P) quenching in a propane–air flame](https://doi.org/10.1364/AO.25.000740).
The nonzero-rate path requires an Inertial build with the quenching export;
zero-rate use remains compatible with the original sodium kernel.
To couple that heat into a registered thermal body, queue the energy before
the next engine update:

```rust
lamp.step(&physics, &mut lights, dt)?;
lamp.queue_gas_heat(&mut engine, thermal_body_id)?;
```

The wrapper accumulates quenching joules and consumes them only after the
thermal queue accepts them. The thermal solver converts the queued energy to
average power over its next step and includes it in the body energy balance.
This uses Inertial's version 4 thermal export; the queue rejects positive heat
when an older DLL is loaded.

The cross-section fit is not a precision calibration across every electron
temperature. As an independent comparison, a NASA-hosted analysis quoting
Clark et al. (1982) gives total Maxwellian Na D excitation rates of about
`5.4e-7` to `6.8e-7 cm³/s` at 40,000–60,000 K. Integrating the Phelps–Lin fit
used here gives about `3.15e-7` to `4.17e-7 cm³/s` over that interval. These
data sources differ by roughly 40%; the kernel keeps the rate derived from
the measured cross-section fit and does not apply an empirical correction.
For quantitative work, compare against the target lamp's measured rate or
spectrum and calibrate the collision data accordingly.

```rust
let mut lamp = SodiumPhotonLamp::new(
    light_id,
    SodiumPhotonParams {
        electron_temperature_ev: 2.0,
        electron_density_m3: 1.0e17,
        sodium_density_m3: 1.0e19,
        volume_m3: 1.0e-4,
        escape_probability: 1.0,
    },
);
// Optional: replace the explicit density with one derived from a known
// sodium partial pressure. The pressure here must come from lamp data.
lamp.set_sodium_partial_pressure(&physics, sodium_partial_pressure_pa, gas_temperature_k)?;
lamp.reset(&physics)?;
lamp.step(&physics, &mut lights, dt)?;
```

This kernel covers just ground-state excitation into the Na 3p doublet and
the return transitions. It keeps total neutral sodium fixed and does not
calculate ionization, sodium evaporation/condensation, higher-level cascades,
electron-energy distributions beyond Maxwellian, radiation transport or line
broadening. `escape_probability` approximates the net effect of radiative
trapping on the D-line decay rate, but does not evolve photons or their
re-absorption in space. It is intended for a
real-time D-line source whose color is dominated by Na I. A full high-pressure
sodium lamp still needs measured broad-continuum spectra and separate xenon,
mercury, pressure-broadening and radiative-transfer models.

References: Phelps and Lin's [measured sodium excitation functions](https://doi.org/10.1103/PhysRevA.24.1299),
Igenbergs' [cross-section database and fit parameters](https://repositum.tuwien.at/retrieve/29204),
the independent [NASA-hosted sodium D-line rate comparison](https://ntrs.nasa.gov/api/citations/19990116331/downloads/19990116331.pdf),
NIST's [Na I energy levels](https://physics.nist.gov/PhysRefData/Handbook/Tables/sodiumtable5.htm),
[Na I line wavelengths and transition probabilities](https://physics.nist.gov/cgi-bin/ASD/lines1.pl?A_out=0&J_out=on&allowed_out=1&bibrefs=1&conf_out=on&de=0&en_unit=0&enrg_out=on&forbid_out=1&format=0&intens_out=on&limits_type=0&line_out=0&low_w=550&max_low_enrg=&max_str=&max_upp_enrg=&min_accur=&min_intens=1000&min_str=&min_upp_enrg=&order_out=0&output=0&page_size=15&show_av=2&show_calc_wl=1&show_obs_wl=1&spectra=na+i&submit=Retrieve+Data&term_out=on&tsb_value=0&unc_out=1&unit=1&upp_w=600),
and its [oscillator-strength conversion formula](https://physics.nist.gov/PhysRefData/ASD/Html/lineshelp.html#TransitionStrengths),
and Sansonetti's [critical sodium wavelength and transition-probability compilation](https://www.nist.gov/system/files/documents/srd/jpcrd3720081763p.pdf).
