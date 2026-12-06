//! iat.rs — the mechanism the reference trainer uses for its menu key: rewrite the title's import
//! of `user32!GetAsyncKeyState` so the game is told "nothing is pressed" while our panel is open.
//! The real function stays reachable for our own polling, so the menu key itself keeps working.
#![allow(clippy::missing_safety_doc)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

#[link(name = "psapi")]
extern "system" {
    fn EnumProcessModules(process: *mut c_void, modules: *mut *mut c_void, size: u32, needed: *mut u32) -> i32;
    fn GetModuleFileNameExW(process: *mut c_void, module: *mut c_void, name: *mut u16, size: u32) -> u32;
}
#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn VirtualProtect(addr: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
}

pub static BLOCK_ALL: AtomicBool = AtomicBool::new(false);
static mut REAL_GET_ASYNC: Option<unsafe extern "system" fn(i32) -> i16> = None;

/// Keys the panel owns: while the panel is open the game must not see them.
fn blocked(vk: i32) -> bool {
    matches!(vk, 0x25..=0x28 | 0x0D | 0x1B | 0x4C | 0x4D | 0x54 | 0x74)
}

pub unsafe extern "system" fn coop_get_async_key_state(vk: i32) -> i16 {
    if BLOCK_ALL.load(Ordering::Relaxed) && blocked(vk) {
        return 0; // the title believes nothing is pressed
    }
    match REAL_GET_ASYNC {
        Some(f) => f(vk),
        None => GetAsyncKeyState(vk),
    }
}

/// Reads the real key state for our own menu, bypassing the rewrite.
pub unsafe fn real_key(vk: i32) -> bool {
    match REAL_GET_ASYNC {
        Some(f) => (f(vk) as u16 & 0x8000) != 0,
        None => (GetAsyncKeyState(vk) as u16 & 0x8000) != 0,
    }
}

unsafe fn module_name(module: *mut c_void) -> String {
    let mut buf = [0u16; 260];
    let n = GetModuleFileNameExW(GetCurrentProcess(), module, buf.as_mut_ptr(), 260) as usize;
    String::from_utf16_lossy(&buf[..n.min(260)])
}

/// Rewrites the title's `user32!GetAsyncKeyState` import slot. Returns true when it was patched.
pub unsafe fn install() -> bool {
    REAL_GET_ASYNC = Some(coop_get_async_key_state_original());
    let mut modules = [std::ptr::null_mut(); 512];
    let mut needed: u32 = 0;
    if EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), (modules.len() * 8) as u32, &mut needed) == 0 {
        return false;
    }
    let count = (needed as usize / 8).min(modules.len());
    for i in 0..count {
        let base = modules[i] as usize;
        if base == 0 {
            continue;
        }
        let name = module_name(modules[i]).to_ascii_lowercase();
        // system modules have their own user32 import; the title is everything else that carries one
        if name.contains("\\windows\\") || name.contains("system32") {
            continue;
        }
        if patch_module(base) {
            return true;
        }
    }
    false
}

unsafe fn coop_get_async_key_state_original() -> unsafe extern "system" fn(i32) -> i16 {
    GetAsyncKeyState
}

unsafe fn patch_module(base: usize) -> bool {
    let dos = base as *const u8;
    if *dos != 0x4D || *dos.add(1) != 0x5A {
        return false;
    }
    let e_lfanew = *(base as *const u32).add(0xF) as usize; // 0x3C / 4
    let nt = base + e_lfanew;
    if *(nt as *const u32) != 0x0000_4550 {
        return false;
    }
    let opt = nt + 24;
    let magic = *(opt as *const u16);
    let (dir_off, _) = if magic == 0x20B { (opt + 112, true) } else { (opt + 96, false) };
    let import_rva = *(dir_off as *const u32) as usize;
    let import_size = *((dir_off + 4) as *const u32) as usize;
    if import_rva == 0 || import_size == 0 {
        return false;
    }
    let mut desc = base + import_rva;
    let end = desc + import_size;
    let mut patched = false;
    while desc < end {
        let name_rva = *(desc as *const u32) as usize;
        let first_thunk = *((desc + 16) as *const u32) as usize;
        let iat = *((desc + 12) as *const u32) as usize;
        if name_rva == 0 {
            break;
        }
        let dll = std::slice::from_raw_parts((base + name_rva) as *const u8, 32);
        let dll = String::from_utf8_lossy(dll).to_ascii_lowercase();
        if dll.contains("user32") && first_thunk != 0 {
            let mut thunk = base + first_thunk;
            let mut slot = base + iat;
            loop {
                let entry = *(thunk as *const usize);
                if entry == 0 {
                    break;
                }
                if entry & 0x8000_0000_0000_0000 == 0 {
                    let hint_name = base + (entry as u32 as usize);
                    let name_ptr = (hint_name + 2) as *const u8;
                    let mut len = 0;
                    while *name_ptr.add(len) != 0 && len < 64 {
                        len += 1;
                    }
                    let fname = String::from_utf8_lossy(std::slice::from_raw_parts(name_ptr, len)).to_string();
                    if fname == "GetAsyncKeyState" {
                        let mut old = 0u32;
                        if VirtualProtect(slot as *mut c_void, 8, 0x04, &mut old) != 0 {
                            *(slot as *mut usize) = coop_get_async_key_state as usize;
                            let mut tmp = 0u32;
                            VirtualProtect(slot as *mut c_void, 8, old, &mut tmp);
                            patched = true;
                        }
                    }
                }
                thunk += 8;
                slot += 8;
            }
        }
        desc += 20;
    }
    patched
}
