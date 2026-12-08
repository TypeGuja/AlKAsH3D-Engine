! One irreversible homogeneous reaction in a well-mixed, fixed-volume cell.
! Species amounts are moles, concentrations mol/m^3, temperature K.
! A caller-supplied mechanism determines all stoichiometry and rate constants.
module chemical_kinetics_mod
  use, intrinsic :: iso_c_binding
  use, intrinsic :: ieee_arithmetic, only: ieee_is_finite
  implicit none
  integer, parameter :: max_species = 8
  type, bind(c) :: reaction_params
    integer(c_int) :: species_count
    real(c_float) :: molar_mass(max_species), reactants(max_species), products(max_species)
    real(c_float) :: volume, rate_coefficient, activation_energy, reaction_heat, heat_capacity
  end type
  type, bind(c) :: reaction_state
    real(c_float) :: moles(max_species), temperature
  end type
  type, bind(c) :: reaction_output
    real(c_float) :: extent, heat_released
  end type
  type, bind(c) :: reaction_solve_stats
    integer(c_int) :: accepted_steps, rejected_steps, status
  end type
contains
  ! Exact isolated first-order step when the rate stays constant over the step.
  subroutine exact_unimolecular_extent(p, kinetic_orders, amounts, temp, h, extent, handled)
    type(reaction_params), intent(in) :: p
    real(c_float), intent(in) :: kinetic_orders(max_species)
    real(c_double), intent(in) :: amounts(max_species), temp, h
    real(c_double), intent(out) :: extent
    logical, intent(out) :: handled
    real(c_double), parameter :: gas_constant = 8.31446261815324_c_double
    real(c_double) :: net, x, fraction, rate
    integer :: i, reactant
    handled = .false.
    extent = 0.0_c_double
    if (p%activation_energy /= 0.0_c_float .and. p%reaction_heat /= 0.0_c_float) return
    reactant = 0
    do i = 1, p%species_count
      if (kinetic_orders(i) /= 0.0_c_float) then
        if (reactant /= 0 .or. kinetic_orders(i) /= 1.0_c_float) return
        reactant = i
      end if
    end do
    if (reactant == 0) return
    if (p%reactants(reactant) /= 1.0_c_float) return
    if (count(kinetic_orders(1:p%species_count) /= 0.0_c_float) /= 1) return
    if (count(p%reactants(1:p%species_count) > 0.0_c_float) /= 1) return
    net = 1.0_c_double - real(p%products(reactant), c_double)
    if (net <= 0.0_c_double) return
    rate = real(p%rate_coefficient, c_double) * &
      exp(-real(p%activation_energy, c_double) / (gas_constant * temp))
    x = net * rate * h
    if (x < 1.0e-5_c_double) then
      fraction = x * (1.0_c_double - x * 0.5_c_double + x*x / 6.0_c_double)
    else
      fraction = 1.0_c_double - exp(-x)
    end if
    extent = amounts(reactant) * fraction / net
    handled = .true.
  end subroutine

  subroutine inertial_reaction_kernel(state, params, dt, output) bind(c)
    type(reaction_state), intent(inout) :: state
    type(reaction_params), intent(in) :: params
    real(c_float), value :: dt
    type(reaction_output), intent(out) :: output
    real(c_double), parameter :: gas_constant = 8.31446261815324_c_double
    real(c_double) :: amounts(max_species), temp, remaining, h, rate, extent, limit, heat
    integer :: i, n
    logical :: handled
    n = params%species_count
    amounts = real(state%moles, c_double)
    temp = real(state%temperature, c_double)
    remaining = real(dt, c_double)
    output%extent = 0.0_c_float
    output%heat_released = 0.0_c_float
    do while (remaining > 0.0_c_double)
      h = min(0.01_c_double, remaining)
    call exact_unimolecular_extent(params, params%reactants, amounts, temp, h, extent, handled)
      if (.not. handled) then
      rate = real(params%rate_coefficient, c_double) * &
        exp(-real(params%activation_energy, c_double) / (gas_constant * temp))
      limit = huge(1.0_c_double)
      do i = 1, n
        if (params%reactants(i) > 0.0_c_float) then
          rate = rate * (amounts(i) / real(params%volume, c_double)) ** real(params%reactants(i), c_double)
          limit = min(limit, amounts(i) / real(params%reactants(i), c_double))
        end if
      end do
      extent = min(limit, max(0.0_c_double, rate * real(params%volume, c_double) * h))
      end if
      heat = extent * real(params%reaction_heat, c_double)
      ! An endothermic reaction cannot consume more sensible heat than the
      ! cell has above the model's 1 K lower bound.
      if (heat < 0.0_c_double) then
        extent = min(extent, (temp - 1.0_c_double) * real(params%heat_capacity, c_double) / &
          (-real(params%reaction_heat, c_double)))
        heat = extent * real(params%reaction_heat, c_double)
      end if
      do i = 1, n
        amounts(i) = max(0.0_c_double, amounts(i) + extent * &
          real(params%products(i) - params%reactants(i), c_double))
      end do
      temp = temp + heat / real(params%heat_capacity, c_double)
      output%extent = output%extent + real(extent, c_float)
      output%heat_released = output%heat_released + real(heat, c_float)
      remaining = max(0.0_c_double, remaining - h)
    end do
    state%moles = real(amounts, c_float)
    state%temperature = real(temp, c_float)
  end subroutine

  ! Symmetric operator splitting for a small reaction network. The caller
  ! validates that each reaction shares the cell and conserves elements.
  subroutine inertial_reaction_network_kernel(state, reactions, count, dt, outputs) bind(c)
    type(reaction_state), intent(inout) :: state
    type(reaction_params), intent(in) :: reactions(*)
    integer(c_int), value :: count
    real(c_float), value :: dt
    type(reaction_output), intent(out) :: outputs(*)
    type(reaction_output) :: part
    real(c_double) :: remaining, step_size
    integer :: i
    do i = 1, count
      outputs(i)%extent = 0.0_c_float
      outputs(i)%heat_released = 0.0_c_float
    end do
    remaining = real(dt, c_double)
    do while (remaining > 0.0_c_double)
      step_size = min(0.01_c_double, remaining)
      do i = 1, count
        call inertial_reaction_kernel(state, reactions(i), real(step_size * 0.5_c_double, c_float), part)
        outputs(i)%extent = outputs(i)%extent + part%extent
        outputs(i)%heat_released = outputs(i)%heat_released + part%heat_released
      end do
      do i = count, 1, -1
        call inertial_reaction_kernel(state, reactions(i), real(step_size * 0.5_c_double, c_float), part)
        outputs(i)%extent = outputs(i)%extent + part%extent
        outputs(i)%heat_released = outputs(i)%heat_released + part%heat_released
      end do
      remaining = max(0.0_c_double, remaining - step_size)
    end do
  end subroutine

  subroutine reaction_step_double(amounts, temp, p, kinetic_orders, h, extent, heat, clipped)
    real(c_double), intent(inout) :: amounts(max_species), temp
    type(reaction_params), intent(in) :: p
    real(c_float), intent(in) :: kinetic_orders(max_species)
    real(c_double), intent(in) :: h
    real(c_double), intent(out) :: extent, heat
    logical, intent(out) :: clipped
    real(c_double), parameter :: gas_constant = 8.31446261815324_c_double
    real(c_double) :: rate, limit, proposed
    integer :: i
    logical :: handled
    call exact_unimolecular_extent(p, kinetic_orders, amounts, temp, h, extent, handled)
    clipped = .false.
    if (.not. handled) then
    rate = real(p%rate_coefficient, c_double) * exp(-real(p%activation_energy, c_double) / (gas_constant * temp))
    limit = huge(1.0_c_double)
    do i = 1, p%species_count
      if (p%reactants(i) > 0.0_c_float) then
        if (kinetic_orders(i) > 0.0_c_float) then
          rate = rate * (amounts(i) / real(p%volume, c_double)) ** real(kinetic_orders(i), c_double)
        end if
        limit = min(limit, amounts(i) / real(p%reactants(i), c_double))
      end if
    end do
    proposed = max(0.0_c_double, rate * real(p%volume, c_double) * h)
    clipped = proposed > limit
    extent = min(limit, proposed)
    end if
    heat = extent * real(p%reaction_heat, c_double)
    if (heat < 0.0_c_double) then
      extent = min(extent, (temp - 1.0_c_double) * real(p%heat_capacity, c_double) / &
        (-real(p%reaction_heat, c_double)))
      heat = extent * real(p%reaction_heat, c_double)
    end if
    do i = 1, p%species_count
      amounts(i) = max(0.0_c_double, amounts(i) + extent * real(p%products(i) - p%reactants(i), c_double))
    end do
    temp = temp + heat / real(p%heat_capacity, c_double)
  end subroutine

  subroutine network_step_double(amounts, temp, reactions, kinetic_orders, count, h, extents, heats, clipped)
    real(c_double), intent(inout) :: amounts(max_species), temp
    type(reaction_params), intent(in) :: reactions(*)
    real(c_float), intent(in) :: kinetic_orders(max_species,*)
    integer, intent(in) :: count
    real(c_double), intent(in) :: h
    real(c_double), intent(out) :: extents(count), heats(count)
    real(c_double) :: extent, heat
    logical, intent(out) :: clipped
    logical :: part_clipped
    integer :: i
    extents = 0.0_c_double
    heats = 0.0_c_double
    clipped = .false.
    do i = 1, count
      call reaction_step_double(amounts, temp, reactions(i), kinetic_orders(:,i), h*0.5_c_double, extent, heat, part_clipped)
      clipped = clipped .or. part_clipped
      extents(i) = extents(i) + extent
      heats(i) = heats(i) + heat
    end do
    do i = count, 1, -1
      call reaction_step_double(amounts, temp, reactions(i), kinetic_orders(:,i), h*0.5_c_double, extent, heat, part_clipped)
      clipped = clipped .or. part_clipped
      extents(i) = extents(i) + extent
      heats(i) = heats(i) + heat
    end do
  end subroutine

  ! Error-controlled step doubling. Internal work uses float64; the public
  ! state remains ABI-compatible float32. Nonconvergence returns status 0.
  subroutine inertial_reaction_adaptive_kernel(state, reactions, count, dt, rtol, atol_moles, atol_temp, &
      max_steps, outputs, stats) bind(c)
    type(reaction_state), intent(inout) :: state
    type(reaction_params), intent(in) :: reactions(*)
    integer(c_int), value :: count, max_steps
    real(c_float), value :: dt, rtol, atol_moles, atol_temp
    type(reaction_output), intent(out) :: outputs(*)
    type(reaction_solve_stats), intent(out) :: stats
    real(c_float) :: kinetic_orders(max_species,16)
    integer :: i
    do i = 1, count
      kinetic_orders(:,i)=reactions(i)%reactants
    end do
    call reaction_adaptive_core(state, reactions, kinetic_orders, count, dt, rtol, atol_moles, &
      atol_temp, max_steps, outputs, stats)
  end subroutine

  ! Versioned adaptive interface: kinetic orders are independent of reaction
  ! stoichiometry and are laid out as eight f32 values per reaction.
  subroutine inertial_reaction_adaptive_orders_kernel(state, reactions, kinetic_orders, count, dt, &
      rtol, atol_moles, atol_temp, max_steps, outputs, stats) &
      bind(c, name='inertial_reaction_adaptive_orders_kernel')
    type(reaction_state), intent(inout) :: state
    type(reaction_params), intent(in) :: reactions(*)
    real(c_float), intent(in) :: kinetic_orders(max_species,*)
    integer(c_int), value :: count, max_steps
    real(c_float), value :: dt, rtol, atol_moles, atol_temp
    type(reaction_output), intent(out) :: outputs(*)
    type(reaction_solve_stats), intent(out) :: stats
    call reaction_adaptive_core(state, reactions, kinetic_orders, count, dt, rtol, atol_moles, &
      atol_temp, max_steps, outputs, stats)
  end subroutine

  subroutine reaction_adaptive_core(state, reactions, kinetic_orders, count, dt, rtol, atol_moles, &
      atol_temp, max_steps, outputs, stats)
    type(reaction_state), intent(inout) :: state
    type(reaction_params), intent(in) :: reactions(*)
    real(c_float), intent(in) :: kinetic_orders(max_species,*)
    integer(c_int), intent(in) :: count, max_steps
    real(c_float), intent(in) :: dt, rtol, atol_moles, atol_temp
    type(reaction_output), intent(out) :: outputs(*)
    type(reaction_solve_stats), intent(out) :: stats
    real(c_double) :: amounts(max_species), whole(max_species), refined(max_species), temperature, t_whole, t_refined
    real(c_double) :: ext1(count), ext2(count), ext3(count), heat1(count), heat2(count), heat3(count)
    real(c_double) :: accumulated_ext(count), accumulated_heat(count), elapsed, h, error, scale, ratio, remaining
    real(c_double) :: refined_extent, refined_heat, heat_scale
    logical :: whole_clipped, first_clipped, second_clipped
    integer :: i, attempts
    amounts = real(state%moles, c_double)
    temperature = real(state%temperature, c_double)
    accumulated_ext = 0.0_c_double; accumulated_heat = 0.0_c_double
    elapsed = 0.0_c_double
    h = min(0.01_c_double, real(dt, c_double))
    stats%accepted_steps = 0_c_int; stats%rejected_steps = 0_c_int; stats%status = 0_c_int
    do i = 1, count
      outputs(i)%extent = 0.0_c_float; outputs(i)%heat_released = 0.0_c_float
    end do
    attempts = 0
    do while (elapsed < real(dt, c_double))
      attempts = attempts + 1
      if (attempts > max_steps) return
      remaining = real(dt, c_double) - elapsed
      h = min(h, remaining)
      whole = amounts; t_whole = temperature
      call network_step_double(whole, t_whole, reactions, kinetic_orders, count, h, ext1, heat1, whole_clipped)
      refined = amounts; t_refined = temperature
      call network_step_double(refined, t_refined, reactions, kinetic_orders, count, h*0.5_c_double, ext2, heat2, first_clipped)
      call network_step_double(refined, t_refined, reactions, kinetic_orders, count, h*0.5_c_double, ext3, heat3, second_clipped)
      if (.not. all(ieee_is_finite(whole)) .or. .not. all(ieee_is_finite(refined)) .or. &
          .not. ieee_is_finite(t_whole) .or. .not. ieee_is_finite(t_refined) .or. &
          .not. all(ieee_is_finite(ext2)) .or. .not. all(ieee_is_finite(ext3)) .or. &
          .not. all(ieee_is_finite(heat2)) .or. .not. all(ieee_is_finite(heat3))) return
      error = 0.0_c_double
      do i = 1, reactions(1)%species_count
        scale = real(atol_moles, c_double) + real(rtol, c_double)*max(abs(whole(i)), abs(refined(i)))
        error = max(error, abs(refined(i) - whole(i)) / scale)
      end do
      scale = real(atol_temp, c_double) + real(rtol, c_double)*max(abs(t_whole), abs(t_refined))
      error = max(error, abs(t_refined - t_whole) / scale)
      ! The accepted state can look accurate while individual pathways in a
      ! cyclic or parallel network are not. Control each reported reaction
      ! extent and heat as well as the aggregate cell state.
      do i = 1, count
        refined_extent = ext2(i) + ext3(i)
        scale = real(atol_moles, c_double) + real(rtol, c_double)* &
          max(abs(ext1(i)), abs(refined_extent))
        error = max(error, abs(refined_extent-ext1(i)) / scale)
        refined_heat = heat2(i) + heat3(i)
        heat_scale = real(reactions(i)%heat_capacity, c_double)*real(atol_temp, c_double) + &
          real(rtol, c_double)*max(abs(heat1(i)), abs(refined_heat))
        error = max(error, abs(refined_heat-heat1(i)) / max(heat_scale, tiny(1.0_c_double)))
      end do
      ! If both trial paths hit the reactant cap they may agree at zero
      ! while being grossly inaccurate. Refine instead of accepting them.
      if (whole_clipped .or. first_clipped .or. second_clipped) error = max(error, 4.0_c_double)
      if (error <= 1.0_c_double) then
        amounts = refined; temperature = t_refined
        accumulated_ext = accumulated_ext + ext2 + ext3
        accumulated_heat = accumulated_heat + heat2 + heat3
        elapsed = elapsed + h
        stats%accepted_steps = stats%accepted_steps + 1_c_int
      else
        stats%rejected_steps = stats%rejected_steps + 1_c_int
      end if
      ratio = 2.0_c_double
      if (error > 0.0_c_double) ratio = max(0.2_c_double, min(2.0_c_double, 0.9_c_double / sqrt(error)))
      h = min(0.01_c_double, h * ratio)
      if (h < 1.0e-14_c_double .and. elapsed < real(dt, c_double)) return
    end do
    if (.not. all(ieee_is_finite(accumulated_ext)) .or. .not. all(ieee_is_finite(accumulated_heat))) return
    state%moles = real(amounts, c_float)
    state%temperature = real(temperature, c_float)
    do i = 1, count
      outputs(i)%extent = real(accumulated_ext(i), c_float)
      outputs(i)%heat_released = real(accumulated_heat(i), c_float)
    end do
    stats%status = 1_c_int
  end subroutine
end module
