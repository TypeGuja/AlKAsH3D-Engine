! inertial/src/kernels/kernels_optimized.f90
! Дополнительные оптимизированные ядра для максимальной производительности

module kernels_optimized_mod
    use, intrinsic :: iso_c_binding
    ! Reuse rigid_body_mod's shared linear and angular integrators so the
    ! plugin batch path and standalone Fortran path follow the same model.
    use rigid_body_mod, only: rigid_body_c, contact_c, integrate_orientation, &
            integrate_linear_motion, integrate_rigid_angular_motion, rotate_vec_by_quat, quat_conjugate
    implicit none

    ! SIMD параметры
    integer, parameter :: SIMD_WIDTH = 8  ! AVX2
    integer, parameter :: SIMD_WIDTH_512 = 16  ! AVX-512

contains

    ! ===================================================================
    ! BATCH INTEGRATION - SIMD-friendly
    ! ===================================================================
    subroutine batch_integrate(bodies, n, dt, gravity, start_idx, end_idx) &
            bind(c, name="batch_integrate")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(inout) :: bodies(n)
        integer(c_int), intent(in), value :: n
        real(c_float), intent(in), value :: dt, gravity
        integer(c_int), intent(in), value :: start_idx, end_idx

        integer :: i
        real(c_float) :: linear_acceleration(3)

        ! ПРИМЕЧАНИЕ: эта функция теперь вызывается из Rust на РЕАЛЬНО
        ! непересекающихся срезах памяти (см. integrate_parallel в lib.rs,
        ! через std::thread::scope + split_at_mut) — поэтому она остаётся
        ! однопоточной внутри самой Фортран-подпрограммы: параллелизм
        ! обеспечивается на уровне Rust, разбиением bodies на непересекающиеся
        ! куски, а не через omp здесь. Раньше "batch_integrate" с параметром
        ! num_threads в Rust-обёртке (FortranPhysics::batch_integrate)
        ! только ПОСЛЕДОВАТЕЛЬНО вызывал эту функцию несколько раз для
        ! разных диапазонов — никакого реального распараллеливания не было,
        ! несмотря на название и параметр.
        do i = start_idx, end_idx
            if (bodies(i)%is_asleep == 0 .and. bodies(i)%is_static == 0) then
                ! Integrate body forces and gravity together through the exact
                ! constant-acceleration/linear-drag solution for this step.
                linear_acceleration = bodies(i)%acceleration
                linear_acceleration(2) = linear_acceleration(2) + gravity
                call integrate_linear_motion(bodies(i)%position, bodies(i)%velocity, &
                        linear_acceleration, dt, bodies(i)%linear_damping)

                call integrate_rigid_angular_motion(bodies(i), dt, bodies(i)%angular_damping)

            end if
        end do
    end subroutine batch_integrate

    ! ===================================================================
    ! FAST COLLISION PAIR GENERATION
    ! ===================================================================
    subroutine generate_collision_pairs(bodies, n, pairs, pair_count, radius) &
            bind(c, name="generate_collision_pairs")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in), value :: n
        integer(c_int), intent(out) :: pairs(*)
        integer(c_int), intent(out) :: pair_count
        real(c_float), intent(in), value :: radius

        integer :: i, j, my_idx
        real(c_float) :: dx, dy, dz, dist_sq, threshold

        threshold = (radius + radius) ** 2
        pair_count = 0

        ! ИСПРАВЛЕНО: раньше `local_count` был объявлен как
        ! reduction(+:local_count) — то есть у КАЖДОГО потока была своя
        ! ПРИВАТНАЯ копия, стартующая с 0. Но эта же переменная
        ! использовалась ВНУТРИ параллельного цикла как индекс записи в
        ! общий массив `pairs(...)` — а не только как финальная сумма
        ! (для чего reduction и предназначен). В результате РАЗНЫЕ потоки
        ! писали в ОДНИ И ТЕ ЖЕ индексы `pairs(...)` одновременно — гонка
        ! данных, часть пар терялась/портилась при реальном
        ! распараллеливании (когда OpenMP решал использовать >1 поток).
        !
        ! Теперь `pair_count` — ОБЩАЯ (shared) переменная на все потоки, и
        ! каждый поток получает СВОЙ уникальный индекс через
        ! `atomic capture` ПЕРЕД записью — стандартный OpenMP-паттерн
        ! "параллельная запись переменной длины в общий массив".
        !$omp parallel do private(i, j, dx, dy, dz, dist_sq, my_idx) shared(pair_count, pairs)
        do i = 1, n
            if (bodies(i)%is_asleep == 1) cycle
            if (bodies(i)%is_static == 1) cycle

            do j = i+1, n
                if (bodies(j)%is_asleep == 1) cycle
                if (bodies(j)%is_static == 1) cycle

                dx = bodies(j)%position(1) - bodies(i)%position(1)
                dy = bodies(j)%position(2) - bodies(i)%position(2)
                dz = bodies(j)%position(3) - bodies(i)%position(3)
                dist_sq = dx*dx + dy*dy + dz*dz

                if (dist_sq < threshold) then
                    !$omp atomic capture
                    pair_count = pair_count + 1
                    my_idx = pair_count
                    !$omp end atomic
                    pairs(2*my_idx - 1) = i - 1
                    pairs(2*my_idx) = j - 1
                end if
            end do
        end do
        !$omp end parallel do
    end subroutine generate_collision_pairs

    ! ===================================================================
    ! TANGENT BASIS — ортонормированный базис (t1, t2), перпендикулярный
    ! normal. Нужен для трения: нормальный импульс уже гасит скорость
    ! вдоль normal, трение должно гасить скорость В ПЛОСКОСТИ контакта.
    ! Опорный вектор выбирается не почти параллельным normal (порог 0.9),
    ! иначе cross(ref, normal) вырождается почти в ноль.
    ! ===================================================================
    pure subroutine compute_tangent_basis(normal, t1, t2)
        implicit none
        real(c_float), intent(in) :: normal(3)
        real(c_float), intent(out) :: t1(3), t2(3)
        real(c_float) :: ref_vec(3), len_t1

        if (abs(normal(1)) < 0.9) then
            ref_vec = (/ 1.0_c_float, 0.0_c_float, 0.0_c_float /)
        else
            ref_vec = (/ 0.0_c_float, 1.0_c_float, 0.0_c_float /)
        end if

        t1(1) = ref_vec(2)*normal(3) - ref_vec(3)*normal(2)
        t1(2) = ref_vec(3)*normal(1) - ref_vec(1)*normal(3)
        t1(3) = ref_vec(1)*normal(2) - ref_vec(2)*normal(1)
        len_t1 = sqrt(t1(1)**2 + t1(2)**2 + t1(3)**2)
        if (len_t1 > 1.0e-6) then
            t1 = t1 / len_t1
        end if

        ! t2 = cross(normal, t1) — уже единичный, т.к. normal и t1 ортонормированы
        t2(1) = normal(2)*t1(3) - normal(3)*t1(2)
        t2(2) = normal(3)*t1(1) - normal(1)*t1(3)
        t2(3) = normal(1)*t1(2) - normal(2)*t1(1)
    end subroutine compute_tangent_basis

    pure function cross3(a, b) result(c)
        real(c_float), intent(in) :: a(3), b(3)
        real(c_float) :: c(3)
        c = [a(2)*b(3)-a(3)*b(2), a(3)*b(1)-a(1)*b(3), a(1)*b(2)-a(2)*b(1)]
    end function cross3

    pure function inverse_inertia_world_mul(body, torque) result(alpha)
        type(rigid_body_c), intent(in) :: body
        real(c_float), intent(in) :: torque(3)
        real(c_float) :: alpha(3), q(4), qnorm, local_torque(3)
        ! Spheres (and any exactly isotropic inertia tensor) are invariant
        ! under rotation. This is the hot path for sphere-heavy scenes and
        ! avoids quaternion normalization/rotations for every contact axis.
        if (body%inv_inertia(1,2) == 0.0_c_float .and. &
            body%inv_inertia(1,3) == 0.0_c_float .and. &
            body%inv_inertia(2,1) == 0.0_c_float .and. &
            body%inv_inertia(2,3) == 0.0_c_float .and. &
            body%inv_inertia(3,1) == 0.0_c_float .and. &
            body%inv_inertia(3,2) == 0.0_c_float .and. &
            body%inv_inertia(1,1) == body%inv_inertia(2,2) .and. &
            body%inv_inertia(2,2) == body%inv_inertia(3,3)) then
            alpha = body%inv_inertia(1,1) * torque
            return
        end if
        qnorm = sqrt(sum(body%orientation**2))
        if (qnorm > 1.0e-8_c_float) then
            q = body%orientation / qnorm
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        local_torque = rotate_vec_by_quat(torque, quat_conjugate(q))
        alpha = rotate_vec_by_quat(matmul(body%inv_inertia, local_torque), q)
    end function inverse_inertia_world_mul

    pure function contact_mass_entry(body_a, body_b, r_a, r_b, axis_i, axis_j) result(value)
        type(rigid_body_c), intent(in) :: body_a, body_b
        real(c_float), intent(in) :: r_a(3), r_b(3), axis_i(3), axis_j(3)
        real(c_float) :: value, angular_a(3), angular_b(3)
        angular_a = cross3(inverse_inertia_world_mul(body_a, cross3(r_a, axis_j)), r_a)
        angular_b = cross3(inverse_inertia_world_mul(body_b, cross3(r_b, axis_j)), r_b)
        value = (body_a%inv_mass + body_b%inv_mass) * dot_product(axis_i, axis_j) &
                + dot_product(axis_i, angular_a + angular_b)
    end function contact_mass_entry

    pure function contact_point_velocity(body, r) result(velocity)
        type(rigid_body_c), intent(in) :: body
        real(c_float), intent(in) :: r(3)
        real(c_float) :: velocity(3)
        velocity = body%velocity + cross3(body%angular_velocity, r)
    end function contact_point_velocity

    subroutine apply_pair_impulse(body_a, body_b, r_a, r_b, impulse)
        type(rigid_body_c), intent(inout) :: body_a, body_b
        real(c_float), intent(in) :: r_a(3), r_b(3), impulse(3)
        body_a%velocity = body_a%velocity - impulse * body_a%inv_mass
        body_b%velocity = body_b%velocity + impulse * body_b%inv_mass
        body_a%angular_velocity = body_a%angular_velocity &
                - inverse_inertia_world_mul(body_a, cross3(r_a, impulse))
        body_b%angular_velocity = body_b%angular_velocity &
                + inverse_inertia_world_mul(body_b, cross3(r_b, impulse))
    end subroutine apply_pair_impulse

    subroutine correct_contact_position_pair(body_a, body_b, normal, penetration, point)
        type(rigid_body_c), intent(inout) :: body_a, body_b
        real(c_float), intent(in) :: normal(3), penetration, point(3)
        real(c_float), parameter :: POSITION_SLOP = 0.005_c_float
        real(c_float), parameter :: POSITION_CORRECTION = 0.8_c_float
        real(c_float) :: r_a(3), r_b(3), effective_mass, depth, position_impulse
        real(c_float) :: correction(3), angular_a(3), angular_b(3)

        if (body_a%is_static == 1 .and. body_b%is_static == 1) return
        depth = max(0.0_c_float, penetration - POSITION_SLOP)
        if (depth <= 0.0_c_float) return

        r_a = point - body_a%position
        r_b = point - body_b%position
        effective_mass = contact_mass_entry(body_a, body_b, r_a, r_b, normal, normal)
        if (effective_mass <= 1.0e-8_c_float) return

        ! Pseudo-impulse removes overlap without changing real velocities.
        ! Off-centre contacts use the same translational and rotational
        ! effective mass as a real impulse, so correction can rotate bodies.
        position_impulse = POSITION_CORRECTION * depth / effective_mass
        correction = normal * position_impulse
        if (body_a%is_static == 0) then
            body_a%position = body_a%position - correction * body_a%inv_mass
            angular_a = -inverse_inertia_world_mul(body_a, cross3(r_a, correction))
            call integrate_orientation(body_a%orientation, angular_a, 1.0_c_float)
        end if
        if (body_b%is_static == 0) then
            body_b%position = body_b%position + correction * body_b%inv_mass
            angular_b = inverse_inertia_world_mul(body_b, cross3(r_b, correction))
            call integrate_orientation(body_b%orientation, angular_b, 1.0_c_float)
        end if
    end subroutine correct_contact_position_pair

    ! ===================================================================
    ! ITERATIVE CONTACT SOLVER. Contacts are processed sequentially so
    ! shared bodies observe each previous impulse in deterministic order.
    ! ===================================================================
    subroutine solve_contacts_vectorized(bodies, contacts, n_contacts, iterations, dt) &
            bind(c, name="solve_contacts_vectorized")
        use, intrinsic :: iso_c_binding
        implicit none
        ! См. rigid_body.f90/solve_contacts: assumed-shape (:) заменён на
        ! assumed-size/explicit-shape, скаляры получили `value` — иначе
        ! STATUS_ACCESS_VIOLATION при вызове из Rust (см. комментарий в
        ! broad_phase.f90/broad_phase_grid, там разобрано подробно).
        type(rigid_body_c), intent(inout) :: bodies(*)
        type(contact_c), intent(inout) :: contacts(n_contacts)
        integer(c_int), intent(in), value :: n_contacts, iterations
        real(c_float), intent(in), value :: dt

        integer :: iter, i, idx_a, idx_b
        real(c_float) :: rel_vel(3), vel_normal, delta_normal, new_normal, effective_mass
        real(c_float) :: restitution, inv_mass_sum, normal_length
        ! Контакт действует в точке, поэтому импульс меняет как линейную,
        ! так и угловую скорость. Контактная матрица учитывает мировой
        ! inverse-inertia tensor каждого тела и сцепленные касательные оси.
        real(c_float) :: t1(3), t2(3), r_a(3), r_b(3), j_t(3)
        real(c_float) :: k11, k12, k22, determinant, v1, v2, jt1, jt2
        real(c_float) :: mu, max_friction, tangent_speed, delta_t1, delta_t2
        real(c_float) :: normal_impulses(n_contacts), target_normal_velocities(n_contacts)
        real(c_float) :: normal_effective_masses(n_contacts)
        real(c_float) :: tangent_k11(n_contacts), tangent_k12(n_contacts), tangent_k22(n_contacts)
        logical :: iteration_changed
        logical :: valid_contact(n_contacts), normal_mass_ready(n_contacts), tangent_mass_ready(n_contacts)
        real(c_float), parameter :: RESTITUTION_THRESHOLD = 1.0_c_float
        real(c_float), parameter :: VELOCITY_TOLERANCE = 1.0e-6_c_float

        normal_impulses = 0.0_c_float
        target_normal_velocities = 0.0_c_float
        normal_effective_masses = 0.0_c_float
        tangent_k11 = 0.0_c_float
        tangent_k12 = 0.0_c_float
        tangent_k22 = 0.0_c_float
        normal_mass_ready = .false.
        tangent_mass_ready = .false.
        valid_contact = .false.
        ! Accumulated impulses belong to one solver step. Normalize each
        ! contact normal once and capture restitution from the initial impact
        ! speed so later PGS iterations cannot repeatedly add bounce energy.
        do i = 1, n_contacts
            contacts(i)%friction_impulse = 0.0
            normal_length = sqrt(sum(contacts(i)%normal * contacts(i)%normal))
            if (normal_length <= 1.0e-8_c_float) cycle
            contacts(i)%normal = contacts(i)%normal / normal_length
            call compute_tangent_basis(contacts(i)%normal, t1, t2)
            contacts(i)%tangent1 = t1
            contacts(i)%tangent2 = t2
            idx_a = contacts(i)%body_a + 1
            idx_b = contacts(i)%body_b + 1
            if (bodies(idx_a)%is_static == 1 .and. bodies(idx_b)%is_static == 1) cycle
            r_a = contacts(i)%point - bodies(idx_a)%position
            r_b = contacts(i)%point - bodies(idx_b)%position
            rel_vel = contact_point_velocity(bodies(idx_b), r_b) &
                    - contact_point_velocity(bodies(idx_a), r_a)
            vel_normal = dot_product(rel_vel, contacts(i)%normal)
            if (vel_normal < -RESTITUTION_THRESHOLD) then
                restitution = min(1.0_c_float, max(0.0_c_float, &
                        0.5_c_float * (bodies(idx_a)%restitution + bodies(idx_b)%restitution)))
                target_normal_velocities(i) = -restitution * vel_normal
            end if
            valid_contact(i) = .true.
        end do

        ! Contacts can share bodies. Atomic writes alone do not make ordinary
        ! reads of the same velocities race-free, so solve contacts sequentially.
        ! A future parallel solver needs independent islands or graph coloring.
        do iter = 1, iterations
            iteration_changed = .false.
            do i = 1, n_contacts
                if (.not. valid_contact(i)) cycle
                idx_a = contacts(i)%body_a + 1
                idx_b = contacts(i)%body_b + 1

                if (bodies(idx_a)%is_static == 1 .and. bodies(idx_b)%is_static == 1) cycle

                r_a = contacts(i)%point - bodies(idx_a)%position
                r_b = contacts(i)%point - bodies(idx_b)%position
                rel_vel = contact_point_velocity(bodies(idx_b), r_b) &
                        - contact_point_velocity(bodies(idx_a), r_a)
                vel_normal = rel_vel(1)*contacts(i)%normal(1) + &
                        rel_vel(2)*contacts(i)%normal(2) + &
                        rel_vel(3)*contacts(i)%normal(3)

                inv_mass_sum = bodies(idx_a)%inv_mass + bodies(idx_b)%inv_mass
                delta_normal = target_normal_velocities(i) - vel_normal
                if (abs(delta_normal) > VELOCITY_TOLERANCE) then
                    if (.not. normal_mass_ready(i)) then
                        normal_effective_masses(i) = contact_mass_entry(bodies(idx_a), bodies(idx_b), &
                                r_a, r_b, contacts(i)%normal, contacts(i)%normal)
                        normal_mass_ready(i) = .true.
                    end if
                    effective_mass = normal_effective_masses(i)
                    if (effective_mass > 1.0e-8_c_float) then
                        delta_normal = delta_normal / effective_mass
                        new_normal = max(0.0_c_float, normal_impulses(i) + delta_normal)
                        delta_normal = new_normal - normal_impulses(i)
                        normal_impulses(i) = new_normal
                        if (abs(delta_normal) > 0.0_c_float) then
                            call apply_pair_impulse(bodies(idx_a), bodies(idx_b), r_a, r_b, &
                                    contacts(i)%normal * delta_normal)
                            iteration_changed = .true.
                        end if
                    end if
                end if

                if (normal_impulses(i) > 0.0_c_float .and. inv_mass_sum > 0.0_c_float) then
                    rel_vel = contact_point_velocity(bodies(idx_b), r_b) &
                            - contact_point_velocity(bodies(idx_a), r_a)
                    t1 = contacts(i)%tangent1
                    t2 = contacts(i)%tangent2
                    v1 = dot_product(rel_vel, t1)
                    v2 = dot_product(rel_vel, t2)
                    if (abs(v1) + abs(v2) > VELOCITY_TOLERANCE) then
                        if (.not. tangent_mass_ready(i)) then
                            tangent_k11(i) = contact_mass_entry(bodies(idx_a), bodies(idx_b), r_a, r_b, t1, t1)
                            tangent_k12(i) = contact_mass_entry(bodies(idx_a), bodies(idx_b), r_a, r_b, t1, t2)
                            tangent_k22(i) = contact_mass_entry(bodies(idx_a), bodies(idx_b), r_a, r_b, t2, t2)
                            tangent_mass_ready(i) = .true.
                        end if
                        k11 = tangent_k11(i)
                        k12 = tangent_k12(i)
                        k22 = tangent_k22(i)
                        determinant = k11*k22 - k12*k12
                        if (determinant > 1.0e-10_c_float) then
                            jt1 = (-k22*v1 + k12*v2) / determinant
                            jt2 = ( k12*v1 - k11*v2) / determinant
                            mu = max(0.0_c_float, (bodies(idx_a)%friction &
                                    + bodies(idx_b)%friction) * 0.5_c_float)
                            max_friction = mu * normal_impulses(i)
                            delta_t1 = jt1
                            delta_t2 = jt2
                            jt1 = contacts(i)%friction_impulse(1) + delta_t1
                            jt2 = contacts(i)%friction_impulse(2) + delta_t2
                            tangent_speed = sqrt(jt1*jt1 + jt2*jt2)
                            if (tangent_speed > max_friction .and. tangent_speed > 1.0e-8_c_float) then
                                jt1 = jt1 * max_friction / tangent_speed
                                jt2 = jt2 * max_friction / tangent_speed
                            end if
                            delta_t1 = jt1 - contacts(i)%friction_impulse(1)
                            delta_t2 = jt2 - contacts(i)%friction_impulse(2)
                            contacts(i)%friction_impulse = [jt1, jt2]
                            j_t = t1*delta_t1 + t2*delta_t2
                            if (any(abs(j_t) > 0.0_c_float)) then
                                call apply_pair_impulse(bodies(idx_a), bodies(idx_b), r_a, r_b, j_t)
                                iteration_changed = .true.
                            end if
                        end if
                    end if
                end if

            end do
            if (.not. iteration_changed) exit
        end do

        ! Position correction is not an iterative velocity constraint. Keep
        ! it in a separate pass so moving one contact cannot change the lever
        ! arms or point velocities of contacts later in the final PGS pass.
        do i = 1, n_contacts
            if (.not. valid_contact(i)) cycle
            idx_a = contacts(i)%body_a + 1
            idx_b = contacts(i)%body_b + 1
            call correct_contact_position_pair(bodies(idx_a), bodies(idx_b), &
                    contacts(i)%normal, contacts(i)%penetration, contacts(i)%point)
        end do
    end subroutine solve_contacts_vectorized

    ! ===================================================================
    ! UPDATE AABB FOR ALL BODIES (VECTORIZED) — безопасно: каждая
    ! итерация пишет только в свой собственный индекс i, без пересечений.
    ! ===================================================================
    subroutine update_aabb_vectorized(bodies, n, min_bounds, max_bounds, radius) &
            bind(c, name="update_aabb_vectorized")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in) :: n
        real(c_float), intent(out) :: min_bounds(n, 3)
        real(c_float), intent(out) :: max_bounds(n, 3)
        real(c_float), intent(in) :: radius

        integer :: i

        !$omp parallel do private(i)
        do i = 1, n
            min_bounds(i, 1) = bodies(i)%position(1) - radius
            min_bounds(i, 2) = bodies(i)%position(2) - radius
            min_bounds(i, 3) = bodies(i)%position(3) - radius
            max_bounds(i, 1) = bodies(i)%position(1) + radius
            max_bounds(i, 2) = bodies(i)%position(2) + radius
            max_bounds(i, 3) = bodies(i)%position(3) + radius
        end do
        !$omp end parallel do
    end subroutine update_aabb_vectorized

    ! ===================================================================
    ! PARALLEL PENETRATION CORRECTION. Contacts use frozen penetrations,
    ! so their positional corrections can be summed concurrently; atomic
    ! component updates protect bodies touched by several contacts.
    ! ===================================================================
    subroutine resolve_penetration_batch(bodies, contacts, n_contacts) &
            bind(c, name="resolve_penetration_batch")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(inout) :: bodies(*)
        type(contact_c), intent(in) :: contacts(n_contacts)
        integer(c_int), intent(in), value :: n_contacts

        integer :: i, idx_a, idx_b
        real(c_float) :: correction(3)
        real(c_float), parameter :: SLOP = 0.01
        real(c_float), parameter :: PERCENT = 0.2

        !$omp parallel do private(i, idx_a, idx_b, correction)
        do i = 1, n_contacts
            idx_a = contacts(i)%body_a + 1
            idx_b = contacts(i)%body_b + 1

            if (bodies(idx_a)%is_static == 1 .and. bodies(idx_b)%is_static == 1) cycle

            correction = contacts(i)%normal * (max(contacts(i)%penetration - SLOP, 0.0) * PERCENT)

            if (bodies(idx_a)%is_static == 0) then
                !$omp atomic update
                bodies(idx_a)%position(1) = bodies(idx_a)%position(1) - correction(1)
                !$omp atomic update
                bodies(idx_a)%position(2) = bodies(idx_a)%position(2) - correction(2)
                !$omp atomic update
                bodies(idx_a)%position(3) = bodies(idx_a)%position(3) - correction(3)
            end if
            if (bodies(idx_b)%is_static == 0) then
                !$omp atomic update
                bodies(idx_b)%position(1) = bodies(idx_b)%position(1) + correction(1)
                !$omp atomic update
                bodies(idx_b)%position(2) = bodies(idx_b)%position(2) + correction(2)
                !$omp atomic update
                bodies(idx_b)%position(3) = bodies(idx_b)%position(3) + correction(3)
            end if
        end do
        !$omp end parallel do
    end subroutine resolve_penetration_batch

    ! ===================================================================
    ! UPDATE SLEEP STATE (BATCH)
    ! ===================================================================
    ! ИСПРАВЛЕНО: раньше эта функция ПРОВЕРЯЛА скорость, но при
    ! обнаружении "тело почти неподвижно" делала `continue` — то есть
    ! буквально ничего не делала. Комментарий гласил "засыпаем через
    ! некоторое время (обрабатывается в Rust)", но в Rust-обёртке
    ! (lib.rs) этой обработки тоже не было — is_asleep никогда не
    ! становился 1 ни для одного динамического тела. Система сна была
    ! полностью нерабочей. Теперь таймер сна считается прямо здесь: у
    ! функции появился дополнительный persistent-параметр `sleep_timers`
    ! (по одному float на тело, Rust обязан хранить и передавать его
    ! между вызовами) — как только тело N кадров подряд движется медленнее
    ! порога, таймер накапливается, и по истечении `sleep_time` тело
    ! реально засыпает. Как только тело снова начинает двигаться — таймер
    ! сбрасывается и is_asleep гарантированно снимается.
    subroutine update_one_sleep_state(body, sleep_timer, dt, sleep_threshold, sleep_time)
        implicit none
        type(rigid_body_c), intent(inout) :: body
        real(c_float), intent(inout) :: sleep_timer
        real(c_float), intent(in) :: dt, sleep_threshold, sleep_time
        real(c_float) :: linear_speed_sq, angular_speed_sq

        if (body%is_static == 1) return
        linear_speed_sq = body%velocity(1)**2 + body%velocity(2)**2 + body%velocity(3)**2
        angular_speed_sq = body%angular_velocity(1)**2 + body%angular_velocity(2)**2 + &
                body%angular_velocity(3)**2
        if (linear_speed_sq < sleep_threshold .and. angular_speed_sq < sleep_threshold) then
            sleep_timer = min(max(0.0_c_float, sleep_time), sleep_timer + max(0.0_c_float, dt))
            if (sleep_timer >= sleep_time) then
                body%is_asleep = 1
                ! Sleeping is a deliberate low-energy cutoff. Clear the
                ! residual sub-threshold motion so a later wake does not
                ! resume stale drift or spin that the integrator skipped.
                body%velocity = 0.0_c_float
                body%angular_velocity = 0.0_c_float
                body%acceleration = 0.0_c_float
                body%angular_acceleration = 0.0_c_float
            end if
        else
            sleep_timer = 0.0
            body%is_asleep = 0
        end if
    end subroutine update_one_sleep_state

    subroutine update_sleep_state(bodies, n, dt, sleep_threshold, sleep_time, sleep_timers) &
            bind(c, name="update_sleep_state")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(inout) :: bodies(n)
        integer(c_int), intent(in), value :: n
        real(c_float), intent(in), value :: dt, sleep_threshold, sleep_time
        real(c_float), intent(inout) :: sleep_timers(n)

        integer :: i

        ! Безопасно параллелить: каждая итерация трогает только bodies(i)
        ! и sleep_timers(i) — своих, без пересечений с другими i.
        ! ИСПРАВЛЕНО (главная причина бага "падают и пропадают под картой"):
        ! статичные тела (пол!) раньше ВСЕГДА помечались is_asleep=1 сразу
        ! после первого кадра. broad_phase_grid (broad_phase.f90) пропускает
        ! ЛЮБОЕ тело с is_asleep==1 (`if (bodies(i)%is_asleep == 1) cycle`)
        ! — то есть начиная со ВТОРОГО кадра ВЕСЬ статичный пол (и опорный
        ! ряд под улицей, и опора под demo_world-объектом) переставал
        ! попадать в широкую фазу вообще, и падающие тела больше никогда не
        ! сталкивались с ним. is_asleep для статики означает "не пересчитывай
        ! её ИНТЕГРИРОВАНИЕ" (см. integrate_bodies/batch_integrate — там
        ! тоже проверяется is_static само по себе, is_asleep для статики
        ! избыточен), а НЕ "исключи из коллизий" — но broad phase не видит
        ! разницы между этими двумя смыслами одного флага. Фикс — статичные
        ! тела больше не усыпляются этим механизмом: is_asleep остаётся 0 у
        ! статики навсегда, интеграция для них и так пропускается отдельной
        ! проверкой is_static в integrate_bodies/batch_integrate, а broad
        ! phase продолжает их видеть.
        ! Building an OpenMP team costs more than this loop for small scenes
        ! and was the source of multi-millisecond frame spikes with only a
        ! handful of bodies. Keep the work parallel only once there is enough
        ! independent body state to amortize that overhead.
        if (n >= 512) then
            !$omp parallel do private(i)
            do i = 1, n
                call update_one_sleep_state(bodies(i), sleep_timers(i), dt, sleep_threshold, sleep_time)
            end do
            !$omp end parallel do
        else
            do i = 1, n
                call update_one_sleep_state(bodies(i), sleep_timers(i), dt, sleep_threshold, sleep_time)
            end do
        end if
    end subroutine update_sleep_state

    ! ===================================================================
    ! COMPUTE CENTER OF MASS (FOR DEBUG/STATS)
    ! Уже было корректно: reduction используется ТОЛЬКО как финальная
    ! сумма после цикла, а не как индекс записи — правильное применение.
    ! ===================================================================
    subroutine compute_center_of_mass(bodies, n, center, total_mass) &
            bind(c, name="compute_center_of_mass")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in), value :: n
        real(c_float), intent(out) :: center(3)
        real(c_float), intent(out) :: total_mass

        integer :: i
        real(c_float) :: mass_local

        center = 0.0
        total_mass = 0.0

        !$omp parallel do private(i, mass_local) reduction(+:total_mass, center)
        do i = 1, n
            if (bodies(i)%is_static == 0) then
                mass_local = bodies(i)%mass
                total_mass = total_mass + mass_local
                center(1) = center(1) + bodies(i)%position(1) * mass_local
                center(2) = center(2) + bodies(i)%position(2) * mass_local
                center(3) = center(3) + bodies(i)%position(3) * mass_local
            end if
        end do
        !$omp end parallel do

        if (total_mass > 0.0) then
            center = center / total_mass
        end if
    end subroutine compute_center_of_mass

    ! ===================================================================
    ! BROAD PHASE WITH TEMPORAL COHERENCE (OPTIMIZED)
    ! ===================================================================
    subroutine broad_phase_temporal(bodies, n, active_list, active_count, &
            pairs, pair_count, radius, time_step) &
            bind(c, name="broad_phase_temporal")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in), value :: n
        integer(c_int), intent(in) :: active_list(*)
        integer(c_int), intent(in), value :: active_count
        integer(c_int), intent(out) :: pairs(*)
        integer(c_int), intent(out) :: pair_count
        real(c_float), intent(in), value :: radius, time_step

        integer :: i, j, idx_i, idx_j, my_idx
        real(c_float) :: min1(3), max1(3), min2(3), max2(3)
        real(c_float) :: expanded_radius

        expanded_radius = radius + 2.0 * time_step * 50.0

        pair_count = 0

        ! ИСПРАВЛЕНО: та же гонка, что и в generate_collision_pairs —
        ! раньше `reduction(+:pair_count)` НА УРОВНЕ parallel do
        ! комбинировался с `!$omp atomic` НА pair_count ВНУТРИ цикла —
        ! то есть atomic инкрементировал приватную (per-thread) копию
        ! reduction-переменной, что не даёт глобально уникальных индексов;
        ! разные потоки писали в одни и те же `pairs(...)`. Теперь
        ! pair_count — общая переменная, и уникальный индекс каждый поток
        ! получает через atomic capture.
        !$omp parallel do private(i, j, idx_i, idx_j, min1, max1, min2, max2, my_idx) &
        !$omp shared(pair_count, pairs)
        do i = 1, active_count
            idx_i = active_list(i)
            if (bodies(idx_i+1)%is_asleep == 1) cycle

            min1 = bodies(idx_i+1)%position - expanded_radius
            max1 = bodies(idx_i+1)%position + expanded_radius

            do j = i+1, active_count
                idx_j = active_list(j)
                if (bodies(idx_j+1)%is_asleep == 1) cycle

                min2 = bodies(idx_j+1)%position - expanded_radius
                max2 = bodies(idx_j+1)%position + expanded_radius

                if (aabb_intersect(min1, max1, min2, max2)) then
                    !$omp atomic capture
                    pair_count = pair_count + 1
                    my_idx = pair_count
                    !$omp end atomic
                    pairs(2*my_idx - 1) = idx_i
                    pairs(2*my_idx) = idx_j
                end if
            end do
        end do
        !$omp end parallel do
    end subroutine broad_phase_temporal

    function aabb_intersect(min1, max1, min2, max2) result(intersect)
        implicit none
        real(c_float), intent(in) :: min1(3), max1(3), min2(3), max2(3)
        logical :: intersect
        intersect = .false.
        if (max1(1) < min2(1) .or. max2(1) < min1(1)) return
        if (max1(2) < min2(2) .or. max2(2) < min1(2)) return
        if (max1(3) < min2(3) .or. max2(3) < min1(3)) return
        intersect = .true.
    end function aabb_intersect

end module kernels_optimized_mod
