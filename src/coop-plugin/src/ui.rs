// ui.rs — the co-op panel: a layered GDI window of our own, with the language switch and the
// co-op on/off toggle. Keys are polled (the game keeps focus): F5 panel, Up/Down pick, Enter use,
// L language, M mode, Esc close.
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Instant;

// ---- win32 ------------------------------------------------------------------------------------
type Hwnd = *mut c_void;
type Hdc = *mut c_void;
type Hgdiobj = *mut c_void;
type Hfont = *mut c_void;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
struct Size {
    cx: i32,
    cy: i32,
}
#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct Blend {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}
#[repr(C)]
struct MSG {
    hwnd: Hwnd,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}
#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels: i32,
    bi_y_pels: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}
#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 3],
}
#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}
#[repr(C)]
struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[link(name = "user32")]
extern "system" {
    fn CreateWindowExW(style: u32, class: *const u16, title: *const u16, wstyle: u32, x: i32, y: i32,
                       w: i32, h: i32, parent: Hwnd, menu: *mut c_void, inst: *mut c_void, param: *mut c_void) -> Hwnd;
    fn RegisterClassExW(class: *const WndClassExW) -> u16;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize;
    fn PeekMessageW(msg: *mut MSG, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const MSG) -> i32;
    fn DispatchMessageW(msg: *const MSG) -> isize;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateLayeredWindow(hwnd: Hwnd, dst: Hdc, pt_dst: *const Point, size: *const Size, src: Hdc,
                           pt_src: *const Point, color_key: u32, blend: *const Blend, flags: u32) -> i32;
    fn GetDC(hwnd: Hwnd) -> Hdc;
    fn ReleaseDC(hwnd: Hwnd, dc: Hdc) -> i32;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn GetCurrentProcessId() -> u32;
    fn SetWindowPos(hwnd: Hwnd, after: *mut c_void, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn SetWindowsHookExW(id: i32, proc_: usize, module: *mut c_void, thread: u32) -> *mut c_void;
    fn CallNextHookEx(hook: *mut c_void, code: i32, wp: usize, lp: isize) -> isize;
    fn DrawTextW(dc: Hdc, text: *const u16, len: i32, rect: *mut Rect, flags: u32) -> i32;
    fn BeginPaint(hwnd: Hwnd, ps: *mut c_void) -> Hdc;
    fn EndPaint(hwnd: Hwnd, ps: *const c_void) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
    fn CreateDIBSection(dc: Hdc, info: *const BitmapInfo, usage: u32, bits: *mut *mut c_void,
                        section: *mut c_void, offset: u32) -> *mut c_void;
    fn SelectObject(dc: Hdc, obj: Hgdiobj) -> Hgdiobj;
    fn DeleteObject(obj: Hgdiobj) -> i32;
    fn DeleteDC(dc: Hdc) -> i32;
    fn CreateFontW(height: i32, width: i32, esc: i32, orient: i32, weight: i32, italic: u32,
                   underline: u32, strike: u32, charset: u32, prec: u32, clip: u32, quality: u32,
                   pitch: u32, face: *const u16) -> Hfont;
    fn CreateSolidBrush(color: u32) -> Hgdiobj;
    fn FillRect(dc: Hdc, rect: *const Rect, brush: Hgdiobj) -> i32;
    fn SetTextColor(dc: Hdc, color: u32) -> u32;
    fn SetBkMode(dc: Hdc, mode: i32) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn Sleep(ms: u32);
}

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
const ULW_ALPHA: u32 = 0x0000_0002;
const AC_SRC_ALPHA: u8 = 0x01;
const AC_SRC_OVER: u8 = 0x00;
const SM_CXSCREEN: i32 = 0;
const SM_CYSCREEN: i32 = 1;
const PM_REMOVE: u32 = 0x0001;

const DT_LEFT: u32 = 0x0000;
const DT_SINGLELINE: u32 = 0x0020;
const DT_NOCLIP: u32 = 0x0100;

const VK_F5: i32 = 0x74;
const VK_UP: i32 = 0x26;
const VK_DOWN: i32 = 0x28;
const VK_RETURN: i32 = 0x0D;
const VK_ESCAPE: i32 = 0x1B;
const VK_L: i32 = 0x4C;
const VK_M: i32 = 0x4D;
const VK_T: i32 = 0x54;
const VK_BACK: i32 = 0x08;
const WH_KEYBOARD_LL: i32 = 13;
static mut HOOK: *mut c_void = std::ptr::null_mut();
static mut F5_NEEDS_RELEASE: bool = false;
static mut F5_AT: Option<std::time::Instant> = None;
static mut FIRST_PAINT_DONE: bool = false;

// ---- state ------------------------------------------------------------------------------------

pub static OPEN: AtomicBool = AtomicBool::new(false);
pub static ZH: AtomicBool = AtomicBool::new(true); // Chinese first, as asked
pub static COOP_ON: AtomicBool = AtomicBool::new(true);
static SELECTED: AtomicI32 = AtomicI32::new(0);
static SHOWN_FRAME: AtomicI32 = AtomicI32::new(0);
thread_local! {
    static INPUT: std::cell::RefCell<bool> = std::cell::RefCell::new(false);
    static TEXT: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
}

const WIDTH_BASE: i32 = 520;
const ROW_H: i32 = 34;
const TITLE_H: i32 = 52;
const CHAT_H: i32 = 44;
const HINT_H: i32 = 34;
const MARGIN: i32 = 36;
// scaled once from the screen size: 1080p -> 1.0, 2160p -> 1.6 (keeps the panel readable at 4K)
static mut WIDTH: i32 = WIDTH_BASE;
static mut HEIGHT: i32 = 320;

fn layout() {
    unsafe {
        WIDTH = WIDTH_BASE;
        HEIGHT = TITLE_H + (rows().len() as i32) * ROW_H + CHAT_H + HINT_H;
    }
}

fn t(zh: &'static str, en: &'static str) -> &'static str {
    if ZH.load(Ordering::Relaxed) {
        zh
    } else {
        en
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// what the panel shows, and what a row does when picked
fn rows() -> Vec<(String, String)> {
    let mode = if COOP_ON.load(Ordering::Relaxed) {
        t("开", "on")
    } else {
        t("关", "off")
    };
    let lang = if ZH.load(Ordering::Relaxed) { "中文" } else { "English" };
    vec![
        (t("联机模式", "co-op mode").to_string(), mode.to_string()),
        (t("界面语言", "language").to_string(), lang.to_string()),
        (t("传送到队友", "teleport to peer").to_string(), String::new()),
        (t("把队友拉过来", "bring the peer").to_string(), String::new()),
        (
            t("角色（启动参数）", "role (from the launcher)").to_string(),
            if crate::is_client() { t("客机", "client") } else { t("主机", "host") }.to_string(),
        ),
        (t("踢出队友", "kick the peer").to_string(), String::new()),
        (t("重建对方身体", "rebuild the body").to_string(), String::new()),
        (
            t("设置集合点", "set spawn").to_string(),
            match crate::stored_spawn() {
                Some((x, y, z)) => format!("{x:.0} {y:.0} {z:.0}"),
                None => t("未设置", "not set").to_string(),
            },
        ),
        (
            t("队友", "peer").to_string(),
            {
                let n = crate::peer_name();
                if n.is_empty() { t("未连接", "none").to_string() } else { n }
            },
        ),
        (t("关闭", "close").to_string(), String::new()),
    ]
}

fn activate(index: usize) {
    let mode = COOP_ON.load(Ordering::Relaxed);
    match index {
        0 => {
            COOP_ON.store(!mode, Ordering::Relaxed);
            crate::log(if mode {
                "coop: mode off (the link is paused, the body is left where it is)"
            } else {
                "coop: mode on"
            });
        }
        1 => {
            let zh = ZH.load(Ordering::Relaxed);
            ZH.store(!zh, Ordering::Relaxed);
            crate::log(if zh { "coop: ui language -> English" } else { "coop: 界面语言 -> 中文" });
        }
        2 => crate::teleport_to_peer(),
        3 => crate::bring_peer(),
        4 => crate::log(if crate::is_client() {
              "coop: this instance is a client (COOP_ROLE=client); change it in the launcher, not here"
          } else {
              "coop: this instance is the host (COOP_ROLE=host); the client points at it with coop-client.txt"
          }),
        5 => crate::kick_peer(),
        6 => crate::rebuild_body(),
        7 => crate::set_spawn_here(),
        8 => crate::log("coop: the peer row is read-only"),
        _ => OPEN.store(false, Ordering::Relaxed),
    }
}

unsafe fn key_down(vk: i32) -> bool {
    crate::iat::real_key(vk)
}

unsafe extern "system" fn kb_proc(code: i32, wp: usize, lp: isize) -> isize {
    // while the chat line is being typed, the keystroke belongs to us and not to the game
    if code >= 0 {
        let vk = *(lp as *const u32);
        let is_down = wp == 0x0100 || wp == 0x0104; // WM_KEYDOWN / WM_SYSKEYDOWN
        // F5 must work while the panel is closed: it is the key that opens it
        if vk == VK_F5 as u32 && OPEN.load(Ordering::Relaxed) {
            if is_down {
                let now = !OPEN.load(Ordering::Relaxed);
                OPEN.store(now, Ordering::Relaxed);
                unsafe { F5_AT = Some(Instant::now()); FIRST_PAINT_DONE = false; F5_NEEDS_RELEASE = !now; }
                crate::log(if now { "coop: panel opened (F5)" } else { "coop: panel closed (F5)" });
            }
            return 1;
        }
        if !OPEN.load(Ordering::Relaxed) {
            return CallNextHookEx(HOOK, code, wp, lp);
        }
        let typing = INPUT.with(|i| *i.borrow());
        // while the panel is open the game gets nothing; typing keys are ours only in the chat line
        let typing_key = (0x30..=0x5A).contains(&vk) || vk == 0x20 || vk == VK_BACK as u32;
        let panel_key = (0x25..=0x28).contains(&vk) || vk == 0x0D || vk == 0x1B
            || vk == VK_T as u32 || vk == VK_L as u32 || vk == VK_M as u32;
        let swallow = panel_key || (typing && typing_key);
        if swallow {
            if is_down && !(typing && typing_key) {
                // panel navigation happens here: the hook swallowed the key, so polling cannot see it
                let n = rows().len() as i32;
                match vk {
                    0x26 => {
                        let s = SELECTED.load(Ordering::Relaxed) as i32;
                        let v = (s - 1).rem_euclid(n);
                        SELECTED.store(v, Ordering::Relaxed);
                        crate::log(&format!("coop: hook key UP -> row {v}"));
                    }
                    0x28 => {
                        let s = SELECTED.load(Ordering::Relaxed) as i32;
                        let v = (s + 1) % n;
                        SELECTED.store(v, Ordering::Relaxed);
                        crate::log(&format!("coop: hook key DOWN -> row {v}"));
                    }
                    0x0D => {
                        let s = SELECTED.load(Ordering::Relaxed) as usize;
                        activate(s);
                    }
                    0x1B => OPEN.store(false, Ordering::Relaxed),
                    0x4C => activate(1),
                    0x4D => activate(0),
                    0x54 => INPUT.with(|i| {
                        let mut v = i.borrow_mut();
                        *v = !*v;
                    }),
                    _ => {}
                }
            }
            if is_down && typing && typing_key {
                match vk {
                    0x0D => {
                        let line = TEXT.with(|t| t.borrow_mut().drain(..).collect::<String>());
                        INPUT.with(|i| *i.borrow_mut() = false);
                        crate::send_chat(&line);
                    }
                    b if b == VK_BACK as u32 => {
                        TEXT.with(|t| {
                            t.borrow_mut().pop();
                        });
                    }
                    b if b == 0x20 => TEXT.with(|t| t.borrow_mut().push(' ')),
                    b => {
                        let shift = (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0;
                        let mut ch = (b as u8) as char;
                        if !shift {
                            ch = ch.to_ascii_lowercase();
                        }
                        TEXT.with(|t| t.borrow_mut().push(ch));
                    }
                }
            }
            return 1; // swallow: the game never sees it
        }
    }
    CallNextHookEx(HOOK, code, wp, lp)
}

unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, wp: usize, lp: isize) -> isize {
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn paint(dc_mem: Hdc, bits: *mut c_void) {
    unsafe {
        // background: near-black panel with a 1 px border, alpha 235
        let pixel = bits as *mut u32;
        let selected = SELECTED.load(Ordering::Relaxed) as i32;
        let band_top = TITLE_H + selected * ROW_H + 1;
        let band_bottom = band_top + ROW_H - 4;
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let edge = x == 0 || y == 0 || x == WIDTH - 1 || y == HEIGHT - 1;
                let in_band = y >= band_top && y < band_bottom && x > 10 && x < WIDTH - 10;
                let (r, g, b, a) = if edge {
                    (58u32, 72u32, 92u32, 245u32)
                } else if in_band {
                    (176, 106, 40, 240)   // warm amber highlight, premultiplied below
                } else {
                    (14, 18, 24, 236)
                };
                let rr = r * a / 255;
                let gg = g * a / 255;
                let bb = b * a / 255;
                *pixel.add((y * WIDTH + x) as usize) = (a << 24) | (rr << 16) | (gg << 8) | bb;
            }
        }
        static mut FONT: Hfont = std::ptr::null_mut();
        static mut SMALL: Hfont = std::ptr::null_mut();
        if FONT.is_null() {
            FONT = CreateFontW(-20, 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0, wide("Microsoft YaHei").as_ptr());
            SMALL = CreateFontW(-16, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Microsoft YaHei").as_ptr());
        }
        let font = FONT;
        let small = SMALL;
        let old = SelectObject(dc_mem, font as Hgdiobj);
        SetBkMode(dc_mem, 1); // transparent

        let mut title = Rect { left: 20, top: 14, right: WIDTH - 16, bottom: 14 + 30 };
        SetTextColor(dc_mem, 0x00F2_F5FA);
        let title_text = wide(t("联机设置", "co-op settings"));
        DrawTextW(dc_mem, title_text.as_ptr(), -1, &mut title, DT_LEFT | DT_SINGLELINE | DT_NOCLIP);

        SelectObject(dc_mem, small as Hgdiobj);
        let list = rows();
        let selected = SELECTED.load(Ordering::Relaxed) as usize;
        for (i, (name, value)) in list.iter().enumerate() {
            let top = TITLE_H + (i as i32) * ROW_H;
            let mut rect = Rect { left: 24, top: top + 6, right: WIDTH - 20, bottom: top + ROW_H };
            // the highlight is already in the pixel buffer (paint_background), because a GDI
            // FillRect writes alpha 0 and layers reject that
            SetTextColor(dc_mem, if i == selected { 0x00FF_FFFF } else { 0x00C2_CCD8 });
            let line = if value.is_empty() {
                name.clone()
            } else {
                format!("{name}    < {value} >")
            };
            let text = wide(&line);
            DrawTextW(dc_mem, text.as_ptr(), -1, &mut rect, DT_LEFT | DT_SINGLELINE | DT_NOCLIP);
        }

        // §9: the last chat lines, so the conversation is visible in the panel
        let history = crate::chat_history();
        for (i, line) in history.iter().rev().take(2).enumerate() {
            let top = HEIGHT - HINT_H - CHAT_H + 4 + (i as i32) * 18;
            let mut rect = Rect { left: 18, top, right: WIDTH - 16, bottom: top + 15 };
            SetTextColor(dc_mem, 0x008C_C9A8);
            let text = wide(line);
            DrawTextW(dc_mem, text.as_ptr(), -1, &mut rect, DT_LEFT | DT_SINGLELINE | DT_NOCLIP);
        }

        let mut hint = Rect { left: 20, top: HEIGHT - HINT_H + 6, right: WIDTH - 16, bottom: HEIGHT - 4 };
        SetTextColor(dc_mem, 0x007E_8FA4);
        let hint_text = wide(t(
            "↑↓ 选择   Enter 确定   L 语言   M 联机开关   F5/Esc 关闭",
            "Up/Down   Enter   L language   M mode   F5/Esc close",
        ));
        DrawTextW(dc_mem, hint_text.as_ptr(), -1, &mut hint, DT_LEFT | DT_SINGLELINE | DT_NOCLIP);

        SelectObject(dc_mem, old);
    }
}


// ---- the peer's name, drawn over their head ------------------------------------------------

const LABEL_W: i32 = 300;
const LABEL_H: i32 = 44;

fn paint_label(dc: Hdc, bits: *mut c_void, name: &str) {
    unsafe {
        let pixel = bits as *mut u32;
        for i in 0..(LABEL_W * LABEL_H) {
            *pixel.add(i as usize) = 0; // fully transparent
        }
        let font = CreateFontW(-22, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, wide("Microsoft YaHei").as_ptr());
        let old = SelectObject(dc, font as Hgdiobj);
        SetBkMode(dc, 1);
        let text = wide(name);
        // shadow, then the name itself
        for (dx, dy, colour) in [(2, 2, 0x0010_1216u32), (0, 0, 0x00FF_FFFFu32)] {
            let mut rect = Rect { left: dx, top: 6 + dy, right: LABEL_W, bottom: LABEL_H };
            SetTextColor(dc, colour);
            DrawTextW(dc, text.as_ptr(), -1, &mut rect, 0x0000_0001 | DT_SINGLELINE | DT_NOCLIP); // CENTER
        }
        SelectObject(dc, old);
        DeleteObject(font as Hgdiobj);

        // GDI leaves alpha = 0 in a 32-bit DIB; a layered window is premultiplied alpha, so every
        // pixel the text touched has to be given an alpha or it stays invisible.
        for i in 0..(LABEL_W * LABEL_H) {
            let px = *pixel.add(i as usize);
            let rgb = px & 0x00FF_FFFF;
            if rgb != 0 {
                *pixel.add(i as usize) = rgb | 0xFF00_0000;
            }
        }
    }
}

pub fn start() {
    std::thread::spawn(|| unsafe {
        let class_name = wide("CoopPanel");
        let inst = GetModuleHandleW(std::ptr::null());
        let wc = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: inst,
            h_icon: std::ptr::null_mut(),
            h_cursor: std::ptr::null_mut(),
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: std::ptr::null_mut(),
        };
        layout();
        HOOK = std::ptr::null_mut(); // the import rewrite does the blocking now (as the reference does)
        if false {
        HOOK = SetWindowsHookExW(WH_KEYBOARD_LL, kb_proc as usize, std::ptr::null_mut(), 0);
        if HOOK.is_null() {
            HOOK = SetWindowsHookExW(WH_KEYBOARD_LL, kb_proc as usize, GetModuleHandleW(std::ptr::null()), 0);
        }
        }
        if HOOK.is_null() {
            crate::log("coop: the keyboard hook did not install; typing will reach the game");
        }
        RegisterClassExW(&wc);
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = screen_w - WIDTH - MARGIN;
        let y = MARGIN;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            wide("coop").as_ptr(),
            WS_POPUP,
            x,
            y,
            WIDTH,
            HEIGHT,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            crate::log("coop: the panel window could not be created");
            return;
        }
        ShowWindow(hwnd, 0);   // hidden until F5 opens the panel

        let screen_dc = GetDC(std::ptr::null_mut());
        // the name label: its own small layered window, moved over the peer's head
        let label_class = wide("CoopLabel");
        let mut lwc = wc;
        lwc.lpsz_class_name = label_class.as_ptr();
        RegisterClassExW(&lwc);
        let label = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | 0x0000_0020, // TRANSPARENT
            label_class.as_ptr(),
            wide("cooplabel").as_ptr(),
            WS_POPUP,
            0, 0, LABEL_W, LABEL_H,
            std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null_mut(),
        );
        ShowWindow(label, 0);
        let lmem = CreateCompatibleDC(screen_dc);
        let linfo = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: LABEL_W,
                bi_height: -LABEL_H,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_x_pels: 0,
                bi_y_pels: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0; 3],
        };
        let mut lbits: *mut c_void = std::ptr::null_mut();
        let ldib = CreateDIBSection(lmem, &linfo, 0, &mut lbits, std::ptr::null_mut(), 0);
        if !ldib.is_null() {
            SelectObject(lmem, ldib as Hgdiobj);
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: WIDTH,
                bi_height: -HEIGHT,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_x_pels: 0,
                bi_y_pels: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0; 3],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
        if dib.is_null() {
            crate::log("coop: the panel bitmap could not be made");
            return;
        }
        SelectObject(mem_dc, dib as Hgdiobj);

        let mut was_open = false;
        let mut msg: MSG = std::mem::zeroed();
        loop {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // F5 toggles, L/M/Esc/arrow keys are handled while it is open
            if key_down(VK_F5) {
                for _ in 0..30 {
                    if !key_down(VK_F5) {
                        break;
                    }
                    Sleep(5);
                }
                let now = !OPEN.load(Ordering::Relaxed);
                OPEN.store(now, Ordering::Relaxed);
                unsafe { F5_AT = Some(Instant::now()); FIRST_PAINT_DONE = false; }
                crate::log(if now { "coop: panel opened (poll)" } else { "coop: panel closed (poll)" });
            }
            if OPEN.load(Ordering::Relaxed) {
                if key_down(VK_UP) {
                    let s = SELECTED.load(Ordering::Relaxed);
                    let n = rows().len() as i32;
                    SELECTED.store(((s - 1).rem_euclid(n)) as i32, Ordering::Relaxed);
                    while key_down(VK_UP) {
                        Sleep(10);
                    }
                }
                if key_down(VK_DOWN) {
                    let s = SELECTED.load(Ordering::Relaxed);
                    let n = rows().len() as i32;
                    SELECTED.store(((s + 1) % n) as i32, Ordering::Relaxed);
                    while key_down(VK_DOWN) {
                        Sleep(10);
                    }
                }
                if key_down(VK_RETURN) {
                    let s = SELECTED.load(Ordering::Relaxed) as usize;
                    while key_down(VK_RETURN) {
                        Sleep(10);
                    }
                    activate(s);
                }
                if key_down(VK_L) {
                    while key_down(VK_L) {
                        Sleep(10);
                    }
                    activate(1);
                }
                if key_down(VK_M) {
                    while key_down(VK_M) {
                        Sleep(10);
                    }
                    activate(0);
                }
                // typing is handled by the low-level keyboard hook, so the game never sees the keys
                if key_down(VK_T) {
                    while key_down(VK_T) { Sleep(10); }
                    INPUT.with(|i| { let mut v = i.borrow_mut(); *v = !*v; });
                }
                if key_down(VK_ESCAPE) {
                    while key_down(VK_ESCAPE) {
                        Sleep(10);
                    }
                    OPEN.store(false, Ordering::Relaxed);
                }
            }

            // The panel only exists while the game is the foreground window, so it can never sit on
            // the desktop (the reference trainer's menu behaves the same way).
            let fg = GetForegroundWindow();
            let mut fg_pid: u32 = 0;
            if !fg.is_null() {
                GetWindowThreadProcessId(fg, &mut fg_pid);
            }
            let game_focused = fg_pid == GetCurrentProcessId();
            let open = OPEN.load(Ordering::Relaxed) && game_focused;
            crate::iat::BLOCK_ALL.store(open, Ordering::Relaxed);
            if open != was_open {
                was_open = open;
                // SW_SHOWNOACTIVATE keeps the game focused, like the reference menu
                if open {
                    let sw = GetSystemMetrics(SM_CXSCREEN);
                    SetWindowPos(hwnd, std::ptr::null_mut(), sw - WIDTH - MARGIN, MARGIN, 0, 0, 0x0001 | 0x0004);
                    ShowWindow(hwnd, 4);
                } else {
                    ShowWindow(hwnd, 0);
                }
            }
            // repaint only when something changed: a layered window update every frame at 4K costs
            // the compositor far too much, which is why the panel felt slow to appear
            static mut LAST_SIG: u64 = 0;
            static mut WAS_OPEN: bool = false;
            let sig = {
                let selected = SELECTED.load(Ordering::Relaxed) as u64;
                let input = INPUT.with(|i| *i.borrow()) as u64;
                let text = TEXT.with(|t| t.borrow().len()) as u64;
                let lang = ZH.load(Ordering::Relaxed) as u64;
                let mode = COOP_ON.load(Ordering::Relaxed) as u64;
                let chat = crate::chat_history().len() as u64;
                selected * 31 + input * 17 + text * 13 + lang * 7 + mode * 5 + chat * 3
            };
            let fresh = open && !WAS_OPEN;
            if open && (sig != LAST_SIG || fresh) {
                LAST_SIG = sig;
                paint(mem_dc, bits);
                let size = Size { cx: WIDTH, cy: HEIGHT };
                let src = Point { x: 0, y: 0 };
                let blend = Blend {
                    blend_op: AC_SRC_OVER,
                    blend_flags: 0,
                    source_constant_alpha: 255,
                    alpha_format: AC_SRC_ALPHA,
                };
                UpdateLayeredWindow(hwnd, screen_dc, std::ptr::null(), &size, mem_dc, &src, 0, &blend, ULW_ALPHA);
                SHOWN_FRAME.fetch_add(1, Ordering::Relaxed);
                unsafe {
                    if !FIRST_PAINT_DONE {
                        FIRST_PAINT_DONE = true;
                        if let Some(t0) = F5_AT {
                            crate::log(&format!("coop: panel painted {} ms after F5", t0.elapsed().as_millis()));
                        } else {
                            crate::log("coop: panel painted (no F5 timestamp)");
                        }
                    }
                }
            }
            // the peer's name follows their head
            if game_focused {
                if let Some((nx, ny)) = crate::label_at() {
                    if !ldib.is_null() {
                        let sw = GetSystemMetrics(SM_CXSCREEN) as f32;
                        let sh = GetSystemMetrics(SM_CYSCREEN) as f32;
                        let px = (nx * sw) as i32 - LABEL_W / 2;
                        // the projected point is the top of the head: put the text just above it
                        let py = (ny * sh) as i32 - LABEL_H + 10;
                        let name = crate::peer_name();
                        let shown = if name.is_empty() { "队友".to_string() } else { name };
                        paint_label(lmem, lbits, &shown);
                        let lsize = Size { cx: LABEL_W, cy: LABEL_H };
                        let lsrc = Point { x: 0, y: 0 };
                        let lblend = Blend { blend_op: AC_SRC_OVER, blend_flags: 0, source_constant_alpha: 255, alpha_format: AC_SRC_ALPHA };
                        SetWindowPos(label, std::ptr::null_mut(), px, py, 0, 0, 0x0001 | 0x0004);
                        UpdateLayeredWindow(label, screen_dc, std::ptr::null(), &lsize, lmem, &lsrc, 0, &lblend, ULW_ALPHA);
                        ShowWindow(label, 4);
                    }
                } else {
                    ShowWindow(label, 0);
                }
            } else {
                ShowWindow(label, 0);
            }
            WAS_OPEN = open;
            Sleep(16);
        }
        #[allow(unreachable_code)]
        {
            DeleteObject(dib as Hgdiobj);
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
    });
}

#[allow(dead_code)]
const _: GUID = GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] };
