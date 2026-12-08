! inertial/src/kernels/solver.f90
module solver_mod
    use, intrinsic :: iso_c_binding
    use rigid_body_mod, only: rigid_body_c, constraint_c, &
            JOINT_BALL, JOINT_HINGE, JOINT_FIXED, JOINT_SLIDER, &
            rotate_vec_by_quat, quat_conjugate
    implicit none

contains
    pure function cross3_joint(a, b) result(c)
        real(c_float), intent(in) :: a(3), b(3)
        real(c_float) :: c(3)
        c = [a(2)*b(3)-a(3)*b(2), a(3)*b(1)-a(1)*b(3), a(1)*b(2)-a(2)*b(1)]
    end function cross3_joint

    pure function quaternion_multiply_joint(a, b) result(q)
        real(c_float), intent(in) :: a(4), b(4)
        real(c_float) :: q(4)
        q(1) = a(4)*b(1) + a(1)*b(4) + a(2)*b(3) - a(3)*b(2)
        q(2) = a(4)*b(2) - a(1)*b(3) + a(2)*b(4) + a(3)*b(1)
        q(3) = a(4)*b(3) + a(1)*b(2) - a(2)*b(1) + a(3)*b(4)
        q(4) = a(4)*b(4) - a(1)*b(1) - a(2)*b(2) - a(3)*b(3)
    end function quaternion_multiply_joint

    subroutine fixed_joint_orientation_error(body_a, body_b, reference, error_world)
        type(rigid_body_c), intent(in) :: body_a, body_b
        real(c_float), intent(in) :: reference(4)
        real(c_float), intent(out) :: error_world(3)
        real(c_float) :: qa(4), qb(4), qref(4), qcurrent(4), qerror(4)
        real(c_float) :: norm_a, norm_b, norm_ref, norm_error, angle, error_local(3)
        norm_a = sqrt(sum(body_a%orientation**2))
        norm_b = sqrt(sum(body_b%orientation**2))
        norm_ref = sqrt(sum(reference**2))
        if (norm_a > 1.0e-8_c_float) then
            qa = body_a%orientation / norm_a
        else
            qa = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        if (norm_b > 1.0e-8_c_float) then
            qb = body_b%orientation / norm_b
        else
            qb = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        if (norm_ref > 1.0e-8_c_float) then
            qref = reference / norm_ref
        else
            qref = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        qcurrent = quaternion_multiply_joint(quat_conjugate(qa), qb)
        qerror = quaternion_multiply_joint(qcurrent, quat_conjugate(qref))
        norm_error = sqrt(sum(qerror**2))
        if (norm_error <= 1.0e-8_c_float) then
            error_world = 0.0_c_float
            return
        end if
        qerror = qerror / norm_error
        if (qerror(4) < 0.0_c_float) qerror = -qerror
        norm_error = sqrt(sum(qerror(1:3)**2))
        if (norm_error <= 1.0e-8_c_float) then
            error_world = 2.0_c_float * rotate_vec_by_quat(qerror(1:3), qa)
            return
        end if
        angle = 2.0_c_float * atan2(norm_error, max(-1.0_c_float, min(1.0_c_float, qerror(4))))
        error_local = qerror(1:3) * (angle / norm_error)
        error_world = rotate_vec_by_quat(error_local, qa)
    end subroutine fixed_joint_orientation_error

    pure function world_inverse_inertia(body, torque) result(alpha)
        type(rigid_body_c), intent(in) :: body
        real(c_float), intent(in) :: torque(3)
        real(c_float) :: alpha(3), q(4), qnorm, local_torque(3)
        qnorm = sqrt(sum(body%orientation**2))
        if (qnorm > 1.0e-8_c_float) then
            q = body%orientation / qnorm
        else
            q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        end if
        local_torque = rotate_vec_by_quat(torque, quat_conjugate(q))
        alpha = rotate_vec_by_quat(matmul(body%inv_inertia, local_torque), q)
    end function world_inverse_inertia

    pure function joint_mass_entry(body_a, body_b, r_a, r_b, axis_i, axis_j) result(value)
        type(rigid_body_c), intent(in) :: body_a, body_b
        real(c_float), intent(in) :: r_a(3), r_b(3), axis_i(3), axis_j(3)
        real(c_float) :: value, angular_a(3), angular_b(3)
        angular_a = cross3_joint(world_inverse_inertia(body_a, cross3_joint(r_a, axis_j)), r_a)
        angular_b = cross3_joint(world_inverse_inertia(body_b, cross3_joint(r_b, axis_j)), r_b)
        value = (body_a%inv_mass + body_b%inv_mass) * dot_product(axis_i, axis_j) &
                + dot_product(axis_i, angular_a + angular_b)
    end function joint_mass_entry

    subroutine solve_joint_matrix(matrix, rhs, solution, valid)
        real(c_float), intent(in) :: matrix(3,3), rhs(3)
        real(c_float), intent(out) :: solution(3)
        logical, intent(out) :: valid
        real(c_float) :: augmented(3,4), row(4), pivot_value, factor, pivot_floor
        integer :: column, pivot, r
        augmented(:,1:3) = matrix
        augmented(:,4) = rhs
        valid = .false.
        solution = 0.0_c_float
        pivot_floor = max(tiny(1.0_c_float), maxval(abs(matrix))*1.0e-7_c_float)
        do column = 1, 3
            pivot = column
            do r = column + 1, 3
                if (abs(augmented(r,column)) > abs(augmented(pivot,column))) pivot = r
            end do
            pivot_value = augmented(pivot,column)
            if (abs(pivot_value) < pivot_floor) return
            if (pivot /= column) then
                row = augmented(column,:)
                augmented(column,:) = augmented(pivot,:)
                augmented(pivot,:) = row
            end if
            pivot_value = augmented(column,column)
            augmented(column,:) = augmented(column,:) / pivot_value
            do r = 1, 3
                if (r == column) cycle
                factor = augmented(r,column)
                augmented(r,:) = augmented(r,:) - factor * augmented(column,:)
            end do
        end do
        solution = augmented(:,4)
        valid = all(abs(solution) < huge(1.0_c_float))
    end subroutine solve_joint_matrix

    pure function joint_axis_projection(axis) result(projection)
        real(c_float), intent(in) :: axis(3)
        real(c_float) :: projection(3,3)
        integer :: i, j
        do i = 1, 3
            do j = 1, 3
                projection(i,j) = -axis(i)*axis(j)
                if (i == j) projection(i,j) = projection(i,j) + 1.0_c_float
            end do
        end do
    end function joint_axis_projection

    ! ДОБАВЛЕНО (разборка машины на детали — джойнты/constraint API):
    ! раньше это была ЕДИНСТВЕННАЯ реализация — прямой вызов
    ! solve_ball_joint без выбора типа соединения (constraint_c вообще не
    ! имел поля joint_type). Сейчас constraint_c — универсальная запись,
    ! способная описать шаровой шарнир/петлю/жёсткую сварку/ползун (см.
    ! JOINT_* в rigid_body.f90), и solve_constraints диспетчеризует по
    ! `joint_type`.
    subroutine solve_constraints(bodies, constraints, n_constraints, iterations, dt) &
            bind(c, name="solve_constraints")
        ! См. подробный комментарий в rigid_body.f90/solve_contacts про
        ! assumed-shape (:) и про `value` на скалярах — те же два фикса
        ! здесь.
        type(rigid_body_c), intent(inout) :: bodies(*)
        type(constraint_c), intent(inout) :: constraints(n_constraints)
        integer(c_int), intent(in), value :: n_constraints, iterations
        real(c_float), intent(in), value :: dt
        integer :: iter, i, body_a_index, body_b_index
        real(c_float) :: old_velocity_a(3), old_velocity_b(3)
        real(c_float) :: old_angular_velocity_a(3), old_angular_velocity_b(3)
        logical :: iteration_changed

        ! ИСПРАВЛЕНО (найдено при добавлении break_impulse_*/удалении
        ! старого одиночного accumulated_impulse): раньше накопленный
        ! импульс НИКОГДА не обнулялся — рос неограниченно из кадра в
        ! кадр, потому что constraints — это persistent-массив на
        ! Rust-стороне (alkash3d-inertial/src/lib.rs), а не временный
        ! буфер одного кадра. Порог разрушения обязан сравниваться с
        ! ПИКОВОЙ нагрузкой ЭТОГО шага, а не с суммой всей истории
        ! соединения — иначе даже статически висящая, ничем не
        ! перегруженная деталь рано или поздно "отвалится" сама по себе
        ! просто от накопления мелких численных поправок за много кадров.
        ! Обнуляем оба вектора-накопителя в начале каждого вызова —
        ! `iterations` проходов ниже заново накапливают ровно то, что
        ! потребовалось, чтобы удержать соединение на ЭТОМ шаге.
        do i = 1, n_constraints
            constraints(i)%linear_impulse = 0.0
            constraints(i)%angular_impulse = 0.0
        end do

        do iter = 1, iterations
            iteration_changed = .false.
            do i = 1, n_constraints
                if (constraints(i)%is_broken /= 0) cycle

                body_a_index = constraints(i)%body_a + 1
                body_b_index = constraints(i)%body_b + 1
                old_velocity_a = bodies(body_a_index)%velocity
                old_velocity_b = bodies(body_b_index)%velocity
                old_angular_velocity_a = bodies(body_a_index)%angular_velocity
                old_angular_velocity_b = bodies(body_b_index)%angular_velocity

                select case (constraints(i)%joint_type)
                case (JOINT_HINGE)
                    call solve_point(bodies(body_a_index), bodies(body_b_index), constraints(i), .false., dt)
                    call solve_hinge_angular(bodies(body_a_index), bodies(body_b_index), constraints(i), dt)
                case (JOINT_FIXED)
                    call solve_point(bodies(body_a_index), bodies(body_b_index), constraints(i), .false., dt)
                    call solve_fixed_angular(bodies(body_a_index), bodies(body_b_index), constraints(i), dt)
                case (JOINT_SLIDER)
                    call solve_point(bodies(body_a_index), bodies(body_b_index), constraints(i), .true., dt)
                    call solve_fixed_angular(bodies(body_a_index), bodies(body_b_index), constraints(i), dt)
                case default
                    ! JOINT_BALL и любое нераспознанное значение — старое
                    ! поведение (только точка крепления, вращение
                    ! свободно). Безопасный дефолт для structs, у которых
                    ! joint_type не был явно выставлен (нулевая
                    ! инициализация = JOINT_BALL).
                    call solve_point(bodies(body_a_index), bodies(body_b_index), constraints(i), .false., dt)
                end select
                if (any(bodies(body_a_index)%velocity /= old_velocity_a) .or. &
                        any(bodies(body_b_index)%velocity /= old_velocity_b) .or. &
                        any(bodies(body_a_index)%angular_velocity /= old_angular_velocity_a) .or. &
                        any(bodies(body_b_index)%angular_velocity /= old_angular_velocity_b)) then
                    iteration_changed = .true.
                end if
            end do
            if (.not. iteration_changed) exit
        end do

        ! Порог разрушения проверяется ПОСЛЕ всех итераций шага — то есть
        ! против итоговой суммарной impulse-коррекции всего шага, не
        ! промежуточного значения одной итерации.
        do i = 1, n_constraints
            if (constraints(i)%is_broken /= 0) cycle
            if (constraints(i)%break_impulse_linear > 0.0) then
                if (sqrt(sum(constraints(i)%linear_impulse**2)) > constraints(i)%break_impulse_linear) then
                    constraints(i)%is_broken = 1
                end if
            end if
            if (constraints(i)%is_broken == 0 .and. constraints(i)%break_impulse_angular > 0.0) then
                if (sqrt(sum(constraints(i)%angular_impulse**2)) > constraints(i)%break_impulse_angular) then
                    constraints(i)%is_broken = 1
                end if
            end if
        end do
    end subroutine solve_constraints

    ! ===================================================================
    ! ЛИНЕЙНАЯ ЧАСТЬ (точка крепления) — общая для BALL/HINGE/FIXED/SLIDER
    ! ===================================================================
    ! ИСПРАВЛЕНО (найдено `examples/joint_test.rs::test_fixed_holds_against_gravity`
    ! ПОСЛЕ первой версии этого рефакторинга): раньше (и в старом
    ! solve_ball_joint, откуда это было портировано) импульс считался
    ! ТОЛЬКО из позиционной ошибки — `impulse = effective_mass*(-c_err*bias)`,
    ! без какого-либо члена, гасящего ОТНОСИТЕЛЬНУЮ СКОРОСТЬ тел. Для
    ! статики, к которой прикреплено падающее тело, это означает: пока
    ! позиционная ошибка мала (тело только начало падать), коррекция
    ! мизерна — а гравитация КАЖДЫЙ кадр заново разгоняет тело вниз ДО
    ! того, как накопится сколь-нибудь заметная ошибка положения. Сустав
    ! в такой формуле — не жёсткая связь, а слабая пружина, и тело
    ! утекает сквозь него практически в свободном падении (проверено:
    ! y=5.0 -> y=-0.94 за 2 секунды — то есть падение почти без
    ! сопротивления). Стандартная (Baumgarte-стабилизированная)
    ! формула точечного констрейнта обязана включать ОБА члена — и
    ! позиционный bias, и требование "относительная скорость в точке
    ! крепления должна быть равна нулю" (что и держит соединение против
    ! ЛЮБОЙ непрерывной внешней силы, не только гравитации):
    !
    !   C = world_anchor_b - world_anchor_a  (должно -> 0)
    !   v_point = v + omega x r
    !   rel_vel = v_point_b - v_point_a
    !   P = K^-1 * (-beta/dt*C - rel_vel)
    ! where K includes translational mass and r x P angular response.
    !
    ! Вывод (проверка размерности импульса момента): при подстановке
    ! v_a'-v_b' в следующую итерацию относительная скорость сходится к
    ! -bias*C, то есть ошибка C экспоненциально затухает к нулю с
    ! коэффициентом, определяемым `bias`, — а не "утекает" под
    ! постоянно действующей внешней силой, потому что `rel_vel`
    ! пересчитывается заново на каждой из `iterations` итераций КАЖДОГО
    ! кадра и включает уже добавленную гравитацией скорость немедленно,
    ! в тот же кадр, а не с задержкой в один кадр, как было раньше.
    !
    ! Anchors are body-local; each solve step rotates them and applies a
    ! full point impulse, including its angular effect through the world
    ! inverse-inertia tensors.
    subroutine solve_point(body_a, body_b, constraint, project_perp_to_axis, dt)
        type(rigid_body_c), intent(inout) :: body_a, body_b
        type(constraint_c), intent(inout) :: constraint
        logical, intent(in) :: project_perp_to_axis
        real(c_float), intent(in) :: dt
        real(c_float) :: r_a(3), r_b(3), c_err(3), rel_vel(3)
        real(c_float) :: impulse(3), bias, axis(3), axis_len
        real(c_float) :: basis(3,3), mass_matrix(3,3), projection(3,3), rhs(3)
        real(c_float) :: q_a(4), q_b(4), qlen_a, qlen_b
        logical :: valid
        integer :: i, j

        q_a = body_a%orientation
        q_b = body_b%orientation
        qlen_a = sqrt(sum(q_a**2))
        qlen_b = sqrt(sum(q_b**2))
        if (qlen_a > 1.0e-8_c_float) q_a = q_a / qlen_a
        if (qlen_b > 1.0e-8_c_float) q_b = q_b / qlen_b
        r_a = rotate_vec_by_quat(constraint%anchor_a, q_a)
        r_b = rotate_vec_by_quat(constraint%anchor_b, q_b)
        c_err = (body_b%position + r_b) - (body_a%position + r_a)
        rel_vel = (body_b%velocity + cross3_joint(body_b%angular_velocity, r_b)) &
                - (body_a%velocity + cross3_joint(body_a%angular_velocity, r_a))

        do i = 1, 3
            basis(:,i) = 0.0_c_float
            basis(i,i) = 1.0_c_float
        end do
        do i = 1, 3
            do j = 1, 3
                mass_matrix(i,j) = joint_mass_entry(body_a, body_b, r_a, r_b, basis(:,i), basis(:,j))
            end do
        end do

        if (project_perp_to_axis) then
            ! JOINT_SLIDER: вдоль оси ползуна смещение И скорость
            ! РАЗРЕШЕНЫ — убираем составляющую вдоль axis_a из ОБОИХ
            ! векторов перед решением, остаются только 2 перпендикулярные
            ! (запертые) степени свободы. Без проекции rel_vel сустав
            ! сопротивлялся бы и движению ВДОЛЬ оси тоже — противоречило
            ! бы самому смыслу ползуна.
            axis = rotate_vec_by_quat(constraint%axis_a, q_a)
            axis_len = sqrt(sum(axis**2))
            if (axis_len > 1.0e-6) then
                axis = axis / axis_len
                projection = joint_axis_projection(axis)
                mass_matrix = matmul(projection, matmul(mass_matrix, projection))
                do i = 1, 3
                    do j = 1, 3
                        mass_matrix(i,j) = mass_matrix(i,j) + axis(i)*axis(j)
                    end do
                end do
                c_err = matmul(projection, c_err)
                rel_vel = matmul(projection, rel_vel)
            else
                projection = 0.0_c_float
                do i = 1, 3
                    projection(i,i) = 1.0_c_float
                end do
            end if
        else
            projection = 0.0_c_float
            do i = 1, 3
                projection(i,i) = 1.0_c_float
            end do
        end if

        bias = 0.2_c_float * max(0.0_c_float, min(1.0_c_float, constraint%bias)) &
                / max(1.0e-6_c_float, dt)
        rhs = matmul(projection, -rel_vel - bias*c_err)
        call solve_joint_matrix(mass_matrix, rhs, impulse, valid)
        if (.not. valid) return

        body_a%velocity = body_a%velocity - impulse * body_a%inv_mass
        body_b%velocity = body_b%velocity + impulse * body_b%inv_mass
        body_a%angular_velocity = body_a%angular_velocity &
                - world_inverse_inertia(body_a, cross3_joint(r_a, impulse))
        body_b%angular_velocity = body_b%angular_velocity &
                + world_inverse_inertia(body_b, cross3_joint(r_b, impulse))

        constraint%linear_impulse = constraint%linear_impulse + impulse
    end subroutine solve_point

    ! ===================================================================
    ! УГЛОВАЯ ЧАСТЬ — JOINT_HINGE (заперты 2 из 3 вращательных DOF)
    ! ===================================================================
    ! Гасит составляющую относительной угловой скорости, ПЕРПЕНДИКУЛЯРНУЮ
    ! оси петли — вращение ВОКРУГ оси (например, открывание двери/капота)
    ! остаётся свободным, а увод оси петли "вбок" — нет.
    subroutine solve_hinge_angular(body_a, body_b, constraint, dt)
        type(rigid_body_c), intent(inout) :: body_a, body_b
        type(constraint_c), intent(inout) :: constraint
        real(c_float), intent(in) :: dt
        real(c_float) :: axis_a(3), axis_b(3), axis(3), axis_len, axis_b_len
        real(c_float) :: w_rel(3), target_w(3), impulse(3), angular_bias, alignment_error(3), alignment_angle
        real(c_float) :: basis(3,3), mass_matrix(3,3), projection(3,3)
        real(c_float) :: qa(4), qb(4), qlen
        logical :: valid
        integer :: i, j

        qa = body_a%orientation
        qb = body_b%orientation
        qlen = sqrt(sum(qa**2))
        if (qlen > 1.0e-8_c_float) qa = qa / qlen
        qlen = sqrt(sum(qb**2))
        if (qlen > 1.0e-8_c_float) qb = qb / qlen
        axis_a = rotate_vec_by_quat(constraint%axis_a, qa)
        axis_b = rotate_vec_by_quat(constraint%axis_b, qb)
        axis_len = sqrt(sum(axis_a**2))
        axis_b_len = sqrt(sum(axis_b**2))
        if (axis_len < 1.0e-6 .or. axis_b_len < 1.0e-6) return
        axis_a = axis_a / axis_len
        axis_b = axis_b / axis_b_len
        axis = axis_a + axis_b
        axis_len = sqrt(sum(axis**2))
        if (axis_len < 1.0e-6_c_float) then
            ! At a 180-degree axis error the average vanishes. Keep a
            ! deterministic reference axis; alignment correction below
            ! chooses a perpendicular rotation to resolve the ambiguity.
            axis = axis_a
        else
            axis = axis / axis_len
        end if

        w_rel = body_a%angular_velocity - body_b%angular_velocity
        alignment_error = cross3_joint(axis_a, axis_b)
        axis_len = sqrt(sum(alignment_error**2))
        if (axis_len < 1.0e-6_c_float .and. dot_product(axis_a, axis_b) < 0.0_c_float) then
            if (abs(axis_a(1)) < 0.8_c_float) then
                alignment_error = cross3_joint(axis_a, [1.0_c_float, 0.0_c_float, 0.0_c_float])
            else
                alignment_error = cross3_joint(axis_a, [0.0_c_float, 1.0_c_float, 0.0_c_float])
            end if
            axis_len = sqrt(sum(alignment_error**2))
            if (axis_len > 1.0e-6_c_float) alignment_error = alignment_error * (3.14159265358979323846_c_float / axis_len)
        else if (axis_len > 1.0e-6_c_float) then
            alignment_angle = atan2(axis_len, max(-1.0_c_float, &
                    min(1.0_c_float, dot_product(axis_a, axis_b))))
            alignment_error = alignment_error * (alignment_angle / axis_len)
        end if
        angular_bias = 0.2_c_float * max(0.0_c_float, min(1.0_c_float, constraint%bias)) &
                / max(1.0e-6_c_float, dt)
        target_w = angular_bias * alignment_error

        do i = 1, 3
            basis(:,i) = 0.0_c_float
            basis(i,i) = 1.0_c_float
        end do
        do i = 1, 3
            do j = 1, 3
                mass_matrix(i,j) = dot_product(basis(:,i), &
                        world_inverse_inertia(body_a, basis(:,j)) &
                        + world_inverse_inertia(body_b, basis(:,j)))
            end do
        end do
        projection = joint_axis_projection(axis)
        mass_matrix = matmul(projection, matmul(mass_matrix, projection))
        do i = 1, 3
            do j = 1, 3
                mass_matrix(i,j) = mass_matrix(i,j) + axis(i)*axis(j)
            end do
        end do
        ! Только компоненты перпендикулярно оси петли запрещены. Если
        ! оставить осевую составляющую в правой части, добавленный выше
        ! axis*axis^T делает матрицу обратимой, но solver ошибочно гасит
        ! разрешённое вращение; при последующем применении импульса через
        ! inverse inertia это ещё и может резко разогнать тело.
        call solve_joint_matrix(mass_matrix, matmul(projection, target_w - w_rel), impulse, valid)
        if (.not. valid) return

        body_a%angular_velocity = body_a%angular_velocity &
                + world_inverse_inertia(body_a, impulse)
        body_b%angular_velocity = body_b%angular_velocity &
                - world_inverse_inertia(body_b, impulse)

        constraint%angular_impulse = constraint%angular_impulse + impulse
    end subroutine solve_hinge_angular

    ! ===================================================================
    ! УГЛОВАЯ ЧАСТЬ — JOINT_FIXED (заперты все 3 вращательных DOF)
    ! ===================================================================
    ! Жёсткая сварка/болтовое соединение: обе детали обязаны вращаться с
    ! одинаковой угловой скоростью, пока соединение не разрушено — вместе
    ! с точечным ограничением из solve_point это делает пару тел
    ! неотличимой от одного жёсткого тела до момента break_impulse_*.
    subroutine solve_fixed_angular(body_a, body_b, constraint, dt)
        type(rigid_body_c), intent(inout) :: body_a, body_b
        type(constraint_c), intent(inout) :: constraint
        real(c_float), intent(in) :: dt
        real(c_float) :: w_rel(3), target_w(3), orientation_error(3), impulse(3)
        real(c_float) :: basis(3,3), mass_matrix(3,3), angular_bias
        logical :: valid
        integer :: i, j

        w_rel = body_a%angular_velocity - body_b%angular_velocity
        call fixed_joint_orientation_error(body_a, body_b, &
                constraint%reference_orientation, orientation_error)
        angular_bias = 0.2_c_float * max(0.0_c_float, min(1.0_c_float, constraint%bias)) &
                / max(1.0e-6_c_float, dt)
        target_w = angular_bias * orientation_error
        do i = 1, 3
            basis(:,i) = 0.0_c_float
            basis(i,i) = 1.0_c_float
        end do
        do i = 1, 3
            do j = 1, 3
                mass_matrix(i,j) = dot_product(basis(:,i), &
                        world_inverse_inertia(body_a, basis(:,j)) &
                        + world_inverse_inertia(body_b, basis(:,j)))
            end do
        end do
        call solve_joint_matrix(mass_matrix, target_w - w_rel, impulse, valid)
        if (.not. valid) return

        body_a%angular_velocity = body_a%angular_velocity &
                + world_inverse_inertia(body_a, impulse)
        body_b%angular_velocity = body_b%angular_velocity &
                - world_inverse_inertia(body_b, impulse)

        constraint%angular_impulse = constraint%angular_impulse + impulse
    end subroutine solve_fixed_angular
end module solver_mod
