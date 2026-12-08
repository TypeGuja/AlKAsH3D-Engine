/* Run against the built DLLs to verify their C ABI together without a GPU. */
#include <windows.h>
#include <math.h>
#include <stdio.h>

typedef struct { float area, drag, heating, capacity, transfer, emissivity;
    float ignition, burn_rate, oxygen_per_fuel, heat; } Params;
typedef struct { float density, temperature, oxygen, velocity[3]; } Environment;
typedef struct { float mass, fuel, temperature; int burning; } State;
typedef struct { float drag[3], heating, combustion, oxygen, fuel, loss; } Output;
typedef struct { float position[3], color[3], power, scale, range; unsigned shadow; } Flame;
typedef struct { float position[4], color[4], direction[4], params[4]; } Light;
typedef int (*Step)(State *, const Params *, const Environment *, float, Output *);
typedef int (*Exchange)(State *, State *, float, float, float, float);
typedef struct { float reference_density, reference_altitude, scale_height, temperature; } Atmosphere;
typedef int (*SampleAtmosphere)(const Atmosphere *, float, float *);
typedef struct { float phase_temperature, latent_heat; } AblationParams;
typedef struct { float mass_lost, latent_energy, residual_energy; } AblationOutput;
typedef int (*Ablate)(State *, float, const AblationParams *, AblationOutput *);
typedef int (*AllocateOxygen)(const float *, int, float, float *);
typedef struct { int count; float molar_mass[8], reactants[8], products[8];
    float volume, rate, activation, heat, capacity; } ReactionParams;
typedef struct { float moles[8], temperature; } ReactionState;
typedef struct { float extent, heat; } ReactionOutput;
typedef int (*StepReaction)(ReactionState *, const ReactionParams *, float, ReactionOutput *);
typedef struct { int count; float atoms[32]; } Composition;
typedef int (*StepNetwork)(ReactionState *, const ReactionParams *, int, const Composition *, float, ReactionOutput *);
typedef struct { float relative, absolute_moles, absolute_temperature; int max_steps; } SolveOptions;
typedef struct { int accepted, rejected, status; } SolveStats;
typedef int (*StepAdaptive)(ReactionState *, const ReactionParams *, int, const Composition *, float,
    const SolveOptions *, ReactionOutput *, SolveStats *);
typedef Light (*FlameLight)(Flame);

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    HMODULE physics = LoadLibraryExA(argv[1], NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    HMODULE lights = LoadLibraryExA(argv[2], NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (!physics || !lights) { fprintf(stderr, "DLL load failed: %lu\n", GetLastError()); return 3; }
    Step step = (Step)GetProcAddress(physics, "inertial_step_thermal");
    Exchange exchange = (Exchange)GetProcAddress(physics, "inertial_exchange_heat");
    SampleAtmosphere sample = (SampleAtmosphere)GetProcAddress(physics, "inertial_sample_atmosphere");
    Ablate ablate = (Ablate)GetProcAddress(physics, "inertial_ablate");
    AllocateOxygen allocate = (AllocateOxygen)GetProcAddress(physics, "inertial_allocate_oxygen");
    StepReaction reaction = (StepReaction)GetProcAddress(physics, "inertial_step_reaction");
    StepNetwork network = (StepNetwork)GetProcAddress(physics, "inertial_step_reaction_network");
    StepAdaptive adaptive = (StepAdaptive)GetProcAddress(physics, "inertial_step_reaction_network_adaptive");
    FlameLight flame_light = (FlameLight)GetProcAddress(lights, "firstfires_flame_light");
    if (!step || !exchange || !sample || !ablate || !allocate || !reaction || !network || !adaptive || !flame_light) return 4;
    Params p = { 1, 1, 0.1f, 1000, 0, 0, 400, 1, 1, 1000 };
    Environment e = { 1, 300, 1, {10, 0, 0} };
    State s = { 1, 1, 500, 0 };
    Output o = {0};
    if (step(&s, &p, &e, 0.1f, &o) != 1 || o.combustion <= 0 || o.drag[0] >= 0 || s.mass >= 1) return 5;
    Flame f = { {0, 0, 0}, {1, 0.5f, 0.1f}, o.combustion, 0.001f, 8, 0 };
    Light l = flame_light(f);
    if (!isfinite(l.color[3]) || l.color[3] <= 0 || fabsf(l.color[3] - o.combustion * f.scale) > 0.001f) return 6;
    State hot = { 2, 0, 600, 0 }, cold = { 1, 0, 300, 0 };
    if (exchange(&hot, &cold, 100, 200, 100, 100) != 1 ||
        fabsf(hot.temperature - 450) > 0.001f || fabsf(cold.temperature - 450) > 0.001f) return 7;
    Atmosphere atmosphere = { 1, 0, 1000, 300 };
    float density = -1.0f;
    if (sample(&atmosphere, 1000, &density) != 1 || fabsf(density - expf(-1.0f)) > 1e-5f) return 8;
    float previous_density = density;
    Atmosphere invalid = atmosphere; invalid.scale_height = 0;
    if (sample(&invalid, 0, &density) != 0 || density != previous_density) return 10;
    Environment high = e; high.density = density;
    State high_state = { 1, 1, 500, 0 }; Output high_output = {0};
    if (step(&high_state, &p, &high, 0.1f, &high_output) != 1 ||
        !(fabsf(high_output.drag[0]) < fabsf(o.drag[0]))) return 9;
    State heated = { 2, 1, 500, 0 }; AblationParams ap = { 400, 1000 }; AblationOutput ao = {0};
    if (ablate(&heated, 1, &ap, &ao) != 1 || fabsf(heated.mass - 1.8f) > 1e-5f ||
        fabsf(ao.latent_energy - 200.0f) > 1e-3f) return 11;
    float requests[2] = {1, 3}, allocations[2] = {0, 0};
    if (allocate(requests, 2, 2, allocations) != 1 ||
        fabsf(allocations[0] - 0.5f) > 1e-5f || fabsf(allocations[1] - 1.5f) > 1e-5f ||
        allocations[0] + allocations[1] > 2.0f) return 12;
    float demand[2] = {0.1f, 0.1f}, granted[2] = {0, 0};
    if (allocate(demand, 2, 0.1f, granted) != 1) return 13;
    State fires[2] = {{1, 1, 500, 0}, {1, 1, 500, 0}};
    Output emitted[2] = {{0}, {0}};
    for (int i = 0; i < 2; ++i) {
        Environment local = e; local.oxygen = granted[i];
        if (step(&fires[i], &p, &local, 0.1f, &emitted[i]) != 1) return 14;
    }
    if (fabsf(emitted[0].oxygen - 0.05f) > 1e-5f || fabsf(emitted[1].oxygen - 0.05f) > 1e-5f ||
        emitted[0].oxygen + emitted[1].oxygen > 0.100001f) return 15;
    ReactionParams rp = {3, {1, 2, 3}, {1, 1, 0}, {0, 0, 1}, 1, 0.5f, 0, 100, 10};
    ReactionState rs = {{2, 1, 0}, 300}; ReactionOutput ro = {0};
    if (reaction(&rs, &rp, 1, &ro) != 1 || ro.extent <= 0 || rs.temperature <= 300 ||
        fabsf(rs.moles[0] + 2*rs.moles[1] + 3*rs.moles[2] - 4) > 1e-4f) return 16;
    ReactionParams chain[2] = {
        {3, {1, 1, 1}, {1, 0, 0}, {0, 1, 0}, 1, 0.5f, 0, 10, 10},
        {3, {1, 1, 1}, {0, 1, 0}, {0, 0, 1}, 1, 0.5f, 0, 20, 10}
    };
    Composition composition = {1, {0}};
    composition.atoms[0] = composition.atoms[4] = composition.atoms[8] = 1;
    ReactionState cell = {{1, 0, 0}, 300}; ReactionOutput chain_out[2] = {{0}, {0}};
    if (network(&cell, chain, 2, &composition, 1, chain_out) != 1 || cell.moles[2] <= 0 ||
        fabsf(cell.moles[0] + cell.moles[1] + cell.moles[2] - 1) > 1e-4f) return 17;
    ReactionState adaptive_cell = {{1, 0, 0}, 300};
    SolveOptions options = {1e-3f, 1e-8f, 1e-3f, 100000}; SolveStats stats = {0};
    if (adaptive(&adaptive_cell, chain, 2, &composition, 1, &options, chain_out, &stats) != 1 ||
        stats.status != 1 || stats.accepted <= 0 || adaptive_cell.moles[2] <= 0 ||
        fabsf(adaptive_cell.moles[0] + adaptive_cell.moles[1] + adaptive_cell.moles[2] - 1) > 1e-4f) return 18;
    printf("DLL ABI OK: mass=%g drag=%g combustion=%g light=%g\n", s.mass, o.drag[0], o.combustion, l.color[3]);
    FreeLibrary(lights);
    FreeLibrary(physics);
    return 0;
}
