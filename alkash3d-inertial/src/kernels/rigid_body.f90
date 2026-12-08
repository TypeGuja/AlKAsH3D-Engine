! inertial/src/kernels/rigid_body.f90
module rigid_body_mod
    use, intrinsic :: iso_c_binding
    implicit none

    type, bind(c) :: rigid_body_c
        real(c_float) :: position(3)
        real(c_float) :: velocity(3)
        real(c_float) :: acceleration(3)
        real(c_float) :: angular_velocity(3)
        real(c_float) :: angular_acceleration(3)
        real(c_float) :: inertia(3, 3)
        real(c_float) :: inv_inertia(3, 3)
        real(c_float) :: mass
        real(c_float) :: inv_mass
        real(c_float) :: restitution
        real(c_float) :: friction
        real(c_float) :: linear_damping
        real(c_float) :: angular_damping
        integer(c_int) :: is_static
        integer(c_int) :: is_asleep
        ! ДОБАВЛЕНО (физика автомобиля — вращение кузова): раньше эта
        ! модель физики вообще не отслеживала ориентацию тела в мире (см.
        ! исторический комментарий в solver.f90/solve_ball_joint — там это
        ! явно оговорено как ограничение). angular_velocity/angular_
        ! acceleration уже существовали и интегрировались в
        ! integrate_bodies/batch_integrate, но результат — угловая
        ! СКОРОСТЬ — никуда не накапливался в реальный поворот тела.
        ! orientation — кватернион (x, y, z, w), единичный при
        ! is_static=1 или в состоянии покоя. ВАЖНО: добавлено В КОНЕЦ
        ! структуры — не переставляет и не меняет существующие поля,
        ! поэтому не ломает layout уже написанного (не-автомобильного)
        ! кода, который заполняет rigid_body_c по имени поля, а не по
        ! смещению.
        real(c_float) :: orientation(4)
        ! ДОБАВЛЕНО (код-ревью — per-body радиус вместо одного
        ! глобального BODY_RADIUS=0.5 на все тела без исключения, см.
        ! narrow_phase.f90): опять же добавлено В КОНЕЦ структуры, та же
        ! причина, что у orientation выше.
        real(c_float) :: radius
        ! ДОБАВЛЕНО (реальная физика машины — box-коллайдер кузова):
        ! `shape_type` — 0 = сфера (`radius`), 1 = коробка (половинные
        ! размеры в `half_extents`, локальные оси, повёрнутые
        ! `orientation`). ВСЯ узкая фаза (sphere-sphere/box-box/box-sphere)
        ! теперь честно в Fortran — см. narrow_phase.f90 (`narrow_phase_gjk`/
        ! `narrow_phase_box_box`/`narrow_phase_box_sphere`).
        !
        ! ДОБАВЛЕНО (полноценная физика — capsule-коллайдер): 2 = капсула —
        ! переиспользует `radius` (радиус) и `half_extents(1)` (полу-высота
        ! ЦИЛИНДРИЧЕСКОЙ части вдоль ЛОКАЛЬНОЙ оси Y тела — сегмент от
        ! `position - axis_y*half_extents(1)` до `position + axis_y*half_extents(1)`,
        ! `half_extents(2)`/`half_extents(3)` для капсулы не используются);
        ! НОВЫХ полей структуры не потребовалось. См.
        ! `narrow_phase_capsule_sphere`/`narrow_phase_capsule_box`/
        ! `narrow_phase_capsule_capsule` в narrow_phase.f90.
        integer(c_int) :: shape_type
        real(c_float) :: half_extents(3)
    end type rigid_body_c

    type, bind(c) :: contact_c
        integer(c_int) :: body_a
        integer(c_int) :: body_b
        real(c_float) :: normal(3)
        real(c_float) :: penetration
        real(c_float) :: point(3)
        real(c_float) :: tangent1(3)
        real(c_float) :: tangent2(3)
        real(c_float) :: friction_impulse(2)
    end type contact_c

    ! ДОБАВЛЕНО (разборка машины на детали — джойнты/constraint API,
    ! см. подробное обоснование в solver.f90): типы соединений,
    ! доступные `constraint_c%joint_type`. Плоские integer-константы, а не
    ! Fortran enum — bind(c) не умеет экспортировать именованные
    ! константы как C-символы без отдельной обёртки, поэтому оба конца
    ! ABI (эта константа и Rust-сторона в `alkash3d-inertial/src/lib.rs`
    ! + `alkash3d-rust/src/plugin/physics_api.rs`) держат СОВПАДАЮЩИЕ
    ! литералы вручную — тот же принцип, что уже применяется здесь для
    ! layout `rigid_body_c`/`constraint_c` целиком (совпадение по
    ! соглашению, а не по общему заголовку).
    integer(c_int), parameter :: JOINT_BALL = 0   ! шаровой шарнир — только точка крепления, вращение свободно по всем осям
    integer(c_int), parameter :: JOINT_HINGE = 1  ! петля — точка крепления + вращение только вокруг axis_a (дверь, капот)
    integer(c_int), parameter :: JOINT_FIXED = 2  ! жёсткая сварка/болтовое соединение — точка крепления + вращение полностью заперто
    integer(c_int), parameter :: JOINT_SLIDER = 3 ! ползун — свободное смещение вдоль axis_a, перпендикулярные перемещения и все вращения заперты

    type, bind(c) :: constraint_c
        integer(c_int) :: body_a
        integer(c_int) :: body_b
        ! ДОБАВЛЕНО: см. JOINT_* выше. Значение по умолчанию (0 при
        ! нулевой инициализации структуры на Rust-стороне) — JOINT_BALL,
        ! то есть старое поведение (единственный тип соединения, который
        ! существовал до этой доработки) остаётся поведением по
        ! умолчанию для кода, который заполняет constraint_c частично.
        integer(c_int) :: joint_type
        ! Body-local offsets from each centre of mass; rotated to world
        ! coordinates every solver iteration.
        real(c_float) :: anchor_a(3)
        real(c_float) :: anchor_b(3)
        ! Body-local joint axes. Hinge uses both; slider uses axis_a.
        real(c_float) :: axis_a(3)
        real(c_float) :: axis_b(3)
        ! Relative orientation at creation, q_a^-1 * q_b. Fixed joints
        ! preserve this pose while allowing the pair to move as one body.
        real(c_float) :: reference_orientation(4)
        real(c_float) :: bias
        ! ДОБАВЛЕНО: пороги разрушения — независимые для линейной
        ! (растяжение/сдвиг в точке крепления) и угловой (скручивание/
        ! изгиб) нагрузки, т.к. у реального болтового/сварного соединения
        ! это физически разные механизмы отказа с разными порогами.
        ! <= 0 означает "неразрушимо" — сознательно выбран БЕЗОПАСНЫЙ
        ! дефолт: структура, заполненная нулями (как любой Default на
        ! Rust-стороне), не должна внезапно рассыпаться в первом же
        ! кадре просто потому, что порог не был явно задан.
        real(c_float) :: break_impulse_linear
        real(c_float) :: break_impulse_angular
        ! ИЗМЕНЕНО: было `accumulated_impulse` — единственный скаляр,
        ! используемый для warm-starting, который старый solve_ball_joint
        ! честно предупреждал "если джойны когда-нибудь понадобятся в
        ! игре, здесь надо расширить до вектора" (см. историю в
        ! solver.f90). Сейчас именно этот момент настал: `linear_impulse`/
        ! `angular_impulse` — векторы, обнуляемые в начале КАЖДОГО
        ! физического шага (см. solve_constraints в solver.f90) и
        ! накапливающие суммарную impulse-коррекцию ЭТОГО шага — то есть
        ! ровно ту величину, с которой имеет смысл сравнивать
        ! break_impulse_linear/angular, а не warm-start кэш (см. solver.f90
        ! за подробным обоснованием отказа от накопления между кадрами).
        real(c_float) :: linear_impulse(3)
        real(c_float) :: angular_impulse(3)
        ! ДОБАВЛЕНО: выходной флаг — 1, как только суммарный импульс ЛЮБОГО
        ! из порогов (линейного/углового) этого шага превысил свой
        ! break_impulse_*. Солвер сам пропускает (`cycle`) уже сломанные
        ! соединения — Rust-сторона решает, удалять ли запись констрейнта
        ! полностью (`remove_constraint`) или оставить её для отладки/
        ! разового уведомления игрового кода о поломке.
        integer(c_int) :: is_broken
    end type constraint_c

contains
    ! ===================================================================
    ! ОБЩИЕ КВАТЕРНИОННЫЕ ХЕЛПЕРЫ
    ! ===================================================================
    ! ДОБАВЛЕНО (raycast против box-тел + box-vs-box narrow phase, см.
    ! raycast.f90/narrow_phase.f90): вынесены сюда (а не продублированы в
    ! каждом модуле по отдельности), потому что ОБА этих модуля уже
    ! используют `rigid_body_mod` (за `rigid_body_c`) — общая зависимость,
    ! а не дополнительная. Поворот вектора `v` единичным кватернионом `q`
    ! (x,y,z,w) — эффективная формула без построения полной матрицы
    ! поворота: v' = v + 2*w*(qv×v) + 2*(qv×(qv×v)), где qv — векторная
    ! часть кватерниона.
    pure function rotate_vec_by_quat(v, q) result(vr)
        real(c_float), intent(in) :: v(3), q(4)
        real(c_float) :: vr(3), qv(3), t(3)
        qv = q(1:3)
        t(1) = 2.0 * (qv(2)*v(3) - qv(3)*v(2))
        t(2) = 2.0 * (qv(3)*v(1) - qv(1)*v(3))
        t(3) = 2.0 * (qv(1)*v(2) - qv(2)*v(1))
        vr(1) = v(1) + q(4)*t(1) + (qv(2)*t(3) - qv(3)*t(2))
        vr(2) = v(2) + q(4)*t(2) + (qv(3)*t(1) - qv(1)*t(3))
        vr(3) = v(3) + q(4)*t(3) + (qv(1)*t(2) - qv(2)*t(1))
    end function rotate_vec_by_quat

    ! Сопряжённый (= обратный для ЕДИНИЧНОГО) кватернион — переводит вектор
    ! из мировых координат в локальные оси тела.
    pure function quat_conjugate(q) result(qc)
        real(c_float), intent(in) :: q(4)
        real(c_float) :: qc(4)
        qc = [-q(1), -q(2), -q(3), q(4)]
    end function quat_conjugate

    ! Euler's rigid-body equation in local coordinates:
    ! alpha = I^-1 * (torque - omega x (I * omega)).
    subroutine world_torque_acceleration(body, torque, acceleration) bind(c, name='world_torque_acceleration')
        type(rigid_body_c), intent(in) :: body
        real(c_float), intent(in) :: torque(3)
        real(c_float), intent(out) :: acceleration(3)
        real(c_float) :: q(4), norm_q, local_torque(3), local_acceleration(3)
        real(c_float) :: omega(3), angular_momentum(3), gyro(3)
        norm_q = sqrt(sum(body%orientation * body%orientation))
        if (norm_q > 1.0e-10_c_float) then
            q = body%orientation / norm_q
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        local_torque = rotate_vec_by_quat(torque, quat_conjugate(q))
        omega = rotate_vec_by_quat(body%angular_velocity, quat_conjugate(q))
        angular_momentum = matmul(body%inertia, omega)
        gyro(1) = omega(2)*angular_momentum(3) - omega(3)*angular_momentum(2)
        gyro(2) = omega(3)*angular_momentum(1) - omega(1)*angular_momentum(3)
        gyro(3) = omega(1)*angular_momentum(2) - omega(2)*angular_momentum(1)
        local_acceleration = matmul(body%inv_inertia, local_torque - gyro)
        acceleration = rotate_vec_by_quat(local_acceleration, q)
    end subroutine world_torque_acceleration

    ! ===================================================================
    ! ИНТЕГРИРОВАНИЕ КВАТЕРНИОНА ОРИЕНТАЦИИ ПО УГЛОВОЙ СКОРОСТИ
    ! ===================================================================
    ! Orientation uses the exponential map for constant world angular
    ! velocity over this step: q(t+dt) = delta_q * q(t), where delta_q is
    ! the axis-angle quaternion for |w|*dt. This avoids the first-order
    ! orientation error of explicit Euler. Angular velocity itself is still
    ! advanced by the rigid-body force/torque integrator; this update does
    ! not make that dynamics integration exact. Normalize each step to keep
    ! accumulated floating-point drift from changing quaternion magnitude.
    pure subroutine integrate_orientation(q, angular_velocity, dt)
        implicit none
        real(c_float), intent(inout) :: q(4)
        real(c_float), intent(in) :: angular_velocity(3)
        real(c_float), intent(in) :: dt
        real(c_float) :: q_new(4), delta(4), qlen, omega_length, half_angle, vector_scale
        ! Exact exponential-map update for constant world angular velocity
        ! within this step: delta = [axis*sin(|w|dt/2), cos(|w|dt/2)].
        qlen = sqrt(sum(q*q))
        if (qlen > 1.0e-8_c_float) then
            q = q / qlen
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if

        omega_length = sqrt(sum(angular_velocity*angular_velocity))
        half_angle = 0.5_c_float * omega_length * dt
        if (abs(half_angle) < 1.0e-4_c_float) then
            ! sin(x)/|w| with its small-angle limit, avoiding cancellation.
            vector_scale = 0.5_c_float * dt * &
                    (1.0_c_float - half_angle*half_angle/6.0_c_float &
                    + half_angle**4/120.0_c_float)
        else
            vector_scale = sin(half_angle) / omega_length
        end if
        delta(1:3) = angular_velocity * vector_scale
        delta(4) = cos(half_angle)

        ! Hamilton product delta * q (world-space angular velocity).
        q_new(1) = delta(4)*q(1) + delta(1)*q(4) + delta(2)*q(3) - delta(3)*q(2)
        q_new(2) = delta(4)*q(2) + delta(2)*q(4) + delta(3)*q(1) - delta(1)*q(3)
        q_new(3) = delta(4)*q(3) + delta(3)*q(4) + delta(1)*q(2) - delta(2)*q(1)
        q_new(4) = delta(4)*q(4) - delta(1)*q(1) - delta(2)*q(2) - delta(3)*q(3)
        qlen = sqrt(q_new(1)**2 + q_new(2)**2 + q_new(3)**2 + q_new(4)**2)
        if (qlen > 1.0e-8) then
            q = q_new / qlen
        end if
    end subroutine integrate_orientation

    ! ===================================================================
    ! ИНТЕГРИРОВАНИЕ
    ! ===================================================================
    ! Exact translation for constant acceleration and linear drag during one
    ! step: dv/dt = a - damping*v. This avoids frame-rate-dependent kick/damp/
    ! drift ordering and has the ballistic limit when damping is zero.
    pure subroutine integrate_linear_motion(position, velocity, acceleration, dt, damping)
        real(c_float), intent(inout) :: position(3), velocity(3)
        real(c_float), intent(in) :: acceleration(3), dt, damping
        real(c_double) :: t, k, lambda, decay, velocity_integral, acceleration_integral
        real(c_double) :: v0, a0, x0
        integer :: axis

        if (dt <= 0.0_c_float) return
        t = real(dt, c_double)
        k = real(max(0.0_c_float, damping), c_double)
        lambda = k*t
        decay = exp(-lambda)
        if (lambda < 1.0e-3_c_double) then
            velocity_integral = t*(1.0_c_double-lambda/2.0_c_double &
                +lambda**2/6.0_c_double-lambda**3/24.0_c_double &
                +lambda**4/120.0_c_double-lambda**5/720.0_c_double)
            acceleration_integral = t*t*(0.5_c_double-lambda/6.0_c_double &
                +lambda**2/24.0_c_double-lambda**3/120.0_c_double &
                +lambda**4/720.0_c_double-lambda**5/5040.0_c_double)
        else
            velocity_integral = (1.0_c_double-decay)/k
            acceleration_integral = (t-velocity_integral)/k
        end if

        do axis = 1, 3
            x0 = real(position(axis), c_double)
            v0 = real(velocity(axis), c_double)
            a0 = real(acceleration(axis), c_double)
            position(axis) = real(x0+velocity_integral*v0+acceleration_integral*a0, c_float)
            velocity(axis) = real(decay*v0+velocity_integral*a0, c_float)
        end do
    end subroutine integrate_linear_motion

    ! Integrate angular velocity with constant angular acceleration and
    ! isotropic linear angular drag over one step. The orientation advances by
    ! the integrated angular displacement, rather than by the end-of-step
    ! angular velocity multiplied by dt.
    pure subroutine integrate_angular_motion(q, angular_velocity, angular_acceleration, dt, damping)
        real(c_float), intent(inout) :: q(4), angular_velocity(3)
        real(c_float), intent(in) :: angular_acceleration(3), dt, damping
        real(c_double) :: t, k, lambda, decay, velocity_integral, acceleration_integral
        real(c_float) :: omega_start(3), angular_displacement(3), average_angular_velocity(3)
        integer :: axis

        if (dt <= 0.0_c_float) return
        t = real(dt, c_double)
        k = real(max(0.0_c_float, damping), c_double)
        lambda = k*t
        decay = exp(-lambda)
        if (lambda < 1.0e-3_c_double) then
            velocity_integral = t*(1.0_c_double-lambda/2.0_c_double &
                +lambda**2/6.0_c_double-lambda**3/24.0_c_double &
                +lambda**4/120.0_c_double-lambda**5/720.0_c_double)
            acceleration_integral = t*t*(0.5_c_double-lambda/6.0_c_double &
                +lambda**2/24.0_c_double-lambda**3/120.0_c_double &
                +lambda**4/720.0_c_double-lambda**5/5040.0_c_double)
        else
            velocity_integral = (1.0_c_double-decay)/k
            acceleration_integral = (t-velocity_integral)/k
        end if

        omega_start = angular_velocity
        do axis = 1, 3
            angular_displacement(axis) = real( &
                velocity_integral*real(omega_start(axis), c_double) &
                + acceleration_integral*real(angular_acceleration(axis), c_double), c_float)
            angular_velocity(axis) = real( &
                decay*real(omega_start(axis), c_double) &
                + velocity_integral*real(angular_acceleration(axis), c_double), c_float)
            average_angular_velocity(axis) = angular_displacement(axis) / dt
        end do
        call integrate_orientation(q, average_angular_velocity, dt)
    end subroutine integrate_angular_motion

    ! Midpoint update for an asymmetric rigid body. Angular acceleration is
    ! initially evaluated at the beginning of the step by the host. Recover
    ! the equivalent world torque, predict a half-step, then reevaluate Euler's
    ! gyroscopic term at that midpoint before advancing the actual state.
    ! This keeps the inexpensive ABI field while reducing long-term drift in
    ! torque-free angular momentum and energy.
    subroutine integrate_rigid_angular_motion(body, dt, damping)
        type(rigid_body_c), intent(inout) :: body
        real(c_float), intent(in) :: dt, damping
        real(c_float) :: zero_torque(3), alpha_free(3), alpha_mid(3), torque_world(3)
        real(c_float) :: q(4), local_alpha(3), local_torque(3), q_mid(4), omega_mid(3)
        type(rigid_body_c) :: midpoint

        if (dt <= 0.0_c_float) return
        zero_torque = 0.0_c_float
        call world_torque_acceleration(body, zero_torque, alpha_free)
        q = body%orientation
        if (sqrt(sum(q*q)) > 1.0e-10_c_float) then
            q = q / sqrt(sum(q*q))
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        local_alpha = rotate_vec_by_quat(body%angular_acceleration - alpha_free, quat_conjugate(q))
        local_torque = matmul(body%inertia, local_alpha)
        torque_world = rotate_vec_by_quat(local_torque, q)

        q_mid = body%orientation
        omega_mid = body%angular_velocity
        call integrate_angular_motion(q_mid, omega_mid, body%angular_acceleration, 0.5_c_float*dt, damping)
        midpoint = body
        midpoint%orientation = q_mid
        midpoint%angular_velocity = omega_mid
        call world_torque_acceleration(midpoint, torque_world, alpha_mid)

        body%angular_acceleration = alpha_mid
        call integrate_angular_motion(body%orientation, body%angular_velocity, alpha_mid, dt, damping)
    end subroutine integrate_rigid_angular_motion

    subroutine integrate_bodies(bodies, n, dt) bind(c, name="integrate_bodies")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(inout) :: bodies(n)
        integer(c_int), intent(in), value :: n
        real(c_float), intent(in), value :: dt
        integer :: i

        do i = 1, n
            if (bodies(i)%is_asleep == 0 .and. bodies(i)%is_static == 0) then
                call integrate_linear_motion(bodies(i)%position, bodies(i)%velocity, &
                        bodies(i)%acceleration, dt, bodies(i)%linear_damping)

                call integrate_rigid_angular_motion(bodies(i), dt, bodies(i)%angular_damping)
            end if
        end do
    end subroutine integrate_bodies

    ! ===================================================================
    ! SOLVER КОНТАКТОВ
    ! ===================================================================
    subroutine solve_contacts(bodies, contacts, n_contacts, iterations) &
            bind(c, name="solve_contacts")
        use, intrinsic :: iso_c_binding
        implicit none
        ! ИСПРАВЛЕНО: assumed-shape (`bodies(:)`/`contacts(:)`) не гарантированно
        ! C-совместимы для bind(c)-процедур (компилятор может ожидать дескриптор
        ! массива вместо простого указателя, который передаёт Rust) —
        ! assumed-size (`bodies(*)`) и explicit-shape (`contacts(n_contacts)`)
        ! однозначно соответствуют "сырому указателю", как их и передаёт Rust.
        type(rigid_body_c), intent(inout) :: bodies(*)
        type(contact_c), intent(inout) :: contacts(n_contacts)
        integer(c_int), intent(in), value :: n_contacts, iterations
        integer :: iter, i
        logical :: valid_contacts(n_contacts)
        real(c_float) :: normal_impulses(n_contacts), target_normal_velocities(n_contacts)
        real(c_float) :: normal_masses(n_contacts), tangent_masses(2,2,n_contacts)
        real(c_float) :: contact_inv_inertia(3,3,2,n_contacts)
        real(c_float) :: normal(3), normal_len, r_a(3), r_b(3), relative_velocity(3)
        real(c_float) :: restitution, normal_speed

        normal_impulses = 0.0_c_float
        target_normal_velocities = 0.0_c_float
        valid_contacts = .false.
        do i = 1, n_contacts
            normal = contacts(i)%normal
            normal_len = sqrt(sum(normal*normal))
            if (normal_len <= 1.0e-8_c_float) cycle
            normal = normal / normal_len
            contacts(i)%normal = normal
            valid_contacts(i) = .true.
            call initialize_contact_tangents(contacts(i))
            contacts(i)%friction_impulse = 0.0_c_float
            r_a = contacts(i)%point - bodies(contacts(i)%body_a+1)%position
            r_b = contacts(i)%point - bodies(contacts(i)%body_b+1)%position
            contact_inv_inertia(:,:,1,i) = world_inverse_inertia_matrix(&
                    bodies(contacts(i)%body_a+1))
            contact_inv_inertia(:,:,2,i) = world_inverse_inertia_matrix(&
                    bodies(contacts(i)%body_b+1))
            ! These effective-mass terms depend on contact geometry and body
            ! orientation, which remain fixed during the velocity iterations.
            ! Compute them once instead of rotating inertia tensors repeatedly.
            normal_masses(i) = contact_mass_entry(bodies(contacts(i)%body_a+1), &
                    bodies(contacts(i)%body_b+1), r_a, r_b, normal, normal)
            tangent_masses(1,1,i) = contact_mass_entry(bodies(contacts(i)%body_a+1), &
                    bodies(contacts(i)%body_b+1), r_a, r_b, contacts(i)%tangent1, contacts(i)%tangent1)
            tangent_masses(1,2,i) = contact_mass_entry(bodies(contacts(i)%body_a+1), &
                    bodies(contacts(i)%body_b+1), r_a, r_b, contacts(i)%tangent1, contacts(i)%tangent2)
            tangent_masses(2,1,i) = tangent_masses(1,2,i)
            tangent_masses(2,2,i) = contact_mass_entry(bodies(contacts(i)%body_a+1), &
                    bodies(contacts(i)%body_b+1), r_a, r_b, contacts(i)%tangent2, contacts(i)%tangent2)
            relative_velocity = bodies(contacts(i)%body_b+1)%velocity &
                    + cross3_contact(bodies(contacts(i)%body_b+1)%angular_velocity, r_b) &
                    - bodies(contacts(i)%body_a+1)%velocity &
                    - cross3_contact(bodies(contacts(i)%body_a+1)%angular_velocity, r_a)
            normal_speed = dot_product(relative_velocity, normal)
            ! Restitution is based on impact speed at the start of the solve;
            ! suppress tiny bounce targets to keep resting contacts stable.
            if (normal_speed < -1.0_c_float) then
                restitution = 0.5_c_float * (bodies(contacts(i)%body_a+1)%restitution &
                        + bodies(contacts(i)%body_b+1)%restitution)
                target_normal_velocities(i) = -max(0.0_c_float, restitution) * normal_speed
            end if
        end do

        do iter = 1, iterations
            do i = 1, n_contacts
                if (.not. valid_contacts(i)) cycle
                call solve_contact_impulse(bodies(contacts(i)%body_a+1), &
                        bodies(contacts(i)%body_b+1), contacts(i), &
                        contact_inv_inertia(:,:,1,i), contact_inv_inertia(:,:,2,i), &
                        normal_masses(i), tangent_masses(:,:,i), &
                        normal_impulses(i), target_normal_velocities(i))
            end do
        end do

        ! Position correction is not an iterative velocity constraint. Apply
        ! it once per contact after the velocity iterations; repeating the
        ! same stored penetration every iteration ejects bodies by N times
        ! the actual overlap. A small slop and partial correction avoid
        ! jitter from contact-generation roundoff.
        do i = 1, n_contacts
            if (.not. valid_contacts(i)) cycle
            call correct_contact_position(bodies(contacts(i)%body_a+1), &
                    bodies(contacts(i)%body_b+1), contacts(i)%normal, contacts(i)%penetration, &
                    contacts(i)%point)
        end do
    end subroutine solve_contacts

    pure function cross3_contact(a, b) result(c)
        real(c_float), intent(in) :: a(3), b(3)
        real(c_float) :: c(3)
        c = [a(2)*b(3)-a(3)*b(2), a(3)*b(1)-a(1)*b(3), a(1)*b(2)-a(2)*b(1)]
    end function cross3_contact

    pure function world_inverse_inertia_contact(body, torque) result(alpha)
        type(rigid_body_c), intent(in) :: body
        real(c_float), intent(in) :: torque(3)
        real(c_float) :: alpha(3), q(4), q_length, local_torque(3)
        q_length = sqrt(sum(body%orientation*body%orientation))
        if (q_length > 1.0e-8_c_float) then
            q = body%orientation / q_length
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        local_torque = rotate_vec_by_quat(torque, quat_conjugate(q))
        alpha = rotate_vec_by_quat(matmul(body%inv_inertia, local_torque), q)
    end function world_inverse_inertia_contact

    pure function world_inverse_inertia_matrix(body) result(inverse_world)
        type(rigid_body_c), intent(in) :: body
        real(c_float) :: inverse_world(3,3), rotation(3,3), q(4), q_length
        q_length = sqrt(sum(body%orientation*body%orientation))
        if (q_length > 1.0e-10_c_float) then
            q = body%orientation / q_length
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        rotation(:,1) = rotate_vec_by_quat([1.0_c_float,0.0_c_float,0.0_c_float], q)
        rotation(:,2) = rotate_vec_by_quat([0.0_c_float,1.0_c_float,0.0_c_float], q)
        rotation(:,3) = rotate_vec_by_quat([0.0_c_float,0.0_c_float,1.0_c_float], q)
        inverse_world = matmul(matmul(rotation, body%inv_inertia), transpose(rotation))
    end function world_inverse_inertia_matrix

    subroutine initialize_contact_tangents(contact)
        type(contact_c), intent(inout) :: contact
        real(c_float) :: helper(3), tangent_length
        if (abs(contact%normal(1)) <= abs(contact%normal(2)) .and. &
                abs(contact%normal(1)) <= abs(contact%normal(3))) then
            helper = [1.0_c_float, 0.0_c_float, 0.0_c_float]
        else if (abs(contact%normal(2)) <= abs(contact%normal(3))) then
            helper = [0.0_c_float, 1.0_c_float, 0.0_c_float]
        else
            helper = [0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        contact%tangent1 = cross3_contact(contact%normal, helper)
        tangent_length = sqrt(sum(contact%tangent1*contact%tangent1))
        if (tangent_length <= 1.0e-8_c_float) then
            contact%tangent1 = [0.0_c_float, 0.0_c_float, 0.0_c_float]
            contact%tangent2 = contact%tangent1
            return
        end if
        contact%tangent1 = contact%tangent1 / tangent_length
        contact%tangent2 = cross3_contact(contact%normal, contact%tangent1)
    end subroutine initialize_contact_tangents

    pure function contact_mass_entry(a, b, r_a, r_b, axis_i, axis_j) result(value)
        type(rigid_body_c), intent(in) :: a, b
        real(c_float), intent(in) :: r_a(3), r_b(3), axis_i(3), axis_j(3)
        real(c_float) :: value, angular_a(3), angular_b(3)
        angular_a = cross3_contact(world_inverse_inertia_contact(a, cross3_contact(r_a, axis_j)), r_a)
        angular_b = cross3_contact(world_inverse_inertia_contact(b, cross3_contact(r_b, axis_j)), r_b)
        value = (a%inv_mass + b%inv_mass) * dot_product(axis_i, axis_j) &
                + dot_product(axis_i, angular_a + angular_b)
    end function contact_mass_entry

    subroutine apply_contact_impulse(a, b, r_a, r_b, impulse, inverse_a, inverse_b)
        type(rigid_body_c), intent(inout) :: a, b
        real(c_float), intent(in) :: r_a(3), r_b(3), impulse(3)
        real(c_float), intent(in) :: inverse_a(3,3), inverse_b(3,3)
        a%velocity = a%velocity - impulse*a%inv_mass
        b%velocity = b%velocity + impulse*b%inv_mass
        a%angular_velocity = a%angular_velocity &
                - matmul(inverse_a, cross3_contact(r_a, impulse))
        b%angular_velocity = b%angular_velocity &
                + matmul(inverse_b, cross3_contact(r_b, impulse))
    end subroutine apply_contact_impulse

    subroutine solve_contact_impulse(a, b, contact, inverse_a, inverse_b, &
            normal_mass, tangent_mass, &
            accumulated_normal, target_normal_velocity)
        implicit none
        type(rigid_body_c), intent(inout) :: a, b
        type(contact_c), intent(inout) :: contact
        real(c_float), intent(in) :: inverse_a(3,3), inverse_b(3,3)
        real(c_float), intent(in) :: normal_mass, tangent_mass(2,2)
        real(c_float), intent(inout) :: accumulated_normal
        real(c_float), intent(in) :: target_normal_velocity
        real(c_float) :: r_a(3), r_b(3), relative_velocity(3)
        real(c_float) :: normal_speed, delta_normal, new_normal, impulse(3)
        real(c_float) :: tangent1(3), tangent2(3), k11, k12, k21, k22, determinant
        real(c_float) :: tangent_speed(2), delta_tangent(2), candidate_tangent(2)
        real(c_float) :: friction_limit, friction, candidate_length

        r_a = contact%point - a%position
        r_b = contact%point - b%position
        relative_velocity = b%velocity + cross3_contact(b%angular_velocity, r_b) &
                - a%velocity - cross3_contact(a%angular_velocity, r_a)
        normal_speed = dot_product(relative_velocity, contact%normal)
        if (normal_mass > 1.0e-8_c_float) then
            delta_normal = (target_normal_velocity - normal_speed) / normal_mass
            new_normal = max(0.0_c_float, accumulated_normal + delta_normal)
            delta_normal = new_normal - accumulated_normal
            accumulated_normal = new_normal
            if (abs(delta_normal) > 0.0_c_float) then
                impulse = contact%normal * delta_normal
                call apply_contact_impulse(a, b, r_a, r_b, impulse, inverse_a, inverse_b)
            end if
        end if

        tangent1 = contact%tangent1
        tangent2 = contact%tangent2
        k11 = tangent_mass(1,1)
        k12 = tangent_mass(1,2)
        k21 = tangent_mass(2,1)
        k22 = tangent_mass(2,2)
        determinant = k11*k22 - k12*k21
        if (abs(determinant) <= 1.0e-10_c_float) return

        relative_velocity = b%velocity + cross3_contact(b%angular_velocity, r_b) &
                - a%velocity - cross3_contact(a%angular_velocity, r_a)
        tangent_speed = [dot_product(relative_velocity, tangent1), &
                dot_product(relative_velocity, tangent2)]
        delta_tangent(1) = (-k22*tangent_speed(1) + k12*tangent_speed(2)) / determinant
        delta_tangent(2) = ( k21*tangent_speed(1) - k11*tangent_speed(2)) / determinant
        candidate_tangent = contact%friction_impulse + delta_tangent
        friction = max(0.0_c_float, 0.5_c_float*(a%friction + b%friction))
        friction_limit = friction * accumulated_normal
        candidate_length = sqrt(sum(candidate_tangent*candidate_tangent))
        if (candidate_length > friction_limit .and. candidate_length > 1.0e-8_c_float) then
            candidate_tangent = candidate_tangent * (friction_limit/candidate_length)
        end if
        delta_tangent = candidate_tangent - contact%friction_impulse
        contact%friction_impulse = candidate_tangent
        impulse = tangent1*delta_tangent(1) + tangent2*delta_tangent(2)
        if (any(abs(impulse) > 0.0_c_float)) &
                call apply_contact_impulse(a, b, r_a, r_b, impulse, inverse_a, inverse_b)
    end subroutine solve_contact_impulse

    subroutine correct_contact_position(a, b, normal, penetration, point)
        implicit none
        type(rigid_body_c), intent(inout) :: a, b
        real(c_float), intent(in) :: normal(3), penetration, point(3)
        real(c_float), parameter :: slop = 0.005_c_float, correction_fraction = 0.8_c_float
        real(c_float) :: effective_mass, depth, position_impulse
        real(c_float) :: r_a(3), r_b(3), correction(3), angular_a(3), angular_b(3)
        r_a = point - a%position
        r_b = point - b%position
        effective_mass = contact_mass_entry(a, b, r_a, r_b, normal, normal)
        depth = max(0.0_c_float, penetration - slop)
        if (effective_mass <= 1.0e-8_c_float .or. depth <= 0.0_c_float) return

        ! Pseudo-impulse removes overlap without changing real velocities.
        ! Include rotational effective mass so an off-centre contact can
        ! rotate a body instead of translating its centre as if the contact
        ! were at the centre of mass.
        position_impulse = correction_fraction * depth / effective_mass
        correction = normal * position_impulse
        a%position = a%position - correction * a%inv_mass
        b%position = b%position + correction * b%inv_mass

        angular_a = -world_inverse_inertia_contact(a, cross3_contact(r_a, correction))
        angular_b =  world_inverse_inertia_contact(b, cross3_contact(r_b, correction))
        call integrate_orientation(a%orientation, angular_a, 1.0_c_float)
        call integrate_orientation(b%orientation, angular_b, 1.0_c_float)
    end subroutine correct_contact_position

    ! ===================================================================
    ! ОБНОВЛЕНИЕ AABB
    ! ===================================================================
    subroutine update_aabb(bodies, n, min_bounds, max_bounds, radius) &
            bind(c, name="update_aabb")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in), value :: n
        real(c_float), intent(out) :: min_bounds(n, 3)
        real(c_float), intent(out) :: max_bounds(n, 3)
        real(c_float), intent(in), value :: radius
        integer :: i

        do i = 1, n
            min_bounds(i, 1) = bodies(i)%position(1) - radius
            min_bounds(i, 2) = bodies(i)%position(2) - radius
            min_bounds(i, 3) = bodies(i)%position(3) - radius
            max_bounds(i, 1) = bodies(i)%position(1) + radius
            max_bounds(i, 2) = bodies(i)%position(2) + radius
            max_bounds(i, 3) = bodies(i)%position(3) + radius
        end do
    end subroutine update_aabb

    subroutine update_body_mass(body, new_mass) bind(c, name='inertial_update_body_mass')
        type(rigid_body_c), intent(inout) :: body
        real(c_float), value :: new_mass
        real(c_float) :: ratio
        if (body%is_static /= 0 .or. body%mass <= 0.0_c_float .or. new_mass <= 0.0_c_float) return
        ratio = new_mass / body%mass
        body%inertia = body%inertia * ratio
        body%inv_inertia = body%inv_inertia / ratio
        body%mass = new_mass
        body%inv_mass = 1.0_c_float / new_mass
        body%is_asleep = 0
    end subroutine update_body_mass
end module rigid_body_mod
