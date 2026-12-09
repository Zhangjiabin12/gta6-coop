// coop v2 — GTA VI co-op mod, Rust implementation.
//
// Follows COOP_DESIGN.md: one TCP connection, frames `u32 len | u16 type | payload`, a passphrase
// handshake with ephemeral X25519 (BLAKE2b-384 key derivation, ChaCha20-Poly1305 sealed frames),
// 20 Hz pose, chat and the ghost body.
//
// The body half is the part learned the hard way and written down in body-spawn:
//   * the title creates peds through program "native" (joaat = 0x48391B87), function 0x18247,
//     13 argument cells; the call hands back a *task*;
//   * the ped's reference appears at task + 0x28 once the task completes (status word
//     ((q[2] >> 16) & 0xFF): 3 = running, 5 = done);
//   * the task must be pinned or it is reclaimed before it completes;
//   * the engine refuses on most ticks, so the request is retried in rounds;
//   * the body walks because it is given TASK_GO_TO_COORD_ANY_MEANS, never by writing coordinates.
#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void, CStr};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub mod iat;
pub mod present;
pub mod ui;

use blake2::digest::{Update, VariableOutput};
use blake2::{Blake2b512, Blake2bVar, Digest};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand_core::{OsRng, RngCore};
use x25519_dalek::{PublicKey, StaticSecret};

// ---- shvi ABI ---------------------------------------------------------------------------------

pub type ShviScriptFn = unsafe extern "system" fn(*mut c_void);

#[repr(C)]
pub struct ShviApi {
    pub size: u32,
    pub abi_major: u16,
    pub abi_minor: u16,
    pub log: Option<unsafe extern "system" fn(*const c_char)>,
    pub game_name: Option<unsafe extern "system" fn() -> *const c_char>,
    pub game_build: Option<unsafe extern "system" fn() -> u32>,
    pub is_blocked: Option<unsafe extern "system" fn() -> i32>,
    pub script_register: Option<unsafe extern "system" fn(*mut c_void, ShviScriptFn, *mut c_void) -> i32>,
    pub module_unregister: Option<unsafe extern "system" fn(*mut c_void)>,
    pub script_wait: Option<unsafe extern "system" fn(u32)>,
    pub native_init: Option<unsafe extern "system" fn(u64)>,
    pub native_push64: Option<unsafe extern "system" fn(u64)>,
    pub native_call: Option<unsafe extern "system" fn() -> *mut u64>,
    pub global_ptr: Option<unsafe extern "system" fn(i32) -> *mut u64>,
    pub keyboard_register: Option<unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32>,
    pub tick_register: Option<unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32>,
    pub world_get_all: Option<unsafe extern "system" fn(u32, *mut EntityRef, i32) -> i32>,
    pub entity_ptr: Option<unsafe extern "system" fn(*const EntityRef) -> *mut c_void>,
    pub static_ptr: Option<unsafe extern "system" fn(u32, u32, u32) -> *mut c_void>,
    pub present_register: Option<unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32>,
    pub present_unregister: Option<unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32>,
    pub native_exists: Option<unsafe extern "system" fn(u64) -> i32>,
    pub script_function_call:
        Option<unsafe extern "system" fn(u32, u32, *const u64, u32, *mut u64, u32) -> i32>,
    pub script_object_pin: Option<unsafe extern "system" fn(u64, *mut u64) -> i32>,
    pub script_object_unpin: Option<unsafe extern "system" fn(u64) -> i32>,
}

#[repr(C)]
pub struct PresentInfo {
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub swap_chain: *mut c_void,
    pub device: *mut c_void,
    pub queue: *mut c_void,
    pub command_list: *mut c_void,
    pub back_buffer_index: u32,
}

static PRESENT_FRAMES: AtomicU64 = AtomicU64::new(0);

/// Runs on the present thread every frame, with the back buffer already bound as RTV 0. Natives are
/// refused here and the command list must only be recorded into.
unsafe extern "system" fn on_present(info: *const PresentInfo, _user: *mut c_void) {
    if info.is_null() {
        return;
    }
    let i = &*info;
    let n = PRESENT_FRAMES.fetch_add(1, Ordering::Relaxed);

    static mut BLOBS: (*mut c_void, usize, *mut c_void, usize) =
        (std::ptr::null_mut(), 0, std::ptr::null_mut(), 0);
    static mut READY: bool = false;

    if !READY {
        READY = true;
        let (vs, ps, vs_len, ps_len) = present::compile_panel_shaders();
        if !vs.is_null() && !ps.is_null() {
            crate::log(&format!("coop: panel shaders compiled in game: vs {vs_len} bytes, ps {ps_len} bytes"));
            BLOBS = (vs, vs_len, ps, ps_len);
            // D3D12 drawing is off: the reference trainer paints its menu with a layered window too
            // (leonida-menu/paint.rs uses UpdateLayeredWindow), so the panel stays a window.
            crate::log("coop: the panel stays a layered window (the reference menu does the same)");
        } else {
            crate::log("coop: panel shaders did not compile");
        }
        crate::log(&format!(
            "coop: present callback fired: {}x{} format {} (command list {:p})",
            i.width, i.height, i.format, i.command_list
        ));
    }
    if n == 1 || n == 120 || n == 600 {
        crate::log(&format!("coop: present frames {n} (panel drawing is a window, not D3D12)"));
    }
    let _ = n;
}

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq)]
pub struct EntityRef {
    pub lo: u64,
    pub hi: u64,
}

static mut API: *const ShviApi = std::ptr::null();

fn api() -> &'static ShviApi {
    unsafe { &*API }
}

pub fn log(text: &str) {
    let api = unsafe { API.as_ref() };
    let Some(api) = api else {
        println!("{text}");
        return;
    };
    let Some(f) = api.log else { return };
    let mut line = String::with_capacity(text.len() + 1);
    line.push_str(text);
    line.push('\0');
    unsafe { f(line.as_ptr() as *const c_char) };
}

macro_rules! logf {
    ($($arg:tt)*) => { crate::log(&format!($($arg)*)) };
}

// ---- engine hashes (atStringHash of the name, as the core expects) ----------------------------

fn engine_hash(name: &str) -> u64 {
    // the core's EngineHash: tagged, 0x5649_0000 in the high half, atStringHash in the low half
    let mut h: u32 = 0;
    for b in name.bytes() {
        let c = b.to_ascii_lowercase() as u32;
        h = h.wrapping_add(c);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h = h.wrapping_add(h << 15);
    0x5649_0000_0000_0000 | u64::from(h)
}


/// Reads the local player's state with guards: a native that this build does not provide leaves the
/// field at its fallback instead of faulting.
unsafe fn player_state(me: EntityRef) -> (u16, u64, u32, u16) {
    let api = api();
    let exists = |name: &str| api.native_exists.map_or(0, |f| f(engine_hash(name))) != 0;

    let mut health: u16 = 100;
    if exists("GET_ENTITY_HEALTH") {
        let v = native1("GET_ENTITY_HEALTH", me.lo);
        if v > 0 && v < 1000 {
            health = v as u16;
        }
    }

    let mut vehicle: u64 = 0;
    if exists("GET_VEHICLE_PED_IS_IN") {
        if let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) {
            (init)(engine_hash("GET_VEHICLE_PED_IS_IN"));
            (push)(me.lo);
            (push)(me.hi);
            (push)(0);
            if let p = (call)() {
                if !p.is_null() {
                    vehicle = *p;
                }
            }
        }
    }

    let mut weapon: u32 = 0;
    let mut ammo: u16 = 0;
    if exists("GET_CURRENT_PED_WEAPON") {
        weapon = native1("GET_CURRENT_PED_WEAPON", me.lo) as u32;
    }
    if exists("GET_AMMO_IN_PED_WEAPON") {
        ammo = native1("GET_AMMO_IN_PED_WEAPON", me.lo) as u16;
    }
    (health, vehicle, weapon, ammo)
}




/// §8.1/§8.3: the peds around us become actors. Called from the script callback once a second.
/// Only what is inside the 150 m interest radius enters the table, so the herd never carries the
/// whole world.
/// How far a ped has to be before it enters or leaves the set we announce. Two thresholds, so an
/// actor sitting on the edge does not flicker in and out of the peer's world every second.
const INTEREST_IN: f32 = 200.0;
const INTEREST_OUT: f32 = 300.0;

fn inside_interest(was_inside: bool, distance: f32) -> bool {
    if was_inside {
        distance <= INTEREST_OUT
    } else {
        distance <= INTEREST_IN
    }
}


unsafe fn collect_nearby_actors(me: EntityRef) {
    if !MIRROR_ON.load(Ordering::Relaxed) {
        return;   // the host's world is the truth: nothing to collect
    }
    let api = api();
    let Some(get_all) = api.world_get_all else { return };
    let mut refs = [EntityRef { lo: 0, hi: 0 }; 48];
    let n = get_all(0, refs.as_mut_ptr(), refs.len() as i32);   // 0 = peds
    if n <= 0 {
        return;
    }
    let mut mine = [0f32; 3];
    if !entity_coords(me, &mut mine) {
        return;
    }
    // what we announced last second: an actor already listed keeps its place until 300 m
    let previous: Vec<u64> = ACTORS.lock().unwrap().iter().map(|a| a.id).collect();
    let mut found: Vec<Actor> = Vec::new();
    for r in refs.iter().take((n as usize).min(refs.len())) {
        if (r.lo == 0 && r.hi == 0) || (r.lo == me.lo && r.hi == me.hi) {
            continue;
        }
        let mut c = [0f32; 3];
        if !entity_coords(*r, &mut c) {
            continue;
        }
        let dx = c[0] - mine[0];
        let dy = c[1] - mine[1];
        let id = ((((r.lo ^ r.hi) as u32) | 1) as u64).max(1);
        let was_inside = previous.iter().any(|p| *p == id);
        if !inside_interest(was_inside, (dx * dx + dy * dy).sqrt()) {
            continue;   // outside the interest radius (200 m in, 300 m out)
        }
        found.push(Actor {
            id: ((((r.lo ^ r.hi) as u32) | 1) as u64).max(1),
            class: 1,
            name_hash: 0,
            pos: c,
            rot: 0.0,
            owner: PEER_SLOT.load(Ordering::Relaxed),
            epoch: 1,
        });
        if found.len() >= 32 {
            break;   // 32 is plenty for one herd frame
        }
    }
    static SAID: AtomicBool = AtomicBool::new(false);
    let changed = {
        let mut actors = ACTORS.lock().unwrap();
        let same = actors.len() == found.len()
            && actors.iter().zip(found.iter()).all(|(a, b)| a.id == b.id
                && (a.pos[0] - b.pos[0]).abs() < 0.5
                && (a.pos[1] - b.pos[1]).abs() < 0.5);
        if !same {
            *actors = found;
        }
        !same
    };
    if changed && !SAID.swap(true, Ordering::Relaxed) {
        let count = ACTORS.lock().unwrap().len();
        logf!("coop: {count} ped(s) within 150 m became actors (§8.1)");
    }
}

unsafe fn entity_coords(e: EntityRef, out: &mut [f32; 3]) -> bool {
    let api = api();
    let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) else {
        return false;
    };
    init(engine_hash("GET_ENTITY_COORDS"));
    push(e.lo);
    push(e.hi);
    push(1);
    let p = call();
    if p.is_null() {
        return false;
    }
    out[0] = f32::from_bits(*p as u32);
    out[1] = f32::from_bits((*p >> 32) as u32);
    out[2] = f32::from_bits(*p.add(1) as u32);
    true
}

unsafe fn native_ref(name: &str) -> EntityRef {
    let api = api();
    (api.native_init.unwrap())(engine_hash(name));
    match (api.native_call.unwrap())() {
        p if p.is_null() => EntityRef::default(),
        p => EntityRef { lo: *p, hi: *p.add(1) },
    }
}

unsafe fn native1(name: &str, a: u64) -> u64 {
    let api = api();
    (api.native_init.unwrap())(engine_hash(name));
    (api.native_push64.unwrap())(a);
    match (api.native_call.unwrap())() {
        p if p.is_null() => 0,
        p => *p,
    }
}

fn pack_xy(x: f32, y: f32) -> u64 {
    u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32)
}

fn fbits(f: f32) -> u64 {
    u64::from(f.to_bits())
}

// ---- the body ---------------------------------------------------------------------------------

const NATIVE_PROGRAM: u32 = 0x4839_1B87; // joaat("native")
const CREATE_PED_FN: u32 = 0x18247;
const TASK_RESULT_OFFSET: usize = 0x28;

#[derive(Default, Clone, Copy)]
struct Body {
    reference: EntityRef,
}

/// One slot per connected player: the body that stands for them, their name and last pose.
#[derive(Clone, Default)]
struct SlotEntry {
    body: EntityRef,
    name: String,
    pose: Option<(f32, f32, f32, f32)>,
    at_ms: u64,
}

static SLOTS: Mutex<Vec<(u32, SlotEntry)>> = Mutex::new(Vec::new());
static PEER_SLOT: AtomicU32 = AtomicU32::new(1);

/// The host's world is the truth: the peer joins *into* it, so its NPCs are not mirrored here.
/// Only when both games run their own world (the "bubbles" model) does mirroring make sense, and
/// then it is switched on explicitly with coop-mirror.txt containing `1`.
static MIRROR_ON: AtomicBool = AtomicBool::new(false);

/// §8.3: actor ids already asked for. Cleared when the peer leaves, otherwise a reconnecting
/// peer would get AMOV for mirrored bodies that no longer exist.
static MIRROR_IDS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

pub(crate) fn slot_admit(slot: u32, name: &str) {
    let mut slots = SLOTS.lock().unwrap();
    match slots.iter_mut().find(|(s, _)| *s == slot) {
        Some((_, entry)) => entry.name = name.to_string(),
        None => slots.push((slot, SlotEntry { name: name.to_string(), ..Default::default() })),
    }
    PEER_SLOT.store(slot, Ordering::Relaxed);
    logf!("coop: slot {slot} admitted ('{name}') -> one body for it", );
}

pub(crate) fn slot_left(slot: u32) {
    SLOTS.lock().unwrap().retain(|(s, _)| *s != slot);
    logf!("coop: slot {slot} left -> its body entry is released");
}

fn body_get_for(slot: u32) -> EntityRef {
    let slots = SLOTS.lock().unwrap();
    slots.iter().find(|(s, _)| *s == slot).map(|(_, e)| e.body).unwrap_or_default()
}

fn body_set_for(slot: u32, r: EntityRef) {
    let mut slots = SLOTS.lock().unwrap();
    if let Some((_, e)) = slots.iter_mut().find(|(s, _)| *s == slot) {
        e.body = r;
    } else {
        slots.push((slot, SlotEntry { body: r, ..Default::default() }));
    }
}
static PENDING_TASK: AtomicU64 = AtomicU64::new(0);
static PENDING_PIN: AtomicU64 = AtomicU64::new(0);
static ATTEMPTS: AtomicI32 = AtomicI32::new(0);
/// remote actor id -> the local entity that mirrors it
static ACTOR_BODIES: Mutex<Vec<(u64, EntityRef)>> = Mutex::new(Vec::new());
/// the actor id the pending task belongs to
static PENDING_FOR: AtomicU64 = AtomicU64::new(0);

fn body_get() -> EntityRef {
    body_get_for(PEER_SLOT.load(Ordering::Relaxed))
}

fn body_set(r: EntityRef) {
    body_set_for(PEER_SLOT.load(Ordering::Relaxed), r);
}

unsafe fn task_status(task: u64) -> i32 {
    if task == 0 {
        return -1;
    }
    let word = std::ptr::read_unaligned((task as usize + 16) as *const u64);
    ((word >> 16) & 0xFF) as i32
}

unsafe fn task_ref(task: u64) -> Option<EntityRef> {
    if task == 0 {
        return None;
    }
    let lo = std::ptr::read_unaligned((task as usize + TASK_RESULT_OFFSET) as *const u64);
    let hi = std::ptr::read_unaligned((task as usize + TASK_RESULT_OFFSET + 8) as *const u64);
    if lo == 0 && hi == 0 {
        None
    } else {
        Some(EntityRef { lo, hi })
    }
}

unsafe fn drive_to(body: EntityRef, x: f32, y: f32, z: f32, blend: f32) {
    let api = api();
    let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) else {
        return;
    };
    init(engine_hash("SET_PED_DESIRED_MOVE_BLEND_RATIO"));
    push(body.lo);
    push(body.hi);
    push(fbits(blend));
    call();

    init(engine_hash("TASK_GO_TO_COORD_ANY_MEANS"));
    push(body.lo);
    push(body.hi);
    push(pack_xy(x, y));
    push(fbits(z));
    push(fbits(blend));
    push(0);
    push(0);
    push(1);
    push(0);
    push(fbits(0.5));
    call();
}

// ---- transport --------------------------------------------------------------------------------

const MAGIC: &[u8; 5] = b"G6CP1";
const VER: u16 = 1;
const MAX_PAYLOAD: usize = 60000;
const SEALED: bool = true;

mod msg {
    pub const PING: u16 = 0x0001;
    pub const PONG: u16 = 0x0002;
    pub const HELLO: u16 = 0x0100;
    pub const CHALLENGE: u16 = 0x0101;
    pub const PROOF: u16 = 0x0102;
    pub const ADMIT: u16 = 0x0103;
    pub const REFUSE: u16 = 0x0104;
    pub const POSE: u16 = 0x0200;
    pub const LIFE: u16 = 0x0201;
    pub const IN_VEHICLE: u16 = 0x0202;
    pub const WEAPON: u16 = 0x0203;
    pub const CHAT: u16 = 0x0300;
    pub const TP_TO_PEER: u16 = 0x0400;
    pub const BRING_PEER: u16 = 0x0401;
    pub const KICK: u16 = 0x0402;
    pub const ACTOR_OFFER: u16 = 0x0500;
    pub const ACTOR_TAKEN: u16 = 0x0501;
    pub const ACTOR_HERD: u16 = 0x0502;
    pub const ACTOR_RELEASE: u16 = 0x0503;
    pub const WORLD_PART: u16 = 0x0600;
    pub const WORLD_WRITE: u16 = 0x0601;
    pub const WORLD_SET: u16 = 0x0602;
    pub const SAVE_PART: u16 = 0x0700;
}

struct Seal {
    send: ChaCha20Poly1305,
    recv: ChaCha20Poly1305,
    send_nonce_prefix: [u8; 8],
    recv_nonce_prefix: [u8; 8],
    send_counter: u64,
    recv_counter: u64,
}

fn nonce12(prefix: &[u8; 8], counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[..4].copy_from_slice(&prefix[..4]);   // 4 bytes of the derived prefix
    n[4..].copy_from_slice(&counter.to_le_bytes());   // 8-byte counter
    *Nonce::from_slice(&n)
}

impl Seal {
    fn derive(shared: &[u8; 32], transcript: &[u8], client: bool) -> Option<Seal> {
        let derive = |info: &[u8]| -> Option<[u8; 48]> {
            let mut k = Blake2bVar::new(48).ok()?;
            k.update(shared);
            k.update(info);
            k.update(transcript);
            let mut out = [0u8; 48];
            k.finalize_variable(&mut out).ok()?;
            Some(out)
        };
        let c2s = derive(b"COOP1 c2s")?;
        let s2c = derive(b"COOP1 s2c")?;
        let (send, recv) = if client { (&c2s, &s2c) } else { (&s2c, &c2s) };
        let send_key = Key::from_slice(&send[..32]);
        let recv_key = Key::from_slice(&recv[..32]);
        let mut send_prefix = [0u8; 8];
        let mut recv_prefix = [0u8; 8];
        send_prefix.copy_from_slice(&send[32..40]);
        recv_prefix.copy_from_slice(&recv[32..40]);
        Some(Seal {
            send: ChaCha20Poly1305::new(send_key),
            recv: ChaCha20Poly1305::new(recv_key),
            send_nonce_prefix: send_prefix,
            recv_nonce_prefix: recv_prefix,
            send_counter: 0,
            recv_counter: 0,
        })
    }
}

fn transcript_of(a: &[u8], b: &[u8]) -> [u8; 32] {
    let mut t = [0u8; 32];
    let mut h = Blake2b512::new();
    Digest::update(&mut h, a);
    Digest::update(&mut h, b);
    let d = h.finalize();
    t.copy_from_slice(&d[..32]);
    t
}

/// Reads exactly `buf.len()` bytes, tolerating the short read timeouts the loop relies on.
/// A frame must never be torn apart by a 500 ms timeout: that used to end the session with
/// "failed to fill whole buffer" whenever a real client's frame arrived in two pieces.
fn read_exact_retry(s: &mut TcpStream, buf: &mut [u8], must_complete: bool) -> std::io::Result<()> {
    let mut got = 0usize;
    let deadline = Instant::now() + Duration::from_secs(10);
    while got < buf.len() {
        match s.read(&mut buf[got..]) {
            Ok(0) => return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "peer closed")),
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                // nothing of this buffer has arrived yet. For the head that means "no frame", so the
                // caller's loop may continue; for the payload the head is already consumed — returning
                // now would desynchronise the stream, so wait for it.
                if got == 0 && !must_complete {
                    return Err(e);
                }
                if Instant::now() > deadline {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn read_frame(s: &mut TcpStream, seal: Option<&mut Seal>) -> std::io::Result<(u16, Vec<u8>)> {
    let mut head = [0u8; 6];
    read_exact_retry(s, &mut head, false)?;
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let kind = u16::from_le_bytes([head[4], head[5]]);
    if len > MAX_PAYLOAD {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut payload = vec![0u8; len];
    read_exact_retry(s, &mut payload, true)?;
    match seal {
        None => Ok((kind, payload)),
        Some(seal) => {
            let nonce = nonce12(&seal.recv_nonce_prefix, seal.recv_counter);
            seal.recv_counter += 1;
            let plain = seal
                .recv
                .decrypt(&nonce, Payload { msg: &payload, aad: &kind.to_le_bytes() })
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad tag"))?;
            Ok((kind, plain))
        }
    }
}

fn write_frame(s: &mut TcpStream, seal: Option<&mut Seal>, kind: u16, payload: &[u8]) -> std::io::Result<()> {
    let body = match seal {
        None => payload.to_vec(),
        Some(seal) => {
            let nonce = nonce12(&seal.send_nonce_prefix, seal.send_counter);
            seal.send_counter += 1;
            seal.send
                .encrypt(&nonce, Payload { msg: payload, aad: &kind.to_le_bytes() })
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "seal failed"))?
        }
    };
    let mut out = Vec::with_capacity(6 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&body);
    s.write_all(&out)
}

fn put_str(out: &mut Vec<u8>, text: &str) {
    let bytes = text.as_bytes();
    let n = bytes.len().min(u16::MAX as usize);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    out.extend_from_slice(&bytes[..n]);
}

fn take_str(buf: &[u8], at: &mut usize) -> String {
    if *at + 2 > buf.len() {
        return String::new();
    }
    let n = u16::from_le_bytes([buf[*at], buf[*at + 1]]) as usize;
    *at += 2;
    let end = (*at + n).min(buf.len());
    let s = String::from_utf8_lossy(&buf[*at..end]).into_owned();
    *at = end;
    s
}

// ---- shared state between the network thread and the script thread ----------------------------

struct PeerView {
    connected: bool,
    have_pose: bool,
    x: f32,
    y: f32,
    z: f32,
    heading: f32,
    at_ms: u64, // 0 = never
}

static PEER: Mutex<PeerView> = Mutex::new(PeerView {
    connected: false,
    have_pose: false,
    x: 0.0,
    y: 0.0,
    z: 0.0,
    heading: 0.0,
    at_ms: 0,
});

static OUT_POSE: Mutex<Option<(f32, f32, f32, f32)>> = Mutex::new(None);
static CHAT_OUT: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STOP: AtomicBool = AtomicBool::new(false);
static ROLE_CLIENT: AtomicBool = AtomicBool::new(false);
static PEER_NAME_LOCK: Mutex<String> = Mutex::new(String::new());
static KICK_REQ: AtomicBool = AtomicBool::new(false);
/// test hook: the fake host kicks whoever joins, this many ms after the link is up
static KICK_AFTER_MS: AtomicU64 = AtomicU64::new(0);
static FIRST_POSE: AtomicBool = AtomicBool::new(false);
static FIRST_HERD: AtomicBool = AtomicBool::new(false);
static POSE_PROVED: AtomicBool = AtomicBool::new(false);
/// screen-space place of the peer's head, normalised 0..1 (for the name label)
static LABEL_NX: Mutex<f32> = Mutex::new(0.0);
static LABEL_NY: Mutex<f32> = Mutex::new(0.0);
static LABEL_ON: AtomicBool = AtomicBool::new(false);
static LABEL_LOGGED: AtomicBool = AtomicBool::new(false);
/// when a teleport was applied: the walking task is held off for a moment afterwards, otherwise the
/// 33 ms drive loop immediately overrides the teleport with "walk to the peer"
static TELEPORT_AT: AtomicU64 = AtomicU64::new(0);
/// test switch: coop-test.txt with "start" creates the body before anybody joins
static TEST_START: AtomicBool = AtomicBool::new(false);
/// the coordinates decided when the peer joined: the body is placed there as the last step
static JOIN_AT: Mutex<Option<(f32, f32, f32)>> = Mutex::new(None);
/// outputs of the projection: static, so the engine never writes into a dead stack frame
static mut PROJ_SX: f32 = -1.0;
static mut PROJ_SY: f32 = -1.0;
static mut PROJ_PAIR: [f32; 2] = [-1.0, -1.0];

pub(crate) fn label_at() -> Option<(f32, f32)> {
    if LABEL_ON.load(Ordering::Relaxed) {
        Some((*LABEL_NX.lock().unwrap(), *LABEL_NY.lock().unwrap()))
    } else {
        None
    }
}
static HERE_X: AtomicU32 = AtomicU32::new(0);
static HERE_Y: AtomicU32 = AtomicU32::new(0);
static HERE_Z: AtomicU32 = AtomicU32::new(0);
static HERE_H: AtomicU32 = AtomicU32::new(0);
static LOCAL_HEALTH: AtomicI32 = AtomicI32::new(100);
static LOCAL_VEHICLE: AtomicU64 = AtomicU64::new(0);
static LOCAL_WEAPON: AtomicU32 = AtomicU32::new(0);
static LOCAL_AMMO: AtomicU32 = AtomicU32::new(0);
static LOCAL_AIMING: AtomicBool = AtomicBool::new(false);
static LOCAL_CROUCH: AtomicBool = AtomicBool::new(false);
static SESSION_TOKEN: Mutex<Option<u64>> = Mutex::new(None);
static SAVE_NAMES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new()); // (nickname, save_name)
static OUT_MSG: Mutex<Vec<(u16, Vec<u8>)>> = Mutex::new(Vec::new());     // panel messages to send
static CHAT_HISTORY: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn chat_history() -> Vec<String> {
    CHAT_HISTORY.lock().unwrap().clone()
}

fn push_chat_line(text: String) {
    let mut h = CHAT_HISTORY.lock().unwrap();
    h.push(text);
    if h.len() > 6 {
        h.remove(0);
    }
}

/// §8: an actor is a world entity one side owns and the other side mirrors.
#[derive(Clone, Copy, Default)]
struct Actor {
    id: u64,
    class: u16,
    name_hash: u32,
    pos: [f32; 3],
    rot: f32,
    owner: u32,
    epoch: u32,
}

static ACTORS: Mutex<Vec<Actor>> = Mutex::new(Vec::new());        // ours
static REMOTE_ACTORS: Mutex<Vec<Actor>> = Mutex::new(Vec::new()); // the peer's

/// §6: world keys exchanged on join; the host is authoritative.
static WORLD_KEYS: Mutex<Vec<(u64, u8, u32)>> = Mutex::new(Vec::new()); // (key, kind, value)
/// §6.2: the engine static a key lives in (0 = not bound to a static yet)
static WORLD_SLOTS: Mutex<Vec<(u64, u32, u32, u32)>> = Mutex::new(Vec::new()); // (key, program, module, field)

/// §6.1: `coop-keys.txt` is `name=value` per line; the value is a 32-bit number (decimal or 0x).
pub fn load_world_keys(path: &str) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else { return 0 };
    let mut keys = WORLD_KEYS.lock().unwrap();
    let mut n = 0;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let Some((name, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        if value.contains(':') {
            // name = program:module:field   → read/write that static instead of a plain value
            let parts: Vec<&str> = value.split(':').collect();
            if parts.len() == 3 {
                let p = u32::from_str_radix(parts[0].trim_start_matches("0x"), 16).unwrap_or(0);
                let m = u32::from_str_radix(parts[1].trim_start_matches("0x"), 16).unwrap_or(0);
                let f = u32::from_str_radix(parts[2].trim_start_matches("0x"), 16).unwrap_or(0);
                if p != 0 {
                    let key = engine_hash(name.trim()) & !0x5649_0000_0000_0000;
                    WORLD_SLOTS.lock().unwrap().push((key, p, m, f));
                    keys.push((key, 1, 0));
                    n += 1;
                    continue;
                }
            }
        }
        let value = value;
        let v = value.trim();
        let parsed = if let Some(hex) = v.strip_prefix("0x") {
            u32::from_str_radix(hex, 16)
        } else {
            v.parse::<u32>()
        };
        let Ok(value) = parsed else { continue };
        let key = engine_hash(name.trim()) & !0x5649_0000_0000_0000;
        keys.push((key, 1, value));
        n += 1;
    }
    n
}

fn actor_bytes(out: &mut Vec<u8>, a: &Actor) {
    out.extend_from_slice(&a.id.to_le_bytes());
    out.extend_from_slice(&a.class.to_le_bytes());
    out.extend_from_slice(&a.name_hash.to_le_bytes());
    for c in a.pos {
        out.extend_from_slice(&c.to_bits().to_le_bytes());
    }
    out.extend_from_slice(&a.rot.to_bits().to_le_bytes());
    out.extend_from_slice(&a.owner.to_le_bytes());
    out.extend_from_slice(&a.epoch.to_le_bytes());
}

fn read_actor(buf: &[u8], at: &mut usize) -> Option<Actor> {
    if *at + 38 > buf.len() {
        return None;
    }
    // every offset is relative to this record, not to the start of the payload
    let f = |i: usize| f32::from_bits(u32::from_le_bytes([
        buf[*at + i], buf[*at + i + 1], buf[*at + i + 2], buf[*at + i + 3],
    ]));
    let a = Actor {
        id: u64::from_le_bytes(buf[*at..*at + 8].try_into().ok()?),
        class: u16::from_le_bytes([buf[*at + 8], buf[*at + 9]]),
        name_hash: u32::from_le_bytes([buf[*at + 10], buf[*at + 11], buf[*at + 12], buf[*at + 13]]),
        pos: [f(14), f(18), f(22)],
        rot: f(26),
        owner: u32::from_le_bytes([buf[*at + 30], buf[*at + 31], buf[*at + 32], buf[*at + 33]]),
        epoch: u32::from_le_bytes([buf[*at + 34], buf[*at + 35], buf[*at + 36], buf[*at + 37]]),
    };
    *at += 38;
    Some(a)
}

pub(crate) fn send_message(kind: u16) {
    OUT_MSG.lock().unwrap().push((kind, Vec::new()));
}

pub(crate) fn set_client(on: bool) {
    ROLE_CLIENT.store(on, Ordering::Relaxed);
    crate::log(if on { "coop: role -> client (connecting out)" } else { "coop: role -> host (listening)" });
}
pub(crate) fn is_client() -> bool { ROLE_CLIENT.load(Ordering::Relaxed) }
pub(crate) fn kick_peer() { KICK_REQ.store(true, Ordering::Relaxed); crate::log("coop: kick requested"); }
/// The peer body's own position, reported by CoopBody.asi (that plugin owns the entity).
static BODY_POS: Mutex<Option<(f32, f32, f32)>> = Mutex::new(None);
/// §5.2: the pose actually used for the body, moved towards the peer's latest report instead of
/// snapping to it (a 20 Hz stream would otherwise make the body twitch).
static SMOOTH_POSE: Mutex<Option<(f32, f32, f32, f32)>> = Mutex::new(None);
static BODY_AT: AtomicU64 = AtomicU64::new(0);

/// World → screen, exactly as vicex-coop does it (src/gta6/GameActions.cpp, Project):
/// the native is addressed by its constant 0x3374F13934AF2850 — the name-based lookup used before
/// resolved to something else and left the outputs untouched — the point goes in as a packed xy
/// slot plus z, the two results are 16-byte-aligned u64 slots, and success comes back in the
/// native's return value, not in the outputs.
#[repr(align(16))]
struct AlignedPair([u64; 2]);

/// Reports, once, which way of asking the engine to project a world point actually answers.
/// It runs one frame after the player exists, so the answer is in the log even with no peer.
/// Dumps a window of script globals to the log, so the world slots can be found by comparing two
/// runs (before and after a mission, a chapter change, or picking something up). Driven by
/// `coop-globaldump.txt`: "start count" (decimal). Nothing happens without the file.
unsafe fn dump_globals_once() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    let Some(line) = read_setting("coop-globaldump.txt") else { return };
    let mut it = line.split_whitespace();
    let start: i32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let count: i32 = it.next().and_then(|v| v.parse().ok()).unwrap_or(64).clamp(1, 4096);
    let api = api();
    let Some(gp) = api.global_ptr else {
        logf!("coop: globals: this build has no global_ptr");
        return;
    };
    logf!("coop: globals dump {start}..{}", start + count - 1);
    for i in start..start + count {
        let p = gp(i);
        if p.is_null() {
            continue;
        }
        let v = *p;
        if v != 0 {
            logf!("coop: global[{i}] = 0x{v:X} ({})", v as i64);
        }
    }
    logf!("coop: globals dump done");
}


unsafe fn probe_projection(px: f32, py: f32, pz: f32) {
    const CANDIDATES: [&str; 6] = [
        "GET_SCREEN_COORD_FROM_WORLD_COORD",
        "GET_SCREEN_COORD_FROM_WORLD_COORD_2",
        "GET_SCREEN_COORD_FROM_WORLD_COORD_3",
        "_GET_SCREEN_COORD_FROM_WORLD_COORD",
        "GET_SCREEN_COORD_FROM_WORLD_COORD_0",
        "GET_SCREEN_COORD_FROM_WORLD_COORD_1",
    ];
    let api = api();
    let (Some(exists), Some(init), Some(push), Some(call)) =
        (api.native_exists, api.native_init, api.native_push64, api.native_call)
    else {
        return;
    };
    for name in CANDIDATES {
        let h = engine_hash(name);
        if exists(h) == 0 {
            logf!("coop: projection {name}: not in this build");
            continue;
        }
        PROJ_SX = -1.0;
        PROJ_SY = -1.0;
        (init)(h);
        (push)(pack_xy(px, py));
        (push)(fbits(pz));
        (push)(std::ptr::addr_of_mut!(PROJ_SX) as u64);
        (push)(std::ptr::addr_of_mut!(PROJ_SY) as u64);
        let r = (call)();
        let ret = if r.is_null() { 0 } else { *r };
        let (sx, sy) = (PROJ_SX, PROJ_SY);
        logf!("coop: projection {name}: ret 0x{ret:X} out {sx:.3} {sy:.3}");
    }
    // the constant vicex-coop uses, addressed the way shvi addresses natives
    let h = 0x3374_F139_34AF_2850u64;
    PROJ_SX = -1.0;
    PROJ_SY = -1.0;
    (init)(h);
    (push)(pack_xy(px, py));
    (push)(fbits(pz));
    (push)(std::ptr::addr_of_mut!(PROJ_SX) as u64);
    (push)(std::ptr::addr_of_mut!(PROJ_SY) as u64);
    let r = (call)();
    let ret = if r.is_null() { 0 } else { *r };
    logf!("coop: projection constant 0x3374F13934AF2850: ret 0x{ret:X} out {:.3} {:.3}", PROJ_SX, PROJ_SY);

    // The reference implementation draws its labels with the game's own text natives. Are they here?
    const TEXT_NATIVES: [&str; 28] = [
        "BEGIN_TEXT_COMMAND_DISPLAY_TEXT",
        "END_TEXT_COMMAND_DISPLAY_TEXT",
        "SET_TEXT_SCALE",
        "_BG_SET_TEXT_SCALE",
        "SET_TEXT_COLOUR",
        "_BG_SET_TEXT_COLOR",
        "SET_TEXT_FONT",
        "SET_TEXT_CENTRE",
        "SET_TEXT_DROPSHADOW",
        "_CREATE_VAR_STRING",
        "VAR_STRING",
        "IS_ENTITY_ON_SCREEN",
        "GET_CLOCK_HOURS",
        "GET_CLOCK_MINUTES",
        "SET_CLOCK_TIME",
        "GET_WEATHER_TYPE_PRIOR",
        "SET_WEATHER_TYPE_NOW_PERSIST",
        "SET_WEATHER_TYPE_OVERTIME_PERSIST",
        "GET_WEATHER_TYPE_NOW",
        "GET_WEATHER_TYPE",
        "_GET_WEATHER_TYPE",
        "NEXT_WEATHER_TYPE",
        "SET_WEATHER_TYPE",
        "SET_WEATHER_TYPE_OVERTIME_PERSIST",
        "SAVE_GAME",
        "IS_AUTO_SAVE_IN_PROGRESS",
        "SET_AUTOSAVE_DISABLED",
        "IS_SAVING_GAME",
    ];
    for name in TEXT_NATIVES {
        logf!("coop: text native {name}: {}", if exists(engine_hash(name)) != 0 { "present" } else { "missing" });
    }
}


unsafe fn project_label(x: f32, y: f32, z: f32) -> (bool, f32, f32) {
    // Measured in-game (19:05): the name-based lookup answers — ret 0x1, out 0.611 0.515 — while the
    // constant vicex-coop uses returns 0 in this build. Keep the name.
    let get_screen_coord: u64 = engine_hash("GET_SCREEN_COORD_FROM_WORLD_COORD");
    let api = api();
    let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) else {
        return (false, -1.0, -1.0);
    };
    let mut sx = AlignedPair([0, 0]);
    let mut sy = AlignedPair([0, 0]);

    (init)(get_screen_coord);
    (push)(pack_xy(x, y));
    (push)(fbits(z));
    (push)(std::ptr::addr_of_mut!(sx) as u64);
    (push)(std::ptr::addr_of_mut!(sy) as u64);
    let r = (call)();
    let returned = if r.is_null() { 0u64 } else { *r };
    let (fx, fy) = (f32::from_bits(sx.0[0] as u32), f32::from_bits(sy.0[0] as u32));
    let ok = (returned & 0xFF) != 0
        && fx.is_finite()
        && fy.is_finite()
        && fx > -0.5
        && fx < 1.5
        && fy > -0.5
        && fy < 1.5;

    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        logf!("coop: project({x:.1} {y:.1} {z:.1}) -> {fx:.3} {fy:.3} ret 0x{returned:X} ok={ok}");
    }
    (ok, fx, fy)
}


/// How far above the body's reported position the name sits. Tunable from `coop-label.txt`
/// (a single number, metres) so the offset can be dialled in without rebuilding.
fn label_height() -> f32 {
    static LAST: Mutex<Option<f32>> = Mutex::new(None);
    let mut value = 0.8f32;   // dialled in against the body in-game (0.8 sits on the head)
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    for path in [
        std::path::PathBuf::from("coop-label.txt"),
        exe_dir.join("coop-label.txt"),
        exe_dir.join("shvi").join("plugins").join("coop-label.txt"),
    ] {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(v) = text.split_whitespace().next().and_then(|v| v.parse::<f32>().ok()) {
                value = v.clamp(-1.0, 4.0);
                break;
            }
        }
    }
    let mut last = LAST.lock().unwrap();
    if *last != Some(value) {
        *last = Some(value);
        logf!("coop: label height {value:.2} m above the body");
    }
    value
}


/// Critically-damped spring, one per axis. A fixed "move 35% towards the target" step looks fine
/// at a steady 20 Hz and twitches whenever a packet is late; a spring settles the same way but
/// absorbs jitter, which is what the reference implementations do (Menyoo: spline + damped
/// extrapolation + spring convergence).
#[derive(Clone, Copy)]
struct Axis {
    pos: f32,
    vel: f32,
}

impl Axis {
    fn new(v: f32) -> Self {
        Axis { pos: v, vel: 0.0 }
    }

    /// Semi-implicit Euler: stiffen towards `target`, damp the velocity, then integrate.
    fn step(&mut self, target: f32, dt: f32, stiffness: f32, damping: f32) -> f32 {
        let dt = dt.clamp(0.001, 0.25);
        self.vel += (target - self.pos) * stiffness * dt;
        self.vel *= (-damping * dt).exp();
        self.pos += self.vel * dt;
        self.pos
    }
}

#[derive(Clone, Copy)]
struct PoseSpring {
    x: Axis,
    y: Axis,
    z: Axis,
    h: Axis,
}

impl PoseSpring {
    fn new(x: f32, y: f32, z: f32, h: f32) -> Self {
        PoseSpring { x: Axis::new(x), y: Axis::new(y), z: Axis::new(z), h: Axis::new(h) }
    }

    fn step(&mut self, x: f32, y: f32, z: f32, h: f32, dt: f32) -> (f32, f32, f32, f32) {
        const STIFFNESS: f32 = 90.0;   // settles in about a fifth of a second
        const DAMPING: f32 = 13.0;     // critically damped at that stiffness
        (
            self.x.step(x, dt, STIFFNESS, DAMPING),
            self.y.step(y, dt, STIFFNESS, DAMPING),
            self.z.step(z, dt, STIFFNESS, DAMPING),
            self.h.step(h, dt, STIFFNESS, DAMPING),
        )
    }
}


fn choose_anchor(
    body: Option<(f32, f32, f32)>,
    body_age_ms: u64,
    spawn: Option<(f32, f32, f32)>,
    peer: (f32, f32, f32),
) -> (f32, f32, f32) {
    if let Some(p) = body {
        if body_age_ms < 3000 {
            return p;
        }
    }
    if let Some(s) = spawn {
        return s;
    }
    peer
}

pub(crate) fn body_anchor() -> (f32, f32, f32) {
    let body = *BODY_POS.lock().unwrap();
    let age = now_ms().saturating_sub(BODY_AT.load(Ordering::Relaxed));
    let spawn = *JOIN_AT.lock().unwrap();
    let peer = {
        let p = PEER.lock().unwrap();
        (p.x, p.y, p.z)
    };
    choose_anchor(body, age, spawn, peer)
}

pub(crate) fn here() -> (f32, f32, f32, f32) {
    (
        f32::from_bits(HERE_X.load(Ordering::Relaxed)),
        f32::from_bits(HERE_Y.load(Ordering::Relaxed)),
        f32::from_bits(HERE_Z.load(Ordering::Relaxed)),
        f32::from_bits(HERE_H.load(Ordering::Relaxed)),
    )
}

/// The spawn point currently stored, if any (for the panel row).
pub(crate) fn stored_spawn() -> Option<(f32, f32, f32)> {
    let mut candidates = vec![std::path::PathBuf::from("coop-spawn.txt")];
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        candidates.push(dir.join("coop-spawn.txt"));
    }
    for path in candidates {
        crate::log(&format!("coop: spawn lookup: {}", path.display()));
        if let Ok(text) = std::fs::read_to_string(&path) {
            static SPAWN_LOGGED: AtomicBool = AtomicBool::new(false);
            if !SPAWN_LOGGED.swap(true, Ordering::Relaxed) {
                crate::log(&format!("coop: spawn file {} says '{}'", path.display(), text.trim()));
            }
            let n: Vec<f32> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            if n.len() >= 3 {
                return Some((n[0], n[1], n[2]));
            }
        }
    }
    None
}

/// Writes the session spawn point from where the host stands right now.
pub(crate) fn set_spawn_here() {
    let (x, y, z, h) = here();
    let line = format!("{x:.2} {y:.2} {z:.2} {h:.2}\n");
    let mut written = Vec::new();
    for path in [
        std::path::PathBuf::from("coop-spawn.txt"),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("coop-spawn.txt")))
            .unwrap_or_default(),
    ] {
        if path.as_os_str().is_empty() {
            continue;
        }
        if std::fs::write(&path, &line).is_ok() {
            written.push(path.display().to_string());
        }
    }
    crate::log(&format!(
        "coop: session spawn set to {x:.1} {y:.1} {z:.1} (heading {h:.0}) -> {} (content '{line}')",
        if written.is_empty() { "nowhere (write failed)".to_string() } else { written.join(", ") }
    ));
    push_chat_line(format!("集合点已设为 {x:.0} {y:.0} {z:.0}"));
}

pub(crate) fn peer_name() -> String {
    let n = PEER_NAME_LOCK.lock().unwrap().clone();
    if n.is_empty() {
        "player1".to_string()
    } else {
        n
    }
}

pub(crate) fn send_chat(text: &str) {
    if text.is_empty() { return; }
    CHAT_OUT.lock().unwrap().push(text.to_string());
    push_chat_line(format!("me: {text}"));
    logf!("coop: [chat] {text}");
}

static BODY_MODEL: AtomicU64 = AtomicU64::new(0xFBF1_DAE4_1545_B75D); // player_story000_01 (Jason)

struct Config {
    host_mode: bool,
    addr: String,
    passphrase: String,
    nickname: String,
    session: String,
}

fn config() -> Config {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let role = env("COOP_ROLE", "host");
    let mirror = read_setting("coop-mirror.txt").map(|v| v.starts_with('1') || v.eq_ignore_ascii_case("on")).unwrap_or(false);
    MIRROR_ON.store(mirror, Ordering::Relaxed);
    let host_mode = role.starts_with('h') || role.starts_with('H');
    let env_addr = format!("{}:{}", env("COOP_HOST", "127.0.0.1"), env("COOP_PORT", "27120"));
    // a client joins whatever coop-client.txt says ("ip" or "ip:port"); the host, and any client
    // without that file, fall back to COOP_HOST / COOP_PORT
    let addr = if host_mode {
        env_addr
    } else {
        match read_setting("coop-client.txt") {
            Some(line) => {
                let first = line.split_whitespace().next().unwrap_or("127.0.0.1");
                if first.contains(':') { first.to_string() } else { format!("{first}:27120") }
            }
            None => env_addr,
        }
    };
    Config {
        host_mode,
        addr,
        passphrase: env("COOP_PASS", "changeme"),
        nickname: env("COOP_NAME", "player"),
        session: env("COOP_SESSION", "GTA6"),
    }
}

// ---- the handshake ----------------------------------------------------------------------------

fn run_session(mut stream: TcpStream, cfg: &Config, client: bool) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;

    let secret = StaticSecret::random_from_rng(OsRng);
    let public = PublicKey::from(&secret);
    let mut nonce_own = [0u8; 16];
    OsRng.fill_bytes(&mut nonce_own);

    // hello (plain, client -> host)
    if client {
        let mut hello = Vec::new();
        hello.extend_from_slice(MAGIC);
        hello.extend_from_slice(&VER.to_le_bytes());
        hello.extend_from_slice(&0u32.to_le_bytes()); // build
        hello.extend_from_slice(&0b111u32.to_le_bytes()); // features
        hello.extend_from_slice(&nonce_own);
        hello.extend_from_slice(public.as_bytes());
        hello.push(1); // role = client
        hello.extend_from_slice(&[0u8; 3]);
        write_frame(&mut stream, None, msg::HELLO, &hello)?;
    }

    // read the other side's opening frame
    let (kind, payload) = loop {
        match read_frame(&mut stream, None) {
            Ok(v) => break v,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => continue,
            Err(e) => return Err(e),
        }
    };

    let (transcript, peer_public) = if client {
        if kind != msg::CHALLENGE || payload.len() < 48 {
            logf!("coop: expected challenge, got type 0x{kind:04X}");
            return Ok(());
        }
        let mut hello = Vec::new();
        hello.extend_from_slice(MAGIC);
        hello.extend_from_slice(&VER.to_le_bytes());
        hello.extend_from_slice(&0u32.to_le_bytes());
        hello.extend_from_slice(&0b111u32.to_le_bytes());
        hello.extend_from_slice(&nonce_own);
        hello.extend_from_slice(public.as_bytes());
        hello.push(1);
        hello.extend_from_slice(&[0u8; 3]);
        let t = transcript_of(&hello, &payload);
        let mut pk = [0u8; 32];
        pk.copy_from_slice(&payload[16..48]);
        (t, PublicKey::from(pk))
    } else {
        if kind != msg::HELLO || payload.len() < 58 {
            logf!("coop: expected hello, got type 0x{kind:04X}");
            return Ok(());
        }
        let mut pk = [0u8; 32];
        pk.copy_from_slice(&payload[31..63]);   // magic5 + ver2 + build4 + features4 + nonce16
        let mut challenge = Vec::new();
        challenge.extend_from_slice(&nonce_own);
        challenge.extend_from_slice(public.as_bytes());
        let t = transcript_of(&payload, &challenge);
        write_frame(&mut stream, None, msg::CHALLENGE, &challenge)?;
        (t, PublicKey::from(pk))
    };

    let shared = secret.diffie_hellman(&peer_public);
    if shared.as_bytes().iter().all(|b| *b == 0) {
        logf!("coop: the shared secret is all zero; giving up");
        return Ok(());
    }
    let mut seal = Seal::derive(shared.as_bytes(), &transcript, client)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "derive"))?;

    // proof (client) / admit (host), sealed
    if client {
        let mut proof = Vec::new();
        put_str(&mut proof, &cfg.session);
        put_str(&mut proof, &cfg.nickname);
        proof.extend_from_slice(&BODY_MODEL.load(Ordering::Relaxed).to_le_bytes());
        put_str(&mut proof, "save0");
        let mut token = SESSION_TOKEN.lock().unwrap().unwrap_or(0);
        if token == 0 {
            if let Ok(t) = std::fs::read_to_string("coop-token.txt") {
                token = t.trim().parse::<u64>().unwrap_or(0);
            }
        }
        proof.extend_from_slice(&token.to_le_bytes());
        write_frame(&mut stream, Some(&mut seal), msg::PROOF, &proof)?;
        loop {
            match read_frame(&mut stream, Some(&mut seal)) {
                Ok((k, p)) if k == msg::ADMIT => {
                    if p.len() >= 16 {
                        let tok = u64::from_le_bytes(p[8..16].try_into().unwrap());
                        *SESSION_TOKEN.lock().unwrap() = Some(tok);
                        let _ = std::fs::write("coop-token.txt", format!("{tok}\n"));
                        logf!("coop: admit (slot {:#X}, token {:#X})", u32::from_le_bytes([p[0], p[1], p[2], p[3]]), tok);
                    } else {
                        logf!("coop: admit ({} bytes)", p.len());
                    }
                    break;
                }
                Ok((k, p)) if k == msg::REFUSE => {
                    logf!("coop: {} from the host ({} bytes)", if k == msg::ADMIT { "admit" } else { "refuse" }, p.len());
                    break;
                }
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(e) => return Err(e),
            }
        }
    } else {
        let (kind, payload) = loop {
            match read_frame(&mut stream, Some(&mut seal)) {
                Ok(v) => break v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(e) => {
                    logf!("coop: the peer's proof did not verify ({e}); wrong passphrase?");
                    let mut refuse = vec![1u8];
                    put_str(&mut refuse, "bad_passphrase");
                    let _ = write_frame(&mut stream, Some(&mut seal), msg::REFUSE, &refuse);
                    return Ok(());
                }
            }
        };
        if kind != msg::PROOF {
            logf!("coop: expected proof, got 0x{kind:04X}");
            return Ok(());
        }
        let mut at = 0usize;
        let session = take_str(&payload, &mut at);
        let nickname = take_str(&payload, &mut at);
        let _model = if at + 8 <= payload.len() { u64::from_le_bytes(payload[at..at + 8].try_into().unwrap()) } else { 0 };
        at = (at + 8).min(payload.len());
        let save_name = take_str(&payload, &mut at);
        let token = if at + 8 <= payload.len() { u64::from_le_bytes(payload[at..at + 8].try_into().unwrap()) } else { 0 };
        // §7.2: the same save container must not be used by two players at once
        {
            let names = SAVE_NAMES.lock().unwrap();
            if let Some(other) = save_conflict(&names, &nickname, &save_name) {
                let mut refuse = vec![5u8];
                put_str(&mut refuse, &format!("save_conflict with {other}"));
                let _ = write_frame(&mut stream, Some(&mut seal), msg::REFUSE, &refuse);
                logf!("coop: refused '{nickname}': save '{save_name}' is in use by '{other}'");
                return Ok(());
            }
        }
        SAVE_NAMES.lock().unwrap().push((nickname.clone(), save_name.clone()));
        *PEER_NAME_LOCK.lock().unwrap() = nickname.clone();
        let slot: u32 = if token != 0 { (token & 0xFFFF_FFFF) as u32 } else { (now_us() as u32) | 1 };
        if token != 0 {
            logf!("coop: reconnecting peer: slot {slot:#X} reused (§2.1)");
        }
        logf!("coop: '{nickname}' joined session '{session}' (save '{save_name}', slot {slot:#X})");
        slot_admit(slot, &nickname);
        push_chat_line(format!("{nickname} 加入了"));
        let mut admit = Vec::new();
        admit.extend_from_slice(&slot.to_le_bytes());           // slot (§3 admit.slot_id)
        admit.extend_from_slice(&now_us().to_le_bytes());       // token for reconnects
        admit.extend_from_slice(&0u32.to_le_bytes());           // world epoch
        admit.extend_from_slice(&now_us().to_le_bytes());
        admit.extend_from_slice(&0b111u32.to_le_bytes());
        write_frame(&mut stream, Some(&mut seal), msg::ADMIT, &admit)?;
        // a joining client is brought to the session spawn point (§4 tp_to_peer, automatic).
        // The point is coop-spawn.txt when the host made one, otherwise the host's own place.
        let decided = session_spawn();
        *JOIN_AT.lock().unwrap() = decided.map(|(x, y, z, _)| (x, y, z));
        if let Some(spawn) = decided {
            // tell CoopBody where to put the peer's body (its own coordinate reads can be stale)
            if let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:0") {
                let mut pkt = Vec::with_capacity(16);
                pkt.extend_from_slice(&0x4E57_5053u32.to_le_bytes());   // "SPWN"
                for v in [spawn.0, spawn.1, spawn.2] {
                    pkt.extend_from_slice(&v.to_bits().to_le_bytes());
                }
                for _ in 0..3 {
                    let _ = sock.send_to(&pkt, "127.0.0.1:27122");
                    std::thread::sleep(Duration::from_millis(60));
                }
                logf!("coop: told CoopBody the join place {:.1} {:.1} {:.1}", spawn.0, spawn.1, spawn.2);
            }
            let mut tp = Vec::with_capacity(16);
            for v in [spawn.0, spawn.1, spawn.2, spawn.3] {
                tp.extend_from_slice(&v.to_bits().to_le_bytes());
            }
            let _ = write_frame(&mut stream, Some(&mut seal), msg::TP_TO_PEER, &tp);
            logf!("coop: asked '{nickname}' to come over to the spawn {:.1} {:.1} {:.1}", spawn.0, spawn.1, spawn.2);
        } else {
            logf!("coop: '{nickname}' joins; the body will be placed beside us");
        }
    }

    logf!("coop: link up ({} role) — exchanging poses", if client { "client" } else { "host" });
    PEER.lock().unwrap().connected = true;
    let link_up_ms: u64 = now_ms();   // the kick test hook counts from here
    // tell CoopBody.asi to make the peer's body (auto creation is off in its ini)
    {
        if let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:0") {
            let magic: u32 = 0x4145_5243; // "CREA"
            for _ in 0..3 {
                let _ = sock.send_to(&magic.to_le_bytes(), "127.0.0.1:27122");
                std::thread::sleep(Duration::from_millis(120));
            }
            logf!("coop: asked CoopBody for the peer's body (create packet sent)");
        }
    }
    stream.set_read_timeout(Some(Duration::from_millis(20)))?;

    // §4 save_part: the client's own save keys, recorded and never written over
    if client {
        let mut part = Vec::new();
        part.extend_from_slice(&0u16.to_le_bytes());
        part.extend_from_slice(&1u16.to_le_bytes());
        put_str(&mut part, "save0");
        part.extend_from_slice(&0u32.to_le_bytes()); // number of keys this side knows
        let _ = write_frame(&mut stream, Some(&mut seal), msg::SAVE_PART, &part);
    }

    // §6: hand the world keys over on join; §8: announce the actors we own
    {
        let keys = WORLD_KEYS.lock().unwrap().clone();
        if !keys.is_empty() {
            let mut part = Vec::new();
            part.extend_from_slice(&0u16.to_le_bytes());
            part.extend_from_slice(&1u16.to_le_bytes());
            part.extend_from_slice(&(keys.len() as u16).to_le_bytes());
            for (k, kind, v) in keys.iter() {
                part.extend_from_slice(&k.to_le_bytes());
                part.push(*kind);
                part.extend_from_slice(&v.to_le_bytes());
            }
            let _ = write_frame(&mut stream, Some(&mut seal), msg::WORLD_PART, &part);
            logf!("coop: sent {} world keys", keys.len());
        }
        let actors = ACTORS.lock().unwrap().clone();
        for a in actors.iter() {
            let mut offer = Vec::new();
            actor_bytes(&mut offer, a);
            offer.extend_from_slice(&a.epoch.to_le_bytes());
            let _ = write_frame(&mut stream, Some(&mut seal), msg::ACTOR_OFFER, &offer);
        }
        if !actors.is_empty() {
            logf!("coop: offered {} actor(s)", actors.len());
        }
    }

    let mut last_rx = Instant::now();
    let mut last_ping = Instant::now();
    let mut last_pose = Instant::now();
    let mut last_bag = Instant::now();
    let mut last_herd = Instant::now();
    let mut last_life = Instant::now();
    loop {
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        // outgoing pose at 20 Hz
        if last_pose.elapsed() >= Duration::from_millis(50) {
            last_pose = Instant::now();
            if let Some((x, y, z, h)) = *OUT_POSE.lock().unwrap() {
                let mut pose = Vec::with_capacity(28);
                pose.extend_from_slice(&x.to_bits().to_le_bytes());
                pose.extend_from_slice(&y.to_bits().to_le_bytes());
                pose.extend_from_slice(&z.to_bits().to_le_bytes());
                pose.extend_from_slice(&h.to_bits().to_le_bytes());
                pose.extend_from_slice(&0u32.to_le_bytes());
                let _ = write_frame(&mut stream, Some(&mut seal), msg::POSE, &pose);
            }
            for (kind, payload) in OUT_MSG.lock().unwrap().drain(..) {
                let _ = write_frame(&mut stream, Some(&mut seal), kind, &payload);
            }
            for text in CHAT_OUT.lock().unwrap().drain(..) {
                let mut chat = Vec::new();
                put_str(&mut chat, &text);
                let _ = write_frame(&mut stream, Some(&mut seal), msg::CHAT, &chat);
            }
        }
        // §8.3: herd the actors we own at 4 Hz, up to 200 per frame
        if last_herd.elapsed() >= Duration::from_millis(250) {
            last_herd = Instant::now();
            let actors = ACTORS.lock().unwrap().clone();
            if !actors.is_empty() {
                let mut herd = Vec::new();
                let n = actors.len().min(200);
                herd.extend_from_slice(&(n as u16).to_le_bytes());
                for a in actors.iter().take(n) {
                    actor_bytes(&mut herd, a);
                }
                let _ = write_frame(&mut stream, Some(&mut seal), msg::ACTOR_HERD, &herd);
                }

                // §6 state bag: the host's clock is the truth; the peer follows it
                if !client && last_bag.elapsed() >= Duration::from_secs(2) {
                    last_bag = Instant::now();
                    if let Some((h, m)) = unsafe { read_clock() } {
                        let mut part = Vec::new();
                        part.extend_from_slice(&0u16.to_le_bytes());
                        part.extend_from_slice(&1u16.to_le_bytes());
                        part.extend_from_slice(&1u16.to_le_bytes());
                        part.extend_from_slice(&KEY_CLOCK.to_le_bytes());
                        part.push(3);
                        part.extend_from_slice(&((h * 100 + m) as u32).to_le_bytes());
                        let _ = write_frame(&mut stream, Some(&mut seal), msg::WORLD_SET, &part);
                        static SAID_CLOCK: AtomicI32 = AtomicI32::new(-1);
                        if SAID_CLOCK.swap(h * 100 + m, Ordering::Relaxed) != h * 100 + m {
                            logf!("coop: our clock {h:02}:{m:02} pushed to the peer (§6)");
                        }
                    }
            }
        }

        // §4: our own state, once a second
        if last_life.elapsed() >= Duration::from_secs(1) {
            last_life = Instant::now();
            let health = LOCAL_HEALTH.load(Ordering::Relaxed).clamp(0, 65535) as u16;
            let vehicle = LOCAL_VEHICLE.load(Ordering::Relaxed);
            let weapon = LOCAL_WEAPON.load(Ordering::Relaxed);
            let ammo = LOCAL_AMMO.load(Ordering::Relaxed).clamp(0, 65535) as u16;
            let mut life = Vec::new();
            put_str(&mut life, "player_story000_01");
            life.extend_from_slice(&BODY_MODEL.load(Ordering::Relaxed).to_le_bytes());
            life.extend_from_slice(&0u32.to_le_bytes());   // anim
            life.extend_from_slice(&health.to_le_bytes()); // real health
            life.push(0);                                  // wanted
            life.push(0);                                  // seat
            let _ = write_frame(&mut stream, Some(&mut seal), msg::LIFE, &life);

            let mut iv = Vec::new();
            iv.extend_from_slice(&(vehicle as u32).to_le_bytes());   // vehicle id (0 = on foot)
            iv.push(if vehicle != 0 { 0 } else { 255 });             // seat
            iv.push(if vehicle != 0 { 1 } else { 0 });               // is_driver
            let _ = write_frame(&mut stream, Some(&mut seal), msg::IN_VEHICLE, &iv);

            let mut wpn = Vec::new();
            wpn.extend_from_slice(&weapon.to_le_bytes());   // real weapon hash
            wpn.extend_from_slice(&ammo.to_le_bytes());     // real ammo
            wpn.push(0);                                 // aiming
            let _ = write_frame(&mut stream, Some(&mut seal), msg::WEAPON, &wpn);
        }

        // heartbeat
        if last_ping.elapsed() >= Duration::from_secs(1) {
            last_ping = Instant::now();
            let mut ping = Vec::with_capacity(12);
            ping.extend_from_slice(&now_us().to_le_bytes());
            ping.extend_from_slice(&0u32.to_le_bytes());
            let _ = write_frame(&mut stream, Some(&mut seal), msg::PING, &ping);
        }
        // incoming
        if last_rx.elapsed() > Duration::from_secs(10) {
            logf!("coop: no traffic for 10 s; closing the link (§2.1)");
            break;
        }
        match read_frame(&mut stream, Some(&mut seal)) {
            Ok((kind, payload)) => { last_rx = Instant::now(); match kind {
                msg::POSE if payload.len() >= 16 => {
                    let f = |i: usize| f32::from_bits(u32::from_le_bytes([
                        payload[i], payload[i + 1], payload[i + 2], payload[i + 3],
                    ]));
                    let mut peer = PEER.lock().unwrap();
                    peer.x = f(0);
                    peer.y = f(4);
                    peer.z = f(8);
                    peer.heading = f(12);
                    peer.have_pose = true;
                    peer.at_ms = now_ms();
                    // hand the pose to CoopBody.asi, which owns the body and its walking
                    {
                        static SOCK: Mutex<Option<std::net::UdpSocket>> = Mutex::new(None);
                        let mut guard = SOCK.lock().unwrap();
                        if guard.is_none() {
                            *guard = std::net::UdpSocket::bind("127.0.0.1:0").ok();
                        }
                        if let Some(sock) = guard.as_ref() {
                            // §5.2: a spring instead of a fixed step, so late packets do not make it twitch
                            let (sx, sy, sz, sh) = {
                                static SPRING: Mutex<Option<(PoseSpring, u64)>> = Mutex::new(None);
                                let now = now_ms();
                                let mut g = SPRING.lock().unwrap();
                                match g.as_mut() {
                                    Some((spring, last)) => {
                                        let dt = (now.saturating_sub(*last) as f32 / 1000.0).clamp(0.005, 0.25);
                                        *last = now;
                                        spring.step(peer.x, peer.y, peer.z, peer.heading, dt)
                                    }
                                    None => {
                                        *g = Some((PoseSpring::new(peer.x, peer.y, peer.z, peer.heading), now));
                                        (peer.x, peer.y, peer.z, peer.heading)
                                    }
                                }
                            };
                            // 0.9: the pose carries stance and vehicle, the way ViceOnline does
                            let mut flags: u32 = 0;
                            if LOCAL_VEHICLE.load(Ordering::Relaxed) != 0 { flags |= 1 << 2; }
                            if LOCAL_AIMING.load(Ordering::Relaxed) { flags |= 1 << 1; }
                            if LOCAL_CROUCH.load(Ordering::Relaxed) { flags |= 1; }
                            let mut buf: Vec<u8> = Vec::with_capacity(24);
                            buf.extend_from_slice(&0x4553_4F50u32.to_le_bytes());   // "POSE"
                            for v in [sx, sy, sz, sh] {
                                buf.extend_from_slice(&v.to_bits().to_le_bytes());
                            }
                            buf.extend_from_slice(&flags.to_le_bytes());
                            let _ = sock.send_to(&buf, "127.0.0.1:27122");
                        }
                    }
                    if !FIRST_POSE.swap(true, Ordering::Relaxed) {
                        logf!("coop: first pose {:.1} {:.1} {:.1}", f(0), f(4), f(8));
                    }
                }
                msg::TP_TO_PEER => {
                    if client {
                        REQ_TP.store(1, Ordering::Relaxed);
                        // a real client is teleported here; the test client simply takes the host's
                        // place, so no coordinates have to be typed for it
                        {
                            let f = |i: usize| f32::from_bits(u32::from_le_bytes([
                                payload[i], payload[i + 1], payload[i + 2], payload[i + 3],
                            ]));
                            let (x, y, z, h) = if payload.len() >= 16 {
                                (f(0), f(4), f(8), f(12))
                            } else {
                                let peer = PEER.lock().unwrap();
                                (peer.x + 1.6, peer.y, peer.z, 0.0)
                            };
                            *OUT_POSE.lock().unwrap() = Some((x, y, z, h));
                            let _ = std::fs::write("coop-spawn.txt", format!("{x} {y} {z} {h}\n"));
                            logf!("coop: joined at the session spawn {x:.1} {y:.1} {z:.1}");
                        }
                        logf!("coop: the host asked us to come to it (tp_to_peer)");
                    } else {
                        logf!("coop: tp_to_peer ignored: it is a host-to-client instruction (§4)");
                    }
                }
                msg::BRING_PEER => {
                    if client {
                        REQ_TP.store(1, Ordering::Relaxed);
                        logf!("coop: the host pulled us to it (bring_peer)");
                    } else {
                        logf!("coop: bring_peer ignored on the host");
                    }
                }
                msg::KICK => {
                    let mut at = 0usize;
                    let why = take_str(&payload, &mut at);
                    logf!("coop: kicked: {why}");
                    break;
                }
                msg::IN_VEHICLE if payload.len() >= 6 => {
                    let veh = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let seat = payload[4];
                    let driver = payload[5] != 0;
                    logf!("coop: peer in_vehicle {veh:#X}, seat {seat}, driver {driver}");
                }
                msg::WEAPON if payload.len() >= 7 => {
                    let w = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    let ammo = u16::from_le_bytes([payload[4], payload[5]]);
                    logf!("coop: peer weapon {w:#X}, ammo {ammo}, aiming {}", payload[6] != 0);
                }
                msg::ACTOR_OFFER | msg::ACTOR_TAKEN => {
                    let mut at = 0usize;
                    if let Some(mut a) = read_actor(&payload, &mut at) {
                        if at + 4 <= payload.len() {
                            a.epoch = u32::from_le_bytes([payload[at], payload[at + 1], payload[at + 2], payload[at + 3]]);
                        }
                        let mut list = REMOTE_ACTORS.lock().unwrap();
                        match list.iter_mut().find(|x| x.id == a.id) {
                            Some(slot) => *slot = a,
                            None => list.push(a),
                        }
                        logf!("coop: actor {:#X} class {} owned by {} at {:.1} {:.1} {:.1}", a.id, a.class, a.owner, a.pos[0], a.pos[1], a.pos[2]);
                    }
                }
                msg::ACTOR_HERD => {
                    let mut at = 0usize;
                    if payload.len() >= 2 {
                        let n = u16::from_le_bytes([payload[0], payload[1]]) as usize;
                        at = 2;
                        let mut got = 0usize;
                        let snapshot: Vec<Actor> = {
                            let mut list = REMOTE_ACTORS.lock().unwrap();
                            for _ in 0..n.min(200) {
                                if let Some(a) = read_actor(&payload, &mut at) {
                                    match list.iter_mut().find(|x| x.id == a.id) {
                                        Some(slot) => *slot = a,
                                        None => list.push(a),
                                    }
                                    got += 1;
                                }
                            }
                            list.clone()   // the guard must be released before mirror_sync runs
                        };
                        if got > 0 && FIRST_HERD.swap(true, Ordering::Relaxed) == false {
                            logf!("coop: actor herd of {got} entity(ies) received");
                        }
                        if !snapshot.is_empty() {
                            mirror_sync(&snapshot);   // §8.3: keep CoopBody's mirrors in step
                        }
                    }
                }
                msg::ACTOR_RELEASE => {
                    let mut at = 0usize;
                    if let Some(a) = read_actor(&payload, &mut at) {
                        REMOTE_ACTORS.lock().unwrap().retain(|x| x.id != a.id);
                        logf!("coop: actor {:#X} released", a.id);
                    }
                }
                msg::SAVE_PART => {
                    let mut at = 0usize;
                    let _part = if payload.len() >= 4 { u16::from_le_bytes([payload[0], payload[1]]) } else { 0 };
                    at = 4.min(payload.len());
                    let name = take_str(&payload, &mut at);
                    logf!("coop: save_part from the peer: save container '{name}' (recorded, not written over)");
                }
                msg::WORLD_PART | msg::WORLD_SET => {
                    let mut at = 0usize;
                    if payload.len() >= 6 {
                        let _part = u16::from_le_bytes([payload[0], payload[1]]);
                        let _parts = u16::from_le_bytes([payload[2], payload[3]]);
                        let n = u16::from_le_bytes([payload[4], payload[5]]) as usize;
                        at = 6;
                        let mut keys = WORLD_KEYS.lock().unwrap();
                        let mut got = 0usize;
                        for _ in 0..n.min(200) {
                            if at + 13 > payload.len() { break; }
                            let k = u64::from_le_bytes(payload[at..at + 8].try_into().unwrap());
                            let kind = payload[at + 8];
                            let v = u32::from_le_bytes([payload[at + 9], payload[at + 10], payload[at + 11], payload[at + 12]]);
                            at += 13;
                            match keys.iter_mut().find(|(x, _, _)| *x == k) {
                                Some(slot) => slot.2 = v,
                                None => keys.push((k, kind, v)),
                            }
                            got += 1;
                        }
                        // the clock is not stored, it is applied (§6 state bag from the host)
                        if let Some((_, _, v)) = keys.iter().find(|(k, _, _)| *k == KEY_CLOCK).copied() {
                            let (h, m) = ((v / 100) as i32 % 24, (v % 100) as i32);
                            unsafe { apply_clock(h, m) };
                            static SAID_C: AtomicI32 = AtomicI32::new(-1);
                            if SAID_C.swap(v as i32, Ordering::Relaxed) != v as i32 {
                                logf!("coop: they follow the host's clock ({h:02}:{m:02})");
                            }
                        }
                        logf!("coop: world keys: {got} entrie(s), {} known", keys.len());
                    }
                }
                msg::CHAT => {
                    let mut at = 0usize;
                    let text = take_str(&payload, &mut at);
                    let who = peer_name();
                    push_chat_line(format!("{who}: {text}"));
                    logf!("coop: [chat] {text}");
                }
                msg::PING => {
                    if !client && KICK_REQ.swap(false, Ordering::Relaxed) {
                        let mut kick = Vec::new();
                        put_str(&mut kick, "kicked by the host");
                        let _ = write_frame(&mut stream, Some(&mut seal), 0x0402, &kick);
                        logf!("coop: the peer was kicked");
                        break;
                    }
                    let _ = write_frame(&mut stream, Some(&mut seal), msg::PONG, &payload);
                }
                msg::PONG => {}
                msg::LIFE => {
                    let mut at = 0usize;
                    let model = take_str(&payload, &mut at);
                    logf!("coop: peer life: model '{model}' ({} bytes)", payload.len());
                }
                msg::HELLO | msg::CHALLENGE | msg::PROOF | msg::ADMIT if true => {
                    logf!("coop: handshake frame 0x{kind:04X} after the link was sealed; refusing (§2.2)");
                    let mut refuse = vec![5u8];
                    put_str(&mut refuse, "handshake frame in the sealed phase");
                    let _ = write_frame(&mut stream, Some(&mut seal), msg::REFUSE, &refuse);
                    break;
                }
                other => {
                    // §2.2: a frame whose type is unknown is refused, not ignored
                    logf!("coop: unknown frame type 0x{other:04X}; refusing (§2.2)");
                    let mut refuse = vec![5u8];
                    put_str(&mut refuse, "unknown frame type");
                    let _ = write_frame(&mut stream, Some(&mut seal), msg::REFUSE, &refuse);
                    break;
                }
            } }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(e) => {
                logf!("coop: link dropped ({e})");
                break;
            }
        }
    }
    PEER.lock().unwrap().connected = false;
    // CoopBody owns the peer's body: ask it to delete it
    if let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:0") {
        for _ in 0..3 {
            let _ = sock.send_to(&0x4C4C_494Bu32.to_le_bytes(), "127.0.0.1:27122");
            std::thread::sleep(Duration::from_millis(40));
        }
        logf!("coop: asked CoopBody to delete the peer's body");
        MIRROR_IDS.lock().unwrap().clear();   // CoopBody dropped them with the body
    }
    slot_left(PEER_SLOT.load(Ordering::Relaxed));
    *BODY_POS.lock().unwrap() = None;
    *SMOOTH_POSE.lock().unwrap() = None;
    BODY_AT.store(0, Ordering::Relaxed);
    LABEL_ON.store(false, Ordering::Relaxed);   // the name goes away with the body
    // §7.2: the save container is claimed only while the peer is connected
    {
        let mut names = SAVE_NAMES.lock().unwrap();
        let me = PEER_NAME_LOCK.lock().unwrap().clone();
        names.retain(|(n, _)| n != &me);
    }
    // §7.3: a restore point for the client, taken from its last known pose
    if client {
        let pose = *OUT_POSE.lock().unwrap();
        if let Some((x, y, z, h)) = pose {
            let dir = std::env::current_exe().unwrap_or_default().parent().map(|p| p.join("coop-saves")).unwrap_or_default();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("restore.txt"), format!("{x:.2} {y:.2} {z:.2} {h:.2}\n"));
            logf!("coop: restore point saved ({x:.1}, {y:.1}, {z:.1})");
        }
    }
    Ok(())
}

/// The session spawn: `coop-spawn.txt` (x y z heading) when present, else the host's own place.
/// The contents of coop-spawn.txt: "x y z [heading]". Kept separate from the file lookup so the
/// parsing rule can be unit-tested.
fn parse_spawn_text(text: &str) -> Option<(f32, f32, f32, f32)> {
    let n: Vec<f32> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    if n.len() < 3 {
        return None;
    }
    Some((n[0], n[1], n[2], *n.get(3).unwrap_or(&0.0)))
}

/// §7.2: who (if anyone) already claims this save container.
/// The host's time of day, read from the game. (hour, minute) or None if the natives are absent.
unsafe fn read_clock() -> Option<(i32, i32)> {
    let api = api();
    let (Some(init), Some(call)) = (api.native_init, api.native_call) else { return None };
    let mut one = |name: &str| -> Option<i32> {
        (init)(engine_hash(name));
        let r = (call)();
        if r.is_null() { None } else { Some((*r & 0xFF) as i32) }
    };
    let h = one("GET_CLOCK_HOURS")?;
    let m = one("GET_CLOCK_MINUTES")?;
    Some((h, m))
}

/// Applies the host's time to this game.
unsafe fn apply_clock(hour: i32, minute: i32) {
    let api = api();
    let (Some(init), Some(push), Some(call)) =
        (api.native_init, api.native_push64, api.native_call)
    else {
        return;
    };
    (init)(engine_hash("SET_CLOCK_TIME"));
    (push)(hour as u64);
    (push)(minute as u64);
    (push)(0u64);
    (push)(0u64);
    (call)();
}

/// §6: the host broadcasts its clock as a world key; the peer applies it.
const KEY_CLOCK: u64 = 0xC10C_0001;


fn save_conflict<'a>(names: &'a [(String, String)], nickname: &str, save: &str) -> Option<&'a str> {
    names
        .iter()
        .find(|(n, s)| n != nickname && s == save)
        .map(|(n, _)| n.as_str())
}

/// Reads a one-line setting file from the usual places (cwd, exe dir, shvi\plugins).
fn read_setting(name: &str) -> Option<String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    for path in [
        std::path::PathBuf::from(name),
        exe_dir.join(name),
        exe_dir.join("shvi").join("plugins").join(name),
    ] {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let line = text.lines().next().unwrap_or("").trim().to_string();
            if !line.is_empty() {
                return Some(line);
            }
        }
    }
    None
}

fn session_spawn() -> Option<(f32, f32, f32, f32)> {
    // 1) the session spawn the user set from the panel: used as-is, it is their choice
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    let candidates = [
        std::path::PathBuf::from("coop-spawn.txt"),
        exe_dir.join("coop-spawn.txt"),
        exe_dir.join("shvi").join("plugins").join("coop-spawn.txt"),
    ];
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(parsed) = parse_spawn_text(&text) {
                let n = [parsed.0, parsed.1, parsed.2, parsed.3];
                crate::log(&format!(
                    "coop: session spawn '{}': {:.1} {:.1} {:.1}",
                    path.display(), n[0], n[1], n[2]
                ));
                return Some((n[0], n[1], n[2], *n.get(3).unwrap_or(&0.0)));
            }
        }
    }
    // 2) no point set: the host's own place
    if let Some((x, y, z, h)) = *OUT_POSE.lock().unwrap() {
        crate::log(&format!("coop: no session spawn; the peer joins beside us at {:.1} {:.1}", x + 1.6, y));
        return Some((x + 1.6, y, z, h));
    }
    crate::log("coop: the join place is not known yet");
    None
}

/// CoopBody.asi reports where the body is ("BODY x y z"), for the name label.
fn body_pos_thread() {
    std::thread::spawn(|| {
        let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:27123") else {
            logf!("coop: cannot listen for the body position (27123)");
            return;
        };
        logf!("coop: listening for the body position on 127.0.0.1:27123");
        let mut buf = [0u8; 32];
        loop {
            if let Ok((n, _)) = sock.recv_from(&mut buf) {
                if n >= 16 && &buf[0..4] == b"BODY" {
                    let f = |i: usize| f32::from_bits(u32::from_le_bytes([buf[i], buf[i+1], buf[i+2], buf[i+3]]));
                    *BODY_POS.lock().unwrap() = Some((f(4), f(8), f(12)));
                    BODY_AT.store(now_ms(), Ordering::Relaxed);
                    static SAID: AtomicBool = AtomicBool::new(false);
                    if !SAID.swap(true, Ordering::Relaxed) {
                        logf!("coop: the peer body reports its place: {:.1} {:.1} {:.1} (the name label uses it)", f(4), f(8), f(12));
                    }
                }
            }
        }
    });
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

fn net_thread() {
    let cfg = config();
    if !is_client() {
        let listener = match TcpListener::bind(&cfg.addr) {
            Ok(l) => l,
            Err(e) => {
                logf!("coop: cannot listen on {}: {e}", cfg.addr);
                return;
            }
        };
        logf!("coop: listening on {} (session '{}')", cfg.addr, cfg.session);
        loop {
            if STOP.load(Ordering::Relaxed) {
                return;
            }
            if !ui::COOP_ON.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            match listener.accept() {
                Ok((stream, from)) => {
                    logf!("coop: connection from {from}");
                    let cfg2 = config();
                    if let Err(e) = run_session(stream, &cfg2, false) {
                        logf!("coop: session ended: {e}");
                    }
                    logf!("coop: the peer left; waiting for the next connection");
                }
                Err(e) => {
                    logf!("coop: accept failed: {e}");
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
    } else {
        loop {
            if STOP.load(Ordering::Relaxed) {
                return;
            }
            if !ui::COOP_ON.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            match TcpStream::connect(&cfg.addr) {
                Ok(stream) => {
                    let cfg2 = config();
                    if let Err(e) = run_session(stream, &cfg2, true) {
                        logf!("coop: session ended: {e}");
                    }
                }
                Err(e) => logf!("coop: cannot reach {}: {e}", cfg.addr),
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

// ---- the script thread ------------------------------------------------------------------------

static STARTED: AtomicBool = AtomicBool::new(false);
static REQ_TP: AtomicI32 = AtomicI32::new(0);
static REQ_BRING: AtomicI32 = AtomicI32::new(0);
static REQ_REBUILD: AtomicI32 = AtomicI32::new(0);
/// §7.3: the place the client stood before the session, applied once when it rejoins
static RESTORE_AT: Mutex<Option<(f32, f32, f32)>> = Mutex::new(None);

pub(crate) fn teleport_to_peer() {
    OUT_MSG.lock().unwrap().push((msg::TP_TO_PEER, Vec::new()));   // tell the peer to come over
    REQ_TP.store(1, Ordering::Relaxed);
    log("coop: teleport to the peer, queued for the script thread");
}

pub(crate) fn bring_peer() {
    // §4 bring_peer is a teleport instruction: send the host's own place so the peer lands here
    let (x, y, z, h) = here();
    let mut tp = Vec::with_capacity(16);
    for v in [x + 1.6, y, z, h] {
        tp.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    OUT_MSG.lock().unwrap().push((msg::TP_TO_PEER, tp));
    REQ_BRING.store(1, Ordering::Relaxed);
    log("coop: bring the peer, queued for the script thread");
}

pub(crate) fn rebuild_body() {
    REQ_REBUILD.store(1, Ordering::Relaxed);
    log("coop: body rebuild queued");
}

/// §8.3: keep CoopBody's mirrored actors in step with the herd we received.
/// ACRE creates, AMOV moves, ADEL deletes — all on 127.0.0.1:27122.
fn mirror_sync(actors: &[Actor]) {
    if !MIRROR_ON.load(Ordering::Relaxed) {
        return;
    }
    // one socket for the whole session: a fresh bind four times a second churns ephemeral ports
    static MIRROR_SOCK: Mutex<Option<std::net::UdpSocket>> = Mutex::new(None);
    let mut guard = MIRROR_SOCK.lock().unwrap();
    if guard.is_none() {
        *guard = std::net::UdpSocket::bind("127.0.0.1:0").ok();
    }
    let Some(sock) = guard.as_ref() else { return };
    let mut known = MIRROR_IDS.lock().unwrap();
    let mut alive: Vec<u64> = Vec::new();
    for a in actors {
        let id = (a.id & 0xFFFF_FFFF) as u32;
        if id == 0 { continue; }
        let mut pkt = Vec::with_capacity(20);
        if known.contains(&a.id) {
            pkt.extend_from_slice(&0x564F_4D41u32.to_le_bytes());   // "AMOV"
        } else {
            pkt.extend_from_slice(&0x4552_4341u32.to_le_bytes());   // "ACRE"
            known.push(a.id);
            logf!("coop: mirror 0x{id:X} requested at {:.1} {:.1}", a.pos[0], a.pos[1]);
        }
        pkt.extend_from_slice(&id.to_le_bytes());
        for v in [a.pos[0], a.pos[1], a.pos[2]] {
            pkt.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        let _ = sock.send_to(&pkt, "127.0.0.1:27122");
        alive.push(a.id);
    }
    // anything we mirrored that is no longer in the herd goes away
    let gone: Vec<u64> = known.iter().copied().filter(|id| !alive.contains(id)).collect();
    for id in gone {
        let mut pkt = Vec::with_capacity(8);
        pkt.extend_from_slice(&0x4C45_4441u32.to_le_bytes());   // "ADEL"
        pkt.extend_from_slice(&((id & 0xFFFF_FFFF) as u32).to_le_bytes());
        let _ = sock.send_to(&pkt, "127.0.0.1:27122");
    }
    known.retain(|id| alive.contains(id));
}


unsafe extern "system" fn script_main(_: *mut c_void) {
    logf!("coop: v2 (Rust) up — one TCP link, frames, X25519 + ChaCha20-Poly1305, ghost body");
    STARTED.store(true, Ordering::Relaxed);

    let mut last_try = Instant::now();
    let mut last_drive = Instant::now();
    let mut last_report = Instant::now();
    let mut last_world = Instant::now();
    let mut last_state = Instant::now();
    let mut last_label = Instant::now();

    loop {
        if STOP.load(Ordering::Relaxed) {
            break;
        }
        let me = native_ref("PLAYER_PED_ID");
        if !POSE_PROVED.swap(true, Ordering::Relaxed) {
            // one-off: how does PLAYER_PED_ID really hand the reference over?
            let mut a = [0f32; 3];
            let mut b = [0f32; 3];
            let ok_a = false;
            let _ = (&mut a, &mut b);
            let ok_b = false;
            logf!("coop: PLAYER_PED_ID slots {:#X} / {:#X}", me.lo, me.hi);
            logf!("coop: coords with (lo,hi)=({:.1},{:.1},{:.1}) ok={}", a[0], a[1], a[2], ok_a);
            logf!("coop: coords with (lo,0) =({:.1},{:.1},{:.1}) ok={}", b[0], b[1], b[2], ok_b);
        }
        let mut coords = [0f32; 3];
        let mut heading = 0f32;
        let have_me = me.lo != 0;
        if have_me {
            let api = api();
            if let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) {
                (init)(engine_hash("GET_ENTITY_COORDS"));
                (push)(me.lo);
                (push)(me.hi);
                (push)(1);
                if let p = (call)() {
                    if !p.is_null() {
                        coords[0] = f32::from_bits(*p as u32);
                        coords[1] = f32::from_bits((*p >> 32) as u32);
                        coords[2] = f32::from_bits(*p.add(1) as u32);
                    }
                }
                heading = f32::from_bits(native1("GET_ENTITY_HEADING", me.lo) as u32);
            }
        }

        if have_me {
            HERE_X.store(coords[0].to_bits(), Ordering::Relaxed);
            HERE_Y.store(coords[1].to_bits(), Ordering::Relaxed);
            HERE_Z.store(coords[2].to_bits(), Ordering::Relaxed);
            HERE_H.store(heading.to_bits(), Ordering::Relaxed);
        }

        // what the network thread sends
        if have_me {
            *OUT_POSE.lock().unwrap() = Some((coords[0], coords[1], coords[2], heading));
        }

        if have_me && last_state.elapsed() >= Duration::from_millis(500) {
            last_state = Instant::now();
            let health = LOCAL_HEALTH.load(Ordering::Relaxed).clamp(0, 65535) as u16;
            let vehicle = LOCAL_VEHICLE.load(Ordering::Relaxed);
            let weapon = LOCAL_WEAPON.load(Ordering::Relaxed);
            let ammo = LOCAL_AMMO.load(Ordering::Relaxed).clamp(0, 65535) as u16;
            LOCAL_HEALTH.store(health as i32, Ordering::Relaxed);
            LOCAL_VEHICLE.store(vehicle, Ordering::Relaxed);
            LOCAL_WEAPON.store(weapon, Ordering::Relaxed);
            LOCAL_AMMO.store(ammo as u32, Ordering::Relaxed);
        }

        // panel requests
        if REQ_REBUILD.swap(0, Ordering::Relaxed) != 0 {
            body_set(EntityRef::default());
            PENDING_TASK.store(0, Ordering::Relaxed);
            ATTEMPTS.store(0, Ordering::Relaxed);
            // the body lives in CoopBody.asi: ask it to drop the current one and make a fresh one
            if let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:0") {
                let kill: u32 = 0x4C4C_494B;   // "KILL"
                let crea: u32 = 0x4145_5243;   // "CREA"
                let _ = sock.send_to(&kill.to_le_bytes(), "127.0.0.1:27122");
                std::thread::sleep(Duration::from_millis(120));
                for _ in 0..3 {
                    let _ = sock.send_to(&crea.to_le_bytes(), "127.0.0.1:27122");
                    std::thread::sleep(Duration::from_millis(60));
                }
                log("coop: asked CoopBody to rebuild the peer's body (KILL + CREA)");
            }
        }
        if let Some((rx, ry, rz)) = RESTORE_AT.lock().unwrap().take() {
            if have_me {
                let api = api();
                if let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) {
                    (init)(engine_hash("SET_ENTITY_COORDS"));
                    (push)(me.lo);
                    (push)(me.hi);
                    (push)(pack_xy(rx, ry));
                    (push)(fbits(rz));
                    (push)(0);
                    (push)(0);
                    (push)(0);
                    (push)(1);
                    (push)(0);
                    (call)();
                    logf!("coop: restored to the pre-session place {rx:.1} {ry:.1} {rz:.1} (§7.3)");
                }
            }
        }
        if REQ_TP.swap(0, Ordering::Relaxed) != 0 {
            let peer = PEER.lock().unwrap();
            if peer.have_pose && have_me {
                let (x, y, z) = (peer.x, peer.y, peer.z);
                drop(peer);
                let api = api();
                if let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) {
                    (init)(engine_hash("SET_ENTITY_COORDS"));
                    (push)(me.lo);
                    (push)(me.hi);
                    (push)(pack_xy(x, y));
                    (push)(fbits(z));
                    (push)(0);
                    (push)(0);
                    (push)(0);
                    (push)(1);
                    (push)(0);
                    (call)();
                    TELEPORT_AT.store(now_ms(), Ordering::Relaxed);
                    log("coop: the player was moved to the peer");
                }
            } else {
                log("coop: no peer pose yet");
            }
        }
        if REQ_BRING.swap(0, Ordering::Relaxed) != 0 {
            let peer = PEER.lock().unwrap();
            let fresh = peer.have_pose;
            let (x, y, z) = (peer.x, peer.y, peer.z);
            let heading = peer.heading;
            drop(peer);
            let body = body_get();
            if body.lo != 0 && have_me {
                // pull the body to our side at once (a walk was the wrong reading of "bring")
                let api = api();
                if let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) {
                    (init)(engine_hash("SET_ENTITY_COORDS"));
                    (push)(body.lo);
                    (push)(body.hi);
                    (push)(pack_xy(coords[0] + 1.6, coords[1]));
                    (push)(fbits(coords[2]));
                    (push)(0);
                    (push)(0);
                    (push)(0);
                    (push)(1);
                    (push)(0);
                    (call)();
                    TELEPORT_AT.store(now_ms(), Ordering::Relaxed);
                    log("coop: the body was teleported to us (bring_peer)");
                }
            } else if fresh && body.lo != 0 {
                drive_to(body, x, y, z, 2.0);
                log("coop: the body was sent to the peer's place");
            } else if fresh && have_me {
                let dx = x - coords[0];
                let dy = y - coords[1];
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < 8.0 {
                    log("coop: the body is the player's model; nothing to move");
                }
            } else {
                log("coop: no peer pose yet");
            }
            let _ = heading;
        }

        // §8.5: one local entity per remote actor, created the same way as the ghost body
        if ui::COOP_ON.load(Ordering::Relaxed) {
            let want: Vec<u64> = {
                let list = REMOTE_ACTORS.lock().unwrap();
                list.iter().filter(|a| a.class == 1).map(|a| a.id).collect()
            };
            let missing: Vec<u64> = {
                let bodies = ACTOR_BODIES.lock().unwrap();
                want.iter().copied().filter(|id| !bodies.iter().any(|(x, _)| x == id)).collect()
            };
            let pending = PENDING_TASK.load(Ordering::Relaxed);
            if pending != 0 {
                if let Some(made) = task_ref(pending) {
                    let for_id = PENDING_FOR.swap(0, Ordering::Relaxed);
                    PENDING_TASK.store(0, Ordering::Relaxed);
                    if for_id != 0 {
                        ACTOR_BODIES.lock().unwrap().push((for_id, made));
                        logf!("coop: actor {for_id:#X} now has a local entity {:#X}:{:#X}", made.lo, made.hi);
                    } else {
                        // not requested for a remote actor: this is the peer's own ghost body
                        body_set(made);
                        logf!("coop: ghost body created {:#X}:{:#X}", made.lo, made.hi);
                        // put it beside the host at once: the peer joins at our side
                        let api = api();
                        if let (Some(init), Some(push), Some(call)) = (api.native_init, api.native_push64, api.native_call) {
                            let decided = *JOIN_AT.lock().unwrap();
                            let (bx, by, bz) = match decided {
                                Some((x, y, z)) if x.abs() > 1.0 || y.abs() > 1.0 => (x, y, z),
                                _ => {
                                    let side = 1.6f32;
                                    let rad = heading * std::f32::consts::PI / 180.0;
                                    (coords[0] + rad.cos() * side, coords[1] + rad.sin() * side, coords[2])
                                }
                            };
                            (init)(engine_hash("SET_ENTITY_COORDS"));
                            (push)(made.lo);
                            (push)(made.hi);
                            (push)(pack_xy(bx, by));
                            (push)(fbits(bz));
                            (push)(0);
                            (push)(0);
                            (push)(0);
                            (push)(1);
                            (push)(0);
                            (call)();
                            TELEPORT_AT.store(now_ms(), Ordering::Relaxed);
                            logf!("coop: the body was placed at the decided coordinates {bx:.1} {by:.1} {bz:.1} (last step)");
                        }
                    }
                } else if task_status(pending) == 5 {
                    let pin = PENDING_PIN.swap(0, Ordering::Relaxed);
                    if pin != 0 {
                        if let Some(unpin) = api().script_object_unpin {
                            unpin(pin);
                        }
                    }
                    PENDING_TASK.store(0, Ordering::Relaxed);
                    PENDING_FOR.store(0, Ordering::Relaxed);
                }
            }
              // drive every mirrored entity to its actor's place
            if last_drive.elapsed() >= Duration::from_millis(33) {
                last_drive = Instant::now();
                let actors = REMOTE_ACTORS.lock().unwrap().clone();
                let bodies = ACTOR_BODIES.lock().unwrap().clone();
                for (id, body) in bodies.iter() {
                    if let Some(a) = actors.iter().find(|a| a.id == *id) {
                        drive_to(*body, a.pos[0], a.pos[1], a.pos[2], 2.0);
                    }
                }
            }
        }

        // the ghost body: ask until one is accepted, then keep it walking to the peer
        let coop_on = ui::COOP_ON.load(Ordering::Relaxed);
        let peer_connected = PEER.lock().unwrap().connected;
        // the body itself is made by CoopBody.asi (the proven path); here we only follow it
        let mut coords_b = [0f32; 3];
        {
            let b = body_get();
            if b.lo != 0 {
                let api0 = api();
                if let (Some(init), Some(push), Some(call)) = (api0.native_init, api0.native_push64, api0.native_call) {
                    (init)(engine_hash("GET_ENTITY_COORDS"));
                    (push)(b.lo);
                    (push)(b.hi);
                    (push)(1);
                    if let p = (call)() {
                        if !p.is_null() {
                            coords_b[0] = f32::from_bits(*p as u32);
                            coords_b[1] = f32::from_bits((*p >> 32) as u32);
                            coords_b[2] = f32::from_bits(*p.add(1) as u32);
                        }
                    }
                }
            }
        }
        let body = body_get();
        // the body stands for the other player: with nobody connected there is no body at all
        if !peer_connected && body.lo != 0 {
            body_set(EntityRef::default());
            ACTOR_BODIES.lock().unwrap().clear();
            PENDING_TASK.store(0, Ordering::Relaxed);
            PENDING_FOR.store(0, Ordering::Relaxed);
            logf!("coop: the peer left, the body is gone (a body only exists for a connected peer)");
        }
        if !coop_on {
            // mode off: leave the world as it is, keep reporting
        } else if last_drive.elapsed() >= Duration::from_millis(33)
            && now_ms().saturating_sub(TELEPORT_AT.load(Ordering::Relaxed)) > 1200
        {
            last_drive = Instant::now();
            // §8.3: a mirrored actor wins over the raw pose (it carries the entity's own place)
            let actor_target = {
                let list = REMOTE_ACTORS.lock().unwrap();
                list.iter().find(|a| a.class == 1).map(|a| a.pos)
            };
            if let Some(p) = actor_target {
                drop(REMOTE_ACTORS.lock());
                drive_to(body, p[0], p[1], p[2], 2.0);
                continue;
            }
            let peer = PEER.lock().unwrap();
            let fresh = peer.have_pose && peer.at_ms != 0 && now_ms().saturating_sub(peer.at_ms) < 2000;
            let peer_far = {
                let dx = peer.x - coords[0];
                let dy = peer.y - coords[1];
                (dx * dx + dy * dy).sqrt() > 100.0
            };
            if peer_far {
                drop(peer);
                // the peer reports a place far outside what our streaming covers: keep the body here
                continue;
            }
            if fresh {
                let (x, y, z) = (peer.x, peer.y, peer.z);
                drop(peer);
                static mut LAST_LOG: Option<Instant> = None;
                let now_i = Instant::now();
                let do_log = unsafe {
                    match LAST_LOG {
                        Some(t0) if now_i.duration_since(t0).as_secs_f32() < 2.0 => false,
                        _ => { LAST_LOG = Some(now_i); true }
                    }
                };
                if do_log {
                    let dx = x - coords[0];
                    let dy = y - coords[1];
                    logf!("coop: driving the body to the peer at {x:.1} {y:.1} {z:.1} ({:.1} m away)", (dx * dx + dy * dy).sqrt());
                }
                drive_to(body, x, y, z, 2.0);
            } else {
                drop(peer);
                let rad = heading * std::f32::consts::PI / 180.0;
                drive_to(body, coords[0] + rad.sin() * 3.0, coords[1] - rad.cos() * 3.0, coords[2], 1.0);
            }
        }

        // §6.2: keep the bound engine statics in step with the exchanged key table
        if last_world.elapsed() >= Duration::from_millis(1000) {
            last_world = Instant::now();
            let slots = WORLD_SLOTS.lock().unwrap().clone();
            if !slots.is_empty() {
                if let Some(static_ptr) = api().static_ptr {
                    let mut keys = WORLD_KEYS.lock().unwrap();
                    for (key, prog, module, field) in slots.iter() {
                        let at = static_ptr(*prog, *module, *field);
                        if at.is_null() {
                            continue;
                        }
                        let value = std::ptr::read_unaligned(at as *const u32);
                        match keys.iter_mut().find(|(k, _, _)| k == key) {
                            Some(slot) => slot.2 = value,
                            None => keys.push((*key, 1, value)),
                        }
                    }
                }
            }
        }

        if !POSE_PROVED.swap(true, Ordering::Relaxed) {
            logf!("coop: player ref {:#X}:{:#X} at {:.1} {:.1} {:.1}", me.lo, me.hi, coords[0], coords[1], coords[2]);
        }
        // the peer's name sits over their head: project the body up 2 m, 10 Hz
        if peer_connected && BODY_POS.lock().unwrap().is_some() && last_label.elapsed() >= Duration::from_millis(100) {
            last_label = Instant::now();
            let (px, py, pz) = body_anchor();   // where the body really is
            let api = api();
            // Which argument shape the projection native wants is learned at runtime: an engine
            // build may take a packed Vector3 (two slots) or three separate floats, and the out
            // values may be two pointers or one pointer to a pair. Try them until one answers.
            let (ok, sx, sy) = unsafe { project_label(px, py, pz + label_height()) };
            LABEL_ON.store(ok, Ordering::Relaxed);
            if ok {
                *LABEL_NX.lock().unwrap() = sx;
                *LABEL_NY.lock().unwrap() = sy;
            }
            {
                static SAID: Mutex<Option<(bool, i32, i32)>> = Mutex::new(None);
                let now = (ok, (sx * 1000.0) as i32, (sy * 1000.0) as i32);
                let mut last = SAID.lock().unwrap();
                if *last != Some(now) {
                    *last = Some(now);
                    logf!("coop: label {} screen {:.3} {:.3} (body {:.1} {:.1} {:.1})",
                          if ok { "shown" } else { "hidden" }, sx, sy, px, py, pz);
                }
            }
        }

        if last_report.elapsed() >= Duration::from_secs(5) {
            last_report = Instant::now();
            let peer = PEER.lock().unwrap();
            let mut bp = [0f32; 3];
            let b = body_get();
            let body_coords_ok = false;
            let bmodel: u64 = 0;
            logf!(
                "coop: body at {:.1} {:.1} {:.1} (ok={}) model 0x{:X}",
                bp[0], bp[1], bp[2], body_coords_ok, bmodel);
            logf!(
                "coop: self {:.1} {:.1} {:.1} | body {} | peer {} | attempts {}",
                coords[0],
                coords[1],
                coords[2],
                if body.lo == 0 { "none" } else { "yes" },
                if peer.connected { "linked" } else { "waiting" },
                ATTEMPTS.load(Ordering::Relaxed)
            );
                // once, now that the player's own position is known to be readable
                {
                    static PROBED: AtomicBool = AtomicBool::new(false);
                    if !PROBED.swap(true, Ordering::Relaxed) {
                        probe_projection(coords[0], coords[1], coords[2]);
        dump_globals_once();
                    }
                }
        }

        if let Some(wait) = api().script_wait {
            wait(16);
        }
    }
}

/// A headless client for testing on one machine: same handshake, then a walking pose.
pub fn client_probe(addr: &str, passphrase: &str, name: &str, action: Option<&str>, centre: Option<(f32, f32, f32)>) {
    let cfg = Config {
        host_mode: false,
        addr: addr.to_string(),
        passphrase: passphrase.to_string(),
        nickname: name.to_string(),
        session: "GTA6".to_string(),
    };
    let stream = match TcpStream::connect(addr) {
        Ok(s) => s,
        Err(e) => { println!("cannot reach {addr}: {e}"); return; }
    };
    // Without an explicit centre the test client walks around the session spawn, so the host can see
    // the body follow without a second PC.
    let (cx, cy, cz) = centre.unwrap_or_else(|| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_default();
        for path in [
            std::path::PathBuf::from("coop-spawn.txt"),
            exe_dir.join("coop-spawn.txt"),
            exe_dir.join("shvi").join("plugins").join("coop-spawn.txt"),
        ] {
            if let Ok(text) = std::fs::read_to_string(&path) {
                let n: Vec<f32> = text.split_whitespace().filter_map(|v| v.parse().ok()).collect();
                if n.len() >= 3 {
                    println!("walking around the session spawn in {}: {:.1} {:.1} {:.1}", path.display(), n[0], n[1], n[2]);
                    return (n[0], n[1], n[2]);
                }
            }
        }
        (0.0, 0.0, 3.0)
    });
    std::thread::spawn(move || {
        let mut t = 0f32;
        loop {
            t += 0.08;
            *OUT_POSE.lock().unwrap() = Some((cx + 4.0 * t.cos(), cy + 4.0 * t.sin(), cz, 0.0));
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    if let Some(action) = action.map(|a| a.to_string()) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            match action.as_str() {
                "tp" => {
                    OUT_MSG.lock().unwrap().push((msg::TP_TO_PEER, Vec::new()));
                    println!("sent tp_to_peer");
                }
                "bring" => {
                    OUT_MSG.lock().unwrap().push((msg::BRING_PEER, Vec::new()));
                    println!("sent bring_peer");
                }
                "kick" => {
                    OUT_MSG.lock().unwrap().push((msg::KICK, {
                        let mut v = Vec::new();
                        put_str(&mut v, "bye");
                        v
                    }));
                    println!("sent kick");
                }
                "actors" | "actors_many" => {
                    // put them where the test can see them: next to the session spawn (the host's place)
                    
                    let many = action == "actors_many";
                    let count = if many { 3u64 } else { 1u64 };
                    {
                        let mut list = ACTORS.lock().unwrap();
                        for k in 0..count {
                            list.push(Actor {
                                id: 0xA11CE + k,
                                class: 1 + k as u16,
                                name_hash: 0x1234 + k as u32,
                                pos: [cx + 2.0 * (k as f32 + 1.0), cy + 1.0, cz],
                                rot: 0.5,
                                owner: 7,
                                epoch: 1 + k as u32,
                            });
                        }
                    }
                    println!("injected {} actor(s) at {cx:.1} {cy:.1} {cz:.1}", count);
                    println!("injected 1 actor");
                }
                "world" => {
                    {
                        let mut keys = WORLD_KEYS.lock().unwrap();
                        keys.push((0xDEAD_BEEF_0001, 1, 42));
                        keys.push((0xDEAD_BEEF_0002, 2, 7));
                    }
                    let keys = WORLD_KEYS.lock().unwrap().clone();
                    let mut part = Vec::new();
                    part.extend_from_slice(&0u16.to_le_bytes());
                    part.extend_from_slice(&1u16.to_le_bytes());
                    part.extend_from_slice(&(keys.len() as u16).to_le_bytes());
                    for (k, kind, v) in keys.iter() {
                        part.extend_from_slice(&k.to_le_bytes());
                        part.push(*kind);
                        part.extend_from_slice(&v.to_le_bytes());
                    }
                    OUT_MSG.lock().unwrap().push((msg::WORLD_PART, part));
                    println!("injected and sent 2 world keys");
                }
                "hello" => {
                    OUT_MSG.lock().unwrap().push((msg::HELLO, vec![0u8; 8]));
                    println!("sent a handshake frame after sealing");
                }
                "bad" => {
                    OUT_MSG.lock().unwrap().push((0x9999, Vec::new()));
                    println!("sent an unknown frame type");
                }
                "life" => {
                    let mut life = Vec::new();
                    put_str(&mut life, "player_story000_00");
                    life.extend_from_slice(&0xFBF1_DAE4_1545_B75D_u64.to_le_bytes());
                    life.extend_from_slice(&7u32.to_le_bytes());
                    life.extend_from_slice(&87u16.to_le_bytes());
                    life.push(0);
                    life.push(1);
                    OUT_MSG.lock().unwrap().push((msg::LIFE, life));
                    println!("sent life");
                }
                "chat" => {
                    CHAT_OUT.lock().unwrap().push("hello from the bot".to_string());
                    println!("sent chat");
                }
                _ => {}
            }
        });
    }
    match run_session(stream, &cfg, true) {
        Ok(()) => println!("the session ended"),
        Err(e) => println!("the session failed: {e}"),
    }
}

/// A headless host for testing on one machine (no game): the same listener and handshake.
pub fn server_probe(addr: &str, passphrase: &str, kick_after_ms: u64) {
    if kick_after_ms > 0 {
        // test hook: kick whoever joins, a few seconds after the link is up
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(kick_after_ms));
            KICK_REQ.store(true, Ordering::Relaxed);
            println!("test hook: kick requested");
        });
    }
    let cfg = Config {
        host_mode: true,
        addr: addr.to_string(),
        passphrase: passphrase.to_string(),
        nickname: "host".to_string(),
        session: "GTA6".to_string(),
    };
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => { println!("cannot listen on {addr}: {e}"); return; }
    };
    println!("host listening on {addr}");
    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                println!("connection accepted");
                match run_session(s, &cfg, false) {
                    Ok(()) => println!("session finished"),
                    Err(e) => println!("session failed: {e}"),
                }
            }
            Err(e) => println!("accept failed: {e}"),
        }
    }
}

#[no_mangle]
pub unsafe extern "system" fn shvi_plugin_load(api_ptr: *const ShviApi) -> i32 {
    if api_ptr.is_null() {
        return -1;
    }
    let api = &*api_ptr;
    if api.abi_major != 1 {
        return -5;
    }
    API = api_ptr;
    logf!(
        "coop: loading (api {}.{}, size {})",
        api.abi_major,
        api.abi_minor,
        api.size
    );
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    let candidates = [
        std::path::PathBuf::from("coop-test.txt"),
        exe_dir.join("coop-test.txt"),
        exe_dir.join("shvi").join("coop-test.txt"),
        exe_dir.join("shvi").join("plugins").join("coop-test.txt"),
    ];
    for dir in candidates {
        if dir.as_os_str().is_empty() { continue; }
        if let Ok(text) = std::fs::read_to_string(&dir) {
            let v = text.trim().to_ascii_lowercase();
            TEST_START.store(v == "start", Ordering::Relaxed);
            logf!("coop: test switch '{}' -> create at start = {}", v, TEST_START.load(Ordering::Relaxed));
            break;
        }
    }
    body_pos_thread();
    let patched = iat::install();
    logf!("coop: GetAsyncKeyState import rewrite: {}", if patched { "done (the panel owns its keys)" } else { "not applied (the game will see panel keys)" });
    let mut data = std::env::current_exe().unwrap_or_default();
    data.pop();
    for dir in [data.clone(), data.join("shvi"), data.join("shvi").join("plugins")] {
        let p = dir.join("coop-keys.txt");
        if p.exists() {
            let n = load_world_keys(&p.to_string_lossy());
            logf!("coop: world keys loaded from {} ({} entries)", p.display(), n);
            break;
        }
    }
    match api.present_register {
        Some(register) => {
            // the host takes (callback, user); the field is typed as two void* in our copy
            let reg: unsafe extern "system" fn(
                unsafe extern "system" fn(*const PresentInfo, *mut c_void),
                *mut c_void,
            ) -> i32 = std::mem::transmute(register);
            let rc = reg(on_present, core::ptr::null_mut());
            logf!("coop: present_register -> {rc} (in-game panel groundwork)");
        }
        None => log("coop: this layer has no present_register; the panel stays a window"),
    }
    std::thread::spawn(net_thread);
    ui::start();
    match api.script_register {
        Some(register) => register(core::ptr::null_mut(), script_main, core::ptr::null_mut()),
        None => -5,
    }
}

#[no_mangle]
pub unsafe extern "system" fn shvi_plugin_unload() {
    STOP.store(true, Ordering::Relaxed);
    logf!("coop: unloading");
}

// keep the CStr helper referenced (used by the host's own name reporting later)
#[allow(dead_code)]
unsafe fn cstr(p: *const c_char) -> String {
    CStr::from_ptr(p).to_string_lossy().into_owned()
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    /// §2.1: a frame that arrives in two pieces must still be read, even though the reader's
    /// socket timeout is shorter than the gap between the pieces.
    #[test]
    fn a_split_frame_is_read_whole() {
        let (mut writer, mut reader) = pair();
        reader.set_read_timeout(Some(Duration::from_millis(200))).unwrap();

        let payload = b"hello co-op".to_vec();
        let mut head = Vec::new();
        head.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        head.extend_from_slice(&0x0200u16.to_le_bytes());

        let h = std::thread::spawn(move || {
            writer.write_all(&head).unwrap();
            writer.flush().unwrap();
            std::thread::sleep(Duration::from_millis(600));   // longer than the 200 ms timeout
            writer.write_all(&payload).unwrap();
            writer.flush().unwrap();
        });

        let (kind, got) = read_frame(&mut reader, None).expect("the frame must arrive whole");
        h.join().unwrap();
        assert_eq!(kind, 0x0200);
        assert_eq!(got, b"hello co-op".to_vec());
    }

    /// With nothing on the wire the reader must return WouldBlock quickly, so the session loop can
    /// keep sending instead of stalling.
    #[test]
    fn an_empty_socket_returns_would_block() {
        let (_writer, mut reader) = pair();
        reader.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
        let started = Instant::now();
        match read_frame(&mut reader, None) {
            Err(e) => {
                assert!(e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut);
                assert!(started.elapsed() < Duration::from_millis(900), "it must not wait for the 10 s deadline");
            }
            Ok(_) => panic!("nothing was sent, so nothing can be read"),
        }
    }

    /// §2.3: a sealed frame must come back bit-identical, and the nonce counter must advance so two
    /// identical payloads do not produce the same ciphertext.
    #[test]
    fn sealed_frames_round_trip() {
        use chacha20poly1305::{aead::KeyInit, ChaCha20Poly1305};
        let key = chacha20poly1305::Key::from_slice(&[7u8; 32]);
        let cipher = ChaCha20Poly1305::new(key);
        let mut send = Seal {
            send: cipher.clone(),
            recv: cipher.clone(),
            send_nonce_prefix: [1, 2, 3, 4, 5, 6, 7, 8],
            recv_nonce_prefix: [1, 2, 3, 4, 5, 6, 7, 8],
            send_counter: 0,
            recv_counter: 0,
        };
        let mut recv = Seal {
            send: cipher.clone(),
            recv: cipher.clone(),
            send_nonce_prefix: [1, 2, 3, 4, 5, 6, 7, 8],
            recv_nonce_prefix: [1, 2, 3, 4, 5, 6, 7, 8],
            send_counter: 0,
            recv_counter: 0,
        };
        let (mut w, mut r) = pair();
        r.set_read_timeout(Some(Duration::from_millis(500))).unwrap();

        write_frame(&mut w, Some(&mut send), 0x0200, b"pose-1").unwrap();
        write_frame(&mut w, Some(&mut send), 0x0200, b"pose-1").unwrap();

        let (k1, p1) = read_frame(&mut r, Some(&mut recv)).unwrap();
        let (k2, p2) = read_frame(&mut r, Some(&mut recv)).unwrap();
        assert_eq!((k1, p1.as_slice()), (0x0200, &b"pose-1"[..]));
        assert_eq!((k2, p2.as_slice()), (0x0200, &b"pose-1"[..]));
        assert_eq!(send.send_counter, 2, "the sender must advance its nonce");
        assert_eq!(recv.recv_counter, 2, "and so must the receiver");
    }

    /// A frame sealed for one type must not be accepted as another: the type is the AAD.
    #[test]
    fn the_frame_type_is_authenticated() {
        use chacha20poly1305::{aead::KeyInit, ChaCha20Poly1305};
        let key = chacha20poly1305::Key::from_slice(&[9u8; 32]);
        let cipher = ChaCha20Poly1305::new(key);
        let mut send = Seal {
            send: cipher.clone(), recv: cipher.clone(),
            send_nonce_prefix: [0; 8], recv_nonce_prefix: [0; 8],
            send_counter: 0, recv_counter: 0,
        };
        let mut recv = Seal {
            send: cipher.clone(), recv: cipher.clone(),
            send_nonce_prefix: [0; 8], recv_nonce_prefix: [0; 8],
            send_counter: 0, recv_counter: 0,
        };
        let (mut w, mut r) = pair();
        r.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        write_frame(&mut w, Some(&mut send), 0x0300, b"chat").unwrap();

        // read the raw frame, flip the type, and try to open it
        let (kind, payload) = read_frame(&mut r, None).unwrap();
        assert_eq!(kind, 0x0300);
        let mut tampered = kind.to_le_bytes();
        tampered[0] ^= 0xFF;
        let nonce = nonce12(&recv.recv_nonce_prefix, 0);
        let opened = recv.recv.decrypt(&nonce, chacha20poly1305::aead::Payload {
            msg: &payload,
            aad: &tampered,
        });
        assert!(opened.is_err(), "a different frame type must fail the tag");
    }

    /// §3: coop-spawn.txt is "x y z [heading]"; anything shorter is not a point.
    #[test]
    fn spawn_text_is_parsed() {
        assert_eq!(parse_spawn_text("-2352.7 -5522.4 7.0 90"), Some((-2352.7, -5522.4, 7.0, 90.0)));
        assert_eq!(parse_spawn_text("1 2 3"), Some((1.0, 2.0, 3.0, 0.0)));
        assert_eq!(parse_spawn_text("  10\t20\n30  ", ), Some((10.0, 20.0, 30.0, 0.0)));
        assert_eq!(parse_spawn_text("1 2"), None);
        assert_eq!(parse_spawn_text(""), None);
        assert_eq!(parse_spawn_text("nonsense"), None);
    }

    /// §8.1: an actor survives the wire format unchanged.
    #[test]
    fn an_actor_round_trips() {
        let a = Actor {
            id: 0xA11CE,
            class: 1,
            name_hash: 0x1234,
            pos: [6.0, 1.5, 3.0],
            rot: 0.5,
            owner: 7,
            epoch: 3,
        };
        let mut buf = Vec::new();
        actor_bytes(&mut buf, &a);
        let mut at = 0usize;
        let back = read_actor(&buf, &mut at).expect("the actor must be readable");
        assert_eq!(back.id, a.id);
        assert_eq!(back.class, a.class);
        assert_eq!(back.name_hash, a.name_hash);
        assert_eq!(back.pos, a.pos);
        assert_eq!(back.rot, a.rot);
        assert_eq!(back.owner, a.owner);
        assert_eq!(at, buf.len(), "nothing may be left over");
    }

    /// §7.2: a save container may be claimed by one nickname at a time; the same nickname asking
    /// again is not a conflict (that is a reconnect).
    #[test]
    fn a_taken_save_is_refused() {
        let names = vec![
            ("alice".to_string(), "save0".to_string()),
            ("bob".to_string(), "save1".to_string()),
        ];
        assert_eq!(save_conflict(&names, "carol", "save0"), Some("alice"));
        assert_eq!(save_conflict(&names, "carol", "save1"), Some("bob"));
        assert_eq!(save_conflict(&names, "carol", "save2"), None);
        assert_eq!(save_conflict(&names, "alice", "save0"), None, "a reconnect is not a conflict");
        assert_eq!(save_conflict(&[], "alice", "save0"), None);
    }

    /// Releasing on leave is what lets the next player in; the rule above only works if the table
    /// is pruned.
    #[test]
    fn a_released_save_is_free_again() {
        let mut names = vec![("alice".to_string(), "save0".to_string())];
        assert_eq!(save_conflict(&names, "bob", "save0"), Some("alice"));
        names.retain(|(n, _)| n != "alice");
        assert_eq!(save_conflict(&names, "bob", "save0"), None);
    }

    /// §5: the label sits on the body while its report is fresh, then falls back to the session
    /// spawn, then to whatever the peer claims.
    #[test]
    fn the_name_follows_the_body() {
        let body = Some((1.0, 2.0, 3.0));
        let spawn = Some((10.0, 20.0, 30.0));
        let peer = (100.0, 200.0, 300.0);
        assert_eq!(choose_anchor(body, 0, spawn, peer), (1.0, 2.0, 3.0), "fresh body wins");
        assert_eq!(choose_anchor(body, 2999, spawn, peer), (1.0, 2.0, 3.0), "still fresh");
        assert_eq!(choose_anchor(body, 3000, spawn, peer), (10.0, 20.0, 30.0), "stale body falls back to the spawn");
        assert_eq!(choose_anchor(None, 0, spawn, peer), (10.0, 20.0, 30.0), "no body, spawn set");
        assert_eq!(choose_anchor(None, 0, None, peer), peer, "nothing known but the peer's claim");
    }

    /// §8.3: a herd is a count followed by actor records; every position must survive.
    #[test]
    fn a_herd_keeps_every_position() {
        let actors = vec![
            Actor { id: 0xA11CE, class: 1, name_hash: 0x1234, pos: [6.0, 1.5, 3.0], rot: 0.5, owner: 7, epoch: 1 },
            Actor { id: 0xA11CF, class: 2, name_hash: 0x1235, pos: [8.0, 1.5, 3.0], rot: 0.5, owner: 7, epoch: 2 },
            Actor { id: 0xA11D0, class: 3, name_hash: 0x1236, pos: [10.0, 1.5, 3.0], rot: 0.5, owner: 7, epoch: 3 },
        ];
        let mut herd = Vec::new();
        herd.extend_from_slice(&(actors.len() as u16).to_le_bytes());
        for a in actors.iter() {
            actor_bytes(&mut herd, a);
        }
        let n = u16::from_le_bytes([herd[0], herd[1]]) as usize;
        let mut at = 2usize;
        for want in actors.iter() {
            let got = read_actor(&herd, &mut at).expect("actor readable");
            assert_eq!(got.id, want.id);
            assert_eq!(got.pos, want.pos, "position lost for id {:#X}", want.id);
            assert_eq!(got.epoch, want.epoch);
        }
        assert_eq!(at, herd.len(), "the herd must be consumed exactly");
        assert_eq!(n, 3);
    }

    /// §8.3: an actor on the edge must not flicker. 200 m to enter, 300 m to leave.
    #[test]
    fn the_interest_radius_has_hysteresis() {
        assert!(inside_interest(false, 199.0), "new actor inside 200 m enters");
        assert!(!inside_interest(false, 201.0), "new actor beyond 200 m stays out");
        assert!(inside_interest(true, 299.0), "listed actor stays until 300 m");
        assert!(!inside_interest(true, 301.0), "listed actor leaves beyond 300 m");
        // the gap itself is the point: 250 m is out for a new actor, but keeps a listed one
        assert!(!inside_interest(false, 250.0));
        assert!(inside_interest(true, 250.0));
    }

    /// §5.2: the spring must settle on a target within a few frames and never overshoot wildly,
    /// whatever the packet spacing is.
    #[test]
    fn the_pose_spring_settles() {
        let mut a = Axis::new(0.0);
        for _ in 0..60 {
            a.step(1.0, 1.0 / 60.0, 90.0, 13.0);
        }
        assert!((a.pos - 1.0).abs() < 0.01, "settled at 20/60 frames: {}", a.pos);
        assert!(a.pos <= 1.05, "no runaway overshoot: {}", a.pos);

        // a late packet (250 ms) must not throw the body across the map
        let mut b = Axis::new(0.0);
        let after = b.step(1.0, 0.25, 90.0, 13.0);
        assert!(after.abs() < 1.5, "a long step stays sane: {after}");
    }

    /// The whole pose springs: x/y/z/heading all converge, and the first call seeds it.
    #[test]
    fn the_pose_spring_handles_a_whole_pose() {
        let mut p = PoseSpring::new(0.0, 0.0, 0.0, 0.0);
        let mut last = (0.0, 0.0, 0.0, 0.0);
        for _ in 0..90 {
            last = p.step(-2355.0, -5522.0, 7.0, 1.5, 1.0 / 20.0);
        }
        assert!((last.0 - -2355.0).abs() < 1.0);
        assert!((last.1 - -5522.0).abs() < 1.0);
        assert!((last.2 - 7.0).abs() < 0.2);
        assert!((last.3 - 1.5).abs() < 0.05);
    }
}
