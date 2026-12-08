! Lumped electrical/thermal models for incandescent and LED sources.
! Temperatures are kelvin, electrical values SI, flux is lumens.
module electric_lamps_mod
  use, intrinsic :: iso_c_binding
  implicit none

  ! CIE 1931 values at the fixed 5 nm blackbody integration wavelengths.
  ! Precomputed from the analytic fit, avoiding six exp() calls per band on
  ! every thermal substep without changing the 5 nm spectral quadrature.
  real(c_double), parameter :: cie_xbar(94) = [ &
    0.000001643059120861236_c_double, 0.000007350020031563513_c_double, 0.00002984489712590826_c_double, 0.0001099696424103678_c_double, &
    0.0003676584800401654_c_double, 0.001115224711728841_c_double, 0.003069130663251611_c_double, 0.007662986510207647_c_double, &
    0.01735830130017888_c_double, 0.03567306561475275_c_double, 0.06651123239099833_c_double, 0.1125036847927838_c_double, &
    0.1726426182319455_c_double, 0.2403385551220137_c_double, 0.3035015793583342_c_double, 0.3476091629109474_c_double, &
    0.3610735042508702_c_double, 0.3526823317274728_c_double, 0.3318711691210375_c_double, 0.3002856824069723_c_double, &
    0.2604279499109976_c_double, 0.2153308447358556_c_double, 0.1682449589573541_c_double, 0.1223898444279121_c_double, &
    0.08077614941116065_c_double, 0.04606919085858002_c_double, 0.02045821239143090_c_double, 0.005521899156382279_c_double, &
    0.002061151619883808_c_double, 0.009168667270071831_c_double, 0.02624736627082051_c_double, 0.05297363797153217_c_double, &
    0.08898435950470289_c_double, 0.1339137390568121_c_double, 0.1873842314671003_c_double, 0.2489531188936581_c_double, &
    0.3180234467380593_c_double, 0.3937353629595124_c_double, 0.4748595539773734_c_double, 0.5597166024530614_c_double, &
    0.6461438094630677_c_double, 0.7315245841920160_c_double, 0.8128861354965221_c_double, 0.8870606522601423_c_double, &
    0.9508952410578638_c_double, 1.001488126605609_c_double, 1.036424081081083_c_double, 1.053981283147672_c_double, &
    1.051956001484114_c_double, 1.023822767903640_c_double, 0.9707796566872677_c_double, 0.8967827288200197_c_double, &
    0.8070965409295957_c_double, 0.7076783461157125_c_double, 0.6045312224627453_c_double, 0.5031229017974725_c_double, &
    0.4079453741794547_c_double, 0.3222571339832872_c_double, 0.2480137052944584_c_double, 0.1859608143562511_c_double, &
    0.1358437990890248_c_double, 0.09667870403736777_c_double, 0.06703389330731549_c_double, 0.04528253068493294_c_double, &
    0.02980159847384183_c_double, 0.01910825598500252_c_double, 0.01193644950320086_c_double, 0.007264436004988254_c_double, &
    0.004307261727726081_c_double, 0.002488131014907456_c_double, 0.001400289557772585_c_double, 0.0007677769652948169_c_double, &
    0.0004101332025479946_c_double, 0.0002134456964632775_c_double, 0.0001082237302977100_c_double, 0.00005346015559489146_c_double, &
    0.00002572826855545698_c_double, 0.00001206322768663054_c_double, 0.000005510475963520741_c_double, 0.000002452377497596791_c_double, &
    0.000001063305732822319_c_double, 4.491605562742842e-7_c_double, 1.848492485489060e-7_c_double, 7.411504737540845e-8_c_double, &
    2.895127632250839e-8_c_double, 1.101797191658553e-8_c_double, 4.085152095014209e-9_c_double, 1.475663796643251e-9_c_double, &
    5.193250092137906e-10_c_double, 1.780588955002873e-10_c_double, 5.947859971278533e-11_c_double, 1.935665986176889e-11_c_double, &
    6.137234595946136e-12_c_double, 1.895778759814278e-12_c_double &
  ]
  real(c_double), parameter :: cie_ybar(94) = [ &
    0.00005265838632834647_c_double, 0.00008360769993914922_c_double, 0.0001312499447323212_c_double, 0.0002037164529332431_c_double, &
    0.0003126275201386770_c_double, 0.0004743538491503667_c_double, 0.0007116259486774684_c_double, 0.001055541337458341_c_double, &
    0.001548006712516261_c_double, 0.002244628932744391_c_double, 0.003218032286857500_c_double, 0.004561528174710670_c_double, &
    0.006392996299518826_c_double, 0.008858754883041159_c_double, 0.01213710534301861_c_double, 0.01644114371943804_c_double, &
    0.02202035934067773_c_double, 0.02916055104826123_c_double, 0.03818184938338465_c_double, 0.04943555955399754_c_double, &
    0.06330300613368040_c_double, 0.08020483853474372_c_double, 0.1006378694832393_c_double, 0.1252648257735990_c_double, &
    0.1550773852208616_c_double, 0.1916111680092416_c_double, 0.2370947878965269_c_double, 0.2942899099837619_c_double, &
    0.3657338933143709_c_double, 0.4522904698576893_c_double, 0.5514067505766347_c_double, 0.6560378939198253_c_double, &
    0.7553284613891462_c_double, 0.8374295621756132_c_double, 0.8944949116614118_c_double, 0.9370090010332044_c_double, &
    0.9685067173284975_c_double, 0.9886349017338555_c_double, 0.9975339539173981_c_double, 0.9957407272892117_c_double, &
    0.9840702440334474_c_double, 0.9634984627440852_c_double, 0.9341885826621018_c_double, 0.8950394081347381_c_double, &
    0.8472429887059219_c_double, 0.7922690083871420_c_double, 0.7317182469134006_c_double, 0.6672775624340200_c_double, &
    0.6006652569612151_c_double, 0.5335677119177615_c_double, 0.4675715663705082_c_double, 0.4040979778365831_c_double, &
    0.3443461631339736_c_double, 0.2892524603516886_c_double, 0.2394689736669184_c_double, 0.1953630713740836_c_double, &
    0.1570362437786533_c_double, 0.1243586070498818_c_double, 0.09701396727782374_c_double, 0.07454991564550202_c_double, &
    0.05642780312392884_c_double, 0.04206841412259142_c_double, 0.03089044972834869_c_double, 0.02234028486939433_c_double, &
    0.01591267870067771_c_double, 0.01116306709286255_c_double, 0.007712697613070637_c_double, 0.005248188679677270_c_double, &
    0.003517154649433792_c_double, 0.002321407495594463_c_double, 0.001508997535079632_c_double, 0.0009660563794791637_c_double, &
    0.0006091060689430785_c_double, 0.0003782332554424854_c_double, 0.0002313144213930473_c_double, 0.0001393226903929536_c_double, &
    0.00008264509696639713_c_double, 0.00004828235072437973_c_double, 0.00002778022600551367_c_double, 0.00001574197390950137_c_double, &
    0.000008785341374499755_c_double, 0.000004828743443238188_c_double, 0.000002613880059553725_c_double, 0.000001393520022816191_c_double, &
    7.316726200515716e-7_c_double, 3.783523417510548e-7_c_double, 1.926868518582752e-7_c_double, 9.664597422538550e-8_c_double, &
    4.774099732783488e-8_c_double, 2.322604367923764e-8_c_double, 1.112845878108189e-8_c_double, 5.251348450742019e-9_c_double, &
    2.440521757227778e-9_c_double, 1.117044727009271e-9_c_double &
  ]
  real(c_double), parameter :: cie_zbar(94) = [ &
    0.0006852479256413031_c_double, 0.001375348577151897_c_double, 0.002660308120213492_c_double, 0.004961065490733289_c_double, &
    0.008932531103602271_c_double, 0.01559912196954758_c_double, 0.02672552844707822_c_double, 0.04591866984451889_c_double, &
    0.08129572408642834_c_double, 0.1498320751843480_c_double, 0.2799102328568716_c_double, 0.5031512831072730_c_double, &
    0.8282261711417711_c_double, 1.208196725989007_c_double, 1.536806346804535_c_double, 1.700346640381861_c_double, &
    1.759425987546194_c_double, 1.783660689526287_c_double, 1.769109370124574_c_double, 1.714445628306272_c_double, &
    1.606022675440559_c_double, 1.412750200044265_c_double, 1.169640302265836_c_double, 0.9227085864998359_c_double, &
    0.7063627520513187_c_double, 0.5348122413685461_c_double, 0.4058015104225479_c_double, 0.3096661244189470_c_double, &
    0.2366136634490717_c_double, 0.1797200728438063_c_double, 0.1348534355938052_c_double, 0.09957342020613504_c_double, &
    0.07220815183146415_c_double, 0.05138396328364442_c_double, 0.03587031386880853_c_double, 0.02456218474891765_c_double, &
    0.01649724409995800_c_double, 0.01086839851986586_c_double, 0.007023099874832823_c_double, 0.004451446454324667_c_double, &
    0.002767467073955560_c_double, 0.001687612634660011_c_double, 0.001009420383085446_c_double, 0.0005922163161059750_c_double, &
    0.0003407984909458866_c_double, 0.0001923640685647870_c_double, 0.0001065023623900508_c_double, 0.00005783670258464710_c_double, &
    0.00003080752465030830_c_double, 0.00001609604141590370_c_double, 0.000008248792013087333_c_double, 0.000004146394522925609_c_double, &
    0.000002044371826435652_c_double, 9.886854632989326e-7_c_double, 4.689919696188408e-7_c_double, 2.182135228300452e-7_c_double, &
    9.958797714928622e-8_c_double, 4.458011225231741e-8_c_double, 1.957421709542344e-8_c_double, 8.430175969134262e-9_c_double, &
    3.561212390271187e-9_c_double, 1.475598169093509e-9_c_double, 5.997183479579304e-10_c_double, 2.390757685552400e-10_c_double, &
    9.348303022792446e-11_c_double, 3.585411430636602e-11_c_double, 1.348820668730443e-11_c_double, 4.977123555844948e-12_c_double, &
    1.801406096968297e-12_c_double, 6.395195580618150e-13_c_double, 2.226922122398405e-13_c_double, 7.606155935368292e-14_c_double, &
    2.548205308815560e-14_c_double, 8.373607572731785e-15_c_double, 2.698980755875291e-15_c_double, 8.532886489290986e-16_c_double, &
    2.646068879497669e-16_c_double, 8.048506851208201e-17_c_double, 2.401256134729845e-17_c_double, 7.027011318314870e-18_c_double, &
    2.017027479646209e-18_c_double, 5.678870605441920e-19_c_double, 1.568271058441708e-19_c_double, 4.248046664309762e-20_c_double, &
    1.128668555879590e-20_c_double, 2.941389715107774e-21_c_double, 7.518785745226609e-22_c_double, 1.885175754234815e-22_c_double, &
    4.636230055112270e-23_c_double, 1.118374115346519e-23_c_double, 2.646172988353630e-24_c_double, 6.141272288821854e-25_c_double, &
    1.398000964683141e-25_c_double, 3.121516142351180e-26_c_double &
  ]

  type, bind(c) :: incandescent_params_c
    real(c_float) :: voltage, rated_power, ambient_temperature, rated_filament_temperature
    real(c_float) :: thermal_capacity, surface_area, emissivity, convection_htc, source_resistance
  end type
  type, bind(c) :: incandescent_state_c
    integer(c_int) :: powered
    real(c_float) :: filament_temperature, current, resistance, electrical_power
  end type
  type, bind(c) :: led_params_c
    real(c_float) :: supply_voltage, drive_current, forward_voltage, ambient_temperature
    real(c_float) :: thermal_capacity, thermal_resistance, radiant_efficiency, luminous_efficacy
    real(c_float) :: reference_temperature, flux_temp_coefficient, voltage_temp_coefficient
    real(c_float) :: rgb(3), rgb_temp_coefficient(3)
  end type
  type, bind(c) :: led_state_c
    integer(c_int) :: powered
    real(c_float) :: junction_temperature, current, electrical_power
  end type
  type, bind(c) :: electric_lamp_output_c
    real(c_float) :: rgb(3), visible_intensity, radiant_power, electrical_power, current, temperature
    real(c_float) :: nonradiative_heat_power
  end type

contains
  pure real(c_float) function clamp01(x)
    real(c_float), value :: x
    clamp01 = max(0.0_c_float, min(1.0_c_float, x))
  end function

  subroutine incandescent_reset(state, params) bind(c, name='inertial_incandescent_lamp_reset_kernel')
    type(incandescent_state_c), intent(out) :: state
    type(incandescent_params_c), intent(in) :: params
    state%powered = 0_c_int
    state%filament_temperature = params%ambient_temperature
    state%current = 0.0_c_float
    state%resistance = 0.0_c_float
    state%electrical_power = 0.0_c_float
  end subroutine

  subroutine incandescent_step(state, params, dt, output) bind(c, name='inertial_incandescent_lamp_step_kernel')
    type(incandescent_state_c), intent(inout) :: state
    type(incandescent_params_c), intent(in) :: params
    real(c_float), value :: dt
    type(electric_lamp_output_c), intent(out) :: output
    real(c_double), parameter :: sigma = 5.670374419e-8_c_double
    real(c_double) :: remaining, h, t0, ta, capacity, area, eps, base_eps, htc, power, lo, hi, mid, residual
    real(c_double) :: rated_r, rated_resistivity, rated_cp, resistance, source_r, total_r, voltage, rated_temp
    real(c_double) :: convective_energy, radiant_energy, electrical_energy, lumens_energy, elapsed_dt
    real(c_double) :: rgb_lumen_energy(3)
    type(electric_lamp_output_c) :: part
    integer :: iteration
    ta = max(1.0_c_double, real(params%ambient_temperature, c_double))
    capacity = max(1.0e-9_c_double, real(params%thermal_capacity, c_double))
    area = max(0.0_c_double, real(params%surface_area, c_double))
    base_eps = max(0.0_c_double, min(1.0_c_double, real(params%emissivity, c_double)))
    htc = max(0.0_c_double, real(params%convection_htc, c_double))
    voltage = max(0.0_c_double, real(params%voltage, c_double))
    rated_r = voltage*voltage / max(1.0e-6_c_double, real(params%rated_power, c_double))
    rated_temp = real(params%rated_filament_temperature, c_double)
    rated_resistivity = tungsten_resistivity(rated_temp)
    rated_cp = tungsten_molar_heat_capacity(rated_temp)
    source_r = max(0.0_c_double, real(params%source_resistance, c_double))
    remaining = real(max(0.0_c_float, dt), c_double)
    elapsed_dt = remaining
    convective_energy = 0.0_c_double
    radiant_energy = 0.0_c_double
    electrical_energy = 0.0_c_double
    lumens_energy = 0.0_c_double
    rgb_lumen_energy = 0.0_c_double
    t0 = max(ta, real(state%filament_temperature, c_double))
    do while (remaining > 0.0_c_double)
      h = min(0.002_c_double, remaining)
      ! R(T)/R_rated follows tungsten resistivity at constant filament shape.
      resistance = rated_r * tungsten_resistivity(t0) / rated_resistivity
      total_r = max(1.0e-6_c_double, resistance + source_r)
      power = 0.0_c_double
      if (state%powered /= 0_c_int) power = voltage*voltage*resistance/(total_r*total_r)
      lo = 1.0_c_double
      ! Tungsten heat capacity can be less than its rated-temperature value
      ! while cold. A fourfold span safely brackets the source-only rise; the
      ! radiative and convective losses further reduce the root temperature.
      hi = t0 + 4.0_c_double*h*power/capacity + 1.0_c_double
      do iteration = 1, 48
        mid = 0.5_c_double*(lo+hi)
        eps = tungsten_emissivity(mid, rated_temp, base_eps)
        residual = capacity*(tungsten_enthalpy(mid)-tungsten_enthalpy(t0))/rated_cp &
          - h*(power - eps*sigma*area*(mid**4-ta**4) - htc*area*(mid-ta))
        if (residual > 0.0_c_double) then
          hi = mid
        else
          lo = mid
        end if
        ! The public state is single precision; refining this implicit thermal
        ! root below 1e-4 K cannot affect its stored temperature. Stop once the
        ! bracket is tighter than that instead of always doing 48 iterations.
        if (hi-lo <= 1.0e-4_c_double) exit
      end do
      t0 = max(ta, 0.5_c_double*(lo+hi))
      eps = tungsten_emissivity(t0, rated_temp, base_eps)
      ! Accumulate heat actually transferred during this substep, so the
      ! output remains an energy-consistent average for the caller's dt.
      convective_energy = convective_energy + h*htc*area*max(0.0_c_double,t0-ta)
      electrical_energy = electrical_energy + h*power
      call blackbody_output(t0, ta, area, eps, part)
      radiant_energy = radiant_energy + h*part%radiant_power
      lumens_energy = lumens_energy + h*part%visible_intensity
      rgb_lumen_energy = rgb_lumen_energy + h*part%visible_intensity*real(part%rgb,c_double)
      remaining = max(0.0_c_double, remaining-h)
    end do
    resistance = rated_r * tungsten_resistivity(t0) / rated_resistivity
    total_r = max(1.0e-6_c_double, resistance+source_r)
    state%current = 0.0_c_float
    state%electrical_power = 0.0_c_float
    if (state%powered /= 0_c_int) then
      state%current = real(voltage/total_r, c_float)
      state%electrical_power = real(state%current*state%current*resistance, c_float)
    end if
    state%resistance = real(resistance, c_float)
    state%filament_temperature = real(t0, c_float)
    eps = tungsten_emissivity(t0, rated_temp, base_eps)
    call blackbody_output(t0, ta, area, eps, output)
    output%current = state%current
    output%electrical_power = state%electrical_power
    output%temperature = state%filament_temperature
    if (elapsed_dt > 0.0_c_double) then
      output%nonradiative_heat_power = real(convective_energy/elapsed_dt, c_float)
      output%electrical_power = real(electrical_energy/elapsed_dt, c_float)
      output%radiant_power = real(radiant_energy/elapsed_dt, c_float)
      output%visible_intensity = real(lumens_energy/elapsed_dt, c_float)
      if (lumens_energy > 1.0e-20_c_double) then
        output%rgb = real(rgb_lumen_energy/lumens_energy, c_float)
      end if
    else
      output%nonradiative_heat_power = real(htc*area*max(0.0_c_double,t0-ta), c_float)
    end if
  end subroutine

  pure real(c_double) function tungsten_resistivity(temp_k)
    ! Electrical resistivity in ohm metres. The NIST hot-tungsten fit is
    ! rho[1e-8 ohm m] = -14.08 + 0.03515*T for 2000..3600 K; connect it to
    ! the measured 293 K value below 2000 K. Clamp outside measured range.
    real(c_double), intent(in) :: temp_k
    real(c_double), parameter :: room_t=293.0_c_double, room_rho=5.45_c_double
    real(c_double), parameter :: rho_2000=-14.08_c_double+0.03515_c_double*2000.0_c_double
    real(c_double) :: t, rho_scaled
    t=max(room_t,min(3600.0_c_double,temp_k))
    if (t < 2000.0_c_double) then
      rho_scaled=room_rho+(rho_2000-room_rho)*(t-room_t)/(2000.0_c_double-room_t)
    else
      rho_scaled=-14.08_c_double+0.03515_c_double*t
    end if
    tungsten_resistivity=max(room_rho,rho_scaled)*1.0e-8_c_double
  end function

  pure real(c_double) function tungsten_emissivity(temp_k, reference_temp_k, base_emissivity)
    ! NIST hemispherical total-emittance fit: eps = 0.2627 + 2.770e-5*T
    ! over 2300..3400 K. Preserve the caller's emissivity at rated T.
    real(c_double), intent(in) :: temp_k, reference_temp_k, base_emissivity
    real(c_double) :: t, tref, fit, reference_fit
    t=max(2300.0_c_double,min(3400.0_c_double,temp_k))
    tref=max(2300.0_c_double,min(3400.0_c_double,reference_temp_k))
    fit=0.2627_c_double+2.770e-5_c_double*t
    reference_fit=0.2627_c_double+2.770e-5_c_double*tref
    tungsten_emissivity=max(0.0_c_double,min(1.0_c_double,base_emissivity*fit/reference_fit))
  end function

  pure real(c_double) function tungsten_molar_heat_capacity(temp_k)
    ! NIST full-range fit (eq. 6) for 300..3600 K. Join the 293 K tabulated
    ! value over the short 293..300 K interval and clamp beyond the fit.
    real(c_double), intent(in) :: temp_k
    real(c_double), parameter :: room_t=293.0_c_double, room_cp=24.27_c_double
    real(c_double), parameter :: fit_lo=300.0_c_double, fit_hi=3600.0_c_double
    real(c_double) :: t, fit_cp_lo, slope
    t=max(room_t,min(fit_hi,temp_k))
    fit_cp_lo=tungsten_nist_cp(fit_lo)
    if (t < fit_lo) then
      slope=(fit_cp_lo-room_cp)/(fit_lo-room_t)
      tungsten_molar_heat_capacity=room_cp+slope*(t-room_t)
    else
      tungsten_molar_heat_capacity=tungsten_nist_cp(t)
    end if
    tungsten_molar_heat_capacity=max(room_cp,tungsten_molar_heat_capacity)
  end function

  pure real(c_double) function tungsten_enthalpy(temp_k)
    ! Integral of the same cp curve from the 293 K reference, J/mol.
    real(c_double), intent(in) :: temp_k
    real(c_double), parameter :: room_t=293.0_c_double, room_cp=24.27_c_double
    real(c_double), parameter :: fit_lo=300.0_c_double, fit_hi=3600.0_c_double
    real(c_double) :: t, slope, room_to_fit, fit_to_limit
    t=real(temp_k,c_double)
    slope=(tungsten_nist_cp(fit_lo)-room_cp)/(fit_lo-room_t)
    room_to_fit=room_cp*(fit_lo-room_t)+0.5_c_double*slope*(fit_lo-room_t)**2
    fit_to_limit=tungsten_nist_cp_integral(fit_hi)-tungsten_nist_cp_integral(fit_lo)
    if (t < room_t) then
      tungsten_enthalpy=room_cp*(t-room_t)
    else if (t < fit_lo) then
      tungsten_enthalpy=room_cp*(t-room_t)+0.5_c_double*slope*(t-room_t)**2
    else if (t <= fit_hi) then
      tungsten_enthalpy=room_to_fit+tungsten_nist_cp_integral(t)-tungsten_nist_cp_integral(fit_lo)
    else
      tungsten_enthalpy=room_to_fit+fit_to_limit+tungsten_nist_cp(fit_hi)*(t-fit_hi)
    end if
  end function

  pure real(c_double) function tungsten_nist_cp(temp_k)
    ! NIST eq. 6: 24.943 - 7.72e4/T^2 + 2.33e-3*T + 1.18e-13*T^4.
    real(c_double), intent(in) :: temp_k
    real(c_double) :: t
    t=max(300.0_c_double,min(3600.0_c_double,temp_k))
    tungsten_nist_cp=24.943_c_double-7.72e4_c_double/(t*t)+2.33e-3_c_double*t &
      +1.18e-13_c_double*t**4
  end function

  pure real(c_double) function tungsten_nist_cp_integral(temp_k)
    real(c_double), intent(in) :: temp_k
    real(c_double) :: t
    t=max(300.0_c_double,min(3600.0_c_double,temp_k))
    tungsten_nist_cp_integral=24.943_c_double*t+7.72e4_c_double/t &
      +1.165e-3_c_double*t*t+1.18e-13_c_double*t**5/5.0_c_double
  end function

  subroutine led_reset(state, params) bind(c, name='inertial_led_lamp_reset_kernel')
    type(led_state_c), intent(out) :: state
    type(led_params_c), intent(in) :: params
    state%powered = 0_c_int
    state%junction_temperature = params%ambient_temperature
    state%current = 0.0_c_float
    state%electrical_power = 0.0_c_float
  end subroutine

  subroutine led_step(state, params, dt, output) bind(c, name='inertial_led_lamp_step_kernel')
    type(led_state_c), intent(inout) :: state
    type(led_params_c), intent(in) :: params
    real(c_float), value :: dt
    type(electric_lamp_output_c), intent(out) :: output
    real(c_double) :: remaining, h, temp, ambient, capacity, rth, current_set, supply
    real(c_double) :: vf0, vf, current, electrical, eta, radiant, flux_factor, heat, equilibrium, decay
    real(c_double) :: color(3), color_sum, dtemp, old_temp, conducted_energy, elapsed_dt
    real(c_double) :: electrical_energy, radiant_energy, rgb_radiant_energy(3)
    integer :: i
    ambient = max(1.0_c_double, real(params%ambient_temperature, c_double))
    temp = max(ambient, real(state%junction_temperature, c_double))
    capacity = max(1.0e-9_c_double, real(params%thermal_capacity, c_double))
    rth = max(1.0e-6_c_double, real(params%thermal_resistance, c_double))
    current_set = max(0.0_c_double, real(params%drive_current, c_double))
    supply = max(0.0_c_double, real(params%supply_voltage, c_double))
    vf0 = max(0.1_c_double, real(params%forward_voltage, c_double))
    eta = max(0.0_c_double, min(1.0_c_double, real(params%radiant_efficiency, c_double)))
    remaining = real(max(0.0_c_float, dt), c_double)
    elapsed_dt = remaining
    conducted_energy = 0.0_c_double
    electrical_energy = 0.0_c_double
    radiant_energy = 0.0_c_double
    rgb_radiant_energy = 0.0_c_double
    do while (remaining > 0.0_c_double)
      h = min(0.05_c_double, remaining)
      dtemp = temp-real(params%reference_temperature, c_double)
      vf = max(0.1_c_double, vf0 + real(params%voltage_temp_coefficient,c_double)*dtemp)
      current = 0.0_c_double
      ! Approximate a regulated driver reaching its current setpoint once
      ! supply is above the LED forward-voltage compliance point.
      if (state%powered /= 0_c_int) current = current_set*min(1.0_c_double, supply/vf)
      electrical = current*vf
      flux_factor = max(0.0_c_double, min(1.5_c_double, &
        1.0_c_double + real(params%flux_temp_coefficient,c_double)*dtemp))
      ! The host rejects positive flux-temperature slopes. Keep the linearized
      ! cold-temperature rise bounded, and conserve the electrical energy cap.
      radiant = min(electrical, electrical*eta*flux_factor)
      color = max(0.0_c_double, real(params%rgb,c_double)) * &
        exp(max(-10.0_c_double,min(10.0_c_double, &
          real(params%rgb_temp_coefficient,c_double)*dtemp)))
      color_sum = sum(color)
      if (color_sum > 1.0e-20_c_double) color = color/color_sum
      heat = max(0.0_c_double, electrical-radiant)
      electrical_energy = electrical_energy + electrical*h
      radiant_energy = radiant_energy + radiant*h
      rgb_radiant_energy = rgb_radiant_energy + radiant*color*h
      equilibrium = ambient + heat*rth
      decay = exp(-h/(capacity*rth))
      old_temp = temp
      temp = max(ambient, equilibrium + (temp-equilibrium)*decay)
      ! First-law balance over this exact exponential substep: generated heat
      ! equals junction storage plus heat conducted to the ambient node.
      conducted_energy = conducted_energy + heat*h - capacity*(temp-old_temp)
      remaining = max(0.0_c_double, remaining-h)
    end do
    dtemp = temp-real(params%reference_temperature,c_double)
    vf = max(0.1_c_double, vf0 + real(params%voltage_temp_coefficient,c_double)*dtemp)
    current = 0.0_c_double
    if (state%powered /= 0_c_int) current = current_set*min(1.0_c_double, supply/vf)
    electrical = current*vf
    flux_factor = max(0.0_c_double, min(1.5_c_double, &
      1.0_c_double + real(params%flux_temp_coefficient,c_double)*dtemp))
    radiant = min(electrical, electrical*eta*flux_factor)
    color = max(0.0_c_double, real(params%rgb,c_double)) * &
      exp(max(-10.0_c_double,min(10.0_c_double,real(params%rgb_temp_coefficient,c_double)*dtemp)))
    color_sum = sum(color)
    if (color_sum > 1.0e-20_c_double) color = color/color_sum
    if (elapsed_dt > 0.0_c_double .and. radiant_energy > 1.0e-20_c_double) then
      color = rgb_radiant_energy/radiant_energy
    end if
    state%junction_temperature = real(temp,c_float)
    state%current = real(current,c_float)
    state%electrical_power = real(electrical,c_float)
    output%rgb = real(color,c_float)
    if (elapsed_dt > 0.0_c_double) then
      output%radiant_power = real(radiant_energy/elapsed_dt,c_float)
      output%electrical_power = real(electrical_energy/elapsed_dt,c_float)
    else
      output%radiant_power = real(radiant,c_float)
      output%electrical_power = state%electrical_power
    end if
    output%visible_intensity = real(output%radiant_power* &
      max(0.0_c_double,real(params%luminous_efficacy,c_double)),c_float)
    output%current = state%current
    output%temperature = state%junction_temperature
    if (elapsed_dt > 0.0_c_double) then
      output%nonradiative_heat_power = real(max(0.0_c_double,conducted_energy)/elapsed_dt,c_float)
    else
      output%nonradiative_heat_power = real(max(0.0_c_double,(temp-ambient)/rth),c_float)
    end if
  end subroutine

  subroutine blackbody_output(temp, ambient, area, emissivity, output)
    real(c_double), intent(in) :: temp, ambient, area, emissivity
    type(electric_lamp_output_c), intent(out) :: output
    real(c_double), parameter :: c2 = 1.438776877e-2_c_double
    real(c_double), parameter :: sigma = 5.670374419e-8_c_double
    real(c_double) :: wavelength, x, spectral, step, xyz(3), rgb(3), lum, radiant, max_rgb
    real(c_double) :: spectral_emissivity, emissivity_scale, fitted_total_emissivity
    integer :: i
    xyz=0.0_c_double; lum=0.0_c_double
    step=5.0e-9_c_double
    fitted_total_emissivity=0.2627_c_double+2.770e-5_c_double* &
      max(2300.0_c_double,min(3400.0_c_double,temp))
    emissivity_scale=max(0.0_c_double,emissivity)/max(1.0e-12_c_double,fitted_total_emissivity)
    do i=0,93
      wavelength=(362.5_c_double+5.0_c_double*real(i,c_double))*1.0e-9_c_double
      x=c2/(wavelength*max(1.0_c_double,temp))
      spectral=0.0_c_double
      if (x < 80.0_c_double) spectral=2.0_c_double*6.62607015e-34_c_double* &
        (299792458.0_c_double**2)/(wavelength**5*max(1.0e-30_c_double,exp(x)-1.0_c_double))
      ! Use the same wavelength- and temperature-dependent tungsten emissivity
      ! for color and photopic flux. Total heat/radiant power uses the separate
      ! calibrated hemispherical total emissivity below.
      spectral_emissivity=min(1.0_c_double, &
        tungsten_visible_spectral_emissivity(temp,wavelength*1.0e9_c_double)*emissivity_scale)
      xyz=xyz+spectral*spectral_emissivity*[cie_xbar(i+1),cie_ybar(i+1),cie_zbar(i+1)]*step
      lum=lum+spectral*spectral_emissivity*cie_ybar(i+1)*step
    end do
    ! Convert integrated CIE XYZ to linear sRGB chromaticity for the light API.
    rgb(1)= 3.2406_c_double*xyz(1)-1.5372_c_double*xyz(2)-0.4986_c_double*xyz(3)
    rgb(2)=-0.9689_c_double*xyz(1)+1.8758_c_double*xyz(2)+0.0415_c_double*xyz(3)
    rgb(3)= 0.0557_c_double*xyz(1)-0.2040_c_double*xyz(2)+1.0570_c_double*xyz(3)
    rgb=max(0.0_c_double,rgb)
    max_rgb=max(1.0e-30_c_double,maxval(rgb))
    output%rgb=real(rgb/max_rgb,c_float)
    radiant=max(0.0_c_double,emissivity*area*sigma*(temp**4-ambient**4))
    output%radiant_power=real(radiant,c_float)
    ! Planck's law above is spectral radiance per steradian. `lum` already
    ! includes the measured wavelength-dependent tungsten emissivity; integrate
    ! over the outward hemisphere without applying total emissivity again.
    output%visible_intensity=real(683.0_c_double*acos(-1.0_c_double)*area*lum,c_float)
  end subroutine

  pure real(c_double) function tungsten_visible_spectral_emissivity(temp_k, wavelength_nm)
    ! Pon and Hessler's piecewise analytic fit to de Vos tungsten data.
    ! The fit uses wavelength in micrometres and temperature in kilokelvin,
    ! referenced to T0=2 kK. It is normal spectral emissivity; here it is
    ! used only to shape visible color, not as a hemispherical heat-loss term.
    ! The fitted data cover 340..2600 nm and 1.6..2.8 kK. Visible sampling
    ! lies in the first six wavelength bands (through 940 nm).
    real(c_double), intent(in) :: temp_k, wavelength_nm
    real(c_double) :: lambda_um, delta_lambda, delta_temp, a0, a1
    real(c_double) :: b0, b1, b2, c0, c1, value
    lambda_um=wavelength_nm*1.0e-3_c_double
    delta_temp=max(1.6_c_double,min(2.8_c_double,temp_k*1.0e-3_c_double))-2.0_c_double
    if (lambda_um < 0.42_c_double) then
      a0=0.47245_c_double; a1=-0.0155_c_double
      b0=-0.0086_c_double; b1=-0.0229_c_double; b2=0.0_c_double
      c0=-2.860_c_double; c1=0.0_c_double; delta_lambda=lambda_um-0.38_c_double
    else if (lambda_um < 0.48_c_double) then
      a0=0.46361_c_double; a1=-0.0172_c_double
      b0=-0.1304_c_double; b1=0.0_c_double; b2=0.0_c_double
      c0=0.520_c_double; c1=0.0_c_double; delta_lambda=lambda_um-0.45_c_double
    else if (lambda_um < 0.58_c_double) then
      a0=0.45549_c_double; a1=-0.0173_c_double
      b0=-0.1150_c_double; b1=0.0_c_double; b2=0.0_c_double
      c0=-0.500_c_double; c1=0.0_c_double; delta_lambda=lambda_um-0.53_c_double
    else if (lambda_um < 0.64_c_double) then
      a0=0.44297_c_double; a1=-0.0177_c_double
      b0=-0.1482_c_double; b1=0.0_c_double; b2=0.0_c_double
      c0=0.723_c_double; c1=0.0_c_double; delta_lambda=lambda_um-0.61_c_double
    else if (lambda_um < 0.76_c_double) then
      a0=0.43151_c_double; a1=-0.0207_c_double
      b0=-0.1441_c_double; b1=-0.0551_c_double; b2=0.0_c_double
      c0=-0.278_c_double; c1=-0.190_c_double; delta_lambda=lambda_um-0.70_c_double
    else
      a0=0.40610_c_double; a1=-0.0259_c_double
      b0=-0.1889_c_double; b1=0.0087_c_double; b2=0.0290_c_double
      c0=-0.126_c_double; c1=0.246_c_double; delta_lambda=lambda_um-0.85_c_double
    end if
    value=a0+a1*delta_temp + &
      (b0+b1*delta_temp+b2*delta_temp**2)*delta_lambda + &
      (c0+c1*delta_temp)*delta_lambda**2
    tungsten_visible_spectral_emissivity=max(0.0_c_double,min(1.0_c_double,value))
  end function

end module electric_lamps_mod
