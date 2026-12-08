! Lumped thermal and reaction model. SI units; parameters must be calibrated
! for the chosen material and flow. It is not a CFD or chemical kinetics solver.
module thermal_environment_mod
  use, intrinsic :: iso_c_binding
  implicit none
  type, bind(c) :: thermal_params
    real(c_float) :: area, drag_coefficient, heating_coefficient
    real(c_float) :: heat_capacity, heat_transfer, emissivity
    real(c_float) :: ignition_temperature, burn_rate, oxygen_per_fuel, heat_of_combustion
  end type
  type, bind(c) :: thermal_environment
    real(c_float) :: air_density, air_temperature, oxygen_available, relative_velocity(3)
  end type
  type, bind(c) :: thermal_state
    real(c_float) :: mass, fuel_mass, temperature
    integer(c_int) :: burning
  end type
  type, bind(c) :: thermal_output
    real(c_float) :: drag_force(3), aerodynamic_heating, combustion_power
    real(c_float) :: oxygen_consumed, fuel_consumed, heat_loss
  end type
  type, bind(c) :: standard_atmosphere_output
    real(c_float) :: temperature, pressure, density, oxygen_partial_pressure
    real(c_float) :: oxygen_mass_density, speed_of_sound
  end type
contains
  ! USSA 1976 tabulates individual neutral-species number densities above
  ! 86 km. The lower table samples the mesopause through 200 km; the upper
  ! table continues every 50 km through the model's 1000 km boundary.
  ! Logarithmic interpolation preserves positive, near-exponential profiles.
  ! Species order: N2, O, O2, Ar, He, H. Atomic H is negligible below 150 km.
  subroutine sample_upper_atmosphere_1000km(altitude_m, output)
    real(c_double), intent(in) :: altitude_m
    type(standard_atmosphere_output), intent(out) :: output
    real(c_double), parameter :: boltzmann=1.380649e-23_c_double
    real(c_double), parameter :: avogadro=6.02214076e23_c_double
    real(c_double), parameter :: universal_gas_constant=8.31446261815324_c_double
    real(c_double), parameter :: earth_radius_km=6356.766_c_double
    real(c_double), parameter :: altitude_nodes(16)=[86000.0_c_double,90000.0_c_double, &
      95000.0_c_double,100000.0_c_double,105000.0_c_double,110000.0_c_double, &
      115000.0_c_double,120000.0_c_double,130000.0_c_double,140000.0_c_double,150000.0_c_double, &
      160000.0_c_double,170000.0_c_double,180000.0_c_double,190000.0_c_double,200000.0_c_double]
    real(c_double), parameter :: number_density(5,16)=reshape([ &
      1.129794e20_c_double,8.600000e16_c_double,3.030898e19_c_double,1.351400e18_c_double,7.5817e14_c_double, &
      5.547000e19_c_double,2.443000e17_c_double,1.479000e19_c_double,6.574000e17_c_double,3.9760e14_c_double, &
      2.268000e19_c_double,4.365000e17_c_double,5.830000e18_c_double,2.583000e17_c_double,1.9730e14_c_double, &
      9.210000e18_c_double,4.298000e17_c_double,2.151000e18_c_double,9.501000e16_c_double,1.1330e14_c_double, &
      3.883000e18_c_double,3.406000e17_c_double,7.645000e17_c_double,3.299000e16_c_double,7.6330e13_c_double, &
      1.641000e18_c_double,2.303000e17_c_double,2.621000e17_c_double,1.046000e16_c_double,5.8210e13_c_double, &
      7.254000e17_c_double,1.428000e17_c_double,9.646000e16_c_double,3.386000e15_c_double,4.6480e13_c_double, &
      3.726000e17_c_double,9.275000e16_c_double,4.395000e16_c_double,1.366000e15_c_double,3.8880e13_c_double, &
      1.326000e17_c_double,4.625000e16_c_double,1.375000e16_c_double,3.458000e14_c_double,2.9720e13_c_double, &
      6.009000e16_c_double,2.729000e16_c_double,5.702000e15_c_double,1.205000e14_c_double,2.4490e13_c_double, &
      3.124000e16_c_double,1.780000e16_c_double,2.750000e15_c_double,5.000000e13_c_double,2.1060e13_c_double, &
      1.774000e16_c_double,1.238000e16_c_double,1.460000e15_c_double,2.321000e13_c_double,1.8610e13_c_double, &
      1.070000e16_c_double,8.996000e15_c_double,8.277000e14_c_double,1.163000e13_c_double,1.6760e13_c_double, &
      6.740000e15_c_double,6.747000e15_c_double,4.921000e14_c_double,6.162000e12_c_double,1.5300e13_c_double, &
      4.385000e15_c_double,5.181000e15_c_double,3.031000e14_c_double,3.401000e12_c_double,1.4100e13_c_double, &
      2.925000e15_c_double,4.050000e15_c_double,1.918000e14_c_double,1.938000e12_c_double,1.3100e13_c_double], [5,16])
    real(c_double), parameter :: hydrogen_altitude(6)=[150000.0_c_double,160000.0_c_double, &
      170000.0_c_double,180000.0_c_double,190000.0_c_double,200000.0_c_double]
    real(c_double), parameter :: hydrogen_density(6)=[3.767e11_c_double,2.911e11_c_double, &
      2.386e11_c_double,2.041e11_c_double,1.802e11_c_double,1.630e11_c_double]
    ! NOAA Table VIII, 1976 standard, 200 km and 50 km intervals to 1000 km.
    ! Each row is N2, O, O2, Ar, He, H in m^-3.
    real(c_double), parameter :: upper_altitude(17)=[ &
      200000.0_c_double,250000.0_c_double,300000.0_c_double,350000.0_c_double, &
      400000.0_c_double,450000.0_c_double,500000.0_c_double,550000.0_c_double, &
      600000.0_c_double,650000.0_c_double,700000.0_c_double,750000.0_c_double, &
      800000.0_c_double,850000.0_c_double,900000.0_c_double,950000.0_c_double,1000000.0_c_double]
    real(c_double), parameter :: upper_density(6,17)=reshape([ &
      2.925e15_c_double,4.050e15_c_double,1.918e14_c_double,1.938e12_c_double,1.310e13_c_double,1.630e11_c_double, &
      4.826e14_c_double,1.388e15_c_double,2.482e13_c_double,1.546e11_c_double,9.690e12_c_double,1.210e11_c_double, &
      9.593e13_c_double,5.433e14_c_double,3.942e12_c_double,1.568e10_c_double,7.566e12_c_double,1.049e11_c_double, &
      1.948e13_c_double,2.172e14_c_double,6.394e11_c_double,1.625e9_c_double,5.985e12_c_double,9.562e10_c_double, &
      4.669e12_c_double,9.584e13_c_double,1.252e11_c_double,2.124e8_c_double,4.868e12_c_double,8.960e10_c_double, &
      1.0865e12_c_double,4.1633e13_c_double,2.3676e10_c_double,2.6583e7_c_double,3.9479e12_c_double,8.4488e10_c_double, &
      2.592e12_c_double,1.836e13_c_double,4.607e9_c_double,3.445e6_c_double,3.215e12_c_double,8.000e10_c_double, &
      6.323e10_c_double,8.200e12_c_double,9.196e8_c_double,4.609e5_c_double,2.628e12_c_double,7.602e10_c_double, &
      1.575e10_c_double,3.707e12_c_double,1.880e8_c_double,6.351e4_c_double,2.154e12_c_double,7.231e10_c_double, &
      4.003e9_c_double,1.695e12_c_double,3.932e7_c_double,9.000e3_c_double,1.771e12_c_double,6.883e10_c_double, &
      1.038e9_c_double,7.840e11_c_double,8.410e6_c_double,1.313e3_c_double,1.461e12_c_double,6.556e10_c_double, &
      2.741e8_c_double,3.666e11_c_double,1.838e6_c_double,1.967e2_c_double,1.208e12_c_double,6.249e10_c_double, &
      7.377e7_c_double,1.732e11_c_double,4.105e5_c_double,3.027e1_c_double,1.001e12_c_double,5.961e10_c_double, &
      2.022e7_c_double,8.270e10_c_double,9.358e4_c_double,4.780e0_c_double,8.320e11_c_double,5.690e10_c_double, &
      5.641e6_c_double,3.989e10_c_double,2.177e4_c_double,7.742e-1_c_double,6.933e11_c_double,5.434e10_c_double, &
      1.602e6_c_double,1.944e10_c_double,5.168e3_c_double,1.286e-1_c_double,5.792e11_c_double,5.194e10_c_double, &
      4.626e5_c_double,9.562e9_c_double,1.251e3_c_double,2.188e-2_c_double,4.850e11_c_double,4.967e10_c_double], [6,17])
    real(c_double), parameter :: molar_mass(6)=[0.0280134_c_double,0.015999_c_double, &
      0.0319988_c_double,0.039948_c_double,0.004002602_c_double,0.00100794_c_double]
    real(c_double) :: z_km, temperature, fraction, log_low, log_high, density_species(6)
    real(c_double) :: total_number, total_mass, cv_molar, cp_molar, gamma, mean_molar_mass
    integer :: layer, i

    z_km=altitude_m*1.0e-3_c_double
    if (z_km <= 91.0_c_double) then
      temperature=186.8673_c_double
    else if (z_km <= 110.0_c_double) then
      temperature=263.1905_c_double-76.3232_c_double*sqrt(max(0.0_c_double, &
        1.0_c_double-((z_km-91.0_c_double)/19.9429_c_double)**2))
    else if (z_km <= 120.0_c_double) then
      temperature=240.0_c_double+12.0_c_double*(z_km-110.0_c_double)
    else
      fraction=(z_km-120.0_c_double)*(earth_radius_km+120.0_c_double) &
        /(earth_radius_km+z_km)
      temperature=1000.0_c_double-640.0_c_double*exp(-0.01875_c_double*fraction)
    end if

    if (altitude_m <= 200000.0_c_double) then
      layer=1
      do while (layer < 15 .and. altitude_m > altitude_nodes(layer+1))
        layer=layer+1
      end do
      fraction=max(0.0_c_double,min(1.0_c_double, &
        (altitude_m-altitude_nodes(layer))/(altitude_nodes(layer+1)-altitude_nodes(layer))))
      do i=1,5
        log_low=log(number_density(i,layer))
        log_high=log(number_density(i,layer+1))
        density_species(i)=exp(log_low+(log_high-log_low)*fraction)
      end do
      density_species(6)=0.0_c_double
      if (altitude_m >= hydrogen_altitude(1)) then
        layer=1
        do while (layer < 5 .and. altitude_m > hydrogen_altitude(layer+1))
          layer=layer+1
        end do
        fraction=max(0.0_c_double,min(1.0_c_double, &
          (altitude_m-hydrogen_altitude(layer))/(hydrogen_altitude(layer+1)-hydrogen_altitude(layer))))
        density_species(6)=exp(log(hydrogen_density(layer)) &
          +(log(hydrogen_density(layer+1))-log(hydrogen_density(layer)))*fraction)
      end if
    else
      layer=1
      do while (layer < 16 .and. altitude_m > upper_altitude(layer+1))
        layer=layer+1
      end do
      fraction=max(0.0_c_double,min(1.0_c_double, &
        (altitude_m-upper_altitude(layer))/(upper_altitude(layer+1)-upper_altitude(layer))))
      do i=1,6
        log_low=log(upper_density(i,layer))
        log_high=log(upper_density(i,layer+1))
        density_species(i)=exp(log_low+(log_high-log_low)*fraction)
      end do
    end if

    total_number=sum(density_species)
    total_mass=sum(density_species*molar_mass)/avogadro
    mean_molar_mass=total_mass*avogadro/total_number
    cv_molar=universal_gas_constant*( &
      2.5_c_double*(density_species(1)+density_species(3)) &
      +1.5_c_double*(density_species(2)+density_species(4)+density_species(5)+density_species(6)) &
      +density_species(1)*diatomic_vibrational_cv_over_r(3390.0_c_double,temperature) &
      +density_species(3)*diatomic_vibrational_cv_over_r(2270.0_c_double,temperature))
    cp_molar=cv_molar+universal_gas_constant*total_number
    gamma=cp_molar/cv_molar

    output%temperature=real(temperature,c_float)
    output%pressure=real(total_number*boltzmann*temperature,c_float)
    output%density=real(total_mass,c_float)
    output%oxygen_partial_pressure=real(density_species(3)*boltzmann*temperature,c_float)
    output%oxygen_mass_density=real(density_species(3)*molar_mass(3)/avogadro,c_float)
    ! Above roughly 500 km the molecular mean free path reaches the density
    ! scale height in this standard model. A continuum acoustic speed is not
    ! meaningful in that collisionless regime; use zero to mark it undefined.
    if (altitude_m <= 500000.0_c_double) then
      output%speed_of_sound=real(sqrt(gamma*universal_gas_constant/mean_molar_mass*temperature),c_float)
    else
      output%speed_of_sound=0.0_c_float
    end if
  end subroutine

  pure real(c_double) function diatomic_vibrational_cv_over_r(theta_v, temperature)
    ! Harmonic-oscillator vibrational contribution to Cv/R for a diatomic gas.
    real(c_double), intent(in) :: theta_v, temperature
    real(c_double) :: x, ex
    x=theta_v/max(1.0_c_double,temperature)
    ex=exp(min(700.0_c_double,x))
    diatomic_vibrational_cv_over_r=x*x*ex/max(tiny(1.0_c_double),(ex-1.0_c_double)**2)
  end function

  ! U.S. Standard Atmosphere 1976 lower layers through 84.852 km
  ! geopotential altitude, followed by its species-based upper model through
  ! 1000 km geometric altitude. Input is geometric altitude above sea level.
  subroutine inertial_standard_atmosphere_kernel(altitude, output) &
      bind(c, name='inertial_standard_atmosphere_kernel')
    real(c_float), value :: altitude
    type(standard_atmosphere_output), intent(out) :: output
    real(c_double), parameter :: earth_radius=6356766.0_c_double
    real(c_double), parameter :: gravity=9.80665_c_double
    real(c_double), parameter :: gas_constant=8314.32_c_double/28.9644_c_double
    real(c_double), parameter :: gamma=1.4_c_double
    real(c_double), parameter :: bounds(8)=[0.0_c_double,11000.0_c_double,20000.0_c_double, &
      32000.0_c_double,47000.0_c_double,51000.0_c_double,71000.0_c_double,84852.0_c_double]
    real(c_double), parameter :: lapse(7)=[-0.0065_c_double,0.0_c_double,0.0010_c_double, &
      0.0028_c_double,0.0_c_double,-0.0028_c_double,-0.0020_c_double]
    real(c_double) :: geometric, geopotential, base_t, base_p, temp, pressure, dz, layer_top
    integer :: i
    geometric=real(altitude,c_double)
    geopotential=earth_radius*geometric/(earth_radius+geometric)
    base_t=288.15_c_double
    base_p=101325.0_c_double
    temp=base_t
    pressure=base_p
    do i=1,7
      layer_top=bounds(i+1)
      dz=min(geopotential,layer_top)-bounds(i)
      if (abs(lapse(i)) > 1.0e-12_c_double) then
        temp=base_t+lapse(i)*dz
        pressure=base_p*(temp/base_t)**(-gravity/(gas_constant*lapse(i)))
      else
        temp=base_t
        pressure=base_p*exp(-gravity*dz/(gas_constant*base_t))
      end if
      if (geopotential <= layer_top .or. i == 7) exit
      base_t=temp
      base_p=pressure
    end do
    ! The tabulated lower-atmosphere model ends here. The upper branch uses
    ! individual species densities through 1000 km; beyond that, return an
    ! explicit vacuum boundary rather than freezing finite-density air.
    if (geopotential > bounds(8)) then
      if (geometric <= 1000000.0_c_double) then
        call sample_upper_atmosphere_1000km(geometric, output)
        return
      end if
      ! The gas model ends at 1000 km. Preserve the upper-model boundary
      ! temperature in the vacuum result; the lower-layer loop's mesopause
      ! temperature is unrelated to this altitude.
      call sample_upper_atmosphere_1000km(1000000.0_c_double, output)
      output%pressure=0.0_c_float
      output%density=0.0_c_float
      output%oxygen_partial_pressure=0.0_c_float
      output%oxygen_mass_density=0.0_c_float
      output%speed_of_sound=0.0_c_float
      return
    end if
    output%temperature=real(temp,c_float)
    output%pressure=real(pressure,c_float)
    output%density=real(pressure/(gas_constant*temp),c_float)
    output%oxygen_partial_pressure=real(0.20946_c_double*pressure,c_float)
    output%oxygen_mass_density=real(0.2314_c_double*pressure/(gas_constant*temp),c_float)
    output%speed_of_sound=real(sqrt(gamma*gas_constant*temp),c_float)
  end subroutine

  ! Implicit lumped energy balance for convection plus Stefan-Boltzmann
  ! exchange. Bisection keeps the radiative term stable at high temperature.
  subroutine thermal_temperature_step(old_t, ambient_t, radiative_t, capacity, source, area, htc, emissivity, dt, new_t)
    real(c_double), intent(in) :: old_t, ambient_t, radiative_t, capacity, source, area, htc, emissivity, dt
    real(c_double), intent(out) :: new_t
    real(c_double), parameter :: sigma = 5.670374419e-8_c_double
    real(c_double) :: lo, hi, mid, residual
    integer :: iteration
    lo = 1.0_c_double
    hi = max(lo, max(old_t, max(ambient_t, radiative_t)) + &
      max(0.0_c_double, source) / max(capacity, 1.0e-12_c_double) + 1.0_c_double)
    do iteration = 1, 64
      mid = 0.5_c_double * (lo + hi)
      residual = capacity*(mid-old_t) - source + dt*area * &
        (htc*(mid-ambient_t) + emissivity*sigma*(mid**4-radiative_t**4))
      if (residual > 0.0_c_double) then
        hi = mid
      else
        lo = mid
      end if
    end do
    new_t = 0.5_c_double*(lo+hi)
  end subroutine

  ! Proportional allocation keeps the total below the shared finite budget
  ! without depending on the order of bodies. Arrays contain oxygen kg.
  subroutine inertial_allocate_oxygen_kernel(requests, count, available, allocations) bind(c)
    integer(c_int), value :: count
    real(c_float), intent(in) :: requests(*)
    real(c_float), value :: available
    real(c_float), intent(out) :: allocations(*)
    real(c_double) :: total, ratio
    integer :: i
    total = 0.0_c_double
    do i = 1, count
      total = total + real(requests(i), c_double)
    end do
    ratio = 1.0_c_double
    if (total > real(available, c_double)) then
      ! Small rounding margin prevents f32 rounding from oversubscribing.
      ratio = (real(available, c_double) / total) * (1.0_c_double - real(epsilon(1.0_c_float), c_double))
    end if
    do i = 1, count
      allocations(i) = real(real(requests(i), c_double) * ratio, c_float)
    end do
  end subroutine

  ! Isothermal hydrostatic atmosphere. scale_height is an input in metres;
  ! this is an approximation, not a high-altitude standard-atmosphere model.
  subroutine inertial_isothermal_density(reference_density, reference_altitude, scale_height, altitude, density) &
      bind(c, name='inertial_isothermal_density')
    real(c_float), value :: reference_density, reference_altitude, scale_height, altitude
    real(c_float), intent(out) :: density
    density = reference_density * exp(max(-80.0_c_float, min(80.0_c_float, &
      (reference_altitude - altitude) / scale_height)))
  end subroutine

  subroutine inertial_thermal_step(state, params, environment, dt, output) bind(c)
    type(thermal_state), intent(inout) :: state
    type(thermal_params), intent(in) :: params
    type(thermal_environment), intent(in) :: environment
    real(c_float), value :: dt
    type(thermal_output), intent(out) :: output
    call thermal_step_core(state, params, environment, environment%air_temperature, params%area, &
      0.0_c_float, dt, output)
  end subroutine

  subroutine inertial_thermal_step_radiative_kernel(state, params, environment, radiative_temperature, &
      surface_area, dt, output) &
      bind(c, name='inertial_thermal_step_radiative_kernel')
    type(thermal_state), intent(inout) :: state
    type(thermal_params), intent(in) :: params
    type(thermal_environment), intent(in) :: environment
    real(c_float), value :: radiative_temperature, surface_area, dt
    type(thermal_output), intent(out) :: output
    call thermal_step_core(state, params, environment, radiative_temperature, surface_area, &
      0.0_c_float, dt, output)
  end subroutine

  subroutine inertial_thermal_step_radiative_source_kernel(state, params, environment, &
      radiative_temperature, surface_area, external_heat_power_w, dt, output) &
      bind(c, name='inertial_thermal_step_radiative_source_kernel')
    type(thermal_state), intent(inout) :: state
    type(thermal_params), intent(in) :: params
    type(thermal_environment), intent(in) :: environment
    real(c_float), value :: radiative_temperature, surface_area, external_heat_power_w, dt
    type(thermal_output), intent(out) :: output
    call thermal_step_core(state, params, environment, radiative_temperature, surface_area, &
      external_heat_power_w, dt, output)
  end subroutine

  ! Versioned thermal path: activation energy and its reference temperature
  ! are scalar arguments, so the established ThermalParams C layout stays intact.
  subroutine inertial_thermal_step_radiative_source_arrhenius_kernel(state, params, environment, &
      radiative_temperature, surface_area, external_heat_power_w, activation_energy, &
      reference_temperature, dt, output) &
      bind(c, name='inertial_thermal_step_radiative_source_arrhenius_kernel')
    type(thermal_state), intent(inout) :: state
    type(thermal_params), intent(in) :: params
    type(thermal_environment), intent(in) :: environment
    real(c_float), value :: radiative_temperature, surface_area, external_heat_power_w
    real(c_float), value :: activation_energy, reference_temperature, dt
    type(thermal_output), intent(out) :: output
    call thermal_step_core(state, params, environment, radiative_temperature, surface_area, &
      external_heat_power_w, dt, output, activation_energy, reference_temperature)
  end subroutine

  subroutine thermal_step_core(state, params, environment, radiative_ambient_temperature, surface_area, &
      external_heat_power_w, dt, output, activation_energy, reference_temperature)
    type(thermal_state), intent(inout) :: state
    type(thermal_params), intent(in) :: params
    type(thermal_environment), intent(in) :: environment
    real(c_float), intent(in) :: radiative_ambient_temperature
    real(c_float), intent(in) :: surface_area
    real(c_float), intent(in) :: external_heat_power_w
    real(c_float), value :: dt
    type(thermal_output), intent(out) :: output
    real(c_float), optional, intent(in) :: activation_energy, reference_temperature
    real(c_float) :: v, initial_relative_speed, drag_magnitude, h, remain, fuel, oxygen, heating, q, cap
    real(c_float) :: drag_area, heat_area, rho, burn, exchange, final_speed, mass_before, mass_after
    real(c_float) :: effective_htc
    real(c_float) :: mass_fraction, effective_mass, material_cp
    real(c_double) :: burn_rate_step, log_rate_ratio, drag_k, drag_work_j
    real(c_double) :: drag_mass_1, drag_mass_2, drag_speed_1, drag_speed_2, drag_exposure
    real(c_double) :: old_temp, ambient_temp, radiative_temp, new_temp, source_energy, capacity_d

    output%drag_force = 0.0_c_float
    output%aerodynamic_heating = 0.0_c_float
    output%combustion_power = 0.0_c_float
    output%oxygen_consumed = 0.0_c_float
    output%fuel_consumed = 0.0_c_float
    output%heat_loss = 0.0_c_float
    drag_area = max(0.0_c_float, params%area)
    heat_area = max(0.0_c_float, surface_area)
    rho = max(0.0_c_float, environment%air_density)
    initial_relative_speed = sqrt(sum(environment%relative_velocity**2))
    v = initial_relative_speed
    drag_k = 0.5_c_double * real(rho, c_double) * real(drag_area, c_double) &
      * real(max(0.0_c_float, params%drag_coefficient), c_double)
    oxygen = max(0.0_c_float, environment%oxygen_available)
    remain = max(0.0_c_float, dt)
    do while (remain > 0.0_c_float)
      h = min(0.01_c_float, remain)
      mass_before = max(0.0_c_float, state%mass)
      fuel = min(max(0.0_c_float, state%fuel_mass), max(0.0_c_float, state%mass))
      if (state%temperature >= params%ignition_temperature .and. fuel > 0.0_c_float .and. oxygen > 0.0_c_float) then
        state%burning = 1_c_int
      end if
      burn = 0.0_c_float
      if (state%burning /= 0_c_int .and. params%oxygen_per_fuel > 0.0_c_float) then
        burn_rate_step = real(max(0.0_c_float, params%burn_rate), c_double)
        if (present(activation_energy) .and. present(reference_temperature)) then
          if (activation_energy > 0.0_c_float) then
          log_rate_ratio = (real(activation_energy,c_double) / &
            8.31446261815324_c_double) * &
            (1.0_c_double / real(max(1.0_c_float,reference_temperature),c_double) - &
             1.0_c_double / real(max(1.0_c_float,state%temperature),c_double))
          burn_rate_step = burn_rate_step * exp(max(-80.0_c_double,min(80.0_c_double,log_rate_ratio)))
          end if
        end if
        burn = real(min(real(fuel,c_double), real(oxygen,c_double) / &
          real(params%oxygen_per_fuel,c_double), burn_rate_step * real(h,c_double)), c_float)
      end if
      ! Fuel is removed continuously during this substep. For dT = Q/(m*cp),
      ! integrating over a linearly shrinking mass gives its logarithmic mean
      ! as the effective mass. This is more accurate than the arithmetic mean
      ! when a substantial fraction burns in one step.
      mass_after = max(0.0_c_float, state%mass - burn)
      final_speed = v
      drag_work_j = 0.0_c_double
      if (h > 0.0_c_float .and. v > 1.0e-6_c_float .and. mass_before > 0.0_c_float &
          .and. drag_k > 0.0_c_double) then
        if (burn > 0.0_c_float .and. mass_after < mass_before) then
          if (mass_after > 0.0_c_float) then
            ! With a linearly shrinking mass m(t), quadratic drag obeys
            ! d(1/v)/dt = k/m(t). Integrating it gives this bounded update.
            drag_exposure = drag_k * real(v, c_double) * real(h, c_double) &
              / real(burn, c_double) * log(real(mass_before, c_double) / real(mass_after, c_double))
            final_speed = real(real(v, c_double) / (1.0_c_double + drag_exposure), c_float)
          else
            ! The body is fully consumed by the end of the substep.
            final_speed = 0.0_c_float
          end if

          ! Two-point Gauss-Legendre integration of k*v(t)^3 gives the drag
          ! work over the shrinking-mass trajectory for aerodynamic heating.
          drag_mass_1 = real(mass_before, c_double) - 0.211324865405187_c_double * real(burn, c_double)
          drag_mass_2 = real(mass_before, c_double) - 0.788675134594813_c_double * real(burn, c_double)
          drag_speed_1 = real(v, c_double) / (1.0_c_double + drag_k * real(v, c_double) &
            * real(h, c_double) / real(burn, c_double) &
            * log(real(mass_before, c_double) / drag_mass_1))
          drag_speed_2 = real(v, c_double) / (1.0_c_double + drag_k * real(v, c_double) &
            * real(h, c_double) / real(burn, c_double) &
            * log(real(mass_before, c_double) / drag_mass_2))
          drag_work_j = 0.5_c_double * real(h, c_double) * drag_k &
            * (drag_speed_1**3 + drag_speed_2**3)
        else
          ! Constant-mass quadratic drag has a closed-form speed and work.
          drag_exposure = drag_k * real(v, c_double) * real(h, c_double) &
            / real(mass_before, c_double)
          final_speed = real(real(v, c_double) / (1.0_c_double + drag_exposure), c_float)
          drag_work_j = 0.5_c_double * real(mass_before, c_double) &
            * (real(v, c_double)**2 - real(final_speed, c_double)**2)
        end if
      end if
      heating = real(max(0.0_c_double, drag_work_j) &
        * real(max(0.0_c_float, min(1.0_c_float, params%heating_coefficient)), c_double) &
        / max(real(h, c_double), 1.0e-30_c_double), c_float)
      output%aerodynamic_heating = output%aerodynamic_heating + heating * h
      v = final_speed
      material_cp = max(1.0e-6_c_float, params%heat_capacity)
      if (burn > 0.0_c_float .and. mass_after > 0.0_c_float .and. state%mass > mass_after) then
        mass_fraction = burn / state%mass
        if (mass_fraction < 1.0e-4_c_float) then
          effective_mass = 0.5_c_float * (state%mass + mass_after)
        else
          effective_mass = burn / log(state%mass / mass_after)
        end if
      else
        ! The final substep that consumes the entire body has no remaining
        ! thermal node; retain a finite transient capacity before the kernel exits.
        effective_mass = 0.5_c_float * (state%mass + mass_after)
      end if
      cap = max(1.0e-6_c_float, effective_mass * material_cp)
      state%fuel_mass = max(0.0_c_float, state%fuel_mass - burn)
      state%mass = mass_after
      oxygen = max(0.0_c_float, oxygen - burn * params%oxygen_per_fuel)
      output%fuel_consumed = output%fuel_consumed + burn
      output%oxygen_consumed = output%oxygen_consumed + burn * max(0.0_c_float, params%oxygen_per_fuel)
      q = burn * max(0.0_c_float, params%heat_of_combustion)
      old_temp = real(max(1.0_c_float, state%temperature), c_double)
      ambient_temp = real(max(1.0_c_float, environment%air_temperature), c_double)
      radiative_temp = real(max(1.0_c_float, radiative_ambient_temperature), c_double)
      capacity_d = real(cap, c_double)
      source_energy = real((heating + max(0.0_c_float, external_heat_power_w))*h + q, c_double)
      effective_htc = max(0.0_c_float, params%heat_transfer)
      ! A positive caller-supplied coefficient cannot transfer heat through
      ! nonexistent gas. The engine may further scale it for local density.
      if (rho <= 0.0_c_float) effective_htc = 0.0_c_float
      call thermal_temperature_step(old_temp, ambient_temp, radiative_temp, capacity_d, source_energy, &
        real(heat_area,c_double), real(effective_htc,c_double), &
        real(max(0.0_c_float,min(1.0_c_float,params%emissivity)),c_double), real(h,c_double), new_temp)
      exchange = real(source_energy - capacity_d*(new_temp-old_temp), c_float)
      state%temperature = real(new_temp, c_float)
      output%heat_loss = output%heat_loss + exchange
      if (state%fuel_mass <= 0.0_c_float .or. oxygen <= 0.0_c_float .or. &
          state%temperature < params%ignition_temperature .or. params%oxygen_per_fuel <= 0.0_c_float) state%burning = 0_c_int
      if (state%mass <= 0.0_c_float) exit
      remain = max(0.0_c_float, remain - h)
    end do
    if (dt > 0.0_c_float) then
      output%combustion_power = output%fuel_consumed * max(0.0_c_float, params%heat_of_combustion) / dt
      output%heat_loss = output%heat_loss / dt
      output%aerodynamic_heating = output%aerodynamic_heating / dt
      ! Return the average force that reproduces the integrated relative-speed
      ! change when the engine applies it once using the final body mass.
      if (state%mass > 0.0_c_float .and. initial_relative_speed > 1.0e-6_c_float) then
        drag_magnitude = state%mass * (initial_relative_speed - v) / dt
        output%drag_force = -drag_magnitude * environment%relative_velocity / initial_relative_speed
      end if
    end if
  end subroutine

  ! Conductive heat exchange between two lumped bodies, W/K conductance.
  ! The exponential solution is stable for large steps and conserves energy.
  subroutine inertial_heat_exchange(a, b, heat_capacity_a, heat_capacity_b, conductance, dt) bind(c)
    type(thermal_state), intent(inout) :: a, b
    real(c_float), value :: heat_capacity_a, heat_capacity_b, conductance, dt
    real(c_float) :: ca, cb, transfer, factor
    ca = a%mass * heat_capacity_a
    cb = b%mass * heat_capacity_b
    factor = 1.0_c_float - exp(-conductance * (1.0_c_float/ca + 1.0_c_float/cb) * dt)
    transfer = (a%temperature - b%temperature) * (ca/(ca+cb))*cb * factor
    a%temperature = a%temperature - transfer/ca
    b%temperature = b%temperature + transfer/cb
  end subroutine

  ! Pairwise gray-body radiative exchange. effective_area already combines
  ! geometry, view factor and emissivity; it is supplied by the scene.
  subroutine inertial_radiation_exchange_kernel(a, b, heat_capacity_a, heat_capacity_b, effective_area, dt) bind(c)
    type(thermal_state), intent(inout) :: a, b
    real(c_float), value :: heat_capacity_a, heat_capacity_b, effective_area, dt
    real(c_double) :: ca, cb, ta, tb, g, factor, transfer, h
    real(c_double), parameter :: sigma = 5.670374419e-8_c_double
    integer :: i
    ca = real(a%mass, c_double) * real(heat_capacity_a, c_double)
    cb = real(b%mass, c_double) * real(heat_capacity_b, c_double)
    ta = real(a%temperature, c_double)
    tb = real(b%temperature, c_double)
    h = real(dt, c_double) / 16.0_c_double
    do i = 1, 16
      ! T1^4-T2^4 = (T1-T2)*(T1+T2)*(T1^2+T2^2).
      ! Freeze its conductance per substep and integrate it exactly.
      g = sigma * real(effective_area, c_double) * (ta + tb) * (ta*ta + tb*tb)
      factor = 1.0_c_double - exp(-g * (1.0_c_double/ca + 1.0_c_double/cb) * h)
      transfer = (ta-tb) * (ca/(ca+cb))*cb * factor
      ta = ta - transfer/ca
      tb = tb + transfer/cb
    end do
    a%temperature = real(ta, c_float)
    b%temperature = real(tb, c_float)
  end subroutine

  ! Simultaneous gray-body radiation over a linked thermal network. Every
  ! substep reads one shared temperature snapshot, accumulates equal and
  ! opposite pairwise power, then updates all bodies together. Adaptive
  ! substeps keep each body's fractional temperature change small while
  ! avoiding link-order-dependent sequential pair updates.
  subroutine inertial_radiation_network_kernel(temperatures, heat_capacities, n_bodies, &
      body_a, body_b, effective_areas, n_links, dt, status) bind(c)
    use, intrinsic :: iso_c_binding
    use, intrinsic :: ieee_arithmetic
    implicit none
    integer(c_int), value, intent(in) :: n_bodies, n_links
    integer(c_int), intent(in) :: body_a(n_links), body_b(n_links)
    real(c_double), intent(inout) :: temperatures(n_bodies)
    real(c_double), intent(in) :: heat_capacities(n_bodies), effective_areas(n_links)
    real(c_double), value, intent(in) :: dt
    integer(c_int), intent(out) :: status
    real(c_double) :: rates(n_bodies), midpoint_rates(n_bodies), predicted(n_bodies)
    real(c_double) :: q, ta, tb, max_relative_rate, step_s, elapsed
    real(c_double), parameter :: sigma = 5.670374419e-8_c_double
    real(c_double), parameter :: max_fractional_change = 0.01_c_double
    integer :: i, link, step_count

    status = 0_c_int
    if (n_bodies <= 0 .or. n_bodies > 32768 .or. n_links < 0 .or. n_links > 262144) return
    if (.not. ieee_is_finite(dt) .or. dt < 0.0_c_double .or. dt > 60.0_c_double) return
    do i = 1, n_bodies
      if (.not. ieee_is_finite(temperatures(i)) .or. temperatures(i) < 1.0_c_double) return
      if (.not. ieee_is_finite(heat_capacities(i)) .or. heat_capacities(i) <= 0.0_c_double) return
    end do
    do link = 1, n_links
      if (body_a(link) < 0_c_int .or. body_a(link) >= n_bodies .or. &
          body_b(link) < 0_c_int .or. body_b(link) >= n_bodies .or. &
          body_a(link) == body_b(link)) return
      if (.not. ieee_is_finite(effective_areas(link)) .or. effective_areas(link) < 0.0_c_double) return
    end do
    if (dt == 0.0_c_double .or. n_links == 0) then
      status = 1_c_int
      return
    end if

    elapsed = 0.0_c_double
    step_count = 0
    do while (elapsed < dt)
      rates = 0.0_c_double
      do link = 1, n_links
        i = body_a(link) + 1
        ta = temperatures(i)
        tb = temperatures(body_b(link) + 1)
        q = sigma * effective_areas(link) * (ta*ta*ta*ta - tb*tb*tb*tb)
        rates(i) = rates(i) - q
        rates(body_b(link) + 1) = rates(body_b(link) + 1) + q
      end do
      max_relative_rate = 0.0_c_double
      do i = 1, n_bodies
        max_relative_rate = max(max_relative_rate, &
            abs(rates(i)) / (heat_capacities(i) * temperatures(i)))
      end do
      if (max_relative_rate <= tiny(1.0_c_double)) exit
      step_s = min(dt - elapsed, max_fractional_change / max_relative_rate)
      if (.not. ieee_is_finite(step_s) .or. step_s <= 0.0_c_double) return
      predicted = temperatures + step_s * rates / heat_capacities
      midpoint_rates = 0.0_c_double
      do link = 1, n_links
        i = body_a(link) + 1
        ta = predicted(i)
        tb = predicted(body_b(link) + 1)
        q = sigma * effective_areas(link) * (ta*ta*ta*ta - tb*tb*tb*tb)
        midpoint_rates(i) = midpoint_rates(i) - q
        midpoint_rates(body_b(link) + 1) = midpoint_rates(body_b(link) + 1) + q
      end do
      do i = 1, n_bodies
        temperatures(i) = temperatures(i) + 0.5_c_double * step_s &
            * (rates(i) + midpoint_rates(i)) / heat_capacities(i)
        if (.not. ieee_is_finite(temperatures(i)) .or. temperatures(i) < 1.0_c_double) return
      end do
      elapsed = elapsed + step_s
      step_count = step_count + 1
      if (step_count > 1000000) return
    end do
    status = 1_c_int
  end subroutine

  ! Single-material equilibrium approximation: excess sensible energy above
  ! the phase-change temperature pays the specified latent energy per kg.
  subroutine inertial_apply_ablation(state, heat_capacity, phase_temperature, latent_heat, removed, latent_used, residual) &
      bind(c, name='inertial_apply_ablation')
    type(thermal_state), intent(inout) :: state
    real(c_float), value :: heat_capacity, phase_temperature, latent_heat
    real(c_float), intent(out) :: removed, latent_used, residual
    real(c_float) :: excess, fraction
    removed = 0.0_c_float
    latent_used = 0.0_c_float
    residual = 0.0_c_float
    if (state%temperature <= phase_temperature) return
    excess = state%mass * heat_capacity * (state%temperature - phase_temperature)
    removed = min(state%mass, excess / latent_heat)
    latent_used = removed * latent_heat
    residual = max(0.0_c_float, excess - latent_used)
    fraction = removed / state%mass
    state%fuel_mass = max(0.0_c_float, state%fuel_mass * (1.0_c_float - fraction))
    state%mass = max(0.0_c_float, state%mass - removed)
    state%temperature = phase_temperature
    if (state%mass <= 0.0_c_float .or. state%fuel_mass <= 0.0_c_float) state%burning = 0_c_int
  end subroutine
end module
