//! Основной движок Alkash3D

mod scripting_python;
pub use scripting_python::PythonScriptRuntime;

mod scripting;
pub use scripting::{pack_entity_id, ScriptHandle};
mod combustion;
pub use combustion::{
    calculate_combustion_cycle, calculate_engine_cylinder_cycle,
    calculate_equilibrium_combustion_cycle, CombustionCycleInput,
    calculate_engine_exhaust_flow_with_kinetics, CombustionCycleOutput,
    CombustionEquilibriumConditions, CombustionKineticsConditions, EngineCycleParameters,
    EngineCycleSample, EngineExhaustFlow, ElementalFuelFormula, ExhaustGasMoles, ExhaustParcel,
    ExhaustSpecies,
    ExhaustDepositionPlane, ExhaustInventory, ExhaustPlumeEnvironment, ExhaustStore, FuelOxideRule,
    calculate_engine_exhaust_flow,
};
mod periodic_table;
pub use periodic_table::{
    element_by_atomic_number, element_by_symbol, ElementalComposition, PeriodicElement,
    PERIODIC_TABLE,
};

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга — разбивка монолита
// `engine/mod.rs` на подсистемы): геометрические примитивы (Vertex/Mesh/
// MeshInstance), не зависящие от `AlkashEngine` — см. engine/mesh.rs.
mod mesh;
pub use self::Medium as ParticipatingMedium;
pub use gi::GiVolume;
pub use light_profile::{spot_params_y, LightProfile};
pub use mesh::{Mesh, MeshInstance, Vertex}; // имя для игр (Medium в движке)

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): цикл дня/ночи — см.
// engine/day_night.rs. `ManagedLight` нужен здесь как тип поля
// `AlkashEngine::managed_lights` ниже, поэтому он `pub(super)` в
// day_night.rs, а не полностью приватный.
mod day_night;
use day_night::ManagedLight;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): API добавления мешей и
// спавна ECS-сущностей — см. engine/mesh_api.rs.
mod mesh_api;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): мост к плагинам физики
// (Inertial)/света (FirstFires) и встроенному звуку — см.
// engine/physics_bridge.rs.
mod physics_bridge;
mod thermal;
pub use thermal::{
    nasa9_gas_log_equilibrium_kp, nasa9_gas_reaction,
    nasa9_gas_reaction_heat, nasa9_gas_reaction_heat_at_temperature,
    nasa9_gas_reverse_rate_coefficient, step_nasa9_reversible_gas_network,
    step_nasa9_reversible_gas_network_with_third_body_efficiencies,
    step_nasa9_reversible_gas_network_with_lindemann_falloff,
    step_nasa9_reversible_gas_network_with_rate_models,
    ranz_marshall_sphere_mass_transfer, RadiativeThermalLink, ReactiveCellLink,
    SphericalMassTransferEstimate, ThermalAblationEvent,
    NASA9_GAS_STANDARD_PRESSURE_PA,
    STANDARD_DRY_AIR_OXYGEN_MASS_FRACTION,
};
pub use thermal::{
    Nasa9Gas, Nasa9LindemannFalloff, Nasa9ReactionRateModel, Nasa9Thermo,
    Nasa9SriParameters, Nasa9TroeParameters, ReactiveHeatCell, ThermalBody,
    SphericalGasFilmModel,
    STANDARD_DRY_AIR_ARGON_TO_OXYGEN_MASS_RATIO,
    STANDARD_DRY_AIR_NITROGEN_TO_OXYGEN_MASS_RATIO,
};

// ДОБАВЛЕНО (разборка машины/двигателя/коробки на детали): спавн
// `.alasm`-сборок (граф деталей + joints поверх `physics_bridge`) в
// реальные физические тела/joints/ECS-сущности — см. engine/assembly.rs.
mod assembly;
pub use assembly::{AssemblyHandle, AssemblyPart};

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): загрузка .altex-геометрии/
// текстур в GPU-ресурсы, материальный SRV-хип — см. engine/asset_loading.rs.
mod asset_loading;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): стриминг открытого мира
// (рантайм-состояние чанков, параллельная фоновая загрузка через
// EngineScheduler, загрузка/выгрузка мира) — см. engine/world_streaming.rs.
// `WorldStreamingState` нужен здесь как тип поля `AlkashEngine::world`,
// поэтому реэкспортирован.
mod world_streaming;
pub use world_streaming::WorldStreamingState;
use world_streaming::{AltexParseCache, ChunkLoadResult};

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): окно Win32/WNDPROC/resize/
// fullscreen — см. engine/window.rs.
mod window;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): основной 3D draw pass —
// шейдеры/root signature/PSO — см. engine/pipeline_main.rs.
mod pipeline_main;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): пост-обработка HDR-кадра
// (tonemap + bloom) — см. engine/pipeline_post.rs.
mod pipeline_post;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): cascaded shadow maps —
// см. engine/pipeline_shadow.rs.
mod pipeline_shadow;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): occlusion culling на
// второй видеокарте — см. engine/pipeline_occluder.rs.
mod pipeline_occluder;
use pipeline_occluder::{SecondaryBuffer, SecondaryDepthTarget};

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): volumetric god-rays —
// см. engine/pipeline_volumetric.rs.
mod pipeline_volumetric;

// ДОБАВЛЕНО (максимальная графика — SSAO): контактные тени, см.
// engine/pipeline_ssao.rs.
mod pipeline_ssao;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга): главный проход рендера
// кадра (`render_frame`) + рост GPU-буферов по требованию — см.
// engine/render_frame.rs.
mod render_frame;
// ДОБАВЛЕНО (замер производительности): время проходов на GPU, см. gpu_timer.rs
mod gpu_timer;
// ДОБАВЛЕНО (снимок кадра в PNG, ALKASH3D_SHOT): см. engine/screenshot.rs
mod screenshot;
// ДОБАВЛЕНО (кэш теней фонарей без полного копирования): см. engine/shadow_restore.rs
mod shadow_restore;
// ДОБАВЛЕНО (forward-декали): см. engine/decals.rs
mod decals;
pub use decals::Decal;
// ДОБАВЛЕНО (непрямой свет лучами, DDGI): сетка проб, см. engine/gi.rs.
mod gi;
mod light_profile;
// модели glTF: загрузка в меши и текстуры
mod gltf_load;
pub use gltf_load::GltfModel;
// ДОБАВЛЕНО (временное сглаживание): см. engine/taa.rs.
mod taa;
// ДОБАВЛЕНО (замер экспозиции по кадру): см. engine/metering.rs.
mod local_exposure;
mod metering;

// ВЫНЕСЕНО (Фаза 1 архитектурного рефакторинга, финальный шаг): жизненный
// цикл движка (new/init/update/shutdown/Drop) — см. engine/lifecycle.rs.
mod lifecycle;

// Проверка, что все HLSL-файлы из engine/shaders/ компилируются (CPU-only,
// через D3DCompile, без создания устройства) — `cargo test shader`.
#[cfg(test)]
mod shader_tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use windows::core::*;
use windows::Win32::Foundation::RECT;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_UINT, DXGI_FORMAT_UNKNOWN};
use windows::Win32::Graphics::Dxgi::{DXGI_PRESENT, DXGI_SWAP_CHAIN_FLAG};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, UpdateWindow, COLOR_WINDOW, HBRUSH, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleA;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::camera::Camera;
use crate::constant_buffer::TransformConstants;
use crate::input::InputState;
use crate::math::{identity, rotation_x, rotation_y, rotation_z, scaling, translation, Mat4, Vec3};
use crate::plugin::{
    GPULight, LightConfig, LightGridCell, LightGridEntry, LightGridParams, LightPlugin,
    PhysicsBody, PhysicsConfig, PhysicsContact, PhysicsPlugin, PhysicsStats,
};
use crate::pso::PipelineState;
use crate::shader::ShaderBlob;
use crate::*;

static NEXT_FENCE_VALUE: AtomicU64 = AtomicU64::new(1);

fn wait_for_fence(
    fence: &ID3D12Fence,
    target: u64,
    timeout: std::time::Duration,
) -> std::result::Result<(), String> {
    if target == 0 {
        return Ok(());
    }
    let start = std::time::Instant::now();
    loop {
        let completed = unsafe { fence.GetCompletedValue() };
        if completed >= target {
            return Ok(());
        }
        if let Some(reason) = crate::device_removed_reason() {
            return Err(format!(
                "device removed while waiting for fence (target={}, completed={}): {}",
                target, completed, reason
            ));
        }
        if start.elapsed() > timeout {
            return Err(format!(
                "timeout waiting for fence (target={}, completed={}, waited={:?})",
                target,
                completed,
                start.elapsed()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// ДОБАВЛЕНО (диагностика — жалоба "ФПС скачет, пока камера стоит на
/// месте" ПОСЛЕ фиксов стриминга/hot-reload/culling/физики): разбивка
/// времени `AlkashEngine::update()` по под-фазам — каждое поле хранит
/// ХУДШИЙ случай этой конкретной под-фазы за текущее 1-секундное окно
/// измерения (тот же принцип, что уже `max_update_ms`/`max_render_ms` в
/// bin/main.rs, но детальнее). `[PHYS-STATS]` уже показал, что сам
/// физический солвер спокоен во время спайков — то есть общий
/// `physics_ms` здесь тоже должен остаться низким, а виновная под-фаза
/// (скрипты/день-ночь/стриминг/каллинг света/аудио) станет видна прямым
/// сравнением чисел в логе, без дальнейших догадок по коду.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdateBreakdownMs {
    pub exhaust_ms: f32,
    pub exhaust_plume_ms: f32,
    pub exhaust_integrated_parcels: usize,
    pub exhaust_retire_ms: f32,
    pub exhaust_retired_parcels: usize,
    pub exhaust_background_ms: f32,
    pub thermal_ms: f32,
    pub physics_ms: f32,
    pub sync_physics_ms: f32,
    pub combustion_ms: f32,
    pub native_scripts_ms: f32,
    pub python_scripts_ms: f32,
    pub day_night_ms: f32,
    pub world_streaming_ms: f32,
    pub chunk_io_ms: f32,
    pub light_cull_ms: f32,
    pub audio_ms: f32,
}

/// ДОБАВЛЕНО (задача #39 плана — модель машины): хендл на все сущности,
/// созданные `AlkashEngine::spawn_physics_car` — физическое тело кузова
/// (`body_id`, для будущих задач #41/#42: приложение сил подвески/
/// управления через `PhysicsAPI`) и ECS-сущности кузова/4 колёс (для
/// прямого чтения/правки `Transform`, если понадобится, например,
/// визуально прокручивать колёса отдельно от кузова — сама физика колёс
/// пока не отдельные rigid body, см. подробный комментарий у
/// `spawn_physics_car`).
#[derive(Debug, Clone, Copy)]
pub struct CarHandle {
    pub body_id: i32,
    pub chassis_entity: crate::scene::EntityId,
    /// Порядок: [перед-лево, перед-право, зад-лево, зад-право] — тот же,
    /// что и в `wheel_local_positions` внутри `spawn_physics_car`.
    pub wheel_entities: [crate::scene::EntityId; 4],
    /// ДОБАВЛЕНО (реальная физика машины — подвеска): позиции точек
    /// крепления колёс в ЛОКАЛЬНЫХ осях кузова (те же значения, что уже
    /// вычислялись внутри `spawn_physics_car` для расстановки визуальных
    /// колёс-детей) — вызывающий игровой код (подвеска, см. main_car.rs)
    /// поворачивает их текущей ориентацией тела `get_body(body_id)` для
    /// raycast'а вниз в мировых координатах на каждом кадре, вместо того
    /// чтобы дублировать формулу расчёта позиций колёс во второй раз.
    pub wheel_local_positions: [[f32; 3]; 4],
    pub wheel_radius: f32,
}

/// ДОБАВЛЕНО (максимальная графика — LOD для мешей): группа уровней
/// детализации ОДНОГО логического объекта — `mesh_indices[i]` действует,
/// пока расстояние камера-объект не превышает `distances[i]` (оба массива
/// параллельны, одинаковой длины, `distances` по возрастанию — см.
/// `add_lod_group`/`resolve`). Уровни (сама геометрия LOD1/LOD2 —
/// упрощённые меши) генерируются ЗАРАНЕЕ (оффлайн или процедурно при
/// старте) вызывающим кодом — этот движок сам не делает runtime-упрощение
/// геометрии, только выбирает, какой ИЗ УЖЕ СОЗДАННЫХ мешей нарисовать в
/// этом кадре.
pub struct LodGroup {
    mesh_indices: Vec<usize>,
    distances: Vec<f32>,
}

impl LodGroup {
    /// Индекс меша для данного расстояния, либо `None`, если расстояние
    /// превышает ПОСЛЕДНИЙ (самый большой) порог — вызывающая сторона в
    /// этом случае объект не рисует вовсе (см. `resolve_lod_mesh_index` в
    /// render_frame.rs), тот же принцип, что "дальше — LOD2 или culling
    /// совсем" из плана: передать `f32::MAX` последним порогом, если
    /// такое полное отсечение по расстоянию не нужно.
    fn resolve(&self, distance: f32) -> Option<usize> {
        for (i, &max_dist) in self.distances.iter().enumerate() {
            if distance <= max_dist {
                return Some(self.mesh_indices[i]);
            }
        }
        None
    }
}

impl AlkashEngine {
    /// ДОБАВЛЕНО (TAA): забыть накопленные кадры — после телепорта камеры
    /// или смены сцены, иначе первые кадры покажут «призрак» старого вида.
    pub fn scene_luminance(&self) -> Option<f32> {
        self.metering_state.as_ref().and_then(|m| m.last)
    }

    pub fn reset_taa(&mut self) {
        for t in self.taa_state.iter_mut().flatten() {
            t.reset();
        }
    }

    /// Select an independent temporal-AA history for a render view. 0 is the
    /// desktop/mono camera; OpenXR uses 1 and 2 for its left and right eyes.
    pub fn set_taa_view_index(&mut self, index: usize) {
        self.taa_view_index = index.min(2);
    }
}

/// ДОБАВЛЕНО (рассеяние света фонарей в среде): объём (AABB), где воздух
/// мутный — снегопад, морось, дым. Свет точечных и прожекторных
/// фонарей рассеивается в нём (однократно, аналитически по лучу), всё
/// за средой ослабляется. Тени в воздухе не учитываются (приближение).
#[derive(Clone, Copy, Debug, Default)]
pub struct Medium {
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Коэффициент рассеяния, 1/м (ослабление берётся равным ему).
    /// Снегопад ~0.02–0.05, туман 0.05–0.3, чистый воздух ~1e-4.
    pub scattering: f32,
    /// Хеньи–Гринстейн g: 0 — во все стороны, 0.6–0.8 — снег/капли вперёд.
    pub anisotropy: f32,
}

impl AlkashEngine {
    /// ДОБАВЛЕНО (кривая силы света): задать кривую номер `id` (1..=4).
    /// Прожектор выбирает её через `params[1] = spot_params_y(id, радиус)`.
    /// Сила света прожектора — в максимуме кривой.
    pub fn set_light_profile(&mut self, id: u32, profile: &LightProfile) -> bool {
        if id == 0 || id as usize > light_profile::MAX_PROFILES {
            return false;
        }
        light_profile::write_profile(&mut self.light_profiles, id as usize, profile);
        true
    }
}

/// ДОБАВЛЕНО (лучи от ламп): один луч через источник. Идёт вместе с bloom и
/// умножается на его интенсивность.
#[derive(Clone, Copy, Debug, Default)]
pub struct LensStreak {
    /// Доля света источника, ушедшая в луч. 0 — луча нет.
    pub strength: f32,
    /// Наклон к горизонту на экране, радианы: положительный — вправо вверх.
    pub angle: f32,
    /// Длина в каждую сторону от источника, доля ширины кадра.
    pub length: f32,
    /// Луч появляется у источников дальше `from_dist` метров и в полную силу
    /// идёт дальше `to_dist`. Расстояние известно только у `Mesh::glow`;
    /// `to_dist` = 0 — луч у всего яркого, без учёта расстояния.
    pub from_dist: f32,
    pub to_dist: f32,
    /// Усиление луча у дальних источников: (расстояние / 10 м) ^ это, ближе
    /// 10 м — без усиления. 0 — выключено. Расстояние — только у `Mesh::glow`.
    pub far_gain: f32,
}

/// ДОБАВЛЕНО (камера): то, что делает с кадром настоящая камера. По
/// умолчанию всё выключено — кадр как раньше.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lens {
    /// Естественное виньетирование объектива (cos^4 угла от оси).
    pub vignetting: bool,
    /// Дробовой шум сенсора: дисперсия = сигнал * экспозиция * это.
    /// 0 — без шума; ~0.002 — заметен только в темноте.
    pub sensor_noise: f32,
    /// Точный тонмаппинг ACES (RRT+ODT, фит Хилла, как в UE4) вместо
    /// короткой формулы Нарковича.
    pub aces_full: bool,
    /// Сумеречное зрение (эффект Пуркинье): кд/м² на единицу яркости
    /// кадра — в темноте цвет уходит в палочковое зрение. 0 — выключено.
    pub vision_cd_per_unit: f32,
    /// Бочкообразная дисторсия объектива: k в r' = r(1 + k r²), углы кадра
    /// остаются на месте. 0 — выключено; ~0.03–0.06 — как у широкоугольника.
    pub distortion: f32,
    /// Поперечная хроматическая аберрация: доля радиуса, на которую красный
    /// и синий расходятся к краю кадра. 0 — выключено; ~0.002 — заметно в углах.
    pub chromatic_aberration: f32,
    /// Локальная экспозиция (как local exposure в UE5): яркость каждого
    /// места кадра подтягивается к средней — тёмные углы светлее, пересвет у
    /// ламп мягче, мелкие детали не трогаются. Степень сжатия 0..1: 0 —
    /// выключено, ~0.3–0.5 — как видит глаз.
    pub local_exposure: f32,
    /// ДОБАВЛЕНО (размытие в движении): доля пути пикселя за кадр, которую
    /// «видит» выдержка (0.5 — кинокамера с обтюратором 180°; 0 — выключено).
    /// Движение — камеры (из глубины и матрицы прошлого кадра): в кадре
    /// нет быстрых подвижных тел, а поворот головы — главный признак игры,
    /// когда каждый кадр идеально резкий.
    pub motion_blur: f32,
    /// ДОБАВЛЕНО (лучи от ламп): прямые лучи через яркие источники, как от
    /// царапин на стекле перед объективом.
    pub streaks: [LensStreak; 3],
    /// Предел яркости пикселя на входе bloom: ореол у очень ярких источников
    /// (нить, колба) не разрастается на полкадра. 0 — без предела.
    pub bloom_cap: f32,
}

/// ДОБАВЛЕНО (bloom цепочкой уровней): один уровень ниже half-res.
pub(crate) struct BloomMip {
    pub(crate) texture: crate::render::RenderTexture,
    pub(crate) rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    pub(crate) srv_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// `true` = сейчас PIXEL_SHADER_RESOURCE, `false` = RENDER_TARGET.
    pub(crate) is_srv: bool,
}

pub struct AlkashEngine {
    /// ДОБАВЛЕНО (по прямому запросу пользователя — включение/выключение
    /// SSAO/MSAA/bloom/volumetric/shadows переменной из кода бинарника, а
    /// не хардкодом внутри движка): выставляется через
    /// `AlkashEngine::set_graphics_settings()`, ДО `init()` — сам `init()`
    /// один раз читает эти флаги при построении рендер-пайплайна и
    /// сохраняет их сюда же для справки/логов. Значение по умолчанию
    /// (`GraphicsSettings::default()`) — полное качество, тот же результат,
    /// что был у движка ДО этой правки для любого кода, который эту
    /// функцию не вызывает.
    pub graphics_settings: GraphicsSettings,
    /// Фактическое число сэмплов MSAA основного цветового/depth-таргета —
    /// либо `MSAA_SAMPLES` (если `graphics_settings.msaa == true`), либо
    /// `1` (выключен). Отдельное от `graphics_settings.msaa` (`bool`) поле,
    /// а не пересчёт на лету, потому что читается КАЖДЫЙ кадр в нескольких
    /// разных местах (`render_frame`, `Renderer::new` при ресайзе,
    /// `create_pipeline_state`) — простое число дешевле условного выражения
    /// на каждом из них и не может разойтись с тем, что реально передано в
    /// `Renderer::new`, так как ОБА берутся из этого же поля.
    msaa_samples: u32,

    pub renderer: Option<Renderer>,
    /// Optional acquired OpenXR D3D12 image for the next rendered eye.
    xr_output_target: Option<ID3D12Resource>,
    xr_output_rtv: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
    xr_output_rtv_heap: Option<ID3D12DescriptorHeap>,
    xr_alpha_blend: bool,
    xr_window: bool,
    pub meshes: Vec<Mesh>,
    pub mesh_instances: Vec<MeshInstance>,
    /// ДОБАВЛЕНО (максимальная графика — LOD): ключ — "логический" индекс
    /// меша, тот самый, что игровой код передаёт в `MeshInstance::new`/
    /// `spawn_static_mesh`/т.п. (обычно LOD0, самый детальный уровень) —
    /// НИЧЕГО в существующем игровом коде менять не нужно, чтобы включить
    /// LOD для объекта, достаточно ОДИН раз вызвать `add_lod_group` с тем
    /// же индексом. `render_frame` (см. `resolve_lod_mesh_index`) заменяет
    /// этот индекс на реально отрисовываемый по расстоянию камера-объект,
    /// ДО фрустум-каллинга, для main pass И shadow pass одинаково (чтобы
    /// тень не отставала/не забегала вперёд видимого уровня детализации).
    pub(super) lod_groups: std::collections::HashMap<usize, LodGroup>,
    pub root_signature: Option<ID3D12RootSignature>,
    pub pipeline_state: Option<ID3D12PipelineState>,
    /// ДОБАВЛЕНО (прозрачность): PSO прозрачного прохода, см. `create_pipeline_state`.
    pub transparent_pipeline_state: Option<ID3D12PipelineState>,
    /// ДОБАВЛЕНО (отражения лучами в стекле): прозрачный + запись G-буфера.
    pub glass_pipeline_state: Option<ID3D12PipelineState>,
    /// ДОБАВЛЕНО (предпроход глубины): только глубина / непрозрачное поверх
    /// готовой глубины (LESS_EQUAL без записи), см. PipelineState.
    pub prepass_pipeline_state: Option<ID3D12PipelineState>,
    pub after_prepass_pipeline_state: Option<ID3D12PipelineState>,
    /// Предпроход включён (по умолчанию да; ALKASH3D_PREPASS=0 — выкл, для сравнения).
    pub depth_prepass: bool,
    pub vs: Option<ShaderBlob>,
    pub ps: Option<ShaderBlob>,

    pub camera: Camera,
    pub constant_buffer: Option<Buffer>,
    pub transform_constants: TransformConstants,
    /// ДОБАВЛЕНО: сколько СЛОТОВ трансформаций (на один back buffer)
    /// вмещает текущий `constant_buffer`. Буфер реально в 2 раза больше
    /// (по одному набору слотов на каждый из двух back buffer'ов) — см.
    /// `ensure_constant_buffer_capacity`.
    constant_buffer_capacity: usize,

    pub scheduler: Arc<EngineScheduler>,

    /// ДОБАВЛЕНО (диагностика — жалоба "ФПС скачет, пока камера стоит на
    /// месте"): худшее время каждой под-фазы `update()` за текущее
    /// 1-секундное окно измерения — см. макрос `timed!` внутри `update()`
    /// и `AlkashEngine::take_update_breakdown` (публичный геттер+сброс
    /// для bin/main.rs).
    update_breakdown_ms: UpdateBreakdownMs,

    pub physics: Option<PhysicsPlugin>,
    pub lights: Option<LightPlugin>,
    /// World-owned per-cycle exhaust packets, queued at their tailpipe source
    /// for downstream gas transport and aerosol rendering.
    pub exhaust: ExhaustStore,
    /// Uniform ambient conditions used by the exhaust plume transport step.
    pub exhaust_environment: ExhaustPlumeEnvironment,
    /// Accumulated elapsed time for the lower-rate plume chemistry update.
    exhaust_update_accumulator_s: f32,
    /// Accumulated elapsed time for coarse exhaust-grid transport.
    exhaust_background_accumulator_s: f32,
    pub(super) exhaust_smoke_mesh_index: Option<usize>,
    combustion_engines: Vec<combustion::CombustionEngineRuntime>,
    /// Optional finite-volume gas cell receiving each registered engine's
    /// gas-phase exhaust automatically after a cycle is emitted.
    exhaust_gas_cell_routes: std::collections::HashMap<EntityId, i32>,

    /// ДОБАВЛЕНО (звуковая подсистема — Фаза "Sound" плана): в отличие от
    /// `physics`/`lights`, звук — НЕ внешний plugin DLL (на диске
    /// пользователя нет отдельного готового аудио-плагина, см. подробный
    /// комментарий в начале audio.rs) — `AudioEngine` создаётся напрямую
    /// через системный XAudio2. `None` до вызова `init_audio()`, тот же
    /// принцип "подсистема опциональна, инициализация явная", что и у
    /// physics/lights — приложение (main.rs) решает, нужен ли звук в
    /// конкретном запуске, движок не навязывает его.
    pub audio: Option<AudioEngine>,

    /// ДОБАВЛЕНО (скриптинг, этап 1 — нативные C++/Rust плагины): в
    /// отличие от `physics`/`lights` (singleton — один плагин своего типа
    /// на весь движок), скриптовых DLL может быть загружено НЕСКОЛЬКО
    /// одновременно, и одна и та же DLL может обслуживать несколько
    /// сущностей (см. подробный комментарий в
    /// `plugin/scripting_api.rs`/`plugin/mod.rs::ScriptingPlugin`). Ключ —
    /// путь к DLL, тот же, что использовался при `load_native_script`
    /// (позволяет узнать, уже ли загружена конкретная DLL, не грузя её
    /// повторно).
    pub native_scripts: std::collections::HashMap<String, crate::plugin::ScriptingPlugin>,

    /// Все текущие живые прикрепления скриптов к сущностям — обновляются
    /// КАЖДЫЙ кадр в `update()` (см. `update_native_scripts`). Хранится
    /// отдельно от `native_scripts` (которое хранит САМИ DLL, а не их
    /// прикрепления к конкретным entity) по той же причине, по которой
    /// `physics_links` хранится отдельно от `physics`.
    pub active_scripts: Vec<ScriptHandle>,

    /// Монотонный счётчик кадров для `ScriptContext::frame_number` —
    /// нужен скриптам, которым важно различать "первый кадр после
    /// create_script" от последующих, или делать что-то раз в N кадров
    /// без своего собственного таймера на стороне DLL.
    ///
    /// ИЗМЕНЕНО (рефакторинг — вынос скриптинга в engine/scripting.rs):
    /// `pub(super)` вместо приватного — `update_native_scripts` (теперь в
    /// scripting.rs, отдельном подмодуле) читает и увеличивает это поле;
    /// см. подробное объяснение `pub(super)` у `deps_fallback_path` выше.
    pub(super) script_frame_counter: u64,

    /// ДОБАВЛЕНО (скриптинг, вторая волна — Python как hot-reload): в
    /// отличие от `native_scripts`/`active_scripts` (Native/Lua — общий
    /// DLL-плагинный путь через `ScriptingPlugin`/`ScriptHandle`), Python
    /// работает БЕЗ DLL — каждое прикрепление это просто
    /// `PythonScriptRuntime` (собственный Python-scope + путь к .py-файлу
    /// + mtime для hot-reload), живущий прямо здесь. Ключ — `EntityId`
    /// владельца: в отличие от Native/Lua, где несколько разных сущностей
    /// МОГУТ делить одну DLL, каждой Python-сущности всегда соответствует
    /// РОВНО одно прикрепление (упрощение первой версии — если понадобится
    /// несколько .py-скриптов на одной сущности одновременно, ключ надо
    /// будет расширить до (EntityId, script_slot)).
    pub python_scripts: std::collections::HashMap<crate::scene::EntityId, PythonScriptRuntime>,

    /// ДОБАВЛЕНО (Задача #16 плана — физика и коллизии): связь физического
    /// тела (id, присвоенный плагином Inertial через `add_body`/
    /// `add_sphere_body`) с визуальной ECS-сущностью, чью `Transform`
    /// нужно КАЖДЫЙ кадр обновлять её текущей позицией — см.
    /// `sync_physics_transforms()`, вызывается из `update()` сразу после
    /// `physics.update(dt, gravity)`. Без этой связи физика считалась бы
    /// "в вакууме" (тела падают/сталкиваются внутри плагина), но экран
    /// показывал бы неподвижную геометрию — ровно тот же класс разрыва
    /// между "модель" и "представление", которого не было бы, храни
    /// движок позицию ТОЛЬКО в Transform или ТОЛЬКО в PhysicsBody, но не в
    /// обоих местах сразу. `Vec`, а не `HashMap<i32, EntityId>` — типичное
    /// число физических тел в сцене (десятки-сотни, не миллионы), линейный
    /// проход по нему каждый кадр дешевле, чем поддержка хэш-карты, и
    /// проще для отладки (порядок вставки сохраняется).
    pub physics_links: Vec<(i32, crate::scene::EntityId)>,
    /// Explicitly registered thermal simulations; ordinary scene objects are unaffected.
    pub thermal_bodies: Vec<ThermalBody>,
    /// Optional local cylinder axes for thermal cross-flow, keyed by body id.
    /// Missing entries preserve the legacy isotropic-speed estimate.
    pub(super) thermal_convection_axes_local: std::collections::HashMap<i32, [f32; 3]>,
    /// Reaction cells explicitly coupled to a registered thermal body's temperature.
    pub reactive_heat_cells: Vec<ReactiveHeatCell>,
    /// Optional caller-calibrated kinetics, keyed by the thermal body id.
    pub(super) reactive_cell_kinetic_orders: std::collections::HashMap<i32, Vec<[f32; 8]>>,
    /// Optional well-mixed exhaust masks for atmosphere-fed reactive cells.
    pub(super) reactive_cell_vent_masks: std::collections::HashMap<i32, u8>,
    /// Local ambient air volume flow for open reactive cells, in m³/s.
    pub(super) reactive_cell_air_flows_m3_s: std::collections::HashMap<i32, f32>,
    /// Cached CIE colors for soot-flame blackbody temperatures in 25 K bands.
    pub(super) thermal_flame_color_cache: std::collections::HashMap<i16, [f32; 3]>,
    /// Opt-in temperature-derived color for bodies with FirstFires flame lights.
    pub(super) thermal_flame_spectrum_bodies: std::collections::HashSet<i32>,
    /// Optional effective radiative-environment temperature by thermal body.
    /// Convection continues to use the sampled air temperature.
    pub(super) thermal_radiative_background_k: std::collections::HashMap<i32, f32>,
    /// Final mass/energy outputs for bodies consumed by thermal ablation.
    pub(super) thermal_ablation_events: Vec<ThermalAblationEvent>,
    pub(super) reactive_cell_links: Vec<ReactiveCellLink>,
    pub(super) thermal_radiative_links: Vec<RadiativeThermalLink>,
    pub(super) shared_oxygen_mass: Option<f32>,
    /// Energy queued by external sources for the next thermal update, in joules.
    pub(super) queued_thermal_energy_j: std::collections::HashMap<i32, f64>,

    hwnd: Option<HWND>,
    running: bool,
    /// Desktop FPS-style mouse look currently owns the cursor.  This is
    /// intentionally engine-level so every game can use the same reliable
    /// Win32 capture instead of reimplementing it per executable.
    mouse_look_captured: bool,

    /// ДОБАВЛЕНО (F11 — переключение полноэкранного режима):
    /// `is_fullscreen` — текущее состояние; `saved_window_rect`/
    /// `saved_window_style` — позиция/размер и стиль окна ДО входа в
    /// полноэкранный режим, чтобы корректно восстановить их при выходе
    /// (см. `toggle_fullscreen`).
    is_fullscreen: bool,
    saved_window_rect: Option<RECT>,
    saved_window_style: Option<WINDOW_STYLE>,

    width: u32,
    height: u32,
    clear_color: [f32; 4],

    shutdown_in_progress: bool,

    /// ДОБАВЛЕНО (фикс краша видеодрайвера при смене разрешения окна):
    /// `true` между WM_ENTERSIZEMOVE и WM_EXITSIZEMOVE — то есть пока
    /// пользователь реально держит зажатой мышь на рамке/заголовке окна
    /// (перетаскивание для ресайза ИЛИ перемещения). Windows шлёт WM_SIZE
    /// на КАЖДЫЙ промежуточный кадр перетаскивания рамки (не один раз в
    /// конце) — а `handle_resize()` это тяжёлая операция: ждёт GPU idle,
    /// дропает весь Renderer (RTV/DSV/HDR/SRV-хипы), вызывает
    /// `ResizeBuffers`, пересоздаёт Renderer заново. Без throttling'а это
    /// повторялось бы ДЕСЯТКИ раз в секунду, пока пользователь тянет
    /// границу окна — на слабом железе (10-летний минимум, под который
    /// целится движок) это регулярно превышало таймаут Timeout Detection
    /// & Recovery видеодрайвера (обычно ~2 секунды непрерывной занятости
    /// GPU без Present) и вызывало сброс драйвера/перезагрузку. Пока
    /// `resizing_live == true`, WM_SIZE только запоминает целевой размер в
    /// `pending_resize`, реальный `handle_resize()` откладывается до
    /// WM_EXITSIZEMOVE (окно отпущено) — ОДИН тяжёлый ресайз на весь жест
    /// перетаскивания вместо одного на каждый промежуточный пиксель.
    resizing_live: bool,
    /// Последний размер, полученный через WM_SIZE во время live-resize
    /// (`resizing_live == true`), которому ещё не соответствовал реальный
    /// `handle_resize()` — применяется одним вызовом в WM_EXITSIZEMOVE.
    /// `None`, если во время текущего жеста перетаскивания размер ни разу
    /// не менялся (например, пользователь просто перемещал окно, а не
    /// тянул за рамку) — тогда WM_EXITSIZEMOVE ничего не делает.
    pending_resize: Option<(u32, u32)>,

    frame_fence_values: Vec<u64>,

    /// ДОБАВЛЕНО (фикс DXGI_ERROR_DEVICE_HUNG на первом кадре — см.
    /// `warm_up_pipelines`/`maybe_flush_for_warm_up` в render_frame.rs):
    /// пока `true`, `render_frame()` досрочно закрывает и отправляет на
    /// GPU командный список между "тяжёлыми" проходами (shadow/main),
    /// вместо того чтобы копить их все в одном submission — иначе
    /// суммарная JIT-компиляция ШЕСТИ PSO драйвером при первом
    /// использовании каждого (измерено: ~2.5с на первый кадр) упирается в
    /// таймаут TDR (~2с). Выставляется в `true` только внутри
    /// `warm_up_pipelines()` на время ОДНОГО вызова `render_frame()`,
    /// вызываемого один раз перед входом в игровой цикл — обычные кадры
    /// это поле не трогают, `false` по умолчанию не меняет их поведение.
    warm_up_mode: bool,

    /// ДОБАВЛЕНО: см. input.rs. Заполняется движком из оконных сообщений
    /// (wndproc), читается игровым кодом. Движок сам решений о том, что
    /// делать с вводом (двигать камеру, закрывать окно и т.п.), НЕ
    /// принимает — это отдано на откуп приложению (main.rs).
    pub input: InputState,

    /// ДОБАВЛЕНО: ECS-ядро сцены (см. scene.rs). Работает ПАРАЛЛЕЛЬНО со
    /// старым `mesh_instances` — ничего не меняет в поведении существующих
    /// main.rs/main1.rs/main2.rs, которые продолжают использовать
    /// `mesh_instances` напрямую. `render_frame()` рендерит содержимое
    /// `scene` ДОПОЛНИТЕЛЬНО к `mesh_instances`, если в сцене есть живые
    /// сущности.
    pub scene: crate::scene::Scene,

    /// ДОБАВЛЕНО (Фаза 1 плана по реализму/фонарям): глобальные настройки
    /// освещения из последнего загруженного .alfar (ambient-цвет/яркость,
    /// shadow_quality, bloom_intensity, exposure, gamma и т.п. — см.
    /// alfar_format::GlobalLightSettings/AmbientLight). Пока ничего в
    /// рендере эти поля ещё не читает (это будущие Фазы 5/6/8 плана —
    /// HDR/bloom, тени, volumetrics) — сохраняются здесь уже сейчас, чтобы
    /// `load_lights_from_alfar` не приходилось переписывать при подключении
    /// каждой следующей фазы.
    pub light_ambient: Option<crate::alfar_format::AmbientLight>,
    pub light_global_settings: Option<crate::alfar_format::GlobalLightSettings>,
    /// ДОБАВЛЕНО (хроматическая адаптация): цвет света (линейный sRGB), к
    /// которому привык глаз/камера — он будет выглядеть белым (адаптация
    /// Брэдфорда в пространстве колбочек LMS, как баланс белого в камере).
    /// [1,1,1] — без адаптации (белый D65), как было.
    pub white_point: [f32; 3],
    /// ДОБАВЛЕНО (камера): свойства объектива и сенсора, см. `Lens`.
    pub lens: Lens,
    /// ДОБАВЛЕНО (рассеяние света фонарей в среде): см. `Medium`. None — нет.
    pub medium: Option<Medium>,
    pub(crate) lens_frame: u32,
    /// ДОБАВЛЕНО (временное сглаживание, TAA): камера каждый кадр сдвинута
    /// на долю пикселя, кадры накапливаются (см. engine/taa.rs). false —
    /// как было. `reset_taa()` — забыть историю (телепорт камеры).
    pub taa: bool,
    /// ДОБАВЛЕНО (замер экспозиции): мерить среднюю яркость кадра —
    /// `scene_luminance()` (с задержкой в пару кадров).
    pub metering: bool,
    metering_state: Option<metering::Metering>,
    /// ДОБАВЛЕНО (локальная экспозиция): создаётся при `lens.local_exposure > 0`.
    local_exposure_state: Option<local_exposure::LocalExposure>,
    local_exposure_unavailable: bool,
    /// ДОБАВЛЕНО (отражения лучами): отражённое окружение непрозрачных
    /// поверхностей — лучами по сцене DDGI (нужен объём GI). false — из проб.
    pub rt_reflections: bool,
    /// ДОБАВЛЕНО (пауза непрямого света): не обновлять пробы DDGI в этом
    /// кадре — атласы остаются как были (игра знает, что объём сейчас не
    /// виден: подъезд, когда игрок на улице за закрытой дверью). TLAS для
    /// отражений тоже не перестраивается — остаётся прошлый.
    pub gi_paused: bool,
    /// SSAO: радиус поиска преград, м, и сила затенения рассеянного света
    /// (в углах, стыках, под предметами).
    /// ДОБАВЛЕНО (AO лучами): считать затенение лучами по геометрии вместо
    /// экранного SSAO (нужен объём GI; радиус — `ssao_radius`). `rtao_power` —
    /// степень результата: 1 — как есть, больше — плотнее.
    pub rtao: bool,
    pub rtao_power: f32,
    pub ssao_radius: f32,
    pub ssao_strength: f32,
    taa_state: [Option<taa::Taa>; 3],
    taa_view_index: usize,
    /// view_proj основного прохода этого кадра (со сдвигом) — для репроекции.
    taa_view_proj: crate::math::Mat4,
    taa_unavailable: [bool; 3],
    /// ДОБАВЛЕНО (порт My Summer Car): дальность солнечных теней (метры).
    /// None — каскады делят всю дальность камеры, как раньше. Нужна, когда
    /// camera.far большой (купол неба): иначе дальний каскад тянется на
    /// километры — тени мыльные и дорогие.
    pub shadow_far: Option<f32>,
    /// Дальность от камеры, дальше которой геометрия не отбрасывает
    /// солнечные тени. Матрицы каскадов не меняются, поэтому ближние тени
    /// остаются рабочими даже при большой дальности камеры.
    pub shadow_caster_far: Option<f32>,

    /// ДОБАВЛЕНО (Фаза 2 плана по реализму/фонарям): GPU-буфер
    /// (StructuredBuffer<GPULight>, register t0), в который каждый кадр
    /// копируется список УЖЕ ОТКУЛЛЕННЫХ (видимых после LOD/дистанции/
    /// фрустума) фонарей от FirstFires (`LightPlugin::get_gpu_lights()`).
    /// До этой фазы список фонарей существовал только на CPU-стороне —
    /// пиксельный шейдер вообще не имел к нему доступа.
    light_buffer: Option<Buffer>,
    /// Сколько GPULight-слотов сейчас реально вмещает `light_buffer` (в
    /// элементах, не в байтах) — растёт по требованию, аналогично
    /// `constant_buffer_capacity`.
    light_buffer_capacity: usize,

    /// ДОБАВЛЕНО (Фаза 3 плана по реализму/фонарям): GPU-буферы под
    /// пространственную сетку FirstFires (StructuredBuffer<LightGridCell>
    /// t1 и StructuredBuffer<LightGridEntry> t2) — позволяют пиксельному
    /// шейдеру находить фонари СВОЕЙ ячейки вместо перебора всего видимого
    /// списка на каждый пиксель (см. render_frame). Число ячеек в сетке
    /// FirstFires (`grid_width*height*depth`) фиксировано на весь срок
    /// жизни LightPlugin (задаётся один раз в LightConfig при
    /// `init_lights`), поэтому размер этого буфера НЕ растёт по кадрам, в
    /// отличие от `light_buffer`/`grid_entries_buffer` — выделяется один
    /// раз при первом кадре после инициализации света.
    grid_cells_buffer: Option<Buffer>,
    grid_cells_buffer_capacity: usize,
    /// Число entries растёт по кадрам (зависит от того, сколько фонарей
    /// реально видимо и в каких ячейках) — тот же паттерн роста, что и у
    /// light_buffer.
    grid_entries_buffer: Option<Buffer>,
    grid_entries_buffer_capacity: usize,

    tonemap_vs: Option<ShaderBlob>,
    tonemap_ps: Option<ShaderBlob>,
    tonemap_root_signature: Option<ID3D12RootSignature>,
    tonemap_pipeline_state: Option<ID3D12PipelineState>,
    /// Константы экспозиции для tonemap-прохода — по умолчанию exposure=1.0,
    /// обновляется из `.alfar` GlobalLightSettings.exposure при загрузке
    /// сцены (см. `load_lights_from_alfar` — light_global_settings).
    tonemap_constant_buffer: Option<Buffer>,
    /// 0 — no HUD reticle; 1 — yellow; 2 — green target confirmation.
    /// Composited in the final post pass, so it is true screen UI rather
    /// than a cube floating at an arbitrary distance in the 3D scene.
    pub hud_crosshair_mode: f32,
    /// Объём внешней сетки проб и номер кадра для основного прохода (b5).
    gi_outer_constant_buffer: Option<Buffer>,
    /// Кривые силы света, заданные `set_light_profile`.
    light_profiles: light_profile::ProfileTable,

    bloom_extract_ps: Option<ShaderBlob>,
    /// Разделимый гауссов блюр — теперь только для SSAO (см.
    /// `ssao_blur_texture`): bloom идёт цепочкой уровней (`bloom_mips`).
    bloom_blur_ps: Option<ShaderBlob>,
    /// ДОБАВЛЕНО (bloom цепочкой уровней): понижение 13 выборками и
    /// тент-повышение со сложением (Jimenez 2014).
    bloom_down_ps: Option<ShaderBlob>,
    bloom_up_ps: Option<ShaderBlob>,
    /// Луч от ярких источников (`Lens::streak`).
    bloom_streak_ps: Option<ShaderBlob>,
    /// Root signature блюра SSAO: один SRV (t0) + point-сэмплер + CBV (b0)
    /// с параметрами (форма BloomParams старого блюра).
    bloom_root_signature: Option<ID3D12RootSignature>,
    /// Extract: таблица из AMBIENT_SRV_SLOT+1 SRV (метка unlit в t4),
    /// билинейный сэмплер, параметры — 4 root constants (b0).
    bloom_extract_root_signature: Option<ID3D12RootSignature>,
    /// Понижение/повышение уровней: один SRV, билинейный сэмплер, 4 root constants.
    bloom_chain_root_signature: Option<ID3D12RootSignature>,
    bloom_extract_pipeline_state: Option<ID3D12PipelineState>,
    bloom_blur_pipeline_state: Option<ID3D12PipelineState>,
    bloom_down_pipeline_state: Option<ID3D12PipelineState>,
    /// Со смешиванием ONE/ONE — прибавляет уровень к следующему по размеру.
    bloom_up_pipeline_state: Option<ID3D12PipelineState>,
    /// Тоже ONE/ONE: прибавляет луч к уровню 1.
    bloom_streak_pipeline_state: Option<ID3D12PipelineState>,
    /// Копия выделенного яркого для лучей (`Lens::streaks`), размер уровня 0,
    /// вне кадра — PIXEL_SHADER_RESOURCE.
    bloom_streak_src: Option<crate::render::RenderTexture>,
    bloom_streak_srv_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Half-res уровень 0 bloom (его читает tonemap) — хранится вне
    /// `Renderer` (в отличие от `hdr_target`), т.к. это внутренняя деталь
    /// именно bloom-прохода, а не что-то, что нужно основному 3D draw pass'у.
    bloom_texture_a: Option<crate::render::RenderTexture>,
    bloom_rtv_a: D3D12_CPU_DESCRIPTOR_HANDLE,
    bloom_srv_a_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Уровни 1.. (1/4, 1/8, ... разрешения): каждый вдвое меньше предыдущего.
    bloom_mips: Vec<BloomMip>,
    /// Отдельные RTV heap и SRV heap (уровень 0 — индекс 0, далее
    /// `bloom_mips` по порядку) под bloom-таргеты — тот же паттерн, что и
    /// `hdr_rtv_heap`/`srv_uav_heap` в Renderer, но здесь, а не там, т.к.
    /// размер bloom-таргетов отличается от размера HDR-таргета и
    /// пересоздаётся вместе с ним при ресайзе окна.
    bloom_rtv_heap: Option<ID3D12DescriptorHeap>,
    bloom_srv_heap: Option<ID3D12DescriptorHeap>,
    /// ВАЖНО: реальное текущее состояние bloom_texture_a НАЧИНАЕТСЯ как
    /// RENDER_TARGET (см. `create_hdr_target` — все render targets в этом
    /// движке создаются именно в этом состоянии) и МЕНЯЕТСЯ каждый кадр
    /// bloom-проходом в `render_frame`. Без явного трекера пришлось бы
    /// либо угадывать состояние по номеру кадра (хрупко), либо каждый раз
    /// вставлять "safety"-барьеры с неверным StateBefore на первом кадре
    /// (что валидатор D3D12 debug layer справедливо считает ошибкой).
    /// `true` = сейчас PIXEL_SHADER_RESOURCE, `false` = сейчас RENDER_TARGET.
    /// У уровней `bloom_mips` — свой такой же флаг `is_srv`.
    bloom_a_is_srv: bool,

    /// Массив из `NUM_CASCADES` depth-таргетов (по одному на каскад) —
    /// см. подробное объяснение у `RenderTexture::create_shadow_map` в
    /// render.rs про TYPELESS-паттерн (одновременно DSV и SRV поверх
    /// одной и той же памяти). Хранятся здесь, а не в `Renderer`, по той
    /// же причине, что и bloom-текстуры выше: разрешение shadow map
    /// (фиксированное — SHADOW_MAP_RESOLUTION) НЕ зависит от размера
    /// окна, поэтому НЕ должны пересоздаваться при каждом resize (в
    /// отличие от hdr_target/depth_stencil внутри Renderer).
    ///
    /// Массив фиксированного размера (`[Option<T>; NUM_CASCADES]`), а не
    /// `Vec` — число каскадов известно на этапе компиляции (константа
    /// `NUM_CASCADES`) и не меняется в рантайме, `Vec` добавил бы только
    /// лишнее косвенное обращение к куче без реальной гибкости.
    shadow_maps: [Option<crate::render::RenderTexture>; NUM_CASCADES],
    shadow_dsv_heap: Option<ID3D12DescriptorHeap>,
    shadow_dsvs: [D3D12_CPU_DESCRIPTOR_HANDLE; NUM_CASCADES],
    /// Один SHADER_VISIBLE-хип на `NUM_CASCADES` СМЕЖНЫХ дескрипторов — SRV
    /// каждого каскада для сэмплирования в основном пиксельном шейдере (см.
    /// корневой параметр 4 = descriptor table SRV t3..t3+NUM_CASCADES-1 в
    /// `create_root_signature`). Отдельный от `renderer.srv_uav_heap` (тот
    /// используется tonemap-проходом, а shadow map читается ОСНОВНЫМ 3D
    /// draw pass'ом — разные корневые сигнатуры, разные точки бинда в
    /// кадре). Смежность ОБЯЗАТЕЛЬНА — тот же принцип, что и у HDR+bloom
    /// SRV в `renderer.srv_uav_heap` (см. `create_tonemap_root_signature`):
    /// одна descriptor table с одним диапазоном на NUM_CASCADES дескрипторов
    /// требует, чтобы все они лежали подряд в одном heap.
    shadow_srv_heap: Option<ID3D12DescriptorHeap>,
    /// GPU-адрес НАЧАЛА (индекс 0) descriptor table в `shadow_srv_heap` —
    /// шейдер видит t3=каскад0, t4=каскад1, t5=каскад2 (смежные
    /// дескрипторы, начиная с этого адреса).
    shadow_srv_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Отдельные root signature/PSO/шейдеры под shadow pass — ОБЩИЕ для
    /// ВСЕХ каскадов (проход рисует ТОЛЬКО глубину — нет PS вообще, нет
    /// UV/normal/color на выходе VS — идентичен для любого каскада,
    /// отличается только view-proj матрица и целевой DSV), поэтому не
    /// дублируются на каждый каскад отдельно. Не может переиспользовать
    /// `self.root_signature`/`self.pipeline_state` основного 3D-прохода
    /// (тот ожидает PS и output-цель RTVFormat = R16G16B16A16_FLOAT, а не
    /// депф-онли DSV).
    shadow_vs: Option<ShaderBlob>,
    shadow_root_signature: Option<ID3D12RootSignature>,
    shadow_pipeline_state: Option<ID3D12PipelineState>,
    /// ДОБАВЛЕНО (тени листвы): PS альфа-выреза и PSO с ним для мешей с
    /// `alpha_cutoff` > 0 — солнце и фонари (см. `shadow_bind_material`).
    shadow_ps: Option<ShaderBlob>,
    shadow_cutout_pipeline_state: Option<ID3D12PipelineState>,
    spot_shadow_cutout_pipeline_state: Option<ID3D12PipelineState>,

    /// VS occluder-прохода — см. `compile_occluder_shaders`.
    occluder_vs: Option<ShaderBlob>,
    /// Root signature occluder-прохода (второе устройство) — один CBV
    /// (view-proj), см. `create_occluder_root_signature`.
    occluder_root_signature: Option<ID3D12RootSignature>,
    /// PSO occluder-прохода (второе устройство), depth-only, инстансинг.
    occluder_pipeline_state: Option<ID3D12PipelineState>,
    /// Depth-таргет occluder-прохода на ВТОРОЙ карте (НЕ `crate::render::
    /// RenderTexture` — тот жёстко использует `crate::get_device()`
    /// (первая карта), поэтому под второе устройство отдельный
    /// минимальный тип `SecondaryDepthTarget`, см. ниже).
    occluder_depth_target: Option<SecondaryDepthTarget>,
    /// DSV-heap occluder depth-таргета (второе устройство, свой отдельный
    /// heap — heap'ы, как и всё остальное в D3D12, привязаны к device).
    occluder_dsv_heap: Option<ID3D12DescriptorHeap>,
    occluder_dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
    /// Статический unit-cube (8 вершин, только позиция — occluder VS сам
    /// разворачивает куб через instance min/max, см. `compile_occluder_shaders`)
    /// на второй карте. Создаётся ОДИН раз, никогда не меняется.
    occluder_cube_vertex_buffer: Option<SecondaryBuffer>,
    occluder_cube_index_buffer: Option<SecondaryBuffer>,
    /// Per-frame перезаписываемый instance-буфер (world-space AABB min/max
    /// на occluder) на второй карте — растёт степенями двойки, тот же
    /// паттерн, что `ensure_light_buffer_capacity` (см. там подробности).
    occluder_instance_buffer: Option<SecondaryBuffer>,
    occluder_instance_capacity: usize,
    /// CBV view-proj occluder-прохода (второе устройство), перезаписывается
    /// каждый раз, когда отправляется новый occluder-проход.
    occluder_viewproj_buffer: Option<SecondaryBuffer>,
    /// Постоянные (НЕ пересоздаваемые каждый кадр) command allocator/list
    /// второй карты для occluder-прохода — в отличие от `audio.rs`
    /// (разовые операции загрузки клипа), здесь проход отправляется
    /// потенциально каждый кадр, так что переиспользуем один и тот же
    /// allocator/list, точно как основной рендер-цикл переиспользует
    /// `self.command_allocator`/`self.command_list` (Reset вместо
    /// пересоздания).
    occluder_command_allocator: Option<ID3D12CommandAllocator>,
    occluder_command_list: Option<ID3D12GraphicsCommandList>,
    /// Fence второй карты для occluder-прохода — ОПРАШИВАЕТСЯ
    /// (`GetCompletedValue()`), НИКОГДА не ждётся блокирующе
    /// (`WaitForSingleObject`) в per-frame пути, см. `poll_occluder_readback`.
    occluder_fence: Option<ID3D12Fence>,
    occluder_fence_value: u64,
    /// true, когда occluder-проход отправлен на GPU второй карты, но
    /// readback ещё не подтверждён завершённым — предотвращает повторную
    /// отправку нового прохода поверх ещё не прочитанного предыдущего
    /// (буферы переиспользуются, перезапись до readback испортила бы
    /// данные, которые GPU второй карты может как раз читать).
    occluder_pass_in_flight: bool,
    /// READBACK-буфер (CPU-читаемый) для копирования occluder depth
    /// обратно с второй карты — переиспользуется каждый раз (пересоздаётся
    /// только при росте разрешения, которого здесь не бывает — разрешение
    /// occluder depth-буфера фиксировано, см. `OCCLUDER_DEPTH_RESOLUTION`).
    occluder_readback_buffer: Option<SecondaryBuffer>,
    /// Итоговый CPU-side depth-буфер окклюдеров последнего УСПЕШНО
    /// прочитанного прохода — построчно упакованный (с учётом
    /// `RowPitch`, см. `poll_occluder_readback`) буфер `f32` глубины
    /// размером `OCCLUDER_DEPTH_RESOLUTION x OCCLUDER_DEPTH_RESOLUTION`.
    /// `None`, пока ни один проход ещё не завершился (или подсистема
    /// неактивна) — Part 2b (следующий шаг) обязан считать "не знаю,
    /// не отбрасывать" при `None`, ровно как этот код уже делает для
    /// диагностики.
    occluder_depth_cpu: Option<Vec<f32>>,
    /// ВАЖНО (как и bloom_a_is_srv/bloom_b_is_srv выше): явный трекер
    /// текущего состояния КАЖДОГО каскада по отдельности — избегаем no-op
    /// ResourceBarrier на первом кадре (создаются уже в DEPTH_WRITE, см.
    /// `create_shadow_map`) точно так же, как раньше пришлось чинить для
    /// bloom-таргетов (см. подробный комментарий про этот класс бага у
    /// bloom_a_is_srv). `true` = сейчас PIXEL_SHADER_RESOURCE (можно
    /// читать в основном PS), `false` = сейчас DEPTH_WRITE (можно писать
    /// shadow-проходом).
    shadow_maps_are_srv: [bool; NUM_CASCADES],
    /// Отдельный константный буфер под shadow-проход — ОБЩИЙ для всех
    /// каскадов (см. `constant_buffer::ShadowConstants` — одна матрица на
    /// слот, а не вся TransformConstants) и
    /// `ensure_shadow_constant_buffer_capacity`. Ёмкость теперь считается
    /// на `NUM_CASCADES` полных проходов по сцене за кадр (каждый
    /// объект рисуется в КАЖДЫЙ каскад отдельно — см. render_frame), а не
    /// один — иначе слотов не хватило бы уже на втором каскаде того же
    /// кадра. Тот же паттерн роста/удвоения на 2 back buffer'а, что и у
    /// `constant_buffer` основного прохода.
    shadow_constant_buffer: Option<Buffer>,
    shadow_constant_buffer_capacity: usize,
    /// ДОБАВЛЕНО (тени фонарей): depth-атлас spot-теней (см.
    /// SPOT_SHADOW_ATLAS_RESOLUTION), его DSV (в shadow_dsv_heap, слот
    /// SPOT_SHADOW_ATLAS_SLOT) и флаг состояния — тот же приём, что у
    /// shadow_maps_are_srv.
    spot_shadow_atlas: Option<crate::render::RenderTexture>,
    spot_shadow_dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
    spot_shadow_atlas_is_srv: bool,
    /// ДОБАВЛЕНО (тени point-фонарей): атлас cube-граней, DSV (слот
    /// POINT_SHADOW_ATLAS_SLOT в shadow_dsv_heap) и флаг состояния.
    point_shadow_atlas: Option<crate::render::RenderTexture>,
    point_shadow_dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
    point_shadow_atlas_is_srv: bool,
    /// ДОБАВЛЕНО (кэш теней фонарей): копии атласов [spot, point] только со
    /// статикой — создаются, когда в атласе появился `Mesh::moving`; между
    /// кадрами в COPY_SOURCE.
    local_shadow_static: [Option<ID3D12Resource>; 2],
    /// Перенос глубины из `local_shadow_static` в плитку (None — ещё не
    /// создан; `Err` при создании — кэш статики выключается).
    shadow_restore: Option<std::result::Result<shadow_restore::ShadowRestore, ()>>,
    /// ДОБАВЛЕНО (размытие в движении): view_proj прошлого кадра без сдвига TAA.
    motion_prev_view_proj: Option<Mat4>,
    /// ДОБАВЛЕНО (forward-декали): атлас и буферы (None — декалей нет).
    decal_set: Option<decals::DecalSet>,
    spot_shadow_pipeline_state: Option<ID3D12PipelineState>,
    /// Матрицы view-proj тенеобразующих фонарей (cbuffer b2 основного PS),
    /// по слоту на frame_index. Фиксированного размера.
    spot_shadow_matrices_buffer: Option<Buffer>,
    /// ShadowConstants (model*lightViewProj) для отрисовки геометрии в
    /// плитки атласа — растёт по требованию, как shadow_constant_buffer.
    spot_shadow_constant_buffer: Option<Buffer>,
    spot_shadow_constant_buffer_capacity: usize,
    /// ДОБАВЛЕНО (Фаза 8 плана по реализму/фонарям — volumetric-подсветка):
    /// SRV основного depth-таргета (`renderer.depth_stencil`) — нужен
    /// volumetric raymarch-проходу, чтобы восстанавливать мировую позицию
    /// каждого экранного пикселя (см. подробное обоснование у
    /// `RenderTexture::create_depth_stencil` в render.rs). Отдельный
    /// SHADER_VISIBLE-хип на 1 дескриптор, аналогично `shadow_srv_heap` —
    /// не добавляется в `renderer.srv_uav_heap`, так как читается ДРУГИМ
    /// проходом (volumetric, не tonemap composite) с другой root signature.
    depth_srv_heap: Option<ID3D12DescriptorHeap>,
    depth_srv_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,

    /// Текущее игровое время суток в часах, [0.0, 24.0) — 0 = полночь,
    /// 12 = полдень. Продвигается в `update_day_night` со скоростью
    /// `day_night_speed` часов игрового времени за одну РЕАЛЬНУЮ секунду.
    pub time_of_day: f32,
    /// Скорость течения времени суток (игровых часов в секунду). 1.0
    /// означает "полные сутки за 24 реальные секунды" — удобно для
    /// отладки/демонстрации; для обычной игры это будет намного меньше
    /// (например, 24.0/1200.0 — полные сутки за 20 реальных минут).
    /// Настраивается через `set_day_night_speed`, по умолчанию — 0 (время
    /// стоит на месте, пока приложение явно не включит смену дня/ночи —
    /// см. подробности выбора дефолта в `AlkashEngine::new`).
    pub day_night_speed: f32,
    /// ДОБАВЛЕНО: сохранённые исходные записи `IndividualLight` вместе с
    /// их id в FirstFires (возвращённым `add_light` в
    /// `load_lights_from_alfar`) — раньше `IndividualLight` конвертировался
    /// в `GPULight` и сразу выбрасывался, поэтому move/flicker/
    /// active_from/active_to были недостижимы после загрузки .alfar (эти
    /// поля попросту нигде не сохранялись). Без этого списка
    /// `update_day_night` не смог бы ни промодулировать мерцание, ни
    /// найти, какой GPULight в FirstFires нужно обновить через
    /// `LightPlugin::update_light`.
    managed_lights: Vec<ManagedLight>,
    /// Накопленная фаза шума мерцания на каждый управляемый источник —
    /// хранится отдельно от `managed_lights` (а не как поле в
    /// ManagedLight), чтобы не путать "статические данные из .alfar" с
    /// "runtime-состоянием, которое движок сам меняет каждый кадр".
    /// Индекс совпадает с индексом в `managed_lights`.
    flicker_phase: Vec<f32>,

    /// Half-res (та же половина ширины/высоты, что и bloom-таргеты — свет,
    /// рассеянный в воздухе, по природе низкочастотный, полное разрешение
    /// не даёт заметной разницы в качестве, но заметно дороже) render
    /// target, в который raymarch-шейдер аккумулирует видимую вдоль луча
    /// камера->пиксель долю "солнечного" света (проверяя каждый шаг луча
    /// через shadow map — освещён ли он, или загорожен геометрией). Не
    /// ping-pong (в отличие от bloom_texture_a/b) — здесь нет отдельного
    /// blur-прохода, raymarch сам по себе уже даёт достаточно гладкий
    /// результат при разумном числе шагов, а half-res + bilinear-апскейл
    /// при финальном чтении в tonemap composite дополнительно сглаживает.
    volumetric_texture: Option<crate::render::RenderTexture>,
    volumetric_rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    volumetric_srv_gpu_final: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// Отдельные RTV heap (1 дескриптор — сам volumetric-таргет) и SRV heap
    /// (3 дескриптора: 0=depth, 1=shadow map, 2=volumetric-таргет для
    /// финального чтения tonemap-проходом) — volumetric raymarch-шейдеру
    /// нужны ОБА входа (depth + shadow map) одновременно в одной
    /// descriptor table, поэтому они должны быть смежными дескрипторами в
    /// ОДНОМ heap (то же требование D3D12, что уже объяснено у
    /// `create_bloom_resources` про смежность HDR/bloom SRV).
    volumetric_rtv_heap: Option<ID3D12DescriptorHeap>,
    volumetric_srv_heap: Option<ID3D12DescriptorHeap>,
    /// GPU-адрес НАЧАЛА descriptor table (depth, индекс 0) внутри
    /// `volumetric_srv_heap` — передаётся в SetGraphicsRootDescriptorTable
    /// для raymarch-прохода; шейдер видит depth как t0, shadow map как t1
    /// (смежный следующий дескриптор в том же heap).
    volumetric_srv_gpu_raymarch: D3D12_GPU_DESCRIPTOR_HANDLE,
    volumetric_vs: Option<ShaderBlob>,
    volumetric_ps: Option<ShaderBlob>,
    volumetric_root_signature: Option<ID3D12RootSignature>,
    volumetric_pipeline_state: Option<ID3D12PipelineState>,
    volumetric_constant_buffer: Option<Buffer>,
    /// Как и у bloom/shadow: явный трекер текущего resource state — та же
    /// защита от no-op ResourceBarrier на первом кадре (создаётся в
    /// RENDER_TARGET, см. `create_hdr_target`, которым переиспользуется
    /// реализация под volumetric-таргет). `true` = сейчас
    /// PIXEL_SHADER_RESOURCE, `false` = сейчас RENDER_TARGET.
    volumetric_is_srv: bool,
    /// ДОБАВЛЕНО (Фаза 8): раньше `renderer.depth_stencil` НИКОГДА не
    /// покидал DEPTH_WRITE за весь срок жизни движка (только писался и
    /// тестировался основным 3D-проходом, никогда не читался как SRV) —
    /// поэтому явного трекера состояния не требовалось. Volumetric
    /// raymarch-проходу нужно ПРОЧИТАТЬ его как SRV (см.
    /// `create_depth_srv_resources`/render_frame) — то же самое отслеживание
    /// состояния, что уже применяется к shadow_map/bloom_a/bloom_b выше,
    /// требуется и здесь: без него второй и последующие кадры не знали бы,
    /// что depth_stencil уже был возвращён в DEPTH_WRITE предыдущим кадром
    /// (тот же принцип, что и у `shadow_map_is_srv`).
    depth_stencil_is_srv: bool,

    /// ДОБАВЛЕНО (максимальная графика — SSAO, см. engine/pipeline_ssao.rs):
    /// та же схема ресурсов/трекинга состояния, что у volumetric выше, но
    /// со СВОИМ depth SRV heap (1 дескриптор — SSAO не читает shadow map,
    /// в отличие от volumetric) вместо разделяемого heap'а.
    ssao_vs: Option<ShaderBlob>,
    ssao_ps: Option<ShaderBlob>,
    ssao_root_signature: Option<ID3D12RootSignature>,
    ssao_pipeline_state: Option<ID3D12PipelineState>,
    ssao_texture: Option<crate::render::RenderTexture>,
    ssao_rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    ssao_rtv_heap: Option<ID3D12DescriptorHeap>,
    ssao_depth_srv_heap: Option<ID3D12DescriptorHeap>,
    ssao_srv_gpu_depth: D3D12_GPU_DESCRIPTOR_HANDLE,
    ssao_constant_buffer: Option<Buffer>,
    /// `true` = сейчас PIXEL_SHADER_RESOURCE, `false` = сейчас
    /// RENDER_TARGET — тот же явный трекер, что и `volumetric_is_srv`.
    ssao_is_srv: bool,

    /// ДОБАВЛЕНО (по прямому запросу пользователя — устранение видимой
    /// зернистости SSAO: 12 сэмплов без отдельного blur-прохода дают
    /// заметный шум, особенно на тёмных/ночных сценах, см. комментарий у
    /// `compile_ssao_shaders` про изначально принятый компромисс). Один
    /// half-res scratch-таргет под двухпроходный (гориз.+верт.) separable
    /// блюр СЫРОГО AO из `ssao_texture` — переиспользует УЖЕ
    /// скомпилированные `bloom_blur_pipeline_state`/`bloom_root_signature`
    /// (идентичны по форме: тот же RTV-формат R16G16B16A16_FLOAT, та же
    /// root signature — SRV-таблица t0 + point-сэмплер s0 + CBV b0 из
    /// {threshold (не используется здесь), texel_size, padding}), поэтому
    /// НЕ заводит собственный шейдер/root signature/PSO — только
    /// собственные РЕСУРСЫ (текстуру + дескрипторы), тот же принцип, что и
    /// у остальных проходов этого файла (каждый держит свою копию SRV
    /// поверх общих/чужих ресурсов, не делит heap'ы между разными root
    /// signature). Финальный блюренный результат пишется ОБРАТНО в
    /// `ssao_texture` — так уже зарегистрированный `create_ssao_final_srv`
    /// слот в `renderer.srv_uav_heap` остаётся валидным без повторной
    /// регистрации.
    ssao_blur_texture: Option<crate::render::RenderTexture>,
    ssao_blur_rtv: D3D12_CPU_DESCRIPTOR_HANDLE,
    ssao_blur_rtv_heap: Option<ID3D12DescriptorHeap>,
    /// 2 смежных SRV в одном heap — индекс 0: `ssao_texture` (вход
    /// горизонтального прохода), индекс 1: `ssao_blur_texture` (вход
    /// вертикального прохода) — тот же паттерн, что `bloom_srv_heap` (A/B).
    ssao_blur_srv_heap: Option<ID3D12DescriptorHeap>,
    ssao_blur_srv_raw_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    ssao_blur_srv_mid_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    /// ВАЖНО: намеренно ДВА отдельных буфера (а не один, перезаписываемый
    /// дважды за кадр, как делает `bloom_params_buffer` для extract/blurX/
    /// blurY) — `cmd_list.Close()`/`ExecuteCommandLists` вызывается ОДИН
    /// раз в конце `render_frame` (см. там), а `Buffer::update_constant_buffer`
    /// это немедленный CPU-side Map/memcpy/Unmap, а НЕ per-draw снимок —
    /// значит несколько CPU-записей в ОДИН и тот же constant buffer ДО
    /// закрытия command list оставляют в буфере только ПОСЛЕДНЕЕ
    /// записанное значение к моменту, когда GPU реально начнёт выполнять
    /// хоть одну из ссылающихся на него команд. Здесь это не проблема
    /// (texel_size горизонтали/вертикали не зависят от кадра — только от
    /// разрешения half-res таргета), поэтому оба буфера пишутся ОДИН раз
    /// при создании/ресайзе (см. `create_ssao_resources`) и никогда не
    /// перезаписываются в `render_frame` — этот класс гонки для них в
    /// принципе не возникает.
    ssao_blur_cb_x: Option<Buffer>,
    ssao_blur_cb_y: Option<Buffer>,

    /// ДОБАВЛЕНО (World Streaming — подключение .alworld к движку):
    /// текущий загруженный мир (метаданные — где какие чанки, размер
    /// чанка, streaming config) + рантайм-состояние стриминга (какие
    /// чанки сейчас реально загружены и какие сущности Scene им
    /// принадлежат). `None`, пока `load_world()` ни разу не вызывался —
    /// `update_world_streaming()` в этом случае безопасно ничего не
    /// делает (см. её реализацию), это НЕ ошибка — многие сцены
    /// (main.rs/main1.rs/main2.rs с одиночными кубами) вообще не
    /// используют мировой стриминг.
    pub world: Option<WorldStreamingState>,
    /// ДОБАВЛЕНО (World Streaming): кэш mesh_index placeholder-геометрии
    /// (единичный куб), используемой ТОЛЬКО как fallback, когда реальный
    /// `.altex` объекта чанка не удалось загрузить (файл отсутствует,
    /// повреждён, путь "placeholder" — см. `load_object_mesh`/
    /// `load_placeholder_mesh`).
    /// `None`, пока фолбэк ни разу не понадобился.
    world_chunk_placeholder_mesh: Option<usize>,
    /// ДОБАВЛЕНО (загрузчик .altex -> GPU Mesh): кэш "путь к .altex файлу
    /// -> список mesh_index уже загруженных GPU-мешей из него" — один и
    /// тот же .altex (например меш фонарного столба или типового здания)
    /// обычно используется МНОГИМИ объектами МНОГИХ чанков; без кэша
    /// каждое появление объекта в новом чанке заново парсило бы файл с
    /// диска и заново создавало бы идентичный GPU vertex/index buffer —
    /// расточительно и по CPU (парсинг), и по GPU-памяти (дублирующиеся
    /// буферы одной и той же геометрии). Список (а не один mesh_index),
    /// т.к. один .altex может содержать НЕСКОЛЬКО мешей (см.
    /// `AltexFile::meshes`) — здание может состоять из нескольких
    /// отдельных частей с разными материалами.
    altex_mesh_cache: std::collections::HashMap<String, Vec<usize>>,

    /// ДОБАВЛЕНО (чанки стриминга в видеопамяти): копирования, которые GPU ещё
    /// не закончил, см. `new_meshes_to_video_memory`.
    pending_mesh_copies: Vec<crate::buffer::PendingCopies>,

    /// ДОБАВЛЕНО (масштабирование стриминга на пул планировщика — см.
    /// `world_streaming.rs::load_chunk_data`): кэш "путь к `.altex` файлу
    /// -> уже РАСПАРСЕННЫЙ (не GPU!) файл", РАЗДЕЛЯЕМЫЙ между всеми
    /// одновременно выполняющимися задачами загрузки чанков на разных
    /// потоках `EngineScheduler` — поэтому `Arc<Mutex<...>>`, а не
    /// голый `HashMap`, как у `altex_mesh_cache` выше (тот кэш живёт
    /// только на главном потоке и в синхронизации не нуждается). Это
    /// ДРУГОЙ кэш, чем `altex_mesh_cache`: тот хранит уже готовые GPU
    /// mesh_index (может использоваться только с главного потока, где
    /// живёт D3D12 device), этот — сырые распарсенные CPU-структуры
    /// `AltexFile` (безопасно шарятся между потоками загрузки, задача
    /// создания GPU-ресурсов из них остаётся на главном потоке, см.
    /// `load_object_mesh_from_parsed`).
    altex_parse_cache: AltexParseCache,

    /// Канал, по которому потоки пула планировщика (`EngineScheduler`,
    /// см. `request_chunk_load`) присылают готовые результаты загрузки
    /// чанков — `Sender` клонируется в каждую фоновую задачу
    /// (`mpsc::Sender` поддерживает несколько отправителей на один
    /// `Receiver`), сам `AlkashEngine` хранит один `Receiver`
    /// (`chunk_loader_rx`), опрашиваемый раз в кадр в
    /// `drain_pending_chunk_io`.
    chunk_loader_result_tx: std::sync::mpsc::Sender<ChunkLoadResult>,
    chunk_loader_rx: std::sync::mpsc::Receiver<ChunkLoadResult>,
    /// Счётчик "поколений" мира — увеличивается на 1 при КАЖДОМ вызове
    /// `load_world` (см. её реализацию). Нужен, потому что фоновая
    /// загрузка теперь может занимать НЕСКОЛЬКО кадров: если игрок (или
    /// код игры) вызовет `unload_world`/`load_world` заново, ПОКА в фоне
    /// ещё обрабатывается запрос от СТАРОГО мира, результат придёт уже
    /// ПОСЛЕ того, как `self.world` указывает на совершенно другой мир —
    /// `chunk_idx` из старого результата в лучшем случае бессмысленен, в
    /// худшем указывает на чанк НОВОГО мира с другим содержимым
    /// (индексы `Vec<ChunkDescriptor>` начинаются с 0 в любом мире).
    /// `drain_pending_chunk_io` сравнивает `result.generation` с текущим
    /// `world_generation` и молча отбрасывает результат при несовпадении
    /// — та же идея, что `queued`-флаг чанка защищает от повторной
    /// постановки в очередь, только на уровне целого мира, а не одного
    /// чанка.
    world_generation: u64,

    /// Сколько СВЕРХ NUM_CASCADES material-слотов сейчас реально вмещает
    /// `shadow_srv_heap` (растёт степенями двойки, как и
    /// `light_buffer_capacity`, — не пересоздаётся на каждую новую
    /// текстуру).
    material_srv_capacity: u32,
    /// Верхняя граница выделенных material-слотов; освободившиеся слоты
    /// переиспользуются через `free_material_texture_slots`.
    material_texture_count: u32,
    /// Живые GPU-ресурсы текстур — должны жить как минимум столько же,
    /// сколько дескрипторы, на них ссылающиеся, поэтому хранятся здесь
    /// (в `AlkashEngine`), а не как временные локальные переменные в
    /// месте загрузки.
    material_textures: Vec<Option<crate::texture::Texture>>,
    /// ДОБАВЛЕНО (DDGI): средний линейный цвет каждой material-текстуры
    /// (по индексу в `material_textures`) — цвет поверхности для лучей.
    material_texture_avg: Vec<Option<[f32; 3]>>,
    free_material_texture_slots: Vec<u32>,
    /// ДОБАВЛЕНО (DDGI): непрямой свет лучами; None — не включался или
    /// недоступен (`gi_unavailable`).
    gi: Option<gi::Gi>,
    gi_unavailable: bool,
    /// Кэш "путь к текстуре -> её SRV-индекс (уже с учётом NUM_CASCADES-
    /// смещения)" — та же идея, что и `altex_mesh_cache` выше: одна и та
    /// же текстура (например обычный кирпич/асфальт) типично
    /// переиспользуется МНОГИМИ разными .altex-мешами/материалами,
    /// повторная загрузка и повторный SRV на каждое использование были
    /// бы расточительны.
    texture_cache: std::collections::HashMap<String, u32>,
    /// ДОБАВЛЕНО: индекс SRV (с учётом NUM_CASCADES-смещения) нейтральной
    /// белой 1x1 текстуры (albedo (1,1,1,1)) — создаётся ОДИН раз лениво
    /// при первом обращении (см. `ensure_white_texture`). Используется как
    /// fallback ВЕЗДЕ, где меш не имеет собственной albedo-текстуры
    /// (`Mesh::albedo_srv_index == None`) — избавляет пиксельный шейдер от
    /// отдельной HLSL-ветки "текстуры нет вообще" (см. main() в
    /// compile_default_shaders): умножение на (1,1,1,1) не меняет
    /// освещённый вершинный цвет, что в точности воспроизводит поведение
    /// движка ДО этой задачи (когда albedo-текстур не существовало
    /// вообще, работал только вершинный цвет).
    white_texture_srv_index: Option<u32>,
    /// ДОБАВЛЕНО (Задача #15, normal mapping): индекс SRV нейтральной
    /// "плоской" normal map (128,128,255,255 — RGB-кодировка tangent-space
    /// вектора (0,0,1), т.е. "нормаль совпадает с геометрической, карта
    /// ничего не меняет") — тот же fallback-принцип, что и
    /// `white_texture_srv_index`, но для register t7 вместо t6.
    flat_normal_srv_index: Option<u32>,
    /// ДОБАВЛЕНО (Задача #15, normal mapping): индекс SRV нейтральной
    /// metallic-roughness текстуры (dummy — реальные значения в этом
    /// случае приходят из root constants `Mesh::material_metallic`/
    /// `material_roughness`, см. `create_root_signature`; эта текстура
    /// нужна только чтобы register t8 указывал на ВАЛИДНЫЙ SRV, а не на
    /// неинициализированный слот кучи, когда у меша нет собственной MR-карты).
    neutral_mr_srv_index: Option<u32>,
}

/// Разрешение shadow map directional-света в тексселях на сторону — см.
/// подробное обоснование выбора в `RenderTexture::create_shadow_map`
/// (render.rs). Константа, а не поле — единственный источник истины,
/// используемый и при создании ресурса, и при записи
/// `TransformConstants::shadow_map_size` (шейдеру нужно знать точный
/// размер текселя для шага PCF-сэмплирования).
pub const SHADOW_MAP_RESOLUTION: u32 = 2048;

/// ДОБАВЛЕНО (максимальная графика — MSAA): число сэмплов на пиксель для
/// основного цветового/depth-таргета (`Renderer::hdr_target`/
/// `depth_stencil`, см. `RenderTexture::create_hdr_target`/
/// `create_depth_stencil` в render.rs). 4x — стандартный практический
/// компромисс (та же логика выбора, что у `NUM_CASCADES` выше: заметно
/// лучше 2x по качеству сглаживания краёв геометрии, заметно дешевле 8x
/// по видеопамяти/полосе пропускания на зафиксированном минимуме железа).
/// Основной цветовой проход рисует В MSAA-таргет, затем разрешается
/// (`ResolveSubresource`, см. `render_frame`) в одноимпловый
/// `Renderer::hdr_resolved` ДО того, как bloom/volumetric/tonemap его
/// читают — те проходы ничего не знают про MSAA вообще, читают уже
/// разрешённую текстуру, как и раньше. depth-таргет ОСТАЁТСЯ
/// многосэмпловым (не разрешается отдельно) — volumetric raymarch читает
/// сэмпл 0 напрямую через `Texture2DMS` (см. `compile_volumetric_shaders`),
/// та же экономия, что уже даёт half-res исполнение этого прохода.
pub const MSAA_SAMPLES: u32 = 4;

/// ДОБАВЛЕНО (по прямому запросу пользователя — "включать SSAO/MSAA и т.д.
/// из кода бинарника переменной"): один набор флагов графических настроек,
/// передаваемый через `AlkashEngine::set_graphics_settings()` ДО `init()`.
/// `Default` (все `true`) — полное качество, ПОЛНОСТЬЮ совпадает с
/// поведением движка до появления этой структуры, так что существующий
/// код (main.rs/main_car.rs/main_test.rs и т.д.), который не вызывает
/// `set_graphics_settings`, не меняет своё поведение ни на бит.
///
/// `ssao`/`bloom`/`volumetric`/`shadows` переиспользуют уже существующие
/// `disable_*_for_diagnostics()` (см. `bin/benchmark.rs`/
/// `bin/example_minimal.rs`, где они уже управляются переменными
/// окружения ровно для той же цели — сравнить кадр с проходом и без) —
/// здесь тот же принцип, просто настраиваемый структурой, а не env-var.
///
/// `msaa` — единственный флаг с двумя РЕАЛЬНО разными путями компиляции
/// шейдеров (см. `compile_ssao_shaders`/`compile_volumetric_shaders`):
/// глубина читается либо как `Texture2DMS`, либо как обычный `Texture2D`,
/// в зависимости от того, многосэмпловый ли сейчас `Renderer::depth_stencil`
/// (см. `AlkashEngine::msaa_samples`). Ровно 2 состояния (4x/выключен), а
/// не произвольное число сэмплов — этого достаточно для сравнения "с
/// сглаживанием / без" и не требует ещё большего числа шейдерных
/// вариантов.
#[derive(Debug, Clone, Copy)]
pub struct GraphicsSettings {
    pub msaa: bool,
    pub ssao: bool,
    pub bloom: bool,
    pub volumetric: bool,
    pub shadows: bool,
    /// ДОБАВЛЕНО (досборка разрешения, TAAU): доля разрешения экрана, в
    /// которой рисуется кадр (0.5..1). Меньше 1 — TAA собирает из кадра
    /// полное разрешение (см. engine/taa.rs); без TAA кадр собирается тем
    /// же проходом без истории, просто фильтром. 1 — как раньше.
    pub render_scale: f32,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        Self {
            msaa: true,
            ssao: true,
            bloom: true,
            volumetric: true,
            shadows: true,
            render_scale: 1.0,
        }
    }
}

/// ДОБАВЛЕНО (каскадные тени / CSM — расширение Фазы 6): число каскадов.
/// 3 — стандартный практический компромисс между качеством и стоимостью
/// (больше каскадов даёт более плавный переход плотности текселей с
/// дистанцией, но линейно увеличивает стоимость shadow-прохода — сцена
/// рисуется в КАЖДЫЙ каскад отдельно, см. render_frame). На
/// зафиксированном минимуме железа (i3-12100F/RTX 3050 8GB) 3 полных
/// depth-only прохода по сцене за кадр — разумный бюджет, 4+ уже
/// заметно дороже без пропорционального выигрыша в качестве для города
/// умеренной плотности застройки.
pub const NUM_CASCADES: usize = 3;

/// ДОБАВЛЕНО (каскадные тени / CSM): границы каскадов в ЕДИНИЦАХ ДОЛИ
/// camera.far (не абсолютные метры — далность обзора камеры может
/// меняться, доля пересчитывается в метры на лету в
/// `compute_cascade_view_proj`). Не равномерное деление (0.33/0.66/1.0),
/// а логарифмически-смещённое к камере распределение — воспринимаемая
/// плотность текселей падает с дистанцией нелинейно (объекты вблизи
/// камеры занимают на экране НАМНОГО больше пикселей на единицу мировой
/// длины, чем далёкие), поэтому ближний каскад сознательно ýже (покрывает
/// меньшую долю дальности), а дальний — шире. Стандартная практика CSM
/// (см. например Microsoft DirectX SDK "Cascaded Shadow Maps" sample).
pub const CASCADE_SPLITS: [f32; NUM_CASCADES] = [0.08, 0.25, 1.0];

/// ДОБАВЛЕНО (тени фонарей): spot-фонари отбрасывают тени через общий
/// depth-атлас 4096^2, разбитый на 4x4 плитки по 1024^2 — до 16
/// тенеобразующих фонарей за кадр (ближайшие к камере, см. render_frame).
/// Остальные фонари светят БЕЗ тени — это честное ограничение бюджета
/// (каждая плитка = ещё один проход по геометрии в радиусе фонаря), а не
/// имитация. Point-фонарям нужны cube-map (6 граней) — пока без теней.
pub const SPOT_SHADOW_ATLAS_RESOLUTION: u32 = 4096;
pub const SPOT_SHADOW_TILES_PER_ROW: u32 = 4;
pub const SPOT_SHADOW_TILE_RESOLUTION: u32 =
    SPOT_SHADOW_ATLAS_RESOLUTION / SPOT_SHADOW_TILES_PER_ROW;
pub const MAX_SPOT_SHADOWS: usize =
    (SPOT_SHADOW_TILES_PER_ROW * SPOT_SHADOW_TILES_PER_ROW) as usize;
/// Near-плоскость перспективы фонаря (метры). Чем больше, тем точнее
/// глубина вдали (перспективная глубина сжата у far); 0.2 м — меньше
/// расстояния от лампы до ближайшего реального препятствия (плафон).
pub const SPOT_SHADOW_NEAR: f32 = 0.2;
/// ДОБАВЛЕНО (тени point-фонарей): отдельный атлас 4096^2 с плитками
/// 512^2 (8x8 = 64 плитки). Point-фонарь светит во все стороны, поэтому
/// ему нужна cube-тень — 6 граней, каждая отдельная плитка/проход по
/// геометрии. До 8 фонарей (48 плиток) за кадр — в 6 раз дороже spot'а
/// на фонарь, поэтому и меньше. Плитка меньше, чем у spot (1024), потому
/// что каждая грань покрывает лишь 90° обзора, а не весь конус.
pub const POINT_SHADOW_ATLAS_RESOLUTION: u32 = 4096;
pub const POINT_SHADOW_TILES_PER_ROW: u32 = 8;
pub const POINT_SHADOW_TILE_RESOLUTION: u32 =
    POINT_SHADOW_ATLAS_RESOLUTION / POINT_SHADOW_TILES_PER_ROW;
pub const MAX_POINT_SHADOWS: usize = 8;
/// Грань куба рисуется с углом чуть больше 90°: запас в
/// POINT_SHADOW_FACE_MARGIN_TEXELS текселей с каждого края, чтобы у точки
/// на стыке граней PCF-окрестность оставалась внутри своей плитки.
pub const POINT_SHADOW_FACE_MARGIN_TEXELS: f32 = 3.0;
/// Таблица дескрипторов теней (root-параметр 4): каскады солнца [0..3),
/// затем spot-атлас, затем point-атлас; material-текстуры идут после неё.
pub const SPOT_SHADOW_ATLAS_SLOT: usize = NUM_CASCADES;
pub const POINT_SHADOW_ATLAS_SLOT: usize = NUM_CASCADES + 1;
/// ДОБАВЛЕНО (непрямой свет лучами, DDGI): атласы проб — освещённость (t12)
/// и расстояния (t13); без объёма GI — пустые SRV.
pub const GI_IRRADIANCE_SLOT: usize = NUM_CASCADES + 2;
pub const GI_DISTANCE_SLOT: usize = NUM_CASCADES + 3;
/// ДОБАВЛЕНО (forward-декали): ещё 4 слота — атлас и буферы (engine/decals.rs).
/// ДОБАВЛЕНО (внешняя сетка проб): её атласы, t18 и t19.
pub const GI_OUTER_IRRADIANCE_SLOT: usize = NUM_CASCADES + 8;
pub const GI_OUTER_DISTANCE_SLOT: usize = NUM_CASCADES + 9;
pub const SHADOW_TABLE_SLOTS: usize = NUM_CASCADES + 10;

/// tan половины угла обзора грани cube-тени (см. POINT_SHADOW_FACE_MARGIN_TEXELS):
/// граница 90°-грани — tan=1, расширяем на margin текселей из tile/2.
pub fn point_shadow_face_tan_half_fov() -> f32 {
    let half_tile = POINT_SHADOW_TILE_RESOLUTION as f32 * 0.5;
    half_tile / (half_tile - POINT_SHADOW_FACE_MARGIN_TEXELS)
}

/// Разрешение occluder depth-буфера на второй карте. Сознательно НИЗКОЕ —
/// это не картинка для показа пользователю, а грубая маска "что примерно
/// закрыто" для CPU-теста видимости; чем меньше разрешение, тем дешевле
/// рендер, readback и Map/копирование каждый кадр. 256x256 достаточно для
/// консервативной оценки на уровне отдельных крупных объектов.
const OCCLUDER_DEPTH_RESOLUTION: u32 = 256;

/// Минимальный world-space радиус ограничивающей сферы объекта, чтобы он
/// рассматривался как КАНДИДАТ-окклюдер (не как то, что может быть скрыто
/// другими, а как то, что само может закрывать другие объекты). Мелкие
/// объекты (столбы, мелкий реквизит) не стоят отдельного instance-слота —
/// их вклад в реальное перекрытие кадра пренебрежимо мал, а количество
/// таких объектов в сцене обычно велико (раздувало бы instance-буфер).
const OCCLUDER_MIN_WORLD_RADIUS: f32 = 2.0;

/// Инскрайб-коэффициент: половина стороны куба, ВПИСАННОГО в сферу
/// радиуса `r`, равна `r / sqrt(3)`. Это гарантирует, что box-occluder
/// НИКОГДА не выходит за пределы реальной ограничивающей сферы объекта —
/// то есть никогда не может ошибочно "закрыть" то, что на самом деле
/// видно (главное требование корректности для occlusion culling: ложно-
/// отрицательные результаты culling'а недопустимы, ложно-положительные —
/// то есть "не отбросили то, что на самом деле скрыто" — это просто
/// упущенная оптимизация, не баг рендера).
const OCCLUDER_INSCRIBE_FACTOR: f32 = 0.57735026;

/// Выравнивает `value` вверх до ближайшего кратного 256 — требование
/// D3D12 к `RowPitch` при `CopyTextureRegion` в буфер
/// (`D3D12_TEXTURE_DATA_PITCH_ALIGNMENT`), используется в
/// `create_occluder_resources`/`submit_occluder_pass`/`poll_occluder_readback`.
fn align_to_256(value: u64) -> u64 {
    (value + 255) & !255
}

/// ДОБАВЛЕНО (физика автомобиля — вращение кузова): конвертирует
/// кватернион ориентации `(x, y, z, w)`, приходящий из физики
/// (`PhysicsBody::orientation`, реально интегрируемый в inertial), в углы
/// Эйлера `[rx, ry, rz]` в ТОЙ ЖЕ конвенции, что уже использует
/// `Transform::local_matrix()` в scene.rs: `R = Rz(rot[2]) * Ry(rot[1]) *
/// Rx(rot[0])`, точка преобразуется как `R * p` (см. `local_matrix`).
///
/// Реализация — стандартное closed-form извлечение углов из матрицы
/// вращения, построенной из кватерниона, для конвенции intrinsic ZYX
/// (в этом порядке умножения матриц: сначала строим матрицу вращения из
/// кватерниона напрямую по стандартным формулам, затем разбираем её на
/// углы тем же способом, каким её раскладывал бы `Rz*Ry*Rx`). Это
/// эквивалентно прямому выводу через arctan/arcsin из компонент матрицы,
/// без промежуточного построения полной 3x3 матрицы как отдельного типа —
/// формулы ниже как раз и есть развёрнутые компоненты `Rz*Ry*Rx`.
///
/// Вырожденный случай (gimbal lock, ry ≈ ±90°) обрабатывается отдельной
/// веткой — иначе atan2(0, 0) даёт неопределённый (хотя и не NaN, в Rust
/// atan2(0,0)=0) результат, из-за чего вращение вокруг двух совпавших
/// осей "прыгало" бы каждый кадр между произвольными комбинациями rx/rz,
/// дающими одну и ту же физическую ориентацию.
fn quaternion_to_euler_zyx(q: [f32; 4]) -> [f32; 3] {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);

    let r20 = 2.0 * (x * z - w * y);
    let r00 = 1.0 - 2.0 * (y * y + z * z);
    let r10 = 2.0 * (x * y + w * z);
    let r21 = 2.0 * (y * z + w * x);
    let r22 = 1.0 - 2.0 * (x * x + y * y);

    let sin_ry = (-r20).clamp(-1.0, 1.0);
    let ry = sin_ry.asin();

    if sin_ry.abs() > 0.999999 {
        let r01 = 2.0 * (x * y - w * z);
        let r11 = 1.0 - 2.0 * (x * x + z * z);
        let rz = (-r01).atan2(r11);
        [0.0, ry, rz]
    } else {
        let rx = r21.atan2(r22);
        let rz = r10.atan2(r00);
        [rx, ry, rz]
    }
}
