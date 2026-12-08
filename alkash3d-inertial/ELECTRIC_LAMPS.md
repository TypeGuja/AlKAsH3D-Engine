# Electric lamp kernels

Inertial exports separate constant-step kernels for tungsten incandescent
lamps and constant-current LEDs. Both return linear RGB chromaticity, emitted
radiant power, approximate visible flux in lumens, electrical power, current,
the modeled temperature, and non-radiative heat transferred to air/package.
Radiant power remains separate so callers can route it through radiative
exchange without counting it twice. FirstFires can apply the shared output structure
to a GPU light without changing the stable `LightAPI` layout.
Electrical, radiant, visible-flux, and nonradiative-heat outputs are averaged
over the most recent step. Multiplying a power by that step's `dt` gives the
corresponding energy; the visible-flux and RGB averages are suitable for
frame-integrated lighting. Current and temperature describe the final lamp
state. Radiant power remains separate from nonradiative heat so callers can
route it through thermal radiation without counting it twice.
When applying a lamp to a point light, FirstFires converts lumens to candela
using an isotropic 4π sr distribution. For a spot light it integrates the
shader's smooth cone edge to estimate its effective solid angle. That spot
conversion assumes no additional IES profile; directional lights have no
finite source angle and keep the legacy scalar intensity behavior.
Call each lamp's reset export before its first step; stepping rejects invalid
state values and leaves the previous state/output untouched on failure.

## Incandescent lamp

`inertial_step_incandescent_lamp` stores filament temperature and calculates
the tungsten filament's temperature-dependent resistance from resistivity at
constant filament geometry. The resulting cold-to-hot ratio is about 15.5:1
for the default rated temperature, producing a brief voltage-driven inrush.
Each substep solves filament energy against electrical input,
gray-body Stefan–Boltzmann radiation, and optional convection. RGB color uses
Planck radiation weighted by the temperature- and wavelength-dependent
tungsten spectral-emissivity fit of Pon and Hessler, then the CIE 1931 2°
color-matching functions over 360–830 nm. The fit is clamped to its measured
1600–2800 K temperature range and sampled only within its visible wavelength
range. The returned RGB is linear sRGB chromaticity, clipped where a tungsten
color falls outside sRGB. Visible lumens use the same wavelength-dependent
spectral emissivity, scaled to the configured total emissivity at rated
temperature. Total radiant power and heat loss use that configured
hemispherical total emissivity directly. The spectral fit covers visible
wavelengths rather than the full emitted spectrum, so this scaling is an
engineering approximation.
`nonradiative_heat_power` reports current convective transfer to air; the
separate `radiant_power` is the net gray-body radiative transfer.

Parameter units: voltage V, rated power W, temperature K, thermal capacity
J/K, area m², convection coefficient W/(m² K), and source resistance Ω. The
default parameter set is a starting point for a 60 W, 230 V bulb, not a
manufacturer-calibrated lamp. `emissivity` is the value at rated filament
temperature; the kernel adjusts it using the measured NIST trend over
2300–3400 K, clamped outside that range. For a good operating point, filament
area, rated emissivity, heat capacity and rated temperature must match the
chosen bulb. `thermal_capacity` is specified at rated filament temperature;
the kernel varies heat capacity with tungsten temperature and integrates the
corresponding enthalpy change each substep. The NIST heat-capacity equation
covers 300–3600 K with about 0.2% average absolute deviation; a short linear
bridge connects it to 24.27 J/(mol K) at 293 K. Resistivity uses the NIST fit
over 2000–3600 K and a linear bridge to the measured 293 K value below 2000 K.
Both properties are clamped or continued with their edge value outside their
measured ranges; the bridges are approximations.

## LED

`inertial_step_led_lamp` models a regulated current driver, temperature-shifted
forward voltage, package/junction thermal capacity, and thermal resistance to
ambient. The driver supplies its configured current when supply voltage meets
the LED forward-voltage compliance point; below that point, current is reduced
linearly by `supply_voltage / forward_voltage`. This is a simple compliance
approximation, not a measured driver curve. Junction heating uses electrical
input minus emitted optical power;
the LED cools through its configured thermal resistance. Output flux falls
with temperature according to a configurable linearized coefficient, and the
RGB channels can shift independently with temperature.
`nonradiative_heat_power` reports heat conducted from the junction to its
configured ambient thermal node, `(T_junction - T_ambient) / R_thermal`.
After each lamp step, `IncandescentLamp::queue_heat` or `LedLamp::queue_heat`
can send the accumulated non-radiative energy to a registered engine
`ThermalBody`. Call it before that body's next thermal update; successful
queuing consumes the lamp's pending energy. Radiant output remains separate
and is not added by this helper.

Parameter units: supply voltage V, current A, forward voltage V, temperature
K, thermal capacity J/K, thermal resistance K/W, radiant efficiency as a
fraction, and luminous efficacy lm per optical W. The default values describe
a small generic white LED and are only an example. Real LED modules often need
a multi-node board/heatsink model, a measured driver curve, and calibrated
spectral data. `flux_temp_coefficient` is a relative change per kelvin and
must be nonpositive, so the modeled flux does not rise as the junction heats.
Optical power is bounded by electrical input, and the photopic efficacy
parameter is limited to 683 lm per optical watt.

For measured LED spectral power, create `SampledLampSpectrum` from the loaded
`PhysicsPlugin`, ordered wavelength samples, and their integrated radiant-
power fractions. It precomputes lumens per radiant watt and linear sRGB, then
`LedLamp::step_with_sampled_spectrum` reuses them each frame instead of the
LED model's approximate RGB parameters. Use separate precomputed profiles if
the measured spectrum changes with junction temperature.

```rust
let spectrum = SampledLampSpectrum::new(
    &physics,
    measured_wavelength_nm,
    measured_bin_power_w,
)?;
led.step_with_sampled_spectrum(&physics, &mut lights, dt, &spectrum)?;
```

## When to use the dynamic models

Use a dynamic lamp when warm-up, inrush current, electrical load, heat, or
temperature-dependent dimming affects gameplay or another simulation. A
static light with measured color, flux, and power is cheaper and more suitable
for ordinary scene lighting. The LED model is useful for junction heating and
basic thermal derating, but a detailed LED/phosphor/driver solver is usually
not worth adding unless the simulation needs those effects and has measured
part data. Gas-discharge dynamics are useful for visible ignition and warm-up;
the current model is intentionally a visual/electrical approximation, not
plasma chemistry.

## Limits

These are useful real-time lumped models, not a validated lighting design
solver. The incandescent model uses a measured tungsten spectral-emissivity
shape for visible color but still assumes gray-body total heat loss and does
not model the bulb envelope, coil self-reflections, or a lamp-specific
measured spectrum. The LED model treats the junction and package as a
single thermal node; it does not model phosphor kinetics, optics, driver
switching, individual LED dies, or heat spreading through a PCB. All fitted
parameters should be measured or taken from the lamp's datasheet for
engineering use. `temperature` and every temperature parameter are kelvin.

The CIE fit follows Wyman, Sloan, and Shirley, “Simple Analytic Approximations
to the CIE XYZ Color Matching Functions” (2013), and is an approximation to
the CIE 1931 2° standard observer. See the [CIE tabulated functions](https://www.cie.co.at/datatable/cie-1931-colour-matching-functions-2-degree-observer).
The hot-tungsten resistivity, heat-capacity and total-emittance fits follow [NIST Journal of Research 75A, 283](https://nvlpubs.nist.gov/nistpubs/jres/75a/jresv75an4p283_a1b.pdf); the 293 K heat capacity uses the [NIST thermochemical tables](https://srd.nist.gov/JPCRD/jpcrdS2Vol11.pdf). The visible spectral-emissivity fit follows Pon and Hessler's analytic approximation to de Vos's tungsten measurements ([paper](https://doi.org/10.1364/AO.23.000975), [measurement source](https://doi.org/10.1016/S0031-8914(54)80182-0)).
