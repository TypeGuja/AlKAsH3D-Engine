! Finite-residence thermal NO formation for lean engine-out gas.
! Rate constants are the Hanson-Salimian extended Zeldovich set, SI-converted
! to m^3 mol^-1 s^-1. Atomic O is assumed to track O2 dissociation equilibrium;
! atomic N uses its quasi-steady approximation. Fuel-rich prompt-NO chemistry,
! NO2 aftercooling, and spatial gradients are outside this reduced model.
module thermal_nox_mod
  use, intrinsic :: iso_c_binding
  use, intrinsic :: ieee_arithmetic
  implicit none

  real(c_double), parameter :: gas_constant = 8.31446261815324_c_double
  real(c_double), parameter :: standard_pressure = 100000.0_c_double
  real(c_double), parameter :: max_step_s = 1.0e-5_c_double
  real(c_double), parameter :: min_step_s = 1.0e-12_c_double
  integer, parameter :: max_steps = 20000

  type, bind(c) :: thermal_nox_state_c
    real(c_double) :: nitrogen_moles
    real(c_double) :: oxygen_moles
    real(c_double) :: nitric_oxide_moles
  end type

  type, bind(c) :: thermal_nox_params_c
    real(c_double) :: other_gas_moles
    real(c_double) :: temperature_k
    real(c_double) :: pressure_pa
    real(c_double) :: log_o2_dissociation_kp
    real(c_double) :: hot_residence_time_s
  end type

contains

  subroutine inertial_step_thermal_nox_kernel(state, params, status) &
      bind(c, name='inertial_step_thermal_nox_kernel')
    type(thermal_nox_state_c), intent(inout) :: state
    type(thermal_nox_params_c), intent(in) :: params
    integer(c_int), intent(out) :: status
    real(c_double) :: n2, o2, no, other, temperature, pressure, log_kp
    real(c_double) :: remaining, h, rate0, rate_mid, midpoint_no, midpoint_n2, midpoint_o2
    real(c_double) :: candidate, maximum_no, limiting_rate, volume, total_moles, total_concentration
    real(c_double) :: oxygen_equilibrium_factor, k1f, k1r, k2f, k2r
    integer :: steps

    status = 0_c_int
    n2 = state%nitrogen_moles
    o2 = state%oxygen_moles
    no = state%nitric_oxide_moles
    other = params%other_gas_moles
    temperature = params%temperature_k
    pressure = params%pressure_pa
    log_kp = params%log_o2_dissociation_kp
    if (.not. all(ieee_is_finite([n2,o2,no,other,temperature,pressure,log_kp, &
        params%hot_residence_time_s])) .or. n2 < 0.0_c_double .or. o2 < 0.0_c_double .or. &
        no < 0.0_c_double .or. other < 0.0_c_double .or. temperature < 500.0_c_double .or. &
        temperature > 3500.0_c_double .or. pressure <= 0.0_c_double .or. &
        params%hot_residence_time_s < 0.0_c_double .or. &
        params%hot_residence_time_s > 0.1_c_double) return
    total_moles = n2 + o2 + no + other
    if (total_moles <= tiny(1.0_c_double)) return
    total_concentration = pressure/(gas_constant*temperature)
    if (.not. ieee_is_finite(total_concentration) .or. total_concentration <= 0.0_c_double) return
    volume = total_moles/total_concentration
    if (.not. ieee_is_finite(volume) .or. volume <= 0.0_c_double) return

    ! These terms are constant for the entire fixed-temperature residence
    ! calculation. Precompute five distinct exponentials once instead of
    ! evaluating them twice per midpoint step and rebuilding gas volume.
    oxygen_equilibrium_factor = exp(max(-700.0_c_double,min(700.0_c_double,log_kp))) * &
        standard_pressure/pressure
    k1f = 1.8e8_c_double*exp(-38370.0_c_double/temperature)
    k1r = 3.8e7_c_double*exp(-425.0_c_double/temperature)
    k2f = 1.8e4_c_double*temperature*exp(-4680.0_c_double/temperature)
    k2r = 3.8e3_c_double*temperature*exp(-20820.0_c_double/temperature)

    remaining = params%hot_residence_time_s
    steps = 0
    do while (remaining > 0.0_c_double)
      steps = steps + 1
      if (steps > max_steps) return
      call no_formation_rate(n2,o2,no,total_moles,total_concentration,volume, &
          oxygen_equilibrium_factor,k1f,k1r,k2f,k2r,rate0)
      if (.not. ieee_is_finite(rate0)) return
      h = min(max_step_s, remaining)
      ! Absolute NO ceiling includes the NO already formed. Only the
      ! remaining N2/O2 atom inventory limits additional production.
      maximum_no = no + 2.0_c_double * min(n2, o2)
      limiting_rate = abs(rate0)
      if (limiting_rate > tiny(1.0_c_double)) then
        ! Limit each explicit midpoint increment to 2% of the remaining
        ! atom-balanced capacity; this keeps the stiff high-temperature rise
        ! bounded without allowing a step to consume more O2 or N2 than exists.
        if (rate0 >= 0.0_c_double) then
          h = min(h, 0.02_c_double * max(1.0e-18_c_double, &
              maximum_no-no) / limiting_rate)
        else
          h = min(h, 0.02_c_double * max(1.0e-18_c_double,no) / limiting_rate)
        end if
      end if
      if (h < min_step_s) h = min(min_step_s,remaining)

      midpoint_no = max(0.0_c_double,min(maximum_no,no+0.5_c_double*h*rate0))
      midpoint_n2 = max(0.0_c_double,n2-0.5_c_double*(midpoint_no-no))
      midpoint_o2 = max(0.0_c_double,o2-0.5_c_double*(midpoint_no-no))
      call no_formation_rate(midpoint_n2,midpoint_o2,midpoint_no,total_moles, &
          total_concentration,volume,oxygen_equilibrium_factor,k1f,k1r,k2f,k2r,rate_mid)
      if (.not. ieee_is_finite(rate_mid)) return

      candidate = max(0.0_c_double,min(maximum_no,no+h*rate_mid))
      n2 = max(0.0_c_double,n2-0.5_c_double*(candidate-no))
      o2 = max(0.0_c_double,o2-0.5_c_double*(candidate-no))
      no = candidate
      remaining = max(0.0_c_double,remaining-h)
    end do

    state%nitrogen_moles = n2
    state%oxygen_moles = o2
    state%nitric_oxide_moles = no
    status = 1_c_int
  end subroutine

  subroutine no_formation_rate(n2,o2,no,total_moles,total_concentration,volume, &
      oxygen_equilibrium_factor,k1f,k1r,k2f,k2r,rate_mol_s)
    real(c_double), intent(in) :: n2,o2,no,total_moles,total_concentration,volume
    real(c_double), intent(in) :: oxygen_equilibrium_factor,k1f,k1r,k2f,k2r
    real(c_double), intent(out) :: rate_mol_s
    real(c_double) :: x_o2,x_o,c_o2,c_n2,c_no,c_o,c_n
    real(c_double) :: denominator,forward_extent

    rate_mol_s = 0.0_c_double
    if (o2 <= 0.0_c_double .or. n2 <= 0.0_c_double) return

    ! Dimensionless Kp = (pO/P0)^2/(pO2/P0). The O2 <=> 2 O pool is
    ! assumed fast relative to the rate-limiting N2 + O step.
    x_o2 = max(0.0_c_double,min(1.0_c_double,o2/total_moles))
    x_o = sqrt(max(0.0_c_double,min(1.0_c_double,oxygen_equilibrium_factor*x_o2)))
    c_n2 = (n2/total_moles)*total_concentration
    c_o2 = (o2/total_moles)*total_concentration
    c_no = (no/total_moles)*total_concentration
    c_o = x_o*total_concentration

    ! Quasi-steady atomic nitrogen for O + N2 <=> NO + N and
    ! N + O2 <=> NO + O. Net NO production is twice the first-step extent.
    denominator = k1r*c_no + k2f*c_o2
    if (denominator <= tiny(1.0_c_double)) return
    c_n = (k1f*c_o*c_n2 + k2r*c_no*c_o)/denominator
    forward_extent = k1f*c_o*c_n2-k1r*c_no*c_n
    rate_mol_s = 2.0_c_double*forward_extent*volume
  end subroutine

end module thermal_nox_mod
