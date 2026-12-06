// body_spawn — create the protagonist's body through the game's own ped creation, then drive it.
//
// Why this exists: the co-op work needed a second body in the world with the player's model (Jason,
// or the other protagonist), and the straightforward call kept being refused by the engine. This
// module is the part that was learned the hard way, written down once, cleanly:
//
//   * the game creates peds through a script wrapper in program "native" (joaat("native") =
//     0x48391B87), function 0x18247, 13 arguments; the call returns a *task*, not a ped;
//   * the ped's reference appears at task + 0x28 once the task completes (status word
//     ((q[2] >> 16) & 0xFF): 3 = running, 5 = done);
//   * the task must be pinned (script_object_pin, the strong GC handle table) or the request is
//     reclaimed before it completes;
//   * the engine refuses ("may-create" answers 0 for the script instance of that tick), which is
//     why a request has to be retried on later ticks — and why the thread context and the script
//     heap matter (see docs/ENGINE-NOTES.md);
//   * the body is moved with the game's own locomotion (TASK_GO_TO_COORD_ANY_MEANS +
//     SET_PED_DESIRED_MOVE_BLEND_RATIO), never by writing coordinates every frame: that is what
//     makes the legs walk instead of the model sliding.
//
// It runs as a ScriptHook VI plugin (a .asi in shvi\plugins), works under darner through
// shvi-host.dll, and has no dependency on the co-op transport: it is the "make a body" half.
#include <shvi/shvi.hpp>
#include <shvi/natives_full.hpp>
#include <shvi/platform.h>

#pragma comment(lib, "ws2_32.lib")

#include <atomic>
#include <thread>
#include <cmath>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>

#define WIN32_LEAN_AND_MEAN
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>

namespace {

const shvi_api* g_api = nullptr;
namespace N = shvi::nativedb::all;

// --- the game's own creation wrapper (see docs/ENGINE-NOTES.md) -------------------------------
constexpr std::uint32_t kNativeProgram = 0x48391B87u;  // joaat("native")
constexpr std::uint32_t kCreatePedFn = 0x18247u;       // func_018247: creates a ped
constexpr std::uintptr_t kTaskResultOffset = 0x28;     // the reference inside the task object

// --- settings, read once from shvi\body_spawn.ini ---------------------------------------------
struct Settings {
    std::uint64_t model = 0x6B13B6B43F959856ull;  // player_story000_01 (Jason)
    int attempts = 40;                             // one round of attempts; rounds repeat
    int intervalMs = 60;                           // between attempts, with jitter
    float followDistance = 3.0f;                   // where the body stands relative to the player
    bool autoCreate = true;                        // try as soon as the world is ready
    int peerPort = 27121;                          // UDP port the peer's poses arrive on
};
Settings g_settings;

// --- state ------------------------------------------------------------------------------------
std::uint64_t g_body[2] = {};
bool g_createArmed = false;
float g_spawn[3] = {};        // the join place, sent by the co-op mod (it reads the player's real position)
bool g_spawnValid = false;
constexpr bool kEnableGate = false;   // the gate patch crashed the title; off until proven
constexpr bool kEnableHook = false;   // the update hook crashed the title; off until proven   // a peer asked for a body: keep asking until one exists
std::uint64_t g_pendingTask = 0;
std::uint64_t g_pendingPin = 0;   // the pin that keeps the request alive; freed when it is done
std::uint64_t g_pendingSince = 0;
std::uint64_t g_lastAttempt = 0;
int g_attempts = 0;
std::atomic<int> g_createRequest{0};
std::atomic<int> g_dropRequest{0};
std::atomic<int> g_probeRequest{0};

// --- the peer's pose, over UDP ---------------------------------------------------------------
// One packet is 16 bytes: float x, y, z, heading. A pose is used while it is fresh (2 s); with no
// traffic the body falls back to following the player.
SOCKET g_sock = INVALID_SOCKET;
float g_peer[4] = {};
std::uint64_t g_peerAt = 0;
unsigned g_peerPackets = 0;

void Logf(const char* fmt, ...) {
    char line[512];
    va_list ap;
    va_start(ap, fmt);
    std::vsnprintf(line, sizeof(line), fmt, ap);
    va_end(ap);
    if (g_api) g_api->log(line);
}

// --- little helpers ---------------------------------------------------------------------------
std::uint64_t PackXY(float x, float y) {
    std::uint32_t bx = 0, by = 0;
    std::memcpy(&bx, &x, 4);
    std::memcpy(&by, &y, 4);
    return static_cast<std::uint64_t>(bx) | (static_cast<std::uint64_t>(by) << 32);
}
std::uint64_t FloatBits(float f) {
    std::uint32_t b = 0;
    std::memcpy(&b, &f, 4);
    return b;
}
float FloatOf(std::uint64_t slot, bool high) {
    const std::uint32_t b = high ? static_cast<std::uint32_t>(slot >> 32) : static_cast<std::uint32_t>(slot);
    float f = 0.0f;
    std::memcpy(&f, &b, 4);
    return f;
}

shvi_entity_ref Player() { return N::PLAYER_PED_ID(); }

bool CoordsOf(const shvi_entity_ref& e, float out[3]) {
    if (e.lo == 0 && e.hi == 0) return false;
    const auto p = N::GET_ENTITY_COORDS(e, true);
    out[0] = p.x;
    out[1] = p.y;
    out[2] = p.z;
    return true;
}

float HeadingOf(const shvi_entity_ref& e) { return (e.lo || e.hi) ? N::GET_ENTITY_HEADING(e) : 0.0f; }
std::uint64_t ModelOf(const shvi_entity_ref& e) {
    if (e.lo == 0 && e.hi == 0) return 0;
    return shvi::invoke<std::uint64_t>(shvi::sdk::EngineHash("GET_ENTITY_MODEL"), e.lo, e.hi);
}

// --- the task object --------------------------------------------------------------------------
int TaskStatus(std::uint64_t task) {
    if (task == 0) return -1;
    std::uint64_t q[4] = {};
    __try {
        std::memcpy(q, reinterpret_cast<const void*>(static_cast<std::uintptr_t>(task)), sizeof(q));
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return -1;
    }
    return static_cast<int>((q[2] >> 16) & 0xFF);
}

bool TaskRef(std::uint64_t task, shvi_entity_ref* out) {
    if (task == 0) return false;
    std::uint64_t words[2] = {};
    __try {
        std::memcpy(words, reinterpret_cast<const void*>(static_cast<std::uintptr_t>(task) + kTaskResultOffset), 16);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
    out->lo = words[0];
    out->hi = words[1];
    return out->lo != 0 || out->hi != 0;
}


// --- the creation gate -----------------------------------------------------------------------
// The engine asks the calling script instance "may you create an entity?" (vtable +0x88 of the
// instance, this build answers with the function at image+0x4810). In many scenes it answers 0 for
// every tick, which is why creation is refused with status 5. The answer is forced to 1 for the
// duration of the creation call only, then the original bytes are put back.
#include <psapi.h>
#pragma comment(lib, "psapi.lib")

static std::uintptr_t TitleBase() {
    static std::uintptr_t cached = 0;
    if (cached) return cached;
    HMODULE mods[512];
    DWORD needed = 0;
    if (!EnumProcessModules(GetCurrentProcess(), mods, sizeof(mods), &needed)) return 0;
    const DWORD count = needed / sizeof(HMODULE);
    for (DWORD i = 0; i < count; ++i) {
        wchar_t name[MAX_PATH] = {};
        if (!GetModuleBaseNameW(GetCurrentProcess(), mods[i], name, MAX_PATH)) continue;
        if (wcsstr(name, L"larp-image") || wcsstr(name, L"game_scarlett")) {
            cached = reinterpret_cast<std::uintptr_t>(mods[i]);
            return cached;
        }
    }
    return 0;
}

struct GateGuard {
    unsigned char* at = nullptr;
    unsigned char saved[3] = {};
    GateGuard() {
        if (!kEnableGate) return;
        const std::uintptr_t base = TitleBase();
        if (!base) return;
        at = reinterpret_cast<unsigned char*>(base + 0x4810);
        DWORD old = 0;
        if (!VirtualProtect(at, 3, PAGE_EXECUTE_READWRITE, &old)) { at = nullptr; return; }
        std::memcpy(saved, at, 3);
        at[0] = 0xB0; at[1] = 0x01; at[2] = 0xC3;   // mov al, 1 ; ret
        FlushInstructionCache(GetCurrentProcess(), at, 3);
    }
    ~GateGuard() {
        if (!at) return;
        DWORD old = 0;
        if (VirtualProtect(at, 3, PAGE_EXECUTE_READWRITE, &old)) {
            std::memcpy(at, saved, 3);
            VirtualProtect(at, 3, old, &old);
            FlushInstructionCache(GetCurrentProcess(), at, 3);
        }
    }
};


// --- the real creation gate: the instance's vtable slot +0x88 --------------------------------
// The core's own diagnostic prints the chain: engine TLS +5240 -> instance, then vtable +0x88 is the
// "may you create?" function. This build answers with image+0x4810 (always false); image+0x4870 is the
// default answer ("allowed"). Pointing the slot at it, for the duration of the creation call, is a
// pointer swap: no game code is modified.
constexpr std::uintptr_t kMayCreateDenyRva = 0x4810;
constexpr std::uintptr_t kMayCreateAllowedRva = 0x4870;

static std::uintptr_t EngineTls() {
    __try {
        const auto arr = reinterpret_cast<const std::uintptr_t*>(__readgsqword(0x58));
        return arr ? arr[0] : 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
}

struct VtableGate {
    void** slot = nullptr;
    void* saved = nullptr;
    bool swapped = false;
    VtableGate() {
        const std::uintptr_t base = TitleBase();
        const std::uintptr_t tls = EngineTls();
        if (!base || !tls) return;
        __try {
            const std::uintptr_t inst = *reinterpret_cast<const std::uintptr_t*>(tls + 5240);
            if (!inst) return;
            const std::uintptr_t vt = *reinterpret_cast<const std::uintptr_t*>(inst);
            if (!vt) return;
            slot = reinterpret_cast<void**>(vt + 88);
            saved = *slot;
            if (reinterpret_cast<std::uintptr_t>(saved) == base + kMayCreateDenyRva) {
                *slot = reinterpret_cast<void*>(base + kMayCreateAllowedRva);
                swapped = true;
            }
        } __except (EXCEPTION_EXECUTE_HANDLER) { slot = nullptr; }
    }
    ~VtableGate() {
        if (swapped && slot) *slot = saved;
    }
};



// --- run the creation as a script thread (the core's own offsets) ---------------------------
// vi_script.h: instance id at +0x348, the instance bound thread at +0x388, the engine TLS block
// holds instance* per slot at +0xF80 (6 slots), and "the current script thread" is TLS +0x1478.
// Swapping that slot for a real thread is exactly the core's `tls` thread-context mode.
constexpr std::size_t kInstId = 0x348;
constexpr std::size_t kInstThread = 0x388;
constexpr std::size_t kTlsSlots = 0xF80;
constexpr std::size_t kSlotKinds = 6;
constexpr std::size_t kTlsThread = 0x1478;

struct InstanceGate {
    std::uintptr_t tls = 0;
    std::uintptr_t saved = 0;
    bool swapped = false;
    InstanceGate() {
        const std::uintptr_t tls_block = EngineTls();
        if (!tls_block) return;
        tls = tls_block;
        __try {
            for (std::size_t i = 0; i < kSlotKinds; ++i) {
                std::uintptr_t inst;
                std::memcpy(&inst, reinterpret_cast<const void*>(tls + kTlsSlots + 8 * i), 8);
                if (!inst) continue;
                std::uintptr_t thr;
                std::memcpy(&thr, reinterpret_cast<const void*>(inst + kInstThread), 8);
                if (!thr) continue;
                std::uint32_t id;
                std::memcpy(&id, reinterpret_cast<const void*>(inst + kInstId), 4);
                unsigned char state;
                std::memcpy(&state, reinterpret_cast<const void*>(thr + 0x10), 1);
                if (!id) continue;
                std::memcpy(&saved, reinterpret_cast<const void*>(tls + kTlsThread), 8);
                std::memcpy(reinterpret_cast<void*>(tls + kTlsThread), &thr, 8);
                swapped = true;
                static int logged = 0;
                if (logged < 4) {
                    ++logged;
                    Logf("body: script thread context: slot %zu instance 0x%llX id %u thread 0x%llX state %u",
                         i, (unsigned long long)inst, id, (unsigned long long)thr, state);
                }
                return;
            }
        } __except (EXCEPTION_EXECUTE_HANDLER) { swapped = false; }
    }
    ~InstanceGate() {
        if (swapped && tls) {
            __try { std::memcpy(reinterpret_cast<void*>(tls + kTlsThread), &saved, 8); }
            __except (EXCEPTION_EXECUTE_HANDLER) {}
        }
    }
};

// --- adoption: an existing ped of our model nearby is the peer's body -----------------------
constexpr float kAdoptMaxDistance = 6.0f;

bool TryAdopt() {
    if (!g_api->world_get_all) return false;
    const shvi_entity_ref me = Player();
    if (me.lo == 0 && me.hi == 0) return false;
    const std::uint64_t mine = ModelOf(me);
    float at[3] = {};
    if (mine == 0 || !CoordsOf(me, at)) return false;
    static shvi_entity_ref peds[512];
    const int n = g_api->world_get_all(0, peds, 512);
    if (n <= 0) return false;
    shvi_entity_ref best{};
    float bestD = kAdoptMaxDistance;
    for (int i = 0; i < n && i < 512; ++i) {
        const shvi_entity_ref p = peds[i];
        if (p.lo == me.lo && p.hi == me.hi) continue;
        if (ModelOf(p) != mine) continue;
        float c[3] = {};
        if (!CoordsOf(p, c)) continue;
        const float d = std::sqrt((c[0] - at[0]) * (c[0] - at[0]) + (c[1] - at[1]) * (c[1] - at[1]));
        if (d < bestD) { bestD = d; best = p; }
    }
    if (best.lo == 0 && best.hi == 0) return false;
    g_body[0] = best.lo;
    g_body[1] = best.hi;
    Logf("body: adopted 0x%llX:0x%llX (%.1f m away, same model)", (unsigned long long)best.lo,
         (unsigned long long)best.hi, bestD);
    return true;
}




// Model prerequisites, as Kerosene's game::loadModel / modelIsPed do before any create:
// REQUEST_MODEL, then wait for HAS_MODEL_LOADED (it waits up to 6 s), and release it afterwards.
constexpr std::uint64_t kRequestModel = 0x9DB903CF05D701C5ull;
constexpr std::uint64_t kHasModelLoaded = 0x622A2E49ED7C4747ull;
constexpr std::uint64_t kSetModelNoLongerNeeded = 0xD742B065B5269106ull;

bool Invoke2(std::uint64_t hash, std::uint64_t a, std::uint64_t b) {
    __try {
        g_api->native_init(hash);
        g_api->native_push64(a);
        g_api->native_push64(b);
        const std::uint64_t* r = g_api->native_call();
        return r && *r != 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

bool Invoke1(std::uint64_t hash, std::uint64_t a) {
    __try {
        g_api->native_init(hash);
        g_api->native_push64(a);
        const std::uint64_t* r = g_api->native_call();
        return r && *r != 0;
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        return false;
    }
}

bool LoadModel(std::uint64_t key, int timeout_ms) {
    Invoke2(kRequestModel, key, 0);   // REQUEST_MODEL(model, FALSE)
    const int step = 50;
    for (int waited = 0; waited < timeout_ms; waited += step) {
        if (Invoke1(kHasModelLoaded, key)) return true;
        Sleep(step);
        Invoke2(kRequestModel, key, 0);
    }
    return Invoke1(kHasModelLoaded, key);
}

void ReleaseModel(std::uint64_t key) { Invoke1(kSetModelNoLongerNeeded, key); }

// --- creation the way Kerosene does it (src/spawn.cpp) ---------------------------------------
// The create native only works from a script program that carries the ped task type, so the right
// TLS slot has to be found first: gs:[0x58] -> block, block + slot*8 -> context, context +0x1478 is
// the script context, its vtable fn[4] gives the program, and the program holds the type ranges.
constexpr std::uintptr_t kPinRva = 0x381A110;
constexpr std::uintptr_t kUnpinRva = 0x205D410;
constexpr std::uint64_t kPedTaskHash = 0x50C400F33D4A0D55ull;
constexpr std::uint64_t kCreatePedNative = 0x84FAC91ED5FE7B56ull;
constexpr int kMaxFrames = 300;

bool Readable(std::uintptr_t p, std::size_t n) {
    if (p < 0x10000 || p + n < p) return false;
    MEMORY_BASIC_INFORMATION mi{};
    if (!VirtualQuery(reinterpret_cast<void*>(p), &mi, sizeof(mi))) return false;
    return mi.State == MEM_COMMIT && !(mi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) && (mi.Protect & 0xEE);
}
std::uint64_t Rd64(std::uintptr_t p) { return Readable(p, 8) ? *reinterpret_cast<std::uint64_t*>(p) : 0; }
std::uint32_t Rd32(std::uintptr_t p) { return Readable(p, 4) ? *reinterpret_cast<std::uint32_t*>(p) : 0; }

std::uintptr_t BlockAt(int slot) {
    return Rd64(static_cast<std::uintptr_t>(__readgsqword(0x58)) + static_cast<std::uint64_t>(slot) * 8);
}

std::uint64_t ProgramVia(std::uintptr_t base, int slot) {
    const std::uintptr_t blk = BlockAt(slot);
    const std::uintptr_t ctx = blk ? Rd64(blk + 0x1478) : 0;
    const std::uintptr_t vt = (ctx && Readable(ctx, 8)) ? Rd64(ctx) : 0;
    const std::uintptr_t f4 = (vt && vt >= base && vt < base + 0x10000000) ? Rd64(vt + 0x20) : 0;
    if (!f4 || f4 < base || f4 >= base + 0x10000000) return 0;
    using ProjFn = std::uint64_t (*)(std::uintptr_t);
    std::uint64_t prog = 0;
    __try {
        prog = reinterpret_cast<ProjFn>(f4)(ctx);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        static bool said = false;
        if (!said) { said = true; Logf("body: slot %d: the program call faulted (ctx 0x%llX)", slot, (unsigned long long)ctx); }
        return 0;
    }
    const std::uint32_t count = prog ? Rd32(prog + 0x144) : 0;
    const std::uint64_t table = prog ? Rd64(prog + 0x148) : 0;
    static int said_slot = -1;
    if (slot != said_slot) {
        said_slot = slot;
        Logf("body: slot %d program 0x%llX count %u table 0x%llX readable %d", slot,
             (unsigned long long)prog, count, (unsigned long long)table, table ? (int)Readable(table, 24) : 0);
    }
    if (!(count > 0 && count <= 64 && table && Readable(table, 24))) return 0;
    return prog;
}

std::uint64_t CurrentProgram(std::uintptr_t base) {
    static int cached_slot = -1;
    if (cached_slot >= 0) {
        if (std::uint64_t p = ProgramVia(base, cached_slot)) return p;
    }
    static bool dumped = false;
    for (int k = 0; k < 128; ++k) {
        if (!dumped && k < 24) {
            const std::uintptr_t blk = BlockAt(k);
            const std::uintptr_t ctx = blk ? Rd64(blk + 0x1478) : 0;
            const std::uintptr_t vt = (ctx && Readable(ctx, 8)) ? Rd64(ctx) : 0;
            const std::uintptr_t f4 = (vt && Readable(vt + 0x20, 8)) ? Rd64(vt + 0x20) : 0;
            Logf("body: tls slot %d block 0x%llX ctx 0x%llX vt 0x%llX f4 0x%llX", k,
                 (unsigned long long)blk, (unsigned long long)ctx, (unsigned long long)vt, (unsigned long long)f4);
            if (k == 23) dumped = true;
        }
        if (std::uint64_t p = ProgramVia(base, k)) {
            if (k != cached_slot) Logf("body: the game's own TLS slot is %d (not 16)", k);
            cached_slot = k;
            return p;
        }
    }
    return 0;
}

std::uint32_t TokenFor(std::uint64_t prog, std::uint64_t type_hash) {
    const std::uint64_t tab = Rd64(prog + 0x148);
    const std::uint32_t count = Rd32(prog + 0x144);
    for (std::uint32_t i = 0; i < count && i < 64; ++i) {
        const std::uint64_t e = tab + i * 24ull;
        if (!Readable(e, 24)) break;
        const std::uint64_t recs = Rd64(Rd64(e) + 0x30);
        const std::uint32_t begin = Rd32(e + 0x10), end = Rd32(e + 0x14);
        if (!recs || end <= begin || end - begin > 200000) continue;
        for (std::uint32_t first = begin; first < end; first += 1024) {
            const std::uint32_t n = std::min<std::uint32_t>(1024, end - first);
            const std::uint64_t blk = recs + static_cast<std::uint64_t>(first - begin) * 136;
            if (!Readable(blk, static_cast<std::size_t>(n) * 136)) break;
            for (std::uint32_t t = 0; t < n; ++t) {
                if (*reinterpret_cast<std::uint64_t*>(blk + static_cast<std::uint64_t>(t) * 136 + 0x10) == type_hash) {
                    return first + t;
                }
            }
        }
    }
    return 0;
}

std::uint64_t ResolveStrong(std::uint32_t handle) {
    const std::uintptr_t blk = BlockAt(0);
    std::uint64_t heap = 0, slots = 0;
    std::uint32_t stride = 0;
    for (int slot = 0; slot < 128; ++slot) {
        const std::uintptr_t b = BlockAt(slot);
        if (!b) continue;
        heap = Rd64(b + 0x1470);
        if (!heap) continue;
        slots = Rd64(heap + 0x1610);
        stride = Rd32(heap + 0x161C);
        if (slots && stride) break;
    }
    if (!slots || !stride) return 0;
    return Rd64(slots + static_cast<std::uint64_t>((handle >> 4) & 0xFFFFFF) * stride) & 0x00FFFFFFFFFFFFFFull;
}


// CREATE_PED through the token route, then wait for the task to finish and read the entity at +0x28.
shvi_entity_ref CreatePedToken(std::uint64_t model, float x, float y, float z, float heading) {
    shvi_entity_ref out{};
    const std::uintptr_t base = TitleBase();
    if (!base) return out;
    const std::uint64_t prog = CurrentProgram(base);
    if (!prog) { Logf("body: no script program found on any TLS slot"); return out; }
    const std::uint32_t token = TokenFor(prog, kPedTaskHash);
    if (!token) { Logf("body: this script program has no ped task type"); return out; }

    std::uint64_t cells[14] = {};
    cells[0] = model;
    float pos[4] = {x, y, z, 0.0f};
    std::memcpy(&cells[1], pos, 16);
    std::memcpy(&cells[3], &heading, 4);
    cells[4] = 1; cells[6] = 1;
    cells[9] = static_cast<std::uint32_t>(-15793149);
    cells[10] = 1;
    cells[13] = token;

    g_api->native_init(kCreatePedNative);
    for (std::uint64_t c : cells) g_api->native_push64(c);
    const std::uint64_t* task_ptr = g_api->native_call();
    const std::uint64_t task = task_ptr ? *task_ptr : 0;
    if (!Readable(task, 0x40)) { Logf("body: the create native returned no task"); return out; }

    // hold the task strongly, then wait until it reports finished
    std::uint64_t holder[4] = {};
    using PinFn = void (*)(void*, void*);
    reinterpret_cast<PinFn>(base + kPinRva)(holder, reinterpret_cast<void*>(task));
    const std::uint32_t handle = static_cast<std::uint32_t>(holder[0]);
    if (!handle) { Logf("body: could not hold the task"); return out; }

    for (int frame = 0; frame < kMaxFrames; ++frame) {
        const std::uint64_t at = ResolveStrong(handle);
        if (at && Readable(at, 0x40)) {
            const std::uint64_t* q = reinterpret_cast<const std::uint64_t*>(at);
            if (((q[2] >> 16) & 0xFF) == 5) {
                reinterpret_cast<PinFn>(base + kUnpinRva)(holder, nullptr);
                const std::uint64_t err = q[4];
                out.lo = q[5];
                out.hi = q[6];
                if (err) Logf("body: the game refused the create (err %llu)", (unsigned long long)err);
                else Logf("body: token create ok: 0x%llX:0x%llX", (unsigned long long)out.lo, (unsigned long long)out.hi);
                return out;
            }
        }
        Sleep(0);
    }
    Logf("body: the token task was still running after %d frames (left pinned)", kMaxFrames);
    return out;
}

// --- creation through the engine functions (viper_port's route) --------------------------------
// No script wrapper here: PedParamsInit -> CreatePedFromParams -> PedPostCreate, then the streaming
// reference the params block holds is released. This is what works at any coordinate.
constexpr std::uintptr_t kPedParamsInitRva = 0x9ac2e0;
constexpr std::uintptr_t kCreatePedFromParamsRva = 0x3b6a750;
constexpr std::uintptr_t kPedPostCreateRva = 0x128ac60;
constexpr std::uintptr_t kStreamingRefReleaseRva = 0x50cb0e0;

#ifdef _MSC_VER
#define ALIGN32 __declspec(align(32))
#else
#define ALIGN32 alignas(32)
#endif

// Creates a ped with the engine's own entry point. Returns the ped pointer, or 0.
std::uintptr_t CreatePedEngine(std::uint64_t model, float x, float y, float z, float heading) {
    const std::uintptr_t base = TitleBase();
    if (!base) return 0;
    using InitFn = void (*)(void* block, const std::uint32_t* model, const float* matrix);
    using CreateFn = std::uintptr_t (*)(void* block);
    using PostFn = void (*)(std::uintptr_t ped, int a, unsigned char b);
    using ReleaseFn = void (*)(std::uintptr_t ref, std::uintptr_t where);
    const auto init = reinterpret_cast<InitFn>(base + kPedParamsInitRva);
    const auto create = reinterpret_cast<CreateFn>(base + kCreatePedFromParamsRva);
    const auto post = reinterpret_cast<PostFn>(base + kPedPostCreateRva);
    const auto release = reinterpret_cast<ReleaseFn>(base + kStreamingRefReleaseRva);

    ALIGN32 static unsigned char block[0x400];
    std::memset(block, 0, sizeof(block));
    const float s = std::sin(heading), c = std::cos(heading);
    const float m[16] = {c, s, 0, 0, -s, c, 0, 0, 0, 0, 1, 0, x, y, z, 0};
    const std::uint32_t model32 = static_cast<std::uint32_t>(model);
    init(block, &model32, m);

    auto put = [&](std::size_t off, const void* v, std::size_t n) { std::memcpy(block + off, v, n); };
    const std::uint16_t kind = 1, etype = 6;
    const std::uint32_t source = 7;
    put(0x00, &kind, 2);
    put(0x04, &source, 4);
    put(0x08, &etype, 2);
    block[0x60] = 0;
    block[0x64] = 1;
    block[0x69] = 1;

    const std::uintptr_t ped = create(block);
    if (ped) post(ped, 0, 0);
    std::uintptr_t ref = 0;
    std::memcpy(&ref, block + 0x130, 8);
    if (ref) release(ref, reinterpret_cast<std::uintptr_t>(block) + 0x130);
    std::memset(block + 0x130, 0, 8);
    Logf("body: engine ped 0x%llX for model 0x%llX at %.1f %.1f %.1f", (unsigned long long)ped,
         (unsigned long long)model, x, y, z);
    return ped;
}

// --- creation ---------------------------------------------------------------------------------
// Asks the game's wrapper for a ped of `model` at (x, y, z). Returns the task, or 0.
std::uint64_t CreatePed(std::uint64_t model, float x, float y, float z, float heading) {
    std::uint64_t args[13] = {};
    args[0] = model;
    args[1] = PackXY(x, y);
    args[2] = FloatBits(z);
    args[3] = FloatBits(heading);
    args[6] = 1;   // the flags a shipped script sets
    args[10] = 1;
    std::uint64_t task = 0;
    int rc = 0;
    {
        InstanceGate inst;   // create as a live script thread, so "owner instance" is not 0
        VtableGate gate;     // and with its may-create slot permissive
        rc = g_api->script_function_call(kNativeProgram, kCreatePedFn, args, 13, &task, 1);
        if (!inst.swapped) Logf("body: no live script thread was found to create from");
    }
    const int status = TaskStatus(task);
    Logf("body: creation model 0x%llX at %.1f %.1f %.1f -> rc=%d task=0x%llX status=%d",
         static_cast<unsigned long long>(model), x, y, z, rc,
         static_cast<unsigned long long>(task), status);
    if (rc != SHVI_OK || task == 0) return 0;
    // Pin before anything else: the task is weakly held by default and would be reclaimed.
    std::uint64_t pin = 0;
    if (g_api->script_object_pin) {
        const int prc = g_api->script_object_pin(task, &pin);
        if (prc == 0) g_pendingPin = pin;
        Logf("body: pin task -> rc=%d pin=0x%llX", prc, static_cast<unsigned long long>(pin));
    } else {
        Logf("body: this core has no script_object_pin; the task may be reclaimed");
    }
    return task;
}

void Drop() {
    g_body[0] = g_body[1] = 0;
    g_pendingTask = 0;
    g_pendingSince = 0;
    g_attempts = 0;
    Logf("body: dropped; the next attempt may create a new one");
}

// --- locomotion -------------------------------------------------------------------------------
// The ped walks because it is given a task, not because its coordinates are written.

// Keeps the body alive: a ped created through the engine without an owner is culled almost at once.
void KeepEntity(const shvi_entity_ref& e) {
    if (!e.lo && !e.hi) return;
    const auto call1 = [&](const char* name, std::initializer_list<std::uint64_t> args) {
        g_api->native_init(shvi::sdk::EngineHash(name));
        g_api->native_push64(e.lo);
        g_api->native_push64(e.hi);
        for (auto v : args) g_api->native_push64(v);
        g_api->native_call();
    };
    call1("SET_ENTITY_AS_MISSION_ENTITY", {1, 1});
    call1("SET_ENTITY_VISIBLE", {1});
    call1("SET_ENTITY_INVINCIBLE", {1});
}

// direct placement (not a task): used to move a freshly created body to the join place
void MoveEntity(const shvi_entity_ref& e, const float pos[3]) {
    if (!e.lo && !e.hi) return;
    if (!g_api->native_init) return;
    g_api->native_init(shvi::sdk::EngineHash("SET_ENTITY_COORDS"));
    g_api->native_push64(e.lo);
    g_api->native_push64(e.hi);
    g_api->native_push64(PackXY(pos[0], pos[1]));
    g_api->native_push64(FloatBits(pos[2]));
    g_api->native_push64(0); g_api->native_push64(0); g_api->native_push64(0);
    g_api->native_push64(1); g_api->native_push64(0);
    g_api->native_call();
}

void DriveTo(const shvi_entity_ref& body, float x, float y, float z, float speed) {
    g_api->native_init(shvi::sdk::EngineHash("TASK_GO_TO_COORD_ANY_MEANS"));
    g_api->native_push64(body.lo);
    g_api->native_push64(body.hi);
    g_api->native_push64(PackXY(x, y));
    g_api->native_push64(FloatBits(z));
    g_api->native_push64(FloatBits(speed));  // move blend ratio: 1 walks, 2 jogs, 3 sprints
    g_api->native_push64(0);                 // no vehicle (Entity is two cells)
    g_api->native_push64(0);
    g_api->native_push64(1);                 // keep moving
    g_api->native_push64(0);                 // no heading hash
    g_api->native_push64(FloatBits(0.5f));   // slide-to distance
    g_api->native_call();
}

void SetBlend(const shvi_entity_ref& body, float blend) {
    g_api->native_init(shvi::sdk::EngineHash("SET_PED_DESIRED_MOVE_BLEND_RATIO"));
    g_api->native_push64(body.lo);
    g_api->native_push64(body.hi);
    g_api->native_push64(FloatBits(blend));
    g_api->native_call();
}

// --- probe ------------------------------------------------------------------------------------
// What the build reports about its own player slots: the facts "a second player" rests on.
void Probe() {
    auto call0 = [](const char* name) -> std::uint64_t {
        g_api->native_init(shvi::sdk::EngineHash(name));
        std::uint64_t* r = g_api->native_call();
        return r ? r[0] : 0;
    };
    auto call1 = [](const char* name, std::uint64_t a) -> std::uint64_t {
        g_api->native_init(shvi::sdk::EngineHash(name));
        g_api->native_push64(a);
        std::uint64_t* r = g_api->native_call();
        return r ? r[0] : 0;
    };
    for (int i = 0; i < 2; ++i) {
        const std::uint64_t ped = call1("GET_PLAYER_PED", static_cast<std::uint64_t>(i));
        Logf("body probe: player %d ped=0x%llX playing=%llu valid=%llu active=%llu participant=%llu", i,
             static_cast<unsigned long long>(ped),
             static_cast<unsigned long long>(call1("IS_PLAYER_PLAYING", static_cast<std::uint64_t>(i))),
             static_cast<unsigned long long>(call1("NETWORK_IS_PLAYER_INDEX_VALID", static_cast<std::uint64_t>(i))),
             static_cast<unsigned long long>(call1("NETWORK_IS_PLAYER_ACTIVE", static_cast<std::uint64_t>(i))),
             static_cast<unsigned long long>(call1("NETWORK_IS_PLAYER_A_PARTICIPANT", static_cast<std::uint64_t>(i))));
    }
    Logf("body probe: secondary player ped=0x%llX, local index=%llu",
         static_cast<unsigned long long>(call0("VI_GET_SECONDARY_PLAYER_PED")),
         static_cast<unsigned long long>(call0("GET_PLAYER_INDEX")));
}

// --- keys -------------------------------------------------------------------------------------
void OnKey(std::uint32_t vk, int down, void*) {
    if (down == 0) return;
    if (vk == 0x78) g_createRequest.store(1);  // F9: create (again)
    if (vk == 0x79) g_dropRequest.store(1);    // F10: drop the body
    if (vk == 0x7A) g_probeRequest.store(1);   // F11: probe the player slots
}

// --- config -----------------------------------------------------------------------------------
void ReadConfig() {
    char path[MAX_PATH] = {};
    shvi_mod_data_dir(path, sizeof(path));
    std::string file = std::string(path) + "body_spawn.ini";
    std::FILE* f = std::fopen(file.c_str(), "rb");
    if (f == nullptr) {
        Logf("body: no body_spawn.ini; using the built-in defaults");
        return;
    }
    char line[256];
    while (std::fgets(line, sizeof(line), f) != nullptr) {
        char key[64] = {}, value[128] = {};
        if (std::sscanf(line, "%63[^=]=%127s", key, value) != 2) continue;
        if (std::strcmp(key, "model") == 0) g_settings.model = std::strtoull(value, nullptr, 0);
        else if (std::strcmp(key, "attempts") == 0) g_settings.attempts = std::atoi(value);
        else if (std::strcmp(key, "intervalMs") == 0) g_settings.intervalMs = std::atoi(value);
        else if (std::strcmp(key, "followDistance") == 0) g_settings.followDistance = static_cast<float>(std::atof(value));
        else if (std::strcmp(key, "autoCreate") == 0) g_settings.autoCreate = std::atoi(value) != 0;
        else if (std::strcmp(key, "peerPort") == 0) g_settings.peerPort = std::atoi(value);
    }
    std::fclose(f);
    Logf("body: config model=0x%llX attempts=%d intervalMs=%d follow=%.1f auto=%d peerPort=%d",
         static_cast<unsigned long long>(g_settings.model), g_settings.attempts, g_settings.intervalMs,
         g_settings.followDistance, g_settings.autoCreate ? 1 : 0, g_settings.peerPort);
}

// --- the title's once-a-frame update: create inside it ---------------------------------------
// ghst-trainer runs its engine calls from a hook of the title's cheat-input call, not from a script
// fiber; "may-create" is answered per calling context, so this is where the creation has to happen.
constexpr std::uintptr_t kPadCallSiteRva = 0x1BAE8A4;
constexpr std::uintptr_t kPadFunctionRva = 0x1BAE8B0;
static std::atomic<int> g_hookCreatePending{0};
static float g_here[3] = {};   // the player's place, written by the script loop
static bool g_hookInstalled = false;

void HookBody() {
    if (g_hookCreatePending.exchange(0) == 0) return;
    if (g_body[0] != 0 || g_body[1] != 0) return;
    g_createRequest.store(1);   // arm only; the script fiber performs the create (Kerosene's way)
}

bool InstallUpdateHook() {
    if (g_hookInstalled) return true;
    const std::uintptr_t base = TitleBase();
    if (!base) { Logf("body: hook: no title image"); return false; }
    unsigned char* site = reinterpret_cast<unsigned char*>(base + kPadCallSiteRva);
    const std::uintptr_t original = base + kPadFunctionRva;
    __try {
        if (site[0] != 0xE8 || site[1] != 0x07 || site[2] || site[3] || site[4]) {
            Logf("body: hook: the call site is not call+7");
            return false;
        }
    } __except (EXCEPTION_EXECUTE_HANDLER) { return false; }

    unsigned char* stub = nullptr;
    for (int i = 1; i <= 0x700 && !stub; ++i) {
        for (int dir = -1; dir <= 1 && !stub; dir += 2) {
            const std::uintptr_t at = reinterpret_cast<std::uintptr_t>(site) + dir * (std::uintptr_t)i * 0x10000;
            void* mem = VirtualAlloc(reinterpret_cast<void*>(at), 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
            if (mem) stub = static_cast<unsigned char*>(mem);
        }
    }
    if (!stub) { Logf("body: hook: no memory near the site"); return false; }

    unsigned char code[96] = {};
    int n = 0;
    const auto emit = [&](std::initializer_list<unsigned char> b) { for (auto v : b) code[n++] = v; };
    const auto emit64 = [&](std::uintptr_t v) { for (int k = 0; k < 8; ++k) code[n++] = static_cast<unsigned char>((v >> (8 * k)) & 0xFF); };
    emit({0x50, 0x51, 0x52});
    emit({0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53});
    emit({0x48, 0x83, 0xEC, 0x30});
    emit({0x48, 0xB8}); emit64(original);
    emit({0xFF, 0xD0});
    emit({0x48, 0x89, 0x44, 0x24, 0x20});
    emit({0x48, 0xB8}); emit64(reinterpret_cast<std::uintptr_t>(&HookBody));
    emit({0xFF, 0xD0});
    emit({0x48, 0x8B, 0x44, 0x24, 0x20});
    emit({0x48, 0x83, 0xC4, 0x30});
    emit({0x41, 0x5B, 0x41, 0x5A, 0x41, 0x59, 0x41, 0x58, 0x5A, 0x59, 0x58});
    emit({0xC3});
    std::memcpy(stub, code, n);
    FlushInstructionCache(GetCurrentProcess(), stub, n);

    const std::int32_t rel = static_cast<std::int32_t>(reinterpret_cast<std::uintptr_t>(stub) - (reinterpret_cast<std::uintptr_t>(site) + 5));
    DWORD old = 0;
    if (!VirtualProtect(site, 5, PAGE_EXECUTE_READWRITE, &old)) { Logf("body: hook: the site is not writable"); return false; }
    std::memcpy(site + 1, &rel, 4);
    VirtualProtect(site, 5, old, &old);
    FlushInstructionCache(GetCurrentProcess(), site, 5);
    g_hookInstalled = true;
    Logf("body: hooked the title's update call at +0x%llX -> stub 0x%llX", (unsigned long long)kPadCallSiteRva,
         (unsigned long long)reinterpret_cast<std::uintptr_t>(stub));
    return true;
}

// --- the peer's UDP poses ---------------------------------------------------------------------
void OpenPeerSocket() {
    WSADATA wsa{};
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) { Logf("body: WSAStartup failed; the peer's poses are ignored"); return; }
    g_sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (g_sock == INVALID_SOCKET) { Logf("body: no UDP socket (%d)", WSAGetLastError()); return; }
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_ANY);
    addr.sin_port = htons(static_cast<unsigned short>(g_settings.peerPort));
    if (bind(g_sock, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0) {
        Logf("body: cannot bind UDP %d (%d)", g_settings.peerPort, WSAGetLastError());
        closesocket(g_sock);
        g_sock = INVALID_SOCKET;
        return;
    }
    Logf("body: listening for the peer's poses on UDP %d (16 bytes: x y z heading), receive thread", g_settings.peerPort);
    std::thread([] {
        for (;;) {
            fd_set set;
            FD_ZERO(&set);
            FD_SET(g_sock, &set);
            timeval tv{0, 100000};   // 100 ms, so the thread can also notice a closed socket
            if (select(0, &set, nullptr, nullptr, &tv) <= 0) continue;
            float packet[4] = {};
            sockaddr_in from{};
            int fromLen = sizeof(from);
            const int n = recvfrom(g_sock, reinterpret_cast<char*>(packet), sizeof(packet), 0,
                                   reinterpret_cast<sockaddr*>(&from), &fromLen);
            if (n == 4) {
                unsigned magic = 0;
                std::memcpy(&magic, packet, 4);
                if (n == 4 && magic == 0x474E5242u) {   // "BRNG": bring the body to the player
                    if (g_body[0] || g_body[1]) {
                        const shvi_entity_ref me = Player();
                        float at[3] = {};
                        if (CoordsOf(me, at)) {
                            const shvi_entity_ref body{g_body[0], g_body[1]};
                            MoveEntity(body, at);
                            Logf("body: brought to the player at %.1f %.1f %.1f", at[0], at[1], at[2]);
                        }
                    } else {
                        Logf("body: bring requested, but there is no body yet");
                    }
                    continue;
                }
                if (n == 16 && magic == 0x4E575053u) {   // "SPWN": the join place
                    float f[3] = {};
                    std::memcpy(f, packet + 4, 12);
                    g_spawn[0] = f[0]; g_spawn[1] = f[1]; g_spawn[2] = f[2];
                    g_spawnValid = true;
                    Logf("body: join place from the co-op mod: %.1f %.1f %.1f", f[0], f[1], f[2]);
                    continue;
                }
                if (magic == 0x41455243u && !kEnableHook) {   // "CREA"
                    Logf("body: create requested (hook/gate disabled for stability); arming the script loop");
                    g_createArmed = true;
                    continue;
                }
                if (magic == 0x41455243u) {   // "CREA"
                    if (g_body[0] != 0 || g_body[1] != 0) {
                        Logf("body: already have one, ignoring the create request");
                        continue;
                    }
                    if (!g_hookInstalled && !InstallUpdateHook()) {
                        Logf("body: create requested, but the update hook is not in place");
                        g_createRequest.store(1);
                    } else {
                        g_hookCreatePending.store(1);
                        Logf("body: create requested over UDP (via the update hook)");
                    }
                }
                continue;
            }
            if (n != static_cast<int>(sizeof(packet))) continue;
            if (!std::isfinite(packet[0]) || !std::isfinite(packet[1]) || !std::isfinite(packet[2])) continue;
            if (g_peerPackets == 0) {
                char ip[32] = {};
                inet_ntop(AF_INET, &from.sin_addr, ip, sizeof(ip));
                Logf("body: first pose from %s:%u at %.1f %.1f %.1f", ip, ntohs(from.sin_port), packet[0], packet[1], packet[2]);
            }
            g_peer[0] = packet[0]; g_peer[1] = packet[1]; g_peer[2] = packet[2]; g_peer[3] = packet[3];
            g_peerAt = GetTickCount64();
            ++g_peerPackets;
        }
    }).detach();
}


// --- the script -------------------------------------------------------------------------------
void ScriptMain(void*) {
    ReadConfig();
    if (SHVI_API_HAS(g_api, keyboard_register)) {
        g_api->keyboard_register(OnKey, nullptr);
        Logf("body: keys F9 create, F10 drop, F11 probe");
    }
    OpenPeerSocket();
    Logf("body: up (model 0x%llX)", static_cast<unsigned long long>(g_settings.model));

    std::uint64_t lastDrive = 0;
    std::uint64_t lastReport = 0;
    std::uint64_t tick = 0;
    int jitter = g_settings.intervalMs;

    for (;;) {
        const std::uint64_t now = GetTickCount64();
        const shvi_entity_ref me = Player();
        float at[3] = {};
        const bool known = CoordsOf(me, at);
        if (known) { g_here[0] = at[0]; g_here[1] = at[1]; g_here[2] = at[2]; }
        const float heading = known ? HeadingOf(me) : 0.0f;

        if (g_probeRequest.exchange(0) != 0) Probe();
        if (g_dropRequest.exchange(0) != 0) Drop();
        if (g_createRequest.exchange(0) != 0) {
        g_attempts = 0;
        g_createArmed = true;   // a peer asked for a body: keep trying until one exists
        Logf("body: creation armed");
    }

        // A task that was accepted completes a few hundred milliseconds later: its reference is
        // the body. A task that answers 5 straight away was refused, and the next attempt may ask.
        if ((g_body[0] == 0 && g_body[1] == 0) && g_pendingTask != 0) {
            shvi_entity_ref made{};
            const int status = TaskStatus(g_pendingTask);
            if (TaskRef(g_pendingTask, &made)) {
                g_body[0] = made.lo;
                g_body[1] = made.hi;
                float p[3] = {};
                CoordsOf(made, p);
                Logf("body: created 0x%llX:0x%llX at %.1f %.1f %.1f model 0x%llX",
                     static_cast<unsigned long long>(made.lo), static_cast<unsigned long long>(made.hi),
                     p[0], p[1], p[2], static_cast<unsigned long long>(ModelOf(made)));
                if (g_pendingPin && g_api->script_object_unpin) g_api->script_object_unpin(g_pendingPin);
                g_pendingPin = 0;
                g_pendingTask = 0;
                g_pendingSince = 0;
            } else if (status == 5) {
                // refused: give the pin slot back, otherwise a few dozen attempts fill the strong
                // handle table and every later request is refused for that reason alone
                if (g_pendingPin && g_api->script_object_unpin) g_api->script_object_unpin(g_pendingPin);
                g_pendingPin = 0;
                g_pendingTask = 0;
                g_pendingSince = 0;
            } else if (g_pendingSince != 0 && now - g_pendingSince > 3000) {
                Logf("body: the task stayed running with no reference; asking again");
                if (g_pendingPin && g_api->script_object_unpin) g_api->script_object_unpin(g_pendingPin);
                g_pendingPin = 0;
                g_pendingTask = 0;
                g_pendingSince = 0;
            }
        }

        // Creation: one request at a time, bounded, jittered — the gate is per-tick.
        if (g_body[0] != 0 || g_body[1] != 0) g_createArmed = false;
          const bool wantsBody = g_settings.autoCreate || g_attempts > 0 || g_createArmed;   // every frame, as ped::tick does
          if (wantsBody && g_body[0] == 0 && g_body[1] == 0 && g_attempts == 0 && TryAdopt()) {
              g_createArmed = false;
              Logf("body: the body is an existing ped; creation is not needed");
          }
        if ((g_body[0] == 0 && g_body[1] == 0) && g_pendingTask == 0 && known && wantsBody &&
            now - g_lastAttempt >= static_cast<std::uint64_t>(jitter)) {
            if (g_attempts >= g_settings.attempts) {
                g_attempts = 0;
                Logf("body: a round of %d attempts went by without an accepted request; starting another",
                     g_settings.attempts);
            }
            ++g_attempts;
            g_lastAttempt = now;
            jitter = g_settings.intervalMs + static_cast<int>(now % 400);
            Logf("body: attempt %d of %d", g_attempts, g_settings.attempts);
            const float* use = g_spawnValid ? g_spawn : at;
              // first the route that is known to work in this very game (ghst-trainer's ped spawn):
              // PedParamsInit -> CreatePedFromParams -> PedPostCreate
              const std::uintptr_t ped = CreatePedEngine(g_settings.model, use[0], use[1], use[2], heading);
              if (ped) {
                  g_body[0] = ped;
                  g_body[1] = 0;
                  g_createArmed = false;
                  KeepEntity(shvi_entity_ref{g_body[0], g_body[1]});
                  Logf("body: created through CreatePedFromParams at %.1f %.1f %.1f", use[0], use[1], use[2]);
                  if (g_spawnValid) {
                      float pos[3] = {g_spawn[0], g_spawn[1], g_spawn[2]};
                      MoveEntity(shvi_entity_ref{g_body[0], g_body[1]}, pos);
                  }
              } else {
                  // then the token route (Kerosene)
                  // Kerosene requests the model, then waits in a job fiber; a script callback must not block,
              // so the wait is a per-tick state machine instead
              static int model_state = 0;      // 0 = not requested, 1 = waiting, 2 = ready
              static std::uint64_t model_key = 0;
              if (model_key != g_settings.model) { model_key = g_settings.model; model_state = 0; }
              if (model_state == 0) {
                  Invoke2(kRequestModel, g_settings.model, 0);
                  model_state = 1;
                  Logf("body: model 0x%016llX requested", (unsigned long long)g_settings.model);
              }
              if (model_state == 1 && Invoke1(kHasModelLoaded, g_settings.model)) {
                  model_state = 2;
                  const bool is_ped = Invoke1(0x292E82253C0F6216ull, g_settings.model);   // IS_MODEL_A_PED
                  Logf("body: model 0x%016llX loaded, is_ped %d", (unsigned long long)g_settings.model, is_ped ? 1 : 0);
                  if (!is_ped) { model_state = 0; continue; }
              }
              if (model_state != 2) { g_pendingSince = now; continue; }
              const shvi_entity_ref tok = CreatePedToken(g_settings.model, use[0], use[1], use[2], heading);
              if (tok.lo || tok.hi) { model_state = 0; ReleaseModel(g_settings.model); }
                  if (tok.lo || tok.hi) {
                      g_body[0] = tok.lo; g_body[1] = tok.hi;
                      g_createArmed = false;
                      KeepEntity(shvi_entity_ref{g_body[0], g_body[1]});
                      Logf("body: created through the ped task token at %.1f %.1f %.1f", use[0], use[1], use[2]);
                      if (g_spawnValid) {
                          float p2[3] = {g_spawn[0], g_spawn[1], g_spawn[2]};
                          MoveEntity(shvi_entity_ref{g_body[0], g_body[1]}, p2);
                      }
                  } else {
                      g_pendingTask = CreatePed(g_settings.model, use[0], use[1], use[2], heading);
                  }
              }

            g_pendingSince = now;
        }

        const bool peerFresh = g_peerAt != 0 && now - g_peerAt < 2000;

        // Standing still is a task too. With the peer's pose in hand the body walks to it; without
        // one it walks to the spot behind the player.
        if ((g_body[0] || g_body[1]) && (known || peerFresh) && now - lastDrive >= 33) {
            lastDrive = now;
            const float rad = heading * 3.14159265f / 180.0f;
            const float fx = -std::sin(rad), fy = std::cos(rad);
            const float tx = peerFresh ? g_peer[0] : at[0] - fx * g_settings.followDistance;
            const float ty = peerFresh ? g_peer[1] : at[1] - fy * g_settings.followDistance;
            float bp[3] = {};
            const shvi_entity_ref body{g_body[0], g_body[1]};
            const bool haveBody = CoordsOf(body, bp);
            const float d = haveBody ? std::sqrt((tx - bp[0]) * (tx - bp[0]) + (ty - bp[1]) * (ty - bp[1])) : 0.0f;
            const float blend = d > 12.0f ? 3.0f : (d > 4.0f ? 2.0f : 1.0f);
            SetBlend(body, blend);
            DriveTo(body, tx, ty, peerFresh ? g_peer[2] : at[2], blend);
        }

        if (now - lastReport > 2000) {
            lastReport = now;
            float bp[3] = {};
            const bool have = (g_body[0] || g_body[1]) && CoordsOf(shvi_entity_ref{g_body[0], g_body[1]}, bp);
            Logf("body: self %.1f %.1f %.1f | body %s %.1f %.1f %.1f | attempts %d | peer %s %u",
                 at[0], at[1], at[2], have ? "" : "(none)", bp[0], bp[1], bp[2], g_attempts,
                 peerFresh ? "live" : "none", g_peerPackets);
        }

        ++tick;
        g_api->script_wait(16);
    }
}

}  // namespace

extern "C" SHVI_PLUGIN_EXPORT int shvi_plugin_load(const shvi_api* a) {
    if (!shvi_api_compatible(a)) return SHVI_E_ABI_MISMATCH;
    g_api = a;
    shvi::api() = a;
    return a->script_register(SHVI_THIS_MODULE, ScriptMain, nullptr);
}
