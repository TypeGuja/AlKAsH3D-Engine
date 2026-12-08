! Cycle-level mass and energy balance for complete oxidation of n-octane.
! This is a material-balance kernel: combustion_fraction is supplied by the
! engine/ignition model; products and oxygen limitation are computed here.
module fuel_combustion_mod
  use, intrinsic :: iso_c_binding
  use, intrinsic :: ieee_arithmetic, only: ieee_is_finite
  implicit none

  real(c_double), parameter :: air_n2 = 0.780871_c_double
  real(c_double), parameter :: air_o2 = 0.209397_c_double
  real(c_double), parameter :: air_ar = 0.009332_c_double
  real(c_double), parameter :: air_co2 = 0.000400_c_double
  real(c_double), parameter :: molar_n2 = 0.0280134_c_double
  real(c_double), parameter :: molar_o2 = 0.0319988_c_double
  real(c_double), parameter :: molar_ar = 0.039948_c_double
  real(c_double), parameter :: molar_co2 = 0.0440095_c_double
  real(c_double), parameter :: molar_h2o = 0.01801528_c_double
  real(c_double), parameter :: molar_octane = 0.1142285_c_double
  real(c_double), parameter :: oxygen_per_octane = 12.5_c_double
  real(c_double), parameter :: co2_per_octane = 8.0_c_double
  real(c_double), parameter :: water_per_octane = 9.0_c_double
  real(c_double), parameter :: lhv_octane = 44.42e6_c_double
  real(c_double), parameter :: gas_constant = 8.31446261815324_c_double

  type, bind(c) :: octane_combustion_input
    real(c_double) :: fuel_mass_kg
    real(c_double) :: dry_air_mass_kg
    real(c_double) :: combustion_fraction
    real(c_double) :: exhaust_temperature_k
    real(c_double) :: exhaust_pressure_pa
  end type

  type, bind(c) :: octane_combustion_output
    ! Species order: CO2, H2O, O2, N2, Ar, unburned C8H18.
    real(c_double) :: species_moles(6)
    real(c_double) :: burned_fuel_mass_kg
    real(c_double) :: oxygen_consumed_kg
    real(c_double) :: heat_released_j
    real(c_double) :: exhaust_mass_kg
    real(c_double) :: exhaust_moles
    real(c_double) :: ideal_exhaust_volume_m3
    real(c_double) :: excess_air_ratio
    real(c_double) :: mass_balance_error_kg
  end type

contains
  subroutine inertial_octane_combustion(input, output, status) bind(c, name='inertial_octane_combustion')
    type(octane_combustion_input), intent(in) :: input
    type(octane_combustion_output), intent(inout) :: output
    integer(c_int), intent(out) :: status
    type(octane_combustion_output) :: result
    real(c_double) :: mean_air_molar_mass, air_moles, fuel_moles, oxygen_available
    real(c_double) :: fuel_burned_moles, oxygen_used_moles, total_input_mass
    real(c_double) :: mass_species(6), total_moles

    status = 0_c_int
    result%excess_air_ratio = 0.0_c_double

    if (.not. ieee_is_finite(input%fuel_mass_kg) .or. input%fuel_mass_kg < 0.0_c_double .or. &
        .not. ieee_is_finite(input%dry_air_mass_kg) .or. input%dry_air_mass_kg < 0.0_c_double .or. &
        .not. ieee_is_finite(input%combustion_fraction) .or. &
        input%combustion_fraction < 0.0_c_double .or. input%combustion_fraction > 1.0_c_double .or. &
        .not. ieee_is_finite(input%exhaust_temperature_k) .or. input%exhaust_temperature_k < 1.0_c_double .or. &
        .not. ieee_is_finite(input%exhaust_pressure_pa) .or. input%exhaust_pressure_pa <= 0.0_c_double) return

    mean_air_molar_mass = air_n2*molar_n2 + air_o2*molar_o2 + air_ar*molar_ar + air_co2*molar_co2
    air_moles = input%dry_air_mass_kg / mean_air_molar_mass
    fuel_moles = input%fuel_mass_kg / molar_octane
    oxygen_available = air_moles * air_o2
    if (fuel_moles > 0.0_c_double) then
      result%excess_air_ratio = oxygen_available / (oxygen_per_octane * fuel_moles)
    end if

    ! Burn only the requested fraction and never consume more O2 than the
    ! cylinder charge contains. Any remaining octane exits as unburned fuel.
    fuel_burned_moles = min(fuel_moles * input%combustion_fraction, &
        oxygen_available / oxygen_per_octane)
    oxygen_used_moles = oxygen_per_octane * fuel_burned_moles

    result%species_moles(1) = air_moles*air_co2 + co2_per_octane*fuel_burned_moles
    result%species_moles(2) = water_per_octane*fuel_burned_moles
    result%species_moles(3) = max(0.0_c_double, oxygen_available - oxygen_used_moles)
    result%species_moles(4) = air_moles*air_n2
    result%species_moles(5) = air_moles*air_ar
    result%species_moles(6) = max(0.0_c_double, fuel_moles - fuel_burned_moles)

    result%burned_fuel_mass_kg = fuel_burned_moles*molar_octane
    result%oxygen_consumed_kg = oxygen_used_moles*molar_o2
    result%heat_released_j = result%burned_fuel_mass_kg*lhv_octane
    mass_species = [molar_co2, molar_h2o, molar_o2, molar_n2, molar_ar, molar_octane]
    result%exhaust_mass_kg = sum(result%species_moles*mass_species)
    result%exhaust_moles = sum(result%species_moles)
    result%ideal_exhaust_volume_m3 = result%exhaust_moles*gas_constant*input%exhaust_temperature_k / &
        input%exhaust_pressure_pa
    total_input_mass = input%fuel_mass_kg + input%dry_air_mass_kg
    result%mass_balance_error_kg = result%exhaust_mass_kg - total_input_mass

    if (.not. all(ieee_is_finite(result%species_moles)) .or. &
        .not. ieee_is_finite(result%burned_fuel_mass_kg) .or. &
        .not. ieee_is_finite(result%oxygen_consumed_kg) .or. &
        .not. ieee_is_finite(result%heat_released_j) .or. &
        .not. ieee_is_finite(result%exhaust_mass_kg) .or. &
        .not. ieee_is_finite(result%exhaust_moles) .or. &
        .not. ieee_is_finite(result%ideal_exhaust_volume_m3) .or. &
        .not. ieee_is_finite(result%excess_air_ratio) .or. &
        .not. ieee_is_finite(result%mass_balance_error_kg)) return

    ! Reject bad stoichiometry or corrupted constants instead of returning
    ! an exhaust stream that silently creates or destroys matter.
    if (abs(result%mass_balance_error_kg) > 1.0e-6_c_double*max(total_input_mass, 1.0_c_double)) return
    output = result
    status = 1_c_int
  end subroutine inertial_octane_combustion
end module fuel_combustion_mod
