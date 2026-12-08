# Octane cycle exhaust balance

`inertial_combust_octane` calls the Fortran material-balance kernel for one
fuel/air charge. Inputs use SI units: fuel and dry-air mass in kg, exhaust
temperature in K, pressure in Pa, and a requested combustion fraction from 0
to 1.

```rust
let input = OctaneCombustionInput {
    fuel_mass_kg: 0.00002,
    dry_air_mass_kg: 0.00030,
    combustion_fraction: 0.98,
    exhaust_temperature_k: 900.0,
    exhaust_pressure_pa: 180_000.0,
};
let mut output = OctaneCombustionOutput::default();
assert_eq!(unsafe { inertial_combust_octane(&input, &mut output) }, 1);
```

For complete oxidation, the stoichiometric equation is
`C8H18 + 12.5 O2 -> 8 CO2 + 9 H2O`. The kernel uses dry-air N2/O2/Ar/CO2
fractions, caps fuel oxidation at available oxygen, and reports remaining
octane as unburned. `species_moles` is ordered CO2, H2O vapour, O2, N2, Ar,
unburned octane. `heat_released_j` uses the octane lower heating value. The
ideal exhaust volume follows the ideal gas law using the supplied exhaust
temperature and pressure.

This is the material-balance stage for engine exhaust, not the combustion
controller. The caller must compute or choose the burn fraction from ignition
and engine-cycle state. The kernel does not model flame propagation, finite
rate chemistry, incomplete products such as CO/H2/soot, dissociation, or NOx.
Those effects require additional reaction stages and must not be inferred from
this result. A return value of 0 means invalid input or failed numerical/mass
balance validation; on failure the output buffer is unchanged.

When a game loads an Inertial DLL exposing this entry point, the registered
engine-cycle exhaust path uses its oxygen-limited burned-fuel extent for pure
C8H18 charges with no caller-forced CO or soot split. The engine then keeps its
exact trapped-air inventory and computes the broader product mixture, heat,
equilibrium, and optional thermal-NOx stages. Other fuels and older DLL builds
use the generic engine cycle solver.
