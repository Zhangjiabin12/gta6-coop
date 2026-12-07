// CoopBody - the co-op mod's peer body, made on ViceHook (the host Kerosene uses successfully).
// Protocol on UDP 127.0.0.1:27122 (from coop.asi):
//   CREA (4)                  make the peer's body
//   SPWN + f32 x,y,z (16)     where the body belongs (the session spawn)
//   POSE + f32 x,y,z,heading (20)  where the peer is now (>100 m is ignored)
//   KILL (4)                  the peer left: delete the body
// and back on 127.0.0.1:27123: BODY + f32 x,y,z (16), the body's own position for the name label.
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <psapi.h>
#include <algorithm>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <cmath>
#include <cstdint>
#include "main.h"
#include "types.h"
#include "natives.h"
#include "nativecaller.h"

#pragma comment(lib, "ws2_32.lib")

namespace {
FILE* g_log = nullptr;
void logf(const char* fmt, ...) {
    if (!g_log) {
        g_log = fopen("mods\\CoopBody.log", "a");
        if (!g_log) return;
    }
    SYSTEMTIME t; GetLocalTime(&t);
    fprintf(g_log, "[%02d:%02d:%02d.%03d] ", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds);
    va_list ap; va_start(ap, fmt); vfprintf(g_log, fmt, ap); va_end(ap);
    fputc('\n', g_log); fflush(g_log);
}

std::uintptr_t ImageBase() {
    HMODULE mods[512]; DWORD need = 0;
    if (!EnumProcessModules(GetCurrentProcess(), mods, sizeof(mods), &need)) return 0;
    for (DWORD i = 0; i < need / sizeof(HMODULE); ++i) {
        wchar_t name[MAX_PATH] = {};
        if (!GetModuleBaseNameW(GetCurrentProcess(), mods[i], name, MAX_PATH)) continue;
        if (wcsstr(name, L"larp-image") || wcsstr(name, L"game_scarlett")) return reinterpret_cast<std::uintptr_t>(mods[i]);
    }
    return 0;
}
bool readable(std::uintptr_t p, size_t n) {
    if (p < 0x10000) return false;
    MEMORY_BASIC_INFORMATION mi{};
    if (!VirtualQuery((void*)p, &mi, sizeof(mi))) return false;
    return mi.State == MEM_COMMIT && !(mi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) && (mi.Protect & 0xEE);
}
std::uint64_t rd64(std::uintptr_t p) { return readable(p, 8) ? *(std::uint64_t*)p : 0; }
std::uint32_t rd32(std::uintptr_t p) { return readable(p, 4) ? *(std::uint32_t*)p : 0; }
std::uintptr_t blockAt(int slot) { return rd64((std::uintptr_t)__readgsqword(0x58) + (std::uint64_t)slot * 8); }
std::uint64_t programVia(std::uintptr_t base, int slot) {
    const std::uintptr_t blk = blockAt(slot);
    const std::uintptr_t ctx = blk ? rd64(blk + 0x1478) : 0;
    const std::uintptr_t vt = (ctx && readable(ctx, 8)) ? rd64(ctx) : 0;
    const std::uintptr_t f4 = (vt && vt >= base && vt < base + 0x10000000) ? rd64(vt + 0x20) : 0;
    if (!f4 || f4 < base || f4 >= base + 0x10000000) return 0;
    std::uint64_t prog = 0;
    __try { prog = ((std::uint64_t(*)(std::uintptr_t))f4)(ctx); } __except (EXCEPTION_EXECUTE_HANDLER) { return 0; }
    const std::uint32_t count = prog ? rd32(prog + 0x144) : 0;
    if (!(count > 0 && count <= 64 && prog && readable(rd64(prog + 0x148), 24))) return 0;
    return prog;
}
int g_slot = -1;   // the TLS slot whose block carries the script context (Kerosene caches this too)
std::uint64_t currentProgram(std::uintptr_t base) {
    if (g_slot >= 0) {
        if (std::uint64_t p = programVia(base, g_slot)) return p;
    }
    for (int k = 0; k < 128; ++k) {
        if (std::uint64_t p = programVia(base, k)) { g_slot = k; return p; }
    }
    return 0;
}
std::uint32_t tokenFor(std::uint64_t prog, std::uint64_t typeHash) {
    const std::uint64_t tab = rd64(prog + 0x148);
    const std::uint32_t count = rd32(prog + 0x144);
    for (std::uint32_t i = 0; i < count && i < 64; ++i) {
        const std::uint64_t e = tab + i * 24ull;
        if (!readable(e, 24)) break;
        const std::uint64_t recs = rd64(rd64(e) + 0x30);
        const std::uint32_t begin = rd32(e + 0x10), end = rd32(e + 0x14);
        if (!recs || end <= begin || end - begin > 200000) continue;
        for (std::uint32_t first = begin; first < end; first += 1024) {
            const std::uint32_t n = std::min<std::uint32_t>(1024u, end - first);
            const std::uint64_t blk = recs + (std::uint64_t)(first - begin) * 136;
            if (!readable(blk, (size_t)n * 136)) break;
            for (std::uint32_t t = 0; t < n; ++t)
                if (*(std::uint64_t*)(blk + (std::uint64_t)t * 136 + 0x10) == typeHash) return first + t;
        }
    }
    return 0;
}
std::uint64_t resolveStrong(std::uint32_t handle) {
    // the block of the slot that carries the script context, exactly as Kerosene's resolveStrong does
    const std::uintptr_t b = blockAt(g_slot >= 0 ? g_slot : 0);
    if (!b) return 0;
    const std::uint64_t heap = rd64(b + 0x1470);
    if (!heap) return 0;
    const std::uint64_t slots = rd64(heap + 0x1610);
    const std::uint32_t stride = rd32(heap + 0x161C);
    if (!slots || !stride) return 0;
    return rd64(slots + (std::uint64_t)((handle >> 4) & 0xFFFFFF) * stride) & 0x00FFFFFFFFFFFFFFull;
}

constexpr std::uintptr_t kPinRva = 0x381A110, kUnpinRva = 0x205D410;
constexpr std::uint64_t kPedTaskHash = 0x50C400F33D4A0D55ull;
constexpr std::uint64_t kCreatePed = 0x84FAC91ED5FE7B56ull;
constexpr std::uint64_t kReqModel = 0x9DB903CF05D701C5ull;
constexpr std::uint64_t kHasModel = 0x622A2E49ED7C4747ull;
constexpr std::uint64_t kSetNoLonger = 0xD742B065B5269106ull;
// a normal ambient ped; the story models (Jason / Lucia) cannot exist twice, so they are refused.
// Change it by writing a hex key into mods\CoopBody.model.
std::uint64_t g_model = 0x32EDCFD0174003E8ull;   // a_m_m_aa_bigshot_beachpop_mixed_high_00
void loadModelChoice() {
    FILE* f = fopen("mods\\CoopBody.model", "r");
    if (!f) return;
    char buf[64] = {};
    if (fgets(buf, sizeof(buf), f)) {
        char* end = nullptr;
        const unsigned long long v = strtoull(buf, &end, 16);
        if (v) { g_model = v; logf("model from file: 0x%016llX", v); }
    }
    fclose(f);
}

struct Vec3 { float x, y, z; };
Vec3 g_pose{0, 0, 0};
bool g_havePose = false;
Vec3 g_spawn{0, 0, 0};
bool g_haveSpawn = false;
bool g_want = false;
bool g_have = false;
unsigned long long g_body[2] = {0, 0};

// A create can occupy the script fiber for seconds; the peer may leave in the middle of one.
// These let the wait loop notice that without calling natives from inside it.
SOCKET g_sock = INVALID_SOCKET;
bool g_killRequested = false;
unsigned long long g_poseAt = 0;   // when the last POSE arrived
unsigned long long g_killAt = 0;   // a CREA that arrives right after a KILL is a straggler

// §8.3: mirrored actors — one local ped per actor id reported by the peer
constexpr int kMaxMirrors = 24;
struct Mirror {
    unsigned int id = 0;
    unsigned long long e[2] = {0, 0};
    float pos[3] = {0, 0, 0};
};
Mirror g_mirrors[kMaxMirrors];

struct PendingActor {
    unsigned int id = 0;
    float pos[3] = {0, 0, 0};
};
PendingActor g_pendingActors[kMaxMirrors];

Mirror* findMirror(unsigned int id) {
    for (auto& m : g_mirrors)
        if (m.id == id) return &m;
    return nullptr;
}

Mirror* freeMirror() {
    for (auto& m : g_mirrors)
        if (m.id == 0) return &m;
    return nullptr;
}

void dropMirror(Mirror* m) {
    if (!m) return;
    Entity e{};
    e.a = m->e[0];
    e.b = m->e[1];
    if (e.a || e.b) {
        Entity ref = e;
        ENTITY::DELETE_ENTITY(reinterpret_cast<Any>(&ref));
    }
    m->id = 0;
    m->e[0] = m->e[1] = 0;
}

unsigned long long invoke1(std::uint64_t hash, std::uint64_t a) {
    nativeInit(hash); nativePush64(a);
    const unsigned long long* r = nativeCall();
    return r ? *r : 0;
}
unsigned long long invoke2(std::uint64_t hash, std::uint64_t a, std::uint64_t b) {
    nativeInit(hash); nativePush64(a); nativePush64(b);
    const unsigned long long* r = nativeCall();
    return r ? *r : 0;
}

bool loadModel(std::uint64_t key, int frames) {
    invoke2(kReqModel, key, 0);
    for (int i = 0; i < frames; ++i) {
        if (invoke1(kHasModel, key) & 0xFF) return true;
        WAIT(0);
        invoke2(kReqModel, key, 0);
    }
    return (invoke1(kHasModel, key) & 0xFF) != 0;
}

void spawnBody() {
    const std::uintptr_t base = ImageBase();
    if (!base) { logf("no game image"); return; }
    if (!loadModel(g_model, 240)) { logf("model 0x%016llX did not load", (unsigned long long)g_model); return; }
    logf("model loaded, is_ped %d", (int)(invoke1(0x292E82253C0F6216ull, g_model) & 0xFF));
    const std::uint64_t prog = currentProgram(base);
    if (!prog) { logf("no script program on any TLS slot"); return; }
    const std::uint32_t token = tokenFor(prog, kPedTaskHash);
    if (!token) { logf("this program has no ped task type"); return; }
    logf("program 0x%llX token %u (tls slot %d)", (unsigned long long)prog, token, g_slot);

    Vec3 at = g_haveSpawn ? g_spawn : Vec3{0, 0, 0};
    if (!g_haveSpawn) {
        // stand in front of the player: use the game's own offset native
        nativeInit(0x7EAC9B0A3D03F4E9ull);   // GET_OFFSET_FROM_ENTITY_IN_WORLD_COORDS
        nativePush64(0); nativePush64(0);
        nativePush64(0); nativePush64(0); nativePush64(0);
        nativeCall();
    }
    std::uint64_t cells[14] = {};
    cells[0] = g_model;
    float pos[4] = {at.x, at.y, at.z, 0.0f};
    std::memcpy(&cells[1], pos, 16);
    cells[4] = 1; cells[6] = 1;
    cells[9] = (std::uint32_t)-15793149;
    cells[10] = 1;
    cells[13] = token;

    nativeInit(kCreatePed);
    for (std::uint64_t c : cells) nativePush64(c);
    const unsigned long long* r = nativeCall();
    const std::uint64_t task = r ? *r : 0;
    if (!readable(task, 0x40)) { logf("create native returned no task"); return; }

    std::uint64_t holder[4] = {};
    ((void(*)(void*, void*))(base + kPinRva))(holder, (void*)task);
    const std::uint32_t handle = (std::uint32_t)holder[0];
    if (!handle) { logf("could not hold the task"); return; }
    for (int f = 0; f < 300; ++f) {
        const std::uint64_t at2 = resolveStrong(handle);
        if (at2 && readable(at2, 0x40)) {
            const std::uint64_t* q = (const std::uint64_t*)at2;
            if (((q[2] >> 16) & 0xFF) == 5) {
                ((void(*)(void*, void*))(base + kUnpinRva))(holder, nullptr);
                if (q[4]) { logf("game refused the create (err %llu)", (unsigned long long)q[4]); return; }
                g_body[0] = q[5]; g_body[1] = q[6];
                g_have = true;
                logf("created 0x%llX:0x%llX", g_body[0], g_body[1]);
                {
                    Entity e{};
                    e.a = g_body[0];
                    e.b = g_body[1];
                    ENTITY::SET_ENTITY_AS_MISSION_ENTITY(e, TRUE, TRUE);
                    ENTITY::SET_ENTITY_VISIBLE(e, TRUE);
                    ENTITY::SET_ENTITY_ALPHA(e, 255, FALSE);
                    PED::SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(e, TRUE);
                // a ghost is a stand-in, not a target: it must not die to stray shots or be aimed at
                ENTITY::SET_ENTITY_INVINCIBLE(e, TRUE);
                PED::SET_PED_CAN_BE_TARGETED_WHEN_INJURED(e, FALSE);
                    TASK::CLEAR_PED_TASKS_IMMEDIATELY(e, TRUE, FALSE);
                    PED::SET_PED_CONFIG_FLAG(e, 281, FALSE);   // no random combat reactions
                    // where is it, and is it actually visible?
                    const Vector3 at3 = ENTITY::GET_ENTITY_COORDS(e, TRUE);
                    logf("after create: at %.1f %.1f %.1f visible %d", at3.x, at3.y, at3.z,
                         (int)ENTITY::IS_ENTITY_VISIBLE(e));
                    // put it exactly on the join place, on the ground
                    Vector3 target{}; target.x = at.x; target.y = at.y; target.z = at.z;
                    ENTITY::SET_ENTITY_COORDS(e, target, FALSE, FALSE, FALSE, TRUE, -1.0f);
                    const Vector3 at4 = ENTITY::GET_ENTITY_COORDS(e, TRUE);
                    logf("after move: at %.1f %.1f %.1f visible %d", at4.x, at4.y, at4.z,
                         (int)ENTITY::IS_ENTITY_VISIBLE(e));
                    logf("visible + passive");
                }
                return;
            }
        }
        WAIT(0);
    }
    logf("task still running after 300 frames");
}

// defined further down; the mirror loop above needs it

// The Kerosene route, factored out: create one ped and hand back its two reference cells.
// Everything here runs in the ViceHook script fiber (callers are in the main loop).
bool makePedAt(std::uint64_t model, float x, float y, float z, float heading, unsigned long long out[2]) {
    out[0] = out[1] = 0;
    const std::uintptr_t base = ImageBase();
    if (!base) { logf("makePedAt: no game image"); return false; }
    if (!loadModel(model, 240)) { logf("makePedAt: model 0x%016llX did not load", (unsigned long long)model); return false; }
    const std::uint64_t prog = currentProgram(base);
    if (!prog) { logf("makePedAt: no script program on any TLS slot"); return false; }
    const std::uint32_t token = tokenFor(prog, kPedTaskHash);
    if (!token) { logf("makePedAt: this program has no ped task type"); return false; }

    std::uint64_t cells[14] = {};
    cells[0] = model;
    float pos[4] = {x, y, z, 0.0f};
    std::memcpy(&cells[1], pos, 16);
    std::memcpy(&cells[3], &heading, 4);
    cells[4] = 1; cells[6] = 1;
    cells[9] = (std::uint32_t)-15793149;
    cells[10] = 1;
    cells[13] = token;

    nativeInit(kCreatePed);
    for (std::uint64_t c : cells) nativePush64(c);
    const unsigned long long* r = nativeCall();
    const std::uint64_t task = r ? *r : 0;
    if (!readable(task, 0x40)) { logf("makePedAt: create native returned no task"); return false; }

    std::uint64_t holder[4] = {};
    ((void(*)(void*, void*))(base + kPinRva))(holder, (void*)task);
    const std::uint32_t handle = (std::uint32_t)holder[0];
    if (!handle) { logf("makePedAt: could not hold the task"); return false; }
    for (int f = 0; f < 300; ++f) {
        const std::uint64_t at2 = resolveStrong(handle);
        if (at2 && readable(at2, 0x40)) {
            const std::uint64_t* q = (const std::uint64_t*)at2;
            if (((q[2] >> 16) & 0xFF) == 5) {
                ((void(*)(void*, void*))(base + kUnpinRva))(holder, nullptr);
                if (q[4]) { logf("makePedAt: game refused the create (err %llu)", (unsigned long long)q[4]); return false; }
                out[0] = q[5];
                out[1] = q[6];
                return (out[0] || out[1]);
            }
        }
        // peek a KILL every 10 frames: the caller deletes the body as soon as we return
        if ((f % 10) == 0 && g_sock != INVALID_SOCKET) {
            char pk[64];
            const int pn = recvfrom(g_sock, pk, sizeof(pk), MSG_PEEK, nullptr, nullptr);
            if (pn == 4 && std::memcmp(pk, "KILL", 4) == 0) {
                char drop[64];
                recvfrom(g_sock, drop, sizeof(drop), 0, nullptr, nullptr);
                g_killRequested = true;
                logf("KILL seen during a create; it will be honoured when the create returns");
            }
        }
        WAIT(0);
    }
    logf("makePedAt: task still running after 300 frames");
    return false;
}


void main() {
    loadModelChoice();
    logf("CoopBody up (ViceHook host), model 0x%016llX", (unsigned long long)g_model);
    WSADATA wsa{};
    if (WSAStartup(MAKEWORD(2, 2), &wsa) != 0) { logf("WSAStartup failed"); return; }
    SOCKET s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    BOOL reuse = TRUE;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char*)&reuse, sizeof(reuse));
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    g_sock = s;   // the wait loops peek at it
    addr.sin_port = htons(27122);
    addr.sin_addr.s_addr = inet_addr("127.0.0.1");
    if (s == INVALID_SOCKET || bind(s, (sockaddr*)&addr, sizeof(addr)) != 0) { logf("cannot bind UDP 27122"); return; }
    u_long nonblocking = 1;
    ioctlsocket(s, FIONBIO, &nonblocking);   // never block the game's script thread
    logf("listening on UDP 27122 (CREA / SPWN)");

    SOCKET out = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    sockaddr_in to{};
    to.sin_family = AF_INET;
    to.sin_port = htons(27123);
    to.sin_addr.s_addr = inet_addr("127.0.0.1");
    unsigned long tick = 0;

    char buf[64];
    for (;;) {
        sockaddr_in from{}; int fl = sizeof(from);
        const int n = recvfrom(s, buf, sizeof(buf), 0, (sockaddr*)&from, &fl);
        if (n == 4 && std::memcmp(buf, "KILL", 4) == 0) {
            const bool body_was_there = g_have;
            if (g_have) {
                Entity e{}; e.a = g_body[0]; e.b = g_body[1];
                Entity ref = e;
                ENTITY::DELETE_ENTITY(reinterpret_cast<Any>(&ref));
                g_body[0] = g_body[1] = 0;
                g_have = false;
                g_havePose = false;
                logf("body deleted (peer left)");
            }
            // mirrored actors belong to that peer, whether or not its main body still existed
            int dropped = 0;
            for (auto& m : g_mirrors) {
                if (m.id != 0) { dropMirror(&m); ++dropped; }
            }
            for (auto& p : g_pendingActors) p.id = 0;
            if (dropped) logf("%d mirror(s) dropped with the peer", dropped);
            g_want = false;   // no queued CREA may create a body after the peer left
            g_killAt = GetTickCount64();
            if (!body_was_there) logf("no body to delete (it was already gone)");
            continue;
        }
        if (n == 4 && std::memcmp(buf, "CREA", 4) == 0) {
            if (g_killAt && GetTickCount64() - g_killAt < 3000) {
                logf("CREA %.1f s after a KILL ignored", (GetTickCount64() - g_killAt) / 1000.0);
            } else {
                g_want = true;
            }
            logf("create requested");
        } else if (n == 20 && std::memcmp(buf, "POSE", 4) == 0) {
            float v[4] = {};
            std::memcpy(v, buf + 4, 16);
            g_pose = Vec3{v[0], v[1], v[2]};
            g_havePose = true;
            g_poseAt = GetTickCount64();
        } else if (n == 20 && std::memcmp(buf, "ACRE", 4) == 0) {
            unsigned int id = 0; float v[3] = {};
            std::memcpy(&id, buf + 4, 4); std::memcpy(v, buf + 8, 12);
            if (id && !findMirror(id)) {
                for (auto& p : g_pendingActors) {
                    if (p.id == id) p.id = 0;
                    if (p.id == 0) { p.id = id; std::memcpy(p.pos, v, 12); break; }
                }
            }
        } else if (n == 20 && std::memcmp(buf, "AMOV", 4) == 0) {
            unsigned int id = 0; float v[3] = {};
            std::memcpy(&id, buf + 4, 4); std::memcpy(v, buf + 8, 12);
            if (Mirror* m = findMirror(id)) {
                std::memcpy(m->pos, v, 12);
                Entity e{}; e.a = m->e[0]; e.b = m->e[1];
                if (!ENTITY::DOES_ENTITY_EXIST(e)) {
                    m->id = 0;
                    m->e[0] = m->e[1] = 0;
                    logf("mirror 0x%X vanished; it will be requested again", id);
                } else {
                    Vector3 t{}; t.x = v[0]; t.y = v[1]; t.z = v[2];
                    ENTITY::SET_ENTITY_COORDS(e, t, FALSE, FALSE, FALSE, TRUE, -1.0f);
                }
            }
        } else if (n == 8 && std::memcmp(buf, "ADEL", 4) == 0) {
            unsigned int id = 0; std::memcpy(&id, buf + 4, 4);
            dropMirror(findMirror(id));
        } else if (n == 16 && std::memcmp(buf, "SPWN", 4) == 0) {
            std::memcpy(&g_spawn, buf + 4, 12);
            g_haveSpawn = true;
            g_killAt = 0;   // a new session starts here, so a CREA right after it is legitimate
            logf("join place %.1f %.1f %.1f", g_spawn.x, g_spawn.y, g_spawn.z);
        }
        // keep the body where the peer says it is (teleport when far, otherwise let it walk)
        // no usable pose: keep the body still instead of letting it wander as an ambient ped
        if (g_have && !g_havePose) {
            static unsigned long long last_idle = 0;
            if (GetTickCount64() - last_idle > 1000) {
                last_idle = GetTickCount64();
                Entity e{}; e.a = g_body[0]; e.b = g_body[1];
                TASK::CLEAR_PED_TASKS_IMMEDIATELY(e, TRUE, FALSE);
            }
        }
        if (g_have && g_havePose && g_poseAt && GetTickCount64() - g_poseAt > 2000) { g_havePose = false; }
        if (g_have && g_havePose) {
            // a pose that is hundreds of metres from the join place is not where this peer really is
            if (g_haveSpawn) {
                const float ddx = g_pose.x - g_spawn.x, ddy = g_pose.y - g_spawn.y;
                if (ddx * ddx + ddy * ddy > 100.0f * 100.0f) {
                    static bool said = false;
                    if (!said) { said = true; logf("pose %.0f %.0f ignored: far from the join place", g_pose.x, g_pose.y); }
                    g_havePose = false;
                }
            }
        }
        if (g_have && g_havePose) {
            Entity e{}; e.a = g_body[0]; e.b = g_body[1];
            const Vector3 cur = ENTITY::GET_ENTITY_COORDS(e, TRUE);
            const float dx = g_pose.x - cur.x, dy = g_pose.y - cur.y, dz = g_pose.z - cur.z;
            const float d2 = dx * dx + dy * dy + dz * dz;
            if (d2 > 400.0f) {
                Vector3 t{}; t.x = g_pose.x; t.y = g_pose.y; t.z = g_pose.z;
                ENTITY::SET_ENTITY_COORDS(e, t, FALSE, FALSE, FALSE, TRUE, -1.0f);
            } else if (d2 > 4.0f) {
                // re-tasking every tick fights the ped's own walk task: once every 250 ms is enough
                static unsigned long long last_walk = 0;
                if (GetTickCount64() - last_walk > 250) {
                    last_walk = GetTickCount64();
                    Vector3 walk{}; walk.x = g_pose.x; walk.y = g_pose.y; walk.z = g_pose.z;
                    Entity none{};
                    TASK::TASK_GO_TO_COORD_ANY_MEANS(e, walk, 2.0f, none, FALSE, 0, 2.0f);
                }
            }
        }
        // if the game took the body away, forget it so the next CREA makes a new one
        if (g_have) {
            Entity e{}; e.a = g_body[0]; e.b = g_body[1];
            if (!ENTITY::DOES_ENTITY_EXIST(e)) {
                g_have = false;
                g_havePose = false;
                g_body[0] = g_body[1] = 0;
                logf("body is gone (the game removed it); a new CREA will make another");
            }
        }
        // report where the body is, so the panel can put the name over its head
        if (g_have && (++tick % 10) == 0) {
            Entity e{}; e.a = g_body[0]; e.b = g_body[1];
            const Vector3 c = ENTITY::GET_ENTITY_COORDS(e, TRUE);
            char pkt[16] = {'B', 'O', 'D', 'Y'};
            float v[3] = {c.x, c.y, c.z};
            std::memcpy(pkt + 4, v, 12);
            sendto(out, pkt, 16, 0, (sockaddr*)&to, sizeof(to));
        }
        // §8.3: make at most one mirror per tick, so packet handling stays responsive
        for (auto& p : g_pendingActors) {
            if (p.id == 0) continue;
            Mirror* slot = freeMirror();
            if (!slot) { p.id = 0; break; }
            unsigned long long made2[2] = {0, 0};
            const bool okMade = makePedAt(g_model, p.pos[0], p.pos[1], p.pos[2], 0.0f, made2);
            const unsigned long long madeLo = made2[0], madeHi = made2[1];
            if (okMade && (madeLo || madeHi)) {
                slot->id = p.id; slot->e[0] = madeLo; slot->e[1] = madeHi;
                std::memcpy(slot->pos, p.pos, 12);
                Entity e{}; e.a = madeLo; e.b = madeHi;
                ENTITY::SET_ENTITY_AS_MISSION_ENTITY(e, TRUE, TRUE);
                ENTITY::SET_ENTITY_VISIBLE(e, TRUE);
                logf("mirror 0x%X created at %.1f %.1f %.1f", p.id, p.pos[0], p.pos[1], p.pos[2]);
            } else {
                static bool said = false;
                if (!said) { said = true; logf("mirror create failed (model 0x%016llX)", (unsigned long long)g_model); }
            }
            p.id = 0;
            break;
        }
        // a KILL that arrived while a create was running is honoured now
        if (g_killRequested) {
            g_killRequested = false;
            if (g_have) {
                Entity e{}; e.a = g_body[0]; e.b = g_body[1];
                Entity ref = e;
                ENTITY::DELETE_ENTITY(reinterpret_cast<Any>(&ref));
                g_body[0] = g_body[1] = 0;
                g_have = false;
                g_havePose = false;
            }
            int gone = 0;
            for (auto& m : g_mirrors) { if (m.id != 0) { dropMirror(&m); ++gone; } }
            for (auto& p : g_pendingActors) p.id = 0;
            logf("KILL honoured after the create returned (body %s, %d mirror(s))",
                 g_have ? "kept" : "deleted", gone);
                 g_want = false;   // and no queued create may revive it
        }

        if (g_want && !g_have) {
            g_want = false;
            spawnBody();
        }
        WAIT(0);
    }
}
}  // namespace

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(module);
        scriptRegister(module, main);
    }
    return TRUE;
}
