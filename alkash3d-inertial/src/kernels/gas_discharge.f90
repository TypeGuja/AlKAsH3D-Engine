! 0D модели газоразрядных ламп для реального времени: общий быстрый режим
! остается феноменологическим; отдельный Na D-line режим рассчитывает
! электронное возбуждение 3s->3p и спонтанное рождение фотонов 3p->3s.
! Состояние хранит нормированную плотность электронов, энергию возбуждения,
! температуру газа и ток дуги; это не полноценная кинетика плазмы.
module gas_discharge_mod
  use, intrinsic :: iso_c_binding
  use, intrinsic :: ieee_arithmetic, only: ieee_is_finite
  implicit none

  type, bind(c) :: discharge_lamp_params_c
    ! Pressure is in atm, volume in L; all temperatures are in K.
    real(c_float) :: supply_voltage, nominal_current, gas_pressure, volume_l
    real(c_float) :: ambient_temperature, thermal_mass, cooling_rate, ballast_response
    real(c_float) :: ignition_field, restrike_seconds, visible_efficiency, flicker_strength
    real(c_float) :: line_rgb(9)
  end type

  type, bind(c) :: discharge_lamp_params_v2_c
    type(discharge_lamp_params_c) :: base
    real(c_float) :: arc_voltage, ballast_efficiency
  end type

  type, bind(c) :: discharge_lamp_state_c
    integer(c_int) :: powered, ignited
    real(c_float) :: electron_density, excitation(3), gas_temperature
    real(c_float) :: arc_current, ballast_current, restrike_remaining, phase
  end type

  type, bind(c) :: discharge_lamp_output_c
    real(c_float) :: rgb(3), line_power(3), visible_intensity, radiant_power
    real(c_float) :: electrical_power, arc_current, gas_temperature, flicker
    integer(c_int) :: ignited
  end type

  type, bind(c) :: discharge_lamp_output_v2_c
    type(discharge_lamp_output_c) :: base
    real(c_float) :: input_power_w, ballast_loss_w
  end type

  type, bind(c) :: spectral_light_output_c
    real(c_float) :: rgb(3), luminous_flux_lm, radiant_power_w
  end type

  ! Optically thin Na I 3s -> 3p collisional-radiative state. D1 and D2
  ! upper-level populations are stored as number densities in m^-3.
  type, bind(c) :: sodium_photon_state_c
    real(c_float) :: upper_density_m3(2)
  end type
  type, bind(c) :: sodium_photon_params_c
    real(c_float) :: electron_temperature_ev, electron_density_m3
    real(c_float) :: sodium_density_m3, volume_m3, escape_probability
  end type
  type, bind(c) :: sodium_photon_output_c
    real(c_float) :: rgb(3), line_power_w(2), photon_rate_s(2)
    real(c_float) :: upper_density_m3(2), visible_flux_lm, radiant_power_w
    real(c_float) :: electron_energy_loss_w
  end type
  type, bind(c) :: antoine_mass_transfer_params_c
    real(c_float) :: a, b, c_k, minimum_k, maximum_k
    real(c_float) :: molar_mass_kg_mol, surface_area_m2, mass_transfer_coefficient_m_s
    real(c_float) :: latent_heat_j_kg
  end type
  type, bind(c) :: antoine_stefan_params_c
    type(antoine_mass_transfer_params_c) :: base
    real(c_float) :: total_pressure_pa, carrier_molar_mass_kg_mol
  end type
  type, bind(c) :: antoine_mass_transfer_output_c
    real(c_float) :: saturation_pressure_pa, transferred_mass_kg, latent_energy_j
  end type

contains

  ! Convert a supplied sodium partial pressure to neutral-particle number
  ! density. This deliberately does not estimate vapour pressure.
  subroutine inertial_sodium_number_density_kernel(partial_pressure_pa, gas_temperature_k, &
      number_density_m3, status) bind(c, name='inertial_sodium_number_density_kernel')
    real(c_float), value :: partial_pressure_pa, gas_temperature_k
    real(c_float), intent(out) :: number_density_m3
    integer(c_int), intent(out) :: status
    real(c_double), parameter :: boltzmann = 1.380649e-23_c_double
    real(c_double) :: density

    number_density_m3 = 0.0_c_float
    status = 0_c_int
    if (.not. ieee_is_finite(partial_pressure_pa) .or. &
        .not. ieee_is_finite(gas_temperature_k)) return
    if (partial_pressure_pa < 0.0_c_float .or. gas_temperature_k <= 0.0_c_float) return

    density = real(partial_pressure_pa, c_double) / &
        (boltzmann * real(gas_temperature_k, c_double))
    if (.not. ieee_is_finite(density) .or. &
        density > real(huge(number_density_m3), c_double)) return
    number_density_m3 = real(density, c_float)
    status = 1_c_int
  end subroutine

  ! Pure-metal saturated sodium vapour pressure from the two-term Alcock
  ! correlation. Pressure is Pa; the valid fit is 298..700 K, split at the
  ! melting point. This is not a Na-Hg amalgam activity model.
  subroutine inertial_sodium_saturation_pressure_kernel(temperature_k, pressure_pa, status) &
      bind(c, name='inertial_sodium_saturation_pressure_kernel')
    real(c_float), value :: temperature_k
    real(c_float), intent(out) :: pressure_pa
    integer(c_int), intent(out) :: status
    real(c_double), parameter :: melting_temperature_k = 370.93_c_double
    real(c_double) :: temperature, log_pressure, pressure

    pressure_pa = 0.0_c_float
    status = 0_c_int
    if (.not. ieee_is_finite(temperature_k)) return
    temperature = real(temperature_k, c_double)
    if (temperature < 298.0_c_double .or. temperature > 700.0_c_double) return
    if (temperature <= melting_temperature_k) then
      log_pressure = 10.304_c_double - 5603.0_c_double / temperature
    else
      log_pressure = 9.710_c_double - 5377.0_c_double / temperature
    end if
    pressure = 10.0_c_double ** log_pressure
    if (.not. ieee_is_finite(pressure) .or. pressure <= 0.0_c_double .or. &
        pressure > real(huge(pressure_pa), c_double)) return
    pressure_pa = real(pressure, c_float)
    status = 1_c_int
  end subroutine

  ! Bounded Antoine fit with caller-normalized coefficients:
  ! log10(P_sat / Pa) = A - B / (T_K + C_K).
  subroutine inertial_antoine_saturation_pressure_kernel(a, b, c_k, minimum_k, maximum_k, &
      temperature_k, pressure_pa, status) bind(c, name='inertial_antoine_saturation_pressure_kernel')
    real(c_float), value :: a, b, c_k, minimum_k, maximum_k, temperature_k
    real(c_float), intent(out) :: pressure_pa
    integer(c_int), intent(out) :: status
    real(c_double) :: denominator, log_pressure, pressure

    pressure_pa = 0.0_c_float
    status = 0_c_int
    if (.not. ieee_is_finite(a) .or. .not. ieee_is_finite(b) .or. &
        .not. ieee_is_finite(c_k) .or. .not. ieee_is_finite(minimum_k) .or. &
        .not. ieee_is_finite(maximum_k) .or. .not. ieee_is_finite(temperature_k)) return
    if (minimum_k <= 0.0_c_float .or. maximum_k <= minimum_k .or. &
        temperature_k < minimum_k .or. temperature_k > maximum_k) return

    denominator = real(temperature_k, c_double) + real(c_k, c_double)
    if (denominator <= 0.0_c_double) return
    log_pressure = real(a, c_double) - real(b, c_double) / denominator
    if (.not. ieee_is_finite(log_pressure)) return
    if (log_pressure > log10(real(huge(pressure_pa), c_double)) .or. &
        log_pressure < log10(real(tiny(pressure_pa), c_double))) return
    pressure = 10.0_c_double ** log_pressure
    if (.not. ieee_is_finite(pressure)) return
    pressure_pa = real(pressure, c_float)
    status = 1_c_int
  end subroutine

  ! Gas-film-limited phase transfer. Positive transfer evaporates liquid;
  ! negative transfer condenses the configured vapour back to liquid.
  subroutine inertial_antoine_mass_transfer_kernel(params, liquid_temperature_k, &
      vapour_temperature_k, vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, &
      dt, output, status) bind(c, name='inertial_antoine_mass_transfer_kernel')
    type(antoine_mass_transfer_params_c), intent(in) :: params
    real(c_float), value :: liquid_temperature_k, vapour_temperature_k
    real(c_float), value :: vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, dt
    type(antoine_mass_transfer_output_c), intent(out) :: output
    integer(c_int), intent(out) :: status
    real(c_double), parameter :: gas_constant = 8.31446261815324_c_double
    real(c_double) :: denominator, log_pressure, pressure, concentration_difference
    real(c_double) :: transfer, flux

    output%saturation_pressure_pa = 0.0_c_float
    output%transferred_mass_kg = 0.0_c_float
    output%latent_energy_j = 0.0_c_float
    status = 0_c_int
    if (.not. ieee_is_finite(params%a) .or. .not. ieee_is_finite(params%b) .or. &
        .not. ieee_is_finite(params%c_k) .or. .not. ieee_is_finite(params%minimum_k) .or. &
        .not. ieee_is_finite(params%maximum_k) .or. .not. ieee_is_finite(params%molar_mass_kg_mol) .or. &
        .not. ieee_is_finite(params%surface_area_m2) .or. &
        .not. ieee_is_finite(params%mass_transfer_coefficient_m_s) .or. &
        .not. ieee_is_finite(params%latent_heat_j_kg) .or. &
        .not. ieee_is_finite(liquid_temperature_k) .or. &
        .not. ieee_is_finite(vapour_temperature_k) .or. &
        .not. ieee_is_finite(vapour_partial_pressure_pa) .or. &
        .not. ieee_is_finite(liquid_mass_kg) .or. .not. ieee_is_finite(vapour_mass_kg) .or. &
        .not. ieee_is_finite(dt)) return
    if (params%minimum_k <= 0.0_c_float .or. params%maximum_k <= params%minimum_k .or. &
        liquid_temperature_k < params%minimum_k .or. liquid_temperature_k > params%maximum_k .or. &
        liquid_temperature_k + params%c_k <= 0.0_c_float .or. &
        vapour_temperature_k <= 0.0_c_float .or. vapour_partial_pressure_pa < 0.0_c_float .or. &
        params%molar_mass_kg_mol <= 0.0_c_float .or. params%surface_area_m2 < 0.0_c_float .or. &
        params%mass_transfer_coefficient_m_s < 0.0_c_float .or. params%latent_heat_j_kg < 0.0_c_float .or. &
        liquid_mass_kg < 0.0_c_float .or. vapour_mass_kg < 0.0_c_float .or. dt < 0.0_c_float) return

    denominator = real(liquid_temperature_k, c_double) + real(params%c_k, c_double)
    log_pressure = real(params%a, c_double) - real(params%b, c_double) / denominator
    if (.not. ieee_is_finite(log_pressure) .or. &
        log_pressure > log10(real(huge(output%saturation_pressure_pa), c_double)) .or. &
        log_pressure < log10(real(tiny(output%saturation_pressure_pa), c_double))) return
    pressure = 10.0_c_double ** log_pressure
    if (.not. ieee_is_finite(pressure) .or. pressure <= 0.0_c_double) return

    concentration_difference = pressure / real(liquid_temperature_k, c_double) - &
        real(vapour_partial_pressure_pa, c_double) / real(vapour_temperature_k, c_double)
    flux = real(params%mass_transfer_coefficient_m_s, c_double) * &
        real(params%molar_mass_kg_mol, c_double) / gas_constant * concentration_difference
    transfer = flux * real(params%surface_area_m2, c_double) * real(dt, c_double)
    if (transfer >= 0.0_c_double) then
      transfer = min(transfer, real(liquid_mass_kg, c_double))
    else
      transfer = max(transfer, -real(vapour_mass_kg, c_double))
    end if
    if (.not. ieee_is_finite(transfer) .or. abs(transfer) > real(huge(output%transferred_mass_kg), c_double)) return
    if (abs(transfer * real(params%latent_heat_j_kg, c_double)) > &
        real(huge(output%latent_energy_j), c_double)) return
    output%saturation_pressure_pa = real(pressure, c_float)
    output%transferred_mass_kg = real(transfer, c_float)
    output%latent_energy_j = real(transfer * real(params%latent_heat_j_kg, c_double), c_float)
    if (.not. ieee_is_finite(output%latent_energy_j)) then
      output%saturation_pressure_pa = 0.0_c_float
      output%transferred_mass_kg = 0.0_c_float
      output%latent_energy_j = 0.0_c_float
      return
    end if
    status = 1_c_int
  end subroutine

  ! Spalding-corrected binary-gas-film transfer. The base km is supplied by
  ! the caller (for example Sh*D/d); total pressure and carrier molecular
  ! mass define the surface/bulk vapour mass fractions. Boiling is rejected.
  subroutine inertial_antoine_mass_transfer_stefan_kernel(params, liquid_temperature_k, &
      vapour_temperature_k, vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, &
      dt, output, status) bind(c, name='inertial_antoine_mass_transfer_stefan_kernel')
    type(antoine_stefan_params_c), intent(in) :: params
    real(c_float), value :: liquid_temperature_k, vapour_temperature_k
    real(c_float), value :: vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, dt
    type(antoine_mass_transfer_output_c), intent(out) :: output
    integer(c_int), intent(out) :: status
    real(c_double), parameter :: gas_constant = 8.31446261815324_c_double
    type(antoine_mass_transfer_output_c) :: linear_output
    real(c_double) :: pressure, surface_x, bulk_x, vapour_molar_mass, carrier_molar_mass
    real(c_double) :: surface_y, bulk_y, mixture_molar_mass, film_temperature, density
    real(c_double) :: log_drive, flux, transfer, latent
    integer(c_int) :: linear_status

    output%saturation_pressure_pa = 0.0_c_float
    output%transferred_mass_kg = 0.0_c_float
    output%latent_energy_j = 0.0_c_float
    status = 0_c_int
    pressure = real(params%total_pressure_pa, c_double)
    carrier_molar_mass = real(params%carrier_molar_mass_kg_mol, c_double)
    if (.not. ieee_is_finite(params%total_pressure_pa) .or. pressure <= 0.0_c_double .or. &
        .not. ieee_is_finite(params%carrier_molar_mass_kg_mol) .or. &
        carrier_molar_mass <= 0.0_c_double .or. &
        .not. ieee_is_finite(vapour_partial_pressure_pa) .or. &
        real(vapour_partial_pressure_pa, c_double) > pressure) return

    call inertial_antoine_mass_transfer_kernel(params%base, liquid_temperature_k, &
        vapour_temperature_k, vapour_partial_pressure_pa, liquid_mass_kg, vapour_mass_kg, &
        dt, linear_output, linear_status)
    if (linear_status /= 1_c_int) return
    output%saturation_pressure_pa = linear_output%saturation_pressure_pa
    if (real(linear_output%saturation_pressure_pa, c_double) >= pressure) return

    surface_x = real(linear_output%saturation_pressure_pa, c_double) / pressure
    bulk_x = real(vapour_partial_pressure_pa, c_double) / pressure
    vapour_molar_mass = real(params%base%molar_mass_kg_mol, c_double)
    surface_y = surface_x * vapour_molar_mass / &
        (surface_x*vapour_molar_mass + (1.0_c_double-surface_x)*carrier_molar_mass)
    bulk_y = bulk_x * vapour_molar_mass / &
        (bulk_x*vapour_molar_mass + (1.0_c_double-bulk_x)*carrier_molar_mass)
    if (.not. ieee_is_finite(surface_y) .or. .not. ieee_is_finite(bulk_y) .or. &
        surface_y < 0.0_c_double .or. surface_y >= 1.0_c_double .or. &
        bulk_y < 0.0_c_double .or. bulk_y >= 1.0_c_double) return
    log_drive = log(1.0_c_double-bulk_y) - log(1.0_c_double-surface_y)
    film_temperature = 0.5_c_double * &
        (real(liquid_temperature_k,c_double)+real(vapour_temperature_k,c_double))
    mixture_molar_mass = bulk_x*vapour_molar_mass + (1.0_c_double-bulk_x)*carrier_molar_mass
    density = pressure*mixture_molar_mass/(gas_constant*film_temperature)
    if (.not. ieee_is_finite(log_drive) .or. .not. ieee_is_finite(density) .or. &
        film_temperature <= 0.0_c_double .or. density <= 0.0_c_double) return
    flux = real(params%base%mass_transfer_coefficient_m_s,c_double) * density * log_drive
    transfer = flux * real(params%base%surface_area_m2,c_double) * real(dt,c_double)
    if (transfer >= 0.0_c_double) then
      transfer = min(transfer,real(liquid_mass_kg,c_double))
    else
      transfer = max(transfer,-real(vapour_mass_kg,c_double))
    end if
    latent = transfer*real(params%base%latent_heat_j_kg,c_double)
    if (.not. ieee_is_finite(transfer) .or. .not. ieee_is_finite(latent) .or. &
        abs(transfer) > real(huge(output%transferred_mass_kg),c_double) .or. &
        abs(latent) > real(huge(output%latent_energy_j),c_double)) return
    output%transferred_mass_kg = real(transfer,c_float)
    output%latent_energy_j = real(latent,c_float)
    status = 1_c_int
  end subroutine

  pure real(c_float) function saturate(x)
    real(c_float), value :: x
    saturate = max(0.0_c_float, min(1.0_c_float, x))
  end function

  pure subroutine sodium_excitation_rates(te_ev, q_up, q_down)
    real(c_double), intent(in) :: te_ev
    real(c_double), intent(out) :: q_up(2), q_down(2)
    real(c_double), parameter :: pi = 3.14159265358979323846_c_double
    real(c_double), parameter :: electron_mass = 9.1093837139e-31_c_double
    real(c_double), parameter :: elementary_charge = 1.602176634e-19_c_double
    ! Phelps-Lin fitted total Na(3s->3p) excitation cross section. The fit
    ! threshold and coefficients are tabulated by Igenbergs (2007), Table 5.3.
    real(c_double), parameter :: delta_ev = 2.09937_c_double
    real(c_double), parameter :: low_ev = 2.11032_c_double
    real(c_double), parameter :: fit_a(5) = &
      [-18.9092_c_double, 27.9468_c_double, 11.2965_c_double, &
       23.0811_c_double, 27.2262_c_double]
    real(c_double), parameter :: fit_power = 1.1869_c_double
    real(c_double), parameter :: fit_scale = 13.9771_c_double
    real(c_double), parameter :: energy_ev(2) = &
      [16956.17025_c_double, 16973.36619_c_double] * 1.2398419843320026e-4_c_double
    real(c_double), parameter :: oscillator_strength(2) = [0.3199852_c_double, 0.6407546_c_double]
    real(c_double), parameter :: upper_weight(2) = [2.0_c_double, 4.0_c_double]
    integer, parameter :: intervals = 160
    real(c_double) :: temperature_j, x, step, e_ev, ratio, bracket
    real(c_double) :: sigma_cm2, integral, ordinate, multiplier, total_rate
    real(c_double) :: oscillator_sum, lower_weight
    integer :: i, j

    ! Maxwellian rate coefficient <sigma*v> from the published fitted cross
    ! section. Map x in [0,1] to E=E_low+40*kT*x^2; this resolves the steep
    ! threshold region while retaining the Maxwellian tail, using Simpson.
    temperature_j = te_ev * elementary_charge
    step = 1.0_c_double / real(intervals, c_double)
    integral = 0.0_c_double
    do j = 0, intervals
      x = step*real(j, c_double)
      e_ev = low_ev + 40.0_c_double*te_ev*x*x
      ratio = e_ev/delta_ev
      bracket = fit_a(1) + fit_a(2)/ratio + fit_a(3)/(ratio*ratio) + &
        fit_a(4)/(ratio*ratio*ratio) + fit_a(5)*log(ratio)
      sigma_cm2 = fit_scale*1.0e-16_c_double/e_ev * &
        ((e_ev-delta_ev)/e_ev)**fit_power * bracket
      ordinate = e_ev*max(0.0_c_double,sigma_cm2)*1.0e-4_c_double * &
        exp(-e_ev/te_ev)*(80.0_c_double*te_ev*x)
      if (j == 0 .or. j == intervals) then
        multiplier = 1.0_c_double
      else if (mod(j,2) == 0) then
        multiplier = 2.0_c_double
      else
        multiplier = 4.0_c_double
      end if
      integral = integral + multiplier*ordinate
    end do
    integral = integral*step/3.0_c_double
    total_rate = sqrt(8.0_c_double/(pi*electron_mass)) * elementary_charge**2 * &
      integral/(temperature_j**1.5_c_double)
    oscillator_sum = sum(oscillator_strength)
    lower_weight = 2.0_c_double
    do i = 1, 2
      q_up(i) = total_rate * oscillator_strength(i)/oscillator_sum
      q_down(i) = q_up(i)*lower_weight/upper_weight(i)*exp(energy_ev(i)/te_ev)
    end do
    ! q_up/down are bimolecular coefficients in m^3/s. The unresolved
    ! multiplet fit is divided between fine-structure lines by oscillator
    ! strength; reverse rates follow Maxwellian detailed balance.
  end subroutine

  subroutine inertial_sodium_photon_reset_kernel(state) &
      bind(c, name='inertial_sodium_photon_reset_kernel')
    type(sodium_photon_state_c), intent(out) :: state
    state%upper_density_m3 = 0.0_c_float
  end subroutine

  subroutine inertial_sodium_photon_step_kernel(state, params, dt, output, status) &
      bind(c, name='inertial_sodium_photon_step_kernel')
    type(sodium_photon_state_c), intent(inout) :: state
    type(sodium_photon_params_c), intent(in) :: params
    real(c_float), value :: dt
    type(sodium_photon_output_c), intent(out) :: output
    integer(c_int), intent(out) :: status
    real(c_float) :: unused_gas_heating
    unused_gas_heating = 0.0_c_float
    call sodium_photon_step_core(state, params, dt, 0.0_c_float, output, unused_gas_heating, status)
  end subroutine

  ! Optional collision quenching API. The caller supplies the summed first-
  ! order quenching rate from all gas partners; no gas-specific rate is guessed.
  subroutine inertial_sodium_photon_step_quenched_kernel(state, params, quench_rate_s, dt, &
      output, gas_heating_w, status) bind(c, name='inertial_sodium_photon_step_quenched_kernel')
    type(sodium_photon_state_c), intent(inout) :: state
    type(sodium_photon_params_c), intent(in) :: params
    real(c_float), value :: quench_rate_s, dt
    type(sodium_photon_output_c), intent(out) :: output
    real(c_float), intent(out) :: gas_heating_w
    integer(c_int), intent(out) :: status
    call sodium_photon_step_core(state, params, dt, quench_rate_s, output, gas_heating_w, status)
  end subroutine

  subroutine sodium_photon_step_core(state, params, dt, quench_rate_s, output, gas_heating_w, status)
    type(sodium_photon_state_c), intent(inout) :: state
    type(sodium_photon_params_c), intent(in) :: params
    real(c_float), value :: dt, quench_rate_s
    type(sodium_photon_output_c), intent(out) :: output
    real(c_float), intent(out) :: gas_heating_w
    integer(c_int), intent(out) :: status
    real(c_double), parameter :: elementary_charge = 1.602176634e-19_c_double
    real(c_double), parameter :: energy_cm_to_ev = 1.2398419843320026e-4_c_double
    real(c_double), parameter :: wavelength_nm(2) = [589.592424_c_double, 588.995095_c_double]
    real(c_double), parameter :: einstein_a(2) = [6.14e7_c_double, 6.16e7_c_double]
    real(c_double), parameter :: cm1(2) = [16956.17025_c_double, 16973.36619_c_double]
    real(c_double) :: q_up(2), q_down(2), excitation(2), deexcitation(2), decay(2)
    real(c_double) :: m11, m12, m21, m22, determinant, half_trace, half_difference
    real(c_double) :: eigen_radius, eplus, eminus, c0, c1, e11, e12, e21, e22
    real(c_double) :: equilibrium(2), initial(2), difference(2), final_pop(2), integrated(2)
    real(c_double) :: product(2), integral_delta(2), sodium, volume, dt64, escape
    real(c_double) :: ground_integral, photon_rate(2), line_power(2), mean_upper(2), electron_power
    real(c_double) :: quench, gas_heating, stored_energy_rate, balance_residual, balance_scale
    real(c_double) :: x, y, z, xb, yb, zb, r, g, b, rgb_sum, te, ne
    integer :: i

    status = 0_c_int
    output%rgb = 0.0_c_float
    output%line_power_w = 0.0_c_float
    output%photon_rate_s = 0.0_c_float
    output%upper_density_m3 = state%upper_density_m3
    output%visible_flux_lm = 0.0_c_float
    output%radiant_power_w = 0.0_c_float
    output%electron_energy_loss_w = 0.0_c_float
    gas_heating_w = 0.0_c_float
    te = real(params%electron_temperature_ev, c_double)
    ne = real(params%electron_density_m3, c_double)
    sodium = real(params%sodium_density_m3, c_double)
    volume = real(params%volume_m3, c_double)
    escape = real(params%escape_probability, c_double)
    quench = real(quench_rate_s, c_double)
    dt64 = real(dt, c_double)
    if (.not. ieee_is_finite(dt) .or. dt < 0.0_c_float .or. dt > 60.0_c_float .or. &
        .not. ieee_is_finite(params%electron_temperature_ev) .or. te < 0.01_c_double .or. te > 100.0_c_double .or. &
        .not. ieee_is_finite(params%electron_density_m3) .or. ne < 0.0_c_double .or. &
        .not. ieee_is_finite(params%sodium_density_m3) .or. sodium < 0.0_c_double .or. &
        .not. ieee_is_finite(params%volume_m3) .or. volume <= 0.0_c_double .or. &
        .not. ieee_is_finite(params%escape_probability) .or. escape < 0.0_c_double .or. escape > 1.0_c_double .or. &
        .not. ieee_is_finite(quench_rate_s) .or. quench < 0.0_c_double .or. &
        any(.not. ieee_is_finite(state%upper_density_m3)) .or. any(state%upper_density_m3 < 0.0_c_float) .or. &
        sum(real(state%upper_density_m3, c_double)) > sodium*(1.0_c_double + 1.0e-6_c_double)) return

    initial = real(state%upper_density_m3, c_double)
    final_pop = initial
    integrated = initial*dt64
    call sodium_excitation_rates(te, q_up, q_down)
    excitation = ne*q_up
    deexcitation = ne*q_down
    ! Escape-probability closure: only the fraction of spontaneous decays
    ! that escapes is a net radiative loss from the cell. The remainder stays
    ! in the excited-state energy reservoir until a later collisional or
    ! escaping transition, instead of disappearing from the energy ledger.
    decay = escape*einstein_a + deexcitation + quench
    if (dt64 > 0.0_c_double) then
      m11 = -(excitation(1) + decay(1))
      m12 = -excitation(1)
      m21 = -excitation(2)
      m22 = -(excitation(2) + decay(2))
      if (maxval(abs([m11,m12,m21,m22])) == 0.0_c_double) then
        ! No collisional or escaping radiative transition: the upper-state
        ! inventory simply remains stored, including at beta=0 and ne=0.
        final_pop = initial
        integrated = initial*dt64
      else
        determinant = m11*m22 - m12*m21
        if (.not. ieee_is_finite(determinant) .or. determinant <= 0.0_c_double) return
        equilibrium(1) = excitation(1)*sodium*decay(2)/determinant
        equilibrium(2) = excitation(2)*sodium*decay(1)/determinant
        difference = initial-equilibrium

        ! Exact 2x2 matrix exponential avoids explicit-step instability when
        ! the 3p lifetime is tens of nanoseconds but dt is a game frame.
        half_trace = 0.5_c_double*(m11+m22)
        half_difference = 0.5_c_double*(m11-m22)
        eigen_radius = sqrt(max(0.0_c_double, half_difference**2 + m12*m21))
        eplus = exp(min(0.0_c_double, (half_trace+eigen_radius)*dt64))
        eminus = exp(min(0.0_c_double, (half_trace-eigen_radius)*dt64))
        c0 = 0.5_c_double*(eplus+eminus)
        if (eigen_radius > 1.0e-20_c_double) then
          c1 = (eplus-eminus)/(2.0_c_double*eigen_radius)
        else
          c1 = dt64*exp(half_trace*dt64)
        end if
        e11 = c0+c1*half_difference
        e12 = c1*m12
        e21 = c1*m21
        e22 = c0-c1*half_difference
        final_pop(1) = equilibrium(1)+e11*difference(1)+e12*difference(2)
        final_pop(2) = equilibrium(2)+e21*difference(1)+e22*difference(2)
        product(1) = (e11-1.0_c_double)*difference(1)+e12*difference(2)
        product(2) = e21*difference(1)+(e22-1.0_c_double)*difference(2)
        integral_delta(1) = (m22*product(1)-m12*product(2))/determinant
        integral_delta(2) = (-m21*product(1)+m11*product(2))/determinant
        integrated = equilibrium*dt64+integral_delta
        if (.not. all(ieee_is_finite(final_pop)) .or. .not. all(ieee_is_finite(integrated))) return
        final_pop(1) = max(0.0_c_double, min(sodium, final_pop(1)))
        final_pop(2) = max(0.0_c_double, min(sodium-final_pop(1), final_pop(2)))
        integrated = max(0.0_c_double, integrated)
      end if
    end if

    if (dt64 > 0.0_c_double) then
      mean_upper = integrated/dt64
    else
      mean_upper = initial
    end if

    ! Treat quenching as thermalized within this step. If a partner's product
    ! states store energy or emit later, those states need their own model.
    ! This energy is distinct from electron_energy_loss_w and emitted light.
    gas_heating = 0.0_c_double
    do i = 1, 2
      gas_heating = gas_heating + volume*quench*mean_upper(i) * &
        cm1(i)*energy_cm_to_ev*1.602176634e-19_c_double
    end do

    do i = 1, 2
      photon_rate(i) = escape*einstein_a(i)*volume*mean_upper(i)
      ! Use the transition energy in vacuum from the tabulated wavenumber.
      ! `wavelength_nm` is the observed air wavelength used for CIE color.
      line_power(i) = photon_rate(i)*cm1(i)*energy_cm_to_ev*elementary_charge
    end do
    ground_integral = max(0.0_c_double, sodium*dt64-sum(integrated))
    electron_power = 0.0_c_double
    if (dt64 > 0.0_c_double) then
      do i = 1, 2
        electron_power = electron_power + volume*cm1(i)*energy_cm_to_ev*1.602176634e-19_c_double * &
          (excitation(i)*ground_integral-deexcitation(i)*integrated(i))/dt64
      end do
      stored_energy_rate = 0.0_c_double
      do i = 1, 2
        stored_energy_rate = stored_energy_rate + volume*cm1(i)*energy_cm_to_ev * &
          elementary_charge*(final_pop(i)-initial(i))/dt64
      end do
      ! Collisional electron energy must equal escaping photons, gas heating,
      ! and the change in the stored 3p excitation inventory. Reject a step
      ! if population clipping or numerical failure breaks that ledger.
      balance_residual = electron_power - (sum(line_power)+gas_heating+stored_energy_rate)
      balance_scale = max(abs(electron_power), abs(sum(line_power))+abs(gas_heating)+ &
        abs(stored_energy_rate), 1.0e-30_c_double)
      if (.not. ieee_is_finite(balance_residual) .or. &
          abs(balance_residual) > 1.0e-6_c_double*balance_scale + 1.0e-24_c_double) return
    end if

    x = 0.0_c_double; y = 0.0_c_double; z = 0.0_c_double
    do i = 1, 2
      call cie1931_2deg(wavelength_nm(i), xb, yb, zb)
      x = x+line_power(i)*xb
      y = y+line_power(i)*yb
      z = z+line_power(i)*zb
    end do
    r = max(0.0_c_double,  3.2406_c_double*x-1.5372_c_double*y-0.4986_c_double*z)
    g = max(0.0_c_double, -0.9689_c_double*x+1.8758_c_double*y+0.0415_c_double*z)
    b = max(0.0_c_double,  0.0557_c_double*x-0.2040_c_double*y+1.0570_c_double*z)
    rgb_sum = r+g+b
    if (rgb_sum > 1.0e-30_c_double) output%rgb = real([r/rgb_sum, g/rgb_sum, b/rgb_sum], c_float)
    output%visible_flux_lm = real(683.0_c_double*y, c_float)
    output%line_power_w = real(line_power, c_float)
    output%photon_rate_s = real(photon_rate, c_float)
    output%upper_density_m3 = real(final_pop, c_float)
    output%radiant_power_w = real(sum(line_power), c_float)
    output%electron_energy_loss_w = real(electron_power, c_float)
    if (.not. ieee_is_finite(gas_heating) .or. gas_heating > real(huge(gas_heating_w), c_double)) return
    gas_heating_w = real(gas_heating, c_float)
    state%upper_density_m3 = real(final_pop, c_float)
    status = 1_c_int
  end subroutine

  subroutine inertial_discharge_lamp_reset(state, params) bind(c, name='inertial_discharge_lamp_reset')
    type(discharge_lamp_state_c), intent(out) :: state
    type(discharge_lamp_params_c), intent(in) :: params
    state%powered = 0_c_int
    state%ignited = 0_c_int
    state%electron_density = 0.0_c_float
    state%excitation = 0.0_c_float
    state%gas_temperature = params%ambient_temperature
    state%arc_current = 0.0_c_float
    state%ballast_current = 0.0_c_float
    state%restrike_remaining = 0.0_c_float
    state%phase = 0.0_c_float
  end subroutine

  subroutine inertial_discharge_lamp_step(state, params, dt, output) bind(c, name='inertial_discharge_lamp_step')
    type(discharge_lamp_state_c), intent(inout) :: state
    type(discharge_lamp_params_c), intent(in) :: params
    real(c_float), value :: dt
    type(discharge_lamp_output_c), intent(out) :: output
    type(discharge_lamp_output_c) :: part
    real(c_float) :: remaining, h, line_energy(3), flicker_integral, arc_energy

    ! Preserve elapsed time even after a slow frame. A bounded substep keeps
    ! the explicit rate equations stable; dt=0 only refreshes the output.
    remaining = max(0.0_c_float, dt)
    if (remaining == 0.0_c_float) then
      call discharge_substep(state, params, 0.0_c_float, output)
      return
    end if
    line_energy = 0.0_c_float
    flicker_integral = 0.0_c_float
    arc_energy = 0.0_c_float
    do while (remaining > 0.0_c_float)
      h = min(remaining, 0.01_c_float)
      call discharge_substep(state, params, h, part)
      line_energy = line_energy + part%line_power*h
      flicker_integral = flicker_integral + part%flicker*h
      arc_energy = arc_energy + part%electrical_power*h
      output = part
      remaining = max(0.0_c_float, remaining - h)
    end do
    output%line_power = line_energy / dt
    output%flicker = flicker_integral / dt
    output%electrical_power = arc_energy / dt
    call finalize_discharge_output(params, output)
  end subroutine

  subroutine inertial_discharge_lamp_reset_v2(state, params) bind(c, name='inertial_discharge_lamp_reset_v2_kernel')
    type(discharge_lamp_state_c), intent(out) :: state
    type(discharge_lamp_params_v2_c), intent(in) :: params
    call inertial_discharge_lamp_reset(state, params%base)
  end subroutine

  subroutine inertial_discharge_lamp_step_v2(state, params, dt, output) &
      bind(c, name='inertial_discharge_lamp_step_v2_kernel')
    type(discharge_lamp_state_c), intent(inout) :: state
    type(discharge_lamp_params_v2_c), intent(in) :: params
    real(c_float), value :: dt
    type(discharge_lamp_output_v2_c), intent(out) :: output
    type(discharge_lamp_output_c) :: part
    real(c_float) :: remaining, h, line_energy(3), flicker_integral
    real(c_float) :: arc_energy, input_energy

    remaining = max(0.0_c_float, dt)
    line_energy = 0.0_c_float
    flicker_integral = 0.0_c_float
    arc_energy = 0.0_c_float
    input_energy = 0.0_c_float
    if (remaining == 0.0_c_float) then
      call discharge_substep(state, params%base, 0.0_c_float, part, params%arc_voltage)
      output%base = part
      output%input_power_w = part%electrical_power / params%ballast_efficiency
      output%ballast_loss_w = max(0.0_c_float, output%input_power_w - part%electrical_power)
      return
    end if
    do while (remaining > 0.0_c_float)
      h = min(remaining, 0.01_c_float)
      call discharge_substep(state, params%base, h, part, params%arc_voltage)
      line_energy = line_energy + part%line_power*h
      flicker_integral = flicker_integral + part%flicker*h
      arc_energy = arc_energy + part%electrical_power*h
      input_energy = input_energy + part%electrical_power / params%ballast_efficiency*h
      output%base = part
      remaining = max(0.0_c_float, remaining-h)
    end do
    output%base%line_power = line_energy/dt
    output%base%flicker = flicker_integral/dt
    output%base%electrical_power = arc_energy/dt
    output%input_power_w = input_energy/dt
    output%ballast_loss_w = max(0.0_c_float, output%input_power_w-output%base%electrical_power)
    call finalize_discharge_output(params%base, output%base)
  end subroutine

  subroutine discharge_substep(state, params, dt, output, arc_voltage_override)
    type(discharge_lamp_state_c), intent(inout) :: state
    type(discharge_lamp_params_c), intent(in) :: params
    real(c_float), value :: dt
    type(discharge_lamp_output_c), intent(out) :: output
    real(c_float), optional, intent(in) :: arc_voltage_override
    real(c_float) :: h, voltage, target_i, ionisation, recombination, collision
    real(c_float) :: heat, cooling, flick, warm_factor, thermal_factor, electrical, injected, stored, decay, weight
    real(c_float) :: phase_start, angular_step, flicker_wave, old_temperature, thermal_capacity, gas_heat_capacity
    real(c_float) :: arc_voltage
    integer :: i

    h = max(0.0_c_float, min(dt, 0.05_c_float))
    voltage = max(0.0_c_float, params%supply_voltage)
    phase_start = state%phase
    angular_step = 628.3185307_c_float * h ! Twice 50 Hz mains frequency.
    state%phase = modulo(phase_start + angular_step, 6.2831853_c_float)

    if (state%powered == 0_c_int .or. voltage <= 0.0_c_float) then
      state%ignited = 0_c_int
      state%restrike_remaining = max(state%restrike_remaining, params%restrike_seconds)
      state%ballast_current = max(0.0_c_float, state%ballast_current * (1.0_c_float - 8.0_c_float*h))
      state%arc_current = 0.0_c_float
      state%electron_density = max(0.0_c_float, state%electron_density * (1.0_c_float - 10.0_c_float*h))
    else
      state%restrike_remaining = max(0.0_c_float, state%restrike_remaining - h)
      warm_factor = saturate((state%gas_temperature - params%ambient_temperature) / 40.0_c_float)
      ! A cold HID arc starts at a lower arc voltage, so the ballast allows a
      ! temporary current above its hot operating value. As sodium vapour
      ! pressure and arc voltage rise with temperature, current settles back
      ! toward the rated ballast current. Use a separate, slower thermal
      ! ramp than the restrike warm_factor above.
      thermal_factor = saturate((state%gas_temperature - params%ambient_temperature) / 120.0_c_float)
      if (state%ignited == 0_c_int .and. state%restrike_remaining <= 0.0_c_float .and. &
          voltage >= max(1.0_c_float, params%ignition_field) * (0.78_c_float + 0.22_c_float*warm_factor)) then
        state%ignited = 1_c_int
        state%electron_density = max(state%electron_density, 0.04_c_float)
      end if
      target_i = merge(max(0.0_c_float, params%nominal_current) * &
        (1.0_c_float + 1.5_c_float * (1.0_c_float - thermal_factor)), &
        0.0_c_float, state%ignited /= 0_c_int)
      state%ballast_current = state%ballast_current + &
        (target_i - state%ballast_current) * min(1.0_c_float, h * max(1.0_c_float, params%ballast_response))
      ionisation = saturate(voltage / max(1.0_c_float, params%ignition_field)) * state%ballast_current * 3.2_c_float
      ! For this normalized 0D state, use fill-gas number density as the
      ! pressure scale: binary electron-ion recombination is proportional to
      ! density. The 0.55 /s coefficient is calibrated model data at 1 atm,
      ! not a universal plasma rate constant.
      recombination = state%electron_density * state%electron_density * &
        0.55_c_float * max(0.0_c_float, params%gas_pressure)
      state%electron_density = saturate(state%electron_density + h*(ionisation - recombination))
      if (state%electron_density < 0.006_c_float) state%ignited = 0_c_int
      state%arc_current = state%ballast_current * saturate(state%electron_density * 1.8_c_float)
    end if

    ! excitation holds energy (J), line_power is emitted radiant power (W).
    ! The line weights and decay constants are provisional lamp profile data.
    ! Radiated energy is drawn from this reservoir, including after switch-off.
    ! This legacy parameter set has no separate arc voltage or ballast-loss
    ! field, so voltage*current is the lumped power deposited in the lamp.
    arc_voltage = voltage
    if (present(arc_voltage_override)) arc_voltage = max(0.0_c_float, min(voltage, arc_voltage_override))
    electrical = arc_voltage * state%arc_current
    if (h > 1.0e-8_c_float) then
      flicker_wave = (cos(phase_start) - cos(phase_start + angular_step)) / angular_step
    else
      flicker_wave = sin(phase_start)
    end if
    flick = max(0.0_c_float, 1.0_c_float + min(1.0_c_float, max(0.0_c_float, &
      params%flicker_strength)) * 0.5_c_float * flicker_wave)
    injected = min(electrical, electrical * saturate(params%visible_efficiency) * flick)
    do i = 1, 3
      weight = real(i, c_float) / 6.0_c_float
      stored = max(0.0_c_float, state%excitation(i)) + injected * weight * h
      decay = 6.0_c_float + 1.5_c_float * real(i, c_float)
      if (h > 0.0_c_float) then
        state%excitation(i) = stored * exp(-decay*h)
        output%line_power(i) = (stored - state%excitation(i)) / h
      else
        output%line_power(i) = stored * decay
      end if
    end do
    heat = max(0.0_c_float, electrical - injected)
    cooling = max(0.0_c_float, params%cooling_rate)
    ! `thermal_mass` is the effective heat capacity of the lamp hardware.
    ! Add the sealed fill gas at its initial ideal-gas inventory. A monatomic
    ! fill-gas Cv (3R/2) is a reasonable first-order approximation for argon;
    ! using the ambient fill pressure keeps the inventory constant as it heats.
    gas_heat_capacity = 1.5_c_float * max(0.0_c_float, params%gas_pressure) * &
      101325.0_c_float * max(0.0_c_float, params%volume_l) * 1.0e-3_c_float / &
      max(1.0_c_float, params%ambient_temperature)
    thermal_capacity = max(1.0e-6_c_float, params%thermal_mass + gas_heat_capacity)
    old_temperature = state%gas_temperature
    if (cooling > 1.0e-8_c_float) then
      decay = exp(-cooling*h/thermal_capacity)
      state%gas_temperature = params%ambient_temperature + &
        (old_temperature-params%ambient_temperature)*decay + (heat/cooling)*(1.0_c_float-decay)
    else
      state%gas_temperature = old_temperature + h*heat/thermal_capacity
    end if
    state%gas_temperature = max(params%ambient_temperature, state%gas_temperature)
    output%flicker = flick
    output%electrical_power = electrical
    output%arc_current = state%arc_current
    output%gas_temperature = state%gas_temperature
    output%ignited = state%ignited
    call finalize_discharge_output(params, output)
  end subroutine

  subroutine finalize_discharge_output(params, output)
    type(discharge_lamp_params_c), intent(in) :: params
    type(discharge_lamp_output_c), intent(inout) :: output
    real(c_float) :: band_rgb(3), band_sum
    integer :: i
    output%rgb = 0.0_c_float
    do i = 1, 3
      band_rgb = max(0.0_c_float, params%line_rgb((i-1)*3+1:(i-1)*3+3))
      band_sum = sum(band_rgb)
      if (band_sum > 1.0e-20_c_float) then
        ! line_rgb stores a display chromaticity hint for each broad band,
        ! not a radiometric gain. Normalize it so its magnitude cannot create
        ! more visible power than the band's emitted radiant watts.
        output%rgb = output%rgb + output%line_power(i)*(band_rgb/band_sum)
      end if
    end do
    ! Approximate photopic weighting from the resulting linear-sRGB energy.
    ! The band hints are not wavelength-resolved spectra; callers needing
    ! accurate lumens should replace this with the CIE spectral-light export.
    output%visible_intensity = 683.0_c_float * max(0.0_c_float, &
      0.2126_c_float*output%rgb(1) + 0.7152_c_float*output%rgb(2) + 0.0722_c_float*output%rgb(3))
    output%radiant_power = sum(output%line_power)
  end subroutine

  ! Convert three monochromatic radiant-power bands to photopic lumens and
  ! linear sRGB chromaticity using the Wyman-Sloan-Shirley analytic CIE 1931 fit.
  subroutine inertial_spectral_light_kernel(power_w, wavelength_nm, output) &
      bind(c, name='inertial_spectral_light_kernel')
    real(c_float), intent(in) :: power_w(3), wavelength_nm(3)
    type(spectral_light_output_c), intent(out) :: output
    real(c_double) :: x, y, z, xx, yy, zz, r, g, b, total
    integer :: i
    x = 0.0_c_double; y = 0.0_c_double; z = 0.0_c_double
    do i = 1, 3
      call cie1931_2deg(real(wavelength_nm(i), c_double), xx, yy, zz)
      x = x + real(power_w(i), c_double)*xx
      y = y + real(power_w(i), c_double)*yy
      z = z + real(power_w(i), c_double)*zz
    end do
    r = max(0.0_c_double,  3.2406_c_double*x - 1.5372_c_double*y - 0.4986_c_double*z)
    g = max(0.0_c_double, -0.9689_c_double*x + 1.8758_c_double*y + 0.0415_c_double*z)
    b = max(0.0_c_double,  0.0557_c_double*x - 0.2040_c_double*y + 1.0570_c_double*z)
    total = r + g + b
    if (total > 1.0e-30_c_double) then
      output%rgb = real([r/total, g/total, b/total], c_float)
    else
      output%rgb = 0.0_c_float
    end if
    output%luminous_flux_lm = real(683.0_c_double*y, c_float)
    output%radiant_power_w = sum(power_w)
  end subroutine

  ! Variable-resolution spectrum. Each input power is the integrated radiant
  ! watts represented by that wavelength sample or bin, not W/nm.
  subroutine inertial_spectral_light_n_kernel(power_w, wavelength_nm, count, output) &
      bind(c, name='inertial_spectral_light_n_kernel')
    real(c_float), intent(in) :: power_w(*), wavelength_nm(*)
    integer(c_int), value :: count
    type(spectral_light_output_c), intent(out) :: output
    real(c_double) :: x, y, z, xx, yy, zz, r, g, b, total, radiant
    integer :: i
    output%rgb = 0.0_c_float
    output%luminous_flux_lm = 0.0_c_float
    output%radiant_power_w = 0.0_c_float
    if (count < 1_c_int .or. count > 4096_c_int) return
    x = 0.0_c_double; y = 0.0_c_double; z = 0.0_c_double; radiant = 0.0_c_double
    do i = 1, count
      call cie1931_2deg(real(wavelength_nm(i), c_double), xx, yy, zz)
      x = x + real(power_w(i), c_double)*xx
      y = y + real(power_w(i), c_double)*yy
      z = z + real(power_w(i), c_double)*zz
      radiant = radiant + real(power_w(i), c_double)
    end do
    r = max(0.0_c_double,  3.2406_c_double*x - 1.5372_c_double*y - 0.4986_c_double*z)
    g = max(0.0_c_double, -0.9689_c_double*x + 1.8758_c_double*y + 0.0415_c_double*z)
    b = max(0.0_c_double,  0.0557_c_double*x - 0.2040_c_double*y + 1.0570_c_double*z)
    total = r + g + b
    if (total > 1.0e-30_c_double) output%rgb = real([r/total, g/total, b/total], c_float)
    output%luminous_flux_lm = real(683.0_c_double*y, c_float)
    output%radiant_power_w = real(radiant, c_float)
  end subroutine

  pure subroutine cie1931_2deg(wavelength, xbar, ybar, zbar)
    real(c_double), intent(in) :: wavelength
    real(c_double), intent(out) :: xbar, ybar, zbar
    real(c_double) :: x0, x1, x2, y0, y1, z0, z1
    xbar = 0.0_c_double; ybar = 0.0_c_double; zbar = 0.0_c_double
    if (wavelength < 360.0_c_double .or. wavelength > 830.0_c_double) return
    x0 = wavelength - 442.0_c_double
    x1 = wavelength - 599.8_c_double
    x2 = wavelength - 501.1_c_double
    xbar = 0.362_c_double*cie_gaussian(x0, 0.0624_c_double, 0.0374_c_double) + &
           1.056_c_double*cie_gaussian(x1, 0.0264_c_double, 0.0323_c_double) - &
           0.065_c_double*cie_gaussian(x2, 0.0490_c_double, 0.0382_c_double)
    y0 = wavelength - 568.8_c_double
    y1 = wavelength - 530.9_c_double
    ybar = 0.821_c_double*cie_gaussian(y0, 0.0213_c_double, 0.0247_c_double) + &
           0.286_c_double*cie_gaussian(y1, 0.0613_c_double, 0.0322_c_double)
    z0 = wavelength - 437.0_c_double
    z1 = wavelength - 459.0_c_double
    zbar = 1.217_c_double*cie_gaussian(z0, 0.0845_c_double, 0.0278_c_double) + &
           0.681_c_double*cie_gaussian(z1, 0.0385_c_double, 0.0725_c_double)
    xbar = max(0.0_c_double, xbar)
    ybar = max(0.0_c_double, ybar)
    zbar = max(0.0_c_double, zbar)
  end subroutine

  pure real(c_double) function cie_gaussian(offset, left_width, right_width)
    real(c_double), intent(in) :: offset, left_width, right_width
    real(c_double) :: inverse_width
    inverse_width = merge(left_width, right_width, offset < 0.0_c_double)
    cie_gaussian = exp(-0.5_c_double*(offset*inverse_width)**2)
  end function
end module gas_discharge_mod
