! inertial/src/kernels/broad_phase.f90
module broad_phase_mod
    use, intrinsic :: iso_c_binding
    use rigid_body_mod, only: rigid_body_c, rotate_vec_by_quat
    implicit none

    type, bind(c) :: grid_cell_t
        integer(c_int) :: start_idx
        integer(c_int) :: count
    end type grid_cell_t

contains
    ! ===================================================================
    ! UNIFORM GRID BROAD PHASE - neighborhood range follows body bounds
    ! ===================================================================
    subroutine broad_phase_grid(bodies, n, cell_size, grid_width, grid_height, &
            cell_starts, cell_counts, cell_pairs, pair_count, max_pairs) &
            bind(c, name="broad_phase_grid")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in), value :: n
        real(c_float), intent(in), value :: cell_size
        integer(c_int), intent(in), value :: grid_width, grid_height
        integer(c_int), intent(inout) :: cell_starts(grid_width, grid_height)
        integer(c_int), intent(inout) :: cell_counts(grid_width, grid_height)
        integer(c_int), intent(out) :: cell_pairs(*)
        integer(c_int), intent(out) :: pair_count
        ! ДОБАВЛЕНО: реальная ёмкость cell_pairs (в ПАРАХ, не в int'ах) —
        ! без этого параметра подпрограмма не могла знать, сколько
        ! реально можно записать, и писала без ограничения (см. ниже).
        !
        ! ИСПРАВЛЕНО (STATUS_ACCESS_VIOLATION при запуске): все скалярные
        ! intent(in)-параметры здесь ниже получили атрибут `value`. Без
        ! него bind(c)-функция Fortran по умолчанию принимает скаляры ПО
        ! ССЫЛКЕ (адрес), а Rust `extern "C"` передаёт их ПО ЗНАЧЕНИЮ
        ! (i32/f32 в регистре) — Fortran пытался разыменовать сами числа
        ! (100, 28...) как адреса и падал прямо на входе в функцию.
        integer(c_int), intent(in), value :: max_pairs

        integer :: i, j, k, x, y, cx, cy, start, count, idx
        integer :: neighbor_span, large_count, body_i, body_j, small_body
        integer :: large_x, large_y, large_span_x, large_span_y
        integer :: occupied_count, cell_iter, query_count, query_cell
        integer :: query_x_min, query_x_max, query_y_min, query_y_max
        integer :: query_x, query_y
        integer(c_int64_t) :: query_area
        integer(c_int64_t) :: grid_cell_count
        integer :: sparse_cell_capacity
        real(c_float) :: radius, large_radius_cutoff, dx, dy, dz
        real(c_float) :: pos_x, pos_z
        real(c_float), allocatable :: body_radius(:)
        real(c_float), allocatable :: body_min(:, :), body_max(:, :)
        integer, allocatable :: large_body_list(:)
        integer, allocatable :: occupied_cells(:), query_cells(:)
        ! ИСПРАВЛЕНО (главный баг, вызывавший STATUS_ACCESS_VIOLATION):
        ! раньше компактный список тел по ячейкам ("Проход 3") писался
        ! ПРЯМО В cell_pairs — в тот же массив, куда "Проход 4"
        ! ОДНОВРЕМЕННО писал результирующие пары, ЧИТАЯ при этом из тех
        ! же ячеек cell_pairs(i)/cell_pairs(j). Как только курсор записи
        ! (idx) догонял ещё не обработанные ячейки — он затирал те самые
        ! данные, которые ещё предстояло прочитать. Плюс idx ничем не
        ! ограничивался сверху, а реальное число пар (ячейка + все
        ! соседи, БЕЗ проверки расстояния) может заметно превышать тот
        ! запас, что выделяет Rust — то есть запись уходила ЗА ПРЕДЕЛЫ
        ! выделенного буфера. Теперь компактный список тел живёт в
        ! ОТДЕЛЬНОМ локальном массиве body_list — он никогда не
        ! пересекается с cell_pairs, и запись в cell_pairs дополнительно
        ! ограничена max_pairs.
        integer, allocatable :: body_list(:)
        ! ИСПРАВЛЕНО (STATUS_ACCESS_VIOLATION / "Index '0' ... below lower
        ! bound of 1" под -fcheck=all): курсор заполнения body_list по
        ! ячейкам — раньше использовалась схема "декремент cell_starts
        ! перед записью", а это требует, чтобы ПЕРЕД проходом 3
        ! cell_starts(x,y) указывал НА ОДНУ ПОЗИЦИЮ ПОСЛЕ последнего слота
        ! ячейки (start+count), а не на её начало. Здесь же
        ! cell_starts после префиксной суммы хранил именно НАЧАЛО (1-based
        ! start), поэтому самая первая запись в любую ячейку декрементировала
        ! start до start-1 — для первой ячейки грид (start=1) это индекс 0,
        ! вне границ Fortran-массива (1-based). Теперь используется ОТДЕЛЬНЫЙ
        ! курсор fill_cursor, инициализированный копией (корректных)
        ! cell_starts, и заполнение идёт ВПЕРЁД (запись, затем инкремент) —
        ! cell_starts при этом вообще не трогается и не требует "восстановления".
        integer, allocatable :: fill_cursor(:, :)
        ! ИСПРАВЛЕНО (найдено по жалобе пользователя: тестовые физические
        ! тела на x=-8..-2 и опорный "пол" на x=-52..52 бесконечно падали
        ! и "исчезали под картой", хотя геометрически опора была ровно
        ! под ними): grid раньше индексировался КАК ЕСЛИ БЫ мировые
        ! координаты были только неотрицательными — `x = floor(pos_x /
        ! cell_size) + 1` даёт x<1 (вне диапазона [1,grid_width]) для
        ! ЛЮБОГО тела с отрицательной координатой. Условие `x >= 1` в
        ! обоих проходах (1 и 3, см. ниже) молча ВЫКИДЫВАЛО такие тела из
        ! grid — они никогда не попадали ни в одну ячейку и поэтому
        ! никогда не участвовали в broad phase / коллизиях вообще, вне
        ! зависимости от того, что реально стояло рядом с ними в мире.
        ! Раз практически вся сцена движка (main.rs) расположена в
        ! отрицательной/смешанной зоне X (улица от -52 до +52, камера
        ! стартует на x=-8), это выбрасывало из физики большинство тел.
        !
        ! Фикс — центрируем grid: сдвигаем позицию на HALF_WORLD_OFFSET
        ! (половина полного размера мира по каждой оси) ПЕРЕД делением на
        ! cell_size, так что мировые координаты в диапазоне
        ! [-half_world, +half_world) отображаются на ячейки [1,
        ! grid_width] — там же, где раньше умещался только диапазон [0,
        ! +world). Симметрично применяется в проходах 1 и 3 (подсчёт и
        ! заполнение) — оба должны использовать ОДНУ И ТУ ЖЕ формулу
        ! индексации, иначе тело попадёт в разные ячейки на разных
        ! проходах.
        real(c_float) :: half_world_x, half_world_z

        pair_count = 0
        allocate(body_list(max(n, 1)))
        allocate(body_radius(max(n, 1)))
        allocate(body_min(3, max(n, 1)))
        allocate(body_max(3, max(n, 1)))
        allocate(large_body_list(max(n, 1)))
        ! Each occupied cell contains at least one ordinary body, so the
        ! compact lists can never need more entries than n. Avoid allocating
        ! scratch storage proportional to a potentially huge empty world grid.
        grid_cell_count = int(grid_width, c_int64_t) * int(grid_height, c_int64_t)
        sparse_cell_capacity = max(1, int(min(grid_cell_count, int(max(n, 0), c_int64_t))))
        allocate(occupied_cells(sparse_cell_capacity))
        allocate(query_cells(sparse_cell_capacity))
        allocate(fill_cursor(grid_width, grid_height))
        half_world_x = real(grid_width, c_float) * cell_size * 0.5
        half_world_z = real(grid_height, c_float) * cell_size * 0.5

        ! Large bounds must not expand the neighborhood scan for every cell.
        ! Keep colliders whose radius fits within half a cell in the grid;
        ! check larger colliders against all bodies separately. Thus one
        ! planet/building-sized collider cannot turn the normal broad phase
        ! into a scan of almost the entire world grid.
        large_radius_cutoff = 0.5_c_float * cell_size
        large_count = 0
        do i = 1, n
            select case (bodies(i)%shape_type)
            case (1) ! OBB enclosing sphere
                radius = maxval(abs(bodies(i)%half_extents))
                if (radius > 0.0_c_float) then
                    radius = radius * sqrt(sum((bodies(i)%half_extents / radius)**2))
                end if
            case (2) ! Capsule half-length plus cap radius
                radius = abs(bodies(i)%half_extents(1)) + abs(bodies(i)%radius)
            case default ! Sphere
                radius = abs(bodies(i)%radius)
            end select
            body_radius(i) = radius
            call shape_aabb(bodies(i), body_min(:, i), body_max(:, i))
            if (radius > large_radius_cutoff) then
                large_count = large_count + 1
                large_body_list(large_count) = i - 1
            end if
        end do
        ! Sweep large bodies along X for the large-large pass. Without this,
        ! even spatially separated oversized colliders cost O(L^2) each frame.
        call sort_large_by_min_x(large_body_list, large_count, body_min)
        ! Two grid colliders have a radius sum <= cell_size; overlap can only
        ! occur in the same or immediately adjacent X/Z cells.
        neighbor_span = 1

        ! Сброс счётчиков ячеек
        do y = 1, grid_height
            do x = 1, grid_width
                cell_starts(x, y) = 0
                cell_counts(x, y) = 0
            end do
        end do

        ! Проход 1: Подсчёт объектов в каждой ячейке
        do i = 1, n
            if (body_radius(i) > large_radius_cutoff) cycle
            pos_x = bodies(i)%position(1) + half_world_x
            pos_z = bodies(i)%position(3) + half_world_z
            if (pos_x <= 0.0_c_float) then
                x = 1
            else if (pos_x >= real(grid_width, c_float) * cell_size) then
                x = grid_width
            else
                x = floor(pos_x / cell_size) + 1
            end if
            if (pos_z <= 0.0_c_float) then
                y = 1
            else if (pos_z >= real(grid_height, c_float) * cell_size) then
                y = grid_height
            else
                y = floor(pos_z / cell_size) + 1
            end if
            cell_counts(x, y) = cell_counts(x, y) + 1
        end do

        ! Проход 2: Префиксные суммы для индексов
        idx = 0
        occupied_count = 0
        do y = 1, grid_height
            do x = 1, grid_width
                cell_starts(x, y) = idx
                if (cell_counts(x, y) > 0) then
                    occupied_count = occupied_count + 1
                    occupied_cells(occupied_count) = x + (y - 1) * grid_width
                end if
                idx = idx + cell_counts(x, y)
            end do
        end do

        ! Переводим префиксные суммы из 0-based в 1-based (индексация
        ! Fortran-массивов) — это ОКОНЧАТЕЛЬНЫЕ значения cell_starts,
        ! дальше они не меняются нигде, включая проход 3.
        do y = 1, grid_height
            do x = 1, grid_width
                cell_starts(x, y) = cell_starts(x, y) + 1
            end do
        end do

        ! Курсор заполнения стартует с тех же позиций, что и cell_starts,
        ! но именно fill_cursor двигается вперёд по мере вставки тел —
        ! cell_starts остаётся неизменным и корректным для прохода 4.
        fill_cursor = cell_starts

        ! Проход 3: Заполнение ячеек объектами — ТЕПЕРЬ В body_list, А НЕ
        ! В cell_pairs.
        do i = 1, n
            if (body_radius(i) > large_radius_cutoff) cycle
            pos_x = bodies(i)%position(1) + half_world_x
            pos_z = bodies(i)%position(3) + half_world_z
            if (pos_x <= 0.0_c_float) then
                x = 1
            else if (pos_x >= real(grid_width, c_float) * cell_size) then
                x = grid_width
            else
                x = floor(pos_x / cell_size) + 1
            end if
            if (pos_z <= 0.0_c_float) then
                y = 1
            else if (pos_z >= real(grid_height, c_float) * cell_size) then
                y = grid_height
            else
                y = floor(pos_z / cell_size) + 1
            end if
            body_list(fill_cursor(x, y)) = i - 1
            fill_cursor(x, y) = fill_cursor(x, y) + 1
        end do

        ! Sort crowded cells by their lower X bound. Dense cells then need
        ! compare only the overlapping intervals instead of every pair.
        do y = 1, grid_height
            do x = 1, grid_width
                start = cell_starts(x, y)
                count = cell_counts(x, y)
                if (count > 1) call sort_large_by_min_x(body_list(start:start+count-1), count, body_min)
            end do
        end do

        ! Проход 4: поиск в пределах диапазона, заданного максимальным
        ! радиусом формы. Читаем ИЗ
        ! body_list, пишем В cell_pairs — теперь это два разных массива,
        ! и запись жёстко ограничена max_pairs, чтобы никогда не выйти за
        ! пределы буфера, выделенного вызывающей стороной.
        !
        ! ДОБАВЛЕНО (оптимизация — жалоба пользователя на лаги/просадки
        ! FPS ПОСЛЕ того, как физика заработала): раньше пара тел
        ! "статика-статика" (например две соседние опорные сферы пола из
        ! плотного ряда в main.rs — 116 штук с нахлёстом) исправно
        ! попадала в cell_pairs здесь, потом Rust-обёртка (см. `update()`
        ! в lib.rs) отдельно пропускала такие пары ПЕРЕД narrow phase —
        ! но сам broad phase всё равно тратил циклы на запись пары в
        ! буфер, а Rust — на итерацию по ней и проверку `is_static` уже
        ! ПОСЛЕ того, как пара была найдена и скопирована через FFI.
        ! Пропускаем пару здесь же, на месте её обнаружения — раньше и
        ! дешевле, чем в Rust, и сокращает сам `cell_pairs`/`raw_pairs`
        ! (значит меньше данных пересекает границу FFI и меньше итераций
        ! в Rust-цикле `update()`).
        idx = 1
        pair_count = 0

        do y = 1, grid_height
            do x = 1, grid_width
                start = cell_starts(x, y)
                count = cell_counts(x, y)

                do i = start, start + count - 1
                    do j = i + 1, start + count - 1
                        if (body_min(1, body_list(j)+1) > body_max(1, body_list(i)+1)) exit
                        if (bodies(body_list(i)+1)%is_static == 1 .and. &
                                bodies(body_list(j)+1)%is_static == 1) cycle
                        if (.not. aabb_overlap(body_min(:, body_list(i)+1), &
                                body_max(:, body_list(i)+1), body_min(:, body_list(j)+1), &
                                body_max(:, body_list(j)+1))) cycle
                        pair_count = pair_count + 1
                        if (pair_count <= max_pairs) then
                            cell_pairs(idx) = body_list(i)
                            cell_pairs(idx + 1) = body_list(j)
                            idx = idx + 2
                        end if
                    end do
                end do

                do cy = max(1, y-neighbor_span), min(grid_height, y+neighbor_span)
                    do cx = max(1, x-neighbor_span), min(grid_width, x+neighbor_span)
                        ! Same-cell pairs were handled above. Cell ordering
                        ! ensures every cross-cell pair is visited exactly once.
                        if (cy < y .or. (cy == y .and. cx <= x)) cycle
                        start = cell_starts(cx, cy)
                        count = cell_counts(cx, cy)
                        do i = cell_starts(x, y), cell_starts(x, y) + cell_counts(x, y) - 1
                            do j = start, start + count - 1
                                if (body_min(1, body_list(j)+1) > body_max(1, body_list(i)+1)) exit
                                if (body_max(1, body_list(j)+1) < body_min(1, body_list(i)+1)) cycle
                                if (bodies(body_list(i)+1)%is_static == 1 .and. &
                                        bodies(body_list(j)+1)%is_static == 1) cycle
                                if (.not. aabb_overlap(body_min(:, body_list(i)+1), &
                                        body_max(:, body_list(i)+1), body_min(:, body_list(j)+1), &
                                        body_max(:, body_list(j)+1))) cycle
                                pair_count = pair_count + 1
                                if (pair_count <= max_pairs) then
                                    cell_pairs(idx) = body_list(i)
                                    cell_pairs(idx + 1) = body_list(j)
                                    idx = idx + 2
                                end if
                            end do
                        end do
                    end do
                end do
            end do
        end do

        ! Large colliders are omitted from the uniform grid so their radius
        ! cannot increase work for every ordinary body. Query only the grid
        ! cells covered by each large collider's X/Z bounds for large-small
        ! pairs, then sweep overlapping X intervals for large-large pairs. This keeps small-body work
        ! independent of the largest shape and avoids a full small-body scan
        ! for every large object.
        do i = 1, large_count
            body_i = large_body_list(i)
            pos_x = bodies(body_i + 1)%position(1) + half_world_x
            pos_z = bodies(body_i + 1)%position(3) + half_world_z
            if (pos_x <= 0.0_c_float) then
                large_x = 1
            else if (pos_x >= real(grid_width, c_float) * cell_size) then
                large_x = grid_width
            else
                large_x = floor(pos_x / cell_size) + 1
            end if
            if (pos_z <= 0.0_c_float) then
                large_y = 1
            else if (pos_z >= real(grid_height, c_float) * cell_size) then
                large_y = grid_height
            else
                large_y = floor(pos_z / cell_size) + 1
            end if
            if (max(abs(body_min(1, body_i + 1) - bodies(body_i + 1)%position(1)), &
                    abs(body_max(1, body_i + 1) - bodies(body_i + 1)%position(1))) + large_radius_cutoff >= &
                    real(grid_width, c_float) * cell_size) then
                large_span_x = grid_width
            else
                large_span_x = max(1, ceiling(&
                        (max(abs(body_min(1, body_i + 1) - bodies(body_i + 1)%position(1)), &
                        abs(body_max(1, body_i + 1) - bodies(body_i + 1)%position(1))) + &
                        large_radius_cutoff) / cell_size))
            end if
            if (max(abs(body_min(3, body_i + 1) - bodies(body_i + 1)%position(3)), &
                    abs(body_max(3, body_i + 1) - bodies(body_i + 1)%position(3))) + large_radius_cutoff >= &
                    real(grid_height, c_float) * cell_size) then
                large_span_y = grid_height
            else
                large_span_y = max(1, ceiling(&
                        (max(abs(body_min(3, body_i + 1) - bodies(body_i + 1)%position(3)), &
                        abs(body_max(3, body_i + 1) - bodies(body_i + 1)%position(3))) + &
                        large_radius_cutoff) / cell_size))
            end if

            query_x_min = max(1, large_x - large_span_x)
            query_x_max = min(grid_width, large_x + large_span_x)
            query_y_min = max(1, large_y - large_span_y)
            query_y_max = min(grid_height, large_y + large_span_y)
            query_area = int(query_x_max - query_x_min + 1, c_int64_t) * &
                    int(query_y_max - query_y_min + 1, c_int64_t)

            ! For a very large collider, its rectangular X/Z footprint may
            ! contain far more empty cells than there are occupied cells in
            ! the world. In that case filter the compact occupied-cell list;
            ! otherwise keep the cheaper direct rectangle walk.
            query_count = 0
            if (query_area > int(occupied_count, c_int64_t)) then
                do cell_iter = 1, occupied_count
                    query_cell = occupied_cells(cell_iter)
                    query_x = mod(query_cell - 1, grid_width) + 1
                    query_y = (query_cell - 1) / grid_width + 1
                    if (query_x < query_x_min .or. query_x > query_x_max .or. &
                            query_y < query_y_min .or. query_y > query_y_max) cycle
                    query_count = query_count + 1
                    query_cells(query_count) = query_cell
                end do
            else
                do cy = query_y_min, query_y_max
                    do cx = query_x_min, query_x_max
                        if (cell_counts(cx, cy) <= 0) cycle
                        query_count = query_count + 1
                        query_cells(query_count) = cx + (cy - 1) * grid_width
                    end do
                end do
            end if

            do cell_iter = 1, query_count
                query_cell = query_cells(cell_iter)
                cx = mod(query_cell - 1, grid_width) + 1
                cy = (query_cell - 1) / grid_width + 1
                start = cell_starts(cx, cy)
                count = cell_counts(cx, cy)
                do j = start, start + count - 1
                    small_body = body_list(j)
                    if (body_min(1, small_body + 1) > body_max(1, body_i + 1)) exit
                    if (body_max(1, small_body + 1) < body_min(1, body_i + 1)) cycle
                    if (bodies(body_i + 1)%is_static == 1 .and. &
                            bodies(small_body + 1)%is_static == 1) cycle
                    if (.not. aabb_overlap(body_min(:, body_i + 1), body_max(:, body_i + 1), &
                            body_min(:, small_body + 1), body_max(:, small_body + 1))) cycle
                    pair_count = pair_count + 1
                    if (pair_count <= max_pairs) then
                        cell_pairs(idx) = body_i
                        cell_pairs(idx + 1) = small_body
                        idx = idx + 2
                    end if
                end do
            end do

            do j = i + 1, large_count
                body_j = large_body_list(j)
                if (body_min(1, body_j + 1) > body_max(1, body_i + 1)) exit
                if (bodies(body_i + 1)%is_static == 1 .and. &
                        bodies(body_j + 1)%is_static == 1) cycle
                if (.not. aabb_overlap(body_min(:, body_i + 1), body_max(:, body_i + 1), &
                        body_min(:, body_j + 1), body_max(:, body_j + 1))) cycle
                pair_count = pair_count + 1
                if (pair_count <= max_pairs) then
                    cell_pairs(idx) = body_i
                    cell_pairs(idx + 1) = body_j
                    idx = idx + 2
                end if
            end do
        end do

        deallocate(body_list)
        deallocate(body_radius)
        deallocate(body_min)
        deallocate(body_max)
        deallocate(large_body_list)
        deallocate(occupied_cells)
        deallocate(query_cells)
        deallocate(fill_cursor)
        ! ПРИМЕЧАНИЕ: если pair_count > max_pairs на выходе — значит,
        ! реальных пар оказалось больше, чем вместил буфер, и часть из
        ! них НЕ записана (но pair_count честно отражает истинное
        ! количество). Rust-обёртка (find_pairs_grid) обязана это
        ! проверить и, если нужно, перевызвать с бо́льшим буфером — см.
        ! комментарий в ffi/mod.rs.
    end subroutine broad_phase_grid

    pure subroutine shape_aabb(body, bounds_min, bounds_max)
        type(rigid_body_c), intent(in) :: body
        real(c_float), intent(out) :: bounds_min(3), bounds_max(3)
        real(c_float) :: axes(3, 3), extent(3), q(4)
        integer :: axis

        q = body%orientation
        if (sum(q*q) <= 1.0e-12_c_float) q = [0.0_c_float, 0.0_c_float, 0.0_c_float, 1.0_c_float]
        axes(:, 1) = rotate_vec_by_quat([1.0_c_float, 0.0_c_float, 0.0_c_float], q)
        axes(:, 2) = rotate_vec_by_quat([0.0_c_float, 1.0_c_float, 0.0_c_float], q)
        axes(:, 3) = rotate_vec_by_quat([0.0_c_float, 0.0_c_float, 1.0_c_float], q)

        select case (body%shape_type)
        case (1) ! Oriented box: projected half extents on each world axis.
            extent = 0.0_c_float
            do axis = 1, 3
                extent = extent + abs(axes(:, axis)) * abs(body%half_extents(axis))
            end do
        case (2) ! Capsule: rotated center segment expanded by its spherical radius.
            extent = abs(axes(:, 2)) * abs(body%half_extents(1)) + abs(body%radius)
        case default ! Sphere.
            extent = abs(body%radius)
        end select

        bounds_min = body%position - extent
        bounds_max = body%position + extent
    end subroutine shape_aabb

    pure logical function aabb_overlap(min_a, max_a, min_b, max_b)
        real(c_float), intent(in) :: min_a(3), max_a(3), min_b(3), max_b(3)
        aabb_overlap = all(max_a >= min_b) .and. all(max_b >= min_a)
    end function aabb_overlap

    subroutine sort_large_by_min_x(order, count, bounds_min)
        integer, intent(inout) :: order(:)
        integer, intent(in) :: count
        real(c_float), intent(in) :: bounds_min(:, :)
        integer :: start, finish, temp

        if (count < 2) return
        do start = count / 2, 1, -1
            call sift_large_heap(order, start, count, bounds_min)
        end do
        do finish = count, 2, -1
            temp = order(1)
            order(1) = order(finish)
            order(finish) = temp
            call sift_large_heap(order, 1, finish - 1, bounds_min)
        end do
    end subroutine sort_large_by_min_x

    subroutine sift_large_heap(order, root_start, heap_size, bounds_min)
        integer, intent(inout) :: order(:)
        integer, intent(in) :: root_start, heap_size
        real(c_float), intent(in) :: bounds_min(:, :)
        integer :: root, child, temp

        root = root_start
        do while (2 * root <= heap_size)
            child = 2 * root
            if (child < heap_size) then
                if (bounds_min(1, order(child) + 1) < bounds_min(1, order(child + 1) + 1)) &
                    child = child + 1
            end if
            if (bounds_min(1, order(root) + 1) >= bounds_min(1, order(child) + 1)) exit
            temp = order(root)
            order(root) = order(child)
            order(child) = temp
            root = child
        end do
    end subroutine sift_large_heap

    ! ===================================================================
    ! ОПТИМИЗИРОВАННЫЙ SAP С АКТИВНЫМ СПИСКОМ
    ! ===================================================================
    subroutine broad_phase_sap_optimized(bodies, n, active_indices, active_count, &
            pairs, pair_count) &
            bind(c, name="broad_phase_sap_optimized")
        use, intrinsic :: iso_c_binding
        implicit none
        type(rigid_body_c), intent(in) :: bodies(n)
        integer(c_int), intent(in), value :: n
        integer(c_int), intent(in) :: active_indices(*)
        integer(c_int), intent(in), value :: active_count
        integer(c_int), intent(out) :: pairs(*)
        integer(c_int), intent(out) :: pair_count

        integer :: i, j, idx_i, idx_j
        real(c_float) :: min1(3), max1(3), min2(3), max2(3)
        real(c_float) :: radius
        radius = 0.6

        pair_count = 0

        do i = 1, active_count
            idx_i = active_indices(i)
            if (bodies(idx_i+1)%is_asleep == 1) cycle

            min1 = bodies(idx_i+1)%position - radius
            max1 = bodies(idx_i+1)%position + radius

            do j = i+1, active_count
                idx_j = active_indices(j)
                if (bodies(idx_j+1)%is_asleep == 1) cycle

                min2 = bodies(idx_j+1)%position - radius
                max2 = bodies(idx_j+1)%position + radius

                if (aabb_intersect(min1, max1, min2, max2)) then
                    pair_count = pair_count + 1
                    pairs(2*pair_count - 1) = idx_i
                    pairs(2*pair_count) = idx_j
                end if
            end do
        end do
    end subroutine broad_phase_sap_optimized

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
end module broad_phase_mod
