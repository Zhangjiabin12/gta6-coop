//! present.rs — scaffolding for drawing the co-op panel inside the game.
//!
//! The hook is live (see lib.rs `on_present`): we are called on the present thread every frame with an
//! open `ID3D12GraphicsCommandList` that already has the back buffer as RTV 0.
//!
//! What is here now is only the ABI surface: the command-list vtable indices we need, with typed
//! wrappers that are not called yet. The drawing itself (root signature, PSO, font atlas, quad) is
//! the remaining work laid out in docs/INGAME-PANEL.md.

use std::ffi::c_void;

/// `ID3D12GraphicsCommandList` vtable slots (ID3D12CommandList adds 3 before them).
pub const VT_DRAW_INSTANCED: usize = 12;
pub const VT_IASET_PRIMITIVE_TOPOLOGY: usize = 20;
pub const VT_RSSET_VIEWPORTS: usize = 21;
pub const VT_RSSET_SCISSOR_RECTS: usize = 22;
pub const VT_OMSET_RENDER_TARGETS: usize = 23;
pub const VT_SET_GRAPHICS_ROOT_SIGNATURE: usize = 30;
pub const VT_SET_PIPELINE_STATE: usize = 25;
pub const VT_SET_VERTEX_BUFFERS: usize = 43;
pub const VT_SET_GRAPHICS_ROOT_32BIT_CONSTANTS: usize = 43; // placeholder: verify against the SDK header

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Viewport {
    pub top_left_x: f32,
    pub top_left_y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

unsafe fn vtable_of(obj: *mut c_void) -> *const usize {
    if obj.is_null() {
        return std::ptr::null();
    }
    *(obj as *const *const usize)
}

/// Records a viewport covering the whole back buffer. Not called yet (see the module comment).
#[allow(dead_code)]
pub unsafe fn set_full_viewport(list: *mut c_void, width: f32, height: f32) {
    let vt = vtable_of(list);
    if vt.is_null() {
        return;
    }
    let f = *vt.add(VT_RSSET_VIEWPORTS);
    if f == 0 {
        return;
    }
    let vp = Viewport {
        top_left_x: 0.0,
        top_left_y: 0.0,
        width,
        height,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    let call: unsafe extern "system" fn(*mut c_void, u32, *const Viewport) = std::mem::transmute(f);
    call(list, 1, &vp);
}

/// Records a scissor rectangle. Not called yet.
#[allow(dead_code)]
pub unsafe fn set_scissor(list: *mut c_void, w: i32, h: i32) {
    let vt = vtable_of(list);
    if vt.is_null() {
        return;
    }
    let f = *vt.add(VT_RSSET_SCISSOR_RECTS);
    if f == 0 {
        return;
    }
    let rect = Rect { left: 0, top: 0, right: w, bottom: h };
    let call: unsafe extern "system" fn(*mut c_void, u32, *const Rect) = std::mem::transmute(f);
    call(list, 1, &rect);
}

// ---- shader compilation (d3dcompiler_47, already loaded in the game process) -------------------

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

const VS_SRC: &[u8] = b"struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };\n\
VSOut VSMain(uint id : SV_VertexID) {\n\
  float2 p[4] = { float2(0,0), float2(1,0), float2(0,1), float2(1,1) };\n\
  VSOut o; o.pos = float4(p[id].x * 0.5 - 1.0, 1.0 - p[id].y * 0.5, 0, 1); o.uv = p[id];\n\
  return o; }\0";

const PS_SRC: &[u8] = b"float4 PSMain(float4 pos : SV_Position, float2 uv : TEXCOORD0) : SV_Target {\n\
  return float4(0.07, 0.07, 0.08, 0.85); }\0";

type D3DCompileFn = unsafe extern "system" fn(
    *const u8, usize, *const u8, *const c_void, *mut c_void, *const u8, *const u8,
    u32, u32, *mut *mut c_void, *mut *mut c_void,
) -> i32;

unsafe fn blob_size(blob: *mut c_void) -> usize {
    if blob.is_null() {
        return 0;
    }
    let vt = *(blob as *const *const usize);
    if vt.is_null() {
        return 0;
    }
    let f = *vt.add(4); // ID3DBlob::GetBufferSize
    if f == 0 {
        return 0;
    }
    let call: unsafe extern "system" fn(*mut c_void) -> usize = std::mem::transmute(f);
    call(blob)
}

/// Compiles the panel's VS/PS in the game process. Returns (vs_size, ps_size); (0,0) means failure.
pub unsafe fn compile_panel_shaders() -> (*mut c_void, *mut c_void, usize, usize) {
    let mut name: Vec<u16> = "d3dcompiler_47.dll".encode_utf16().collect();
    name.push(0);
    let module = LoadLibraryW(name.as_ptr());
    if module.is_null() {
        return (std::ptr::null_mut(), std::ptr::null_mut(), 0, 0);
    }
    let proc = GetProcAddress(module, b"D3DCompile\0".as_ptr());
    if proc.is_null() {
        return (std::ptr::null_mut(), std::ptr::null_mut(), 0, 0);
    }
    let compile: D3DCompileFn = std::mem::transmute(proc);
    let mut vs: *mut c_void = std::ptr::null_mut();
    let mut ps: *mut c_void = std::ptr::null_mut();
    let mut err: *mut c_void = std::ptr::null_mut();
    let hr_vs = compile(
        VS_SRC.as_ptr(), VS_SRC.len(), b"panel_vs\0".as_ptr(), std::ptr::null(), std::ptr::null_mut(),
        b"VSMain\0".as_ptr(), b"vs_5_0\0".as_ptr(), 0, 0, &mut vs, &mut err,
    );
    let hr_ps = compile(
        PS_SRC.as_ptr(), PS_SRC.len(), b"panel_ps\0".as_ptr(), std::ptr::null(), std::ptr::null_mut(),
        b"PSMain\0".as_ptr(), b"ps_5_0\0".as_ptr(), 0, 0, &mut ps, &mut err,
    );
    if hr_vs != 0 || hr_ps != 0 {
        return (std::ptr::null_mut(), std::ptr::null_mut(), 0, 0);
    }
    (vs, ps, blob_size(vs), blob_size(ps))
}

// ---- pipeline objects ------------------------------------------------------------------------

#[repr(C)]
struct ShaderBytecode {
    ptr: *const u8,
    len: usize,
}

#[repr(C)]
struct RootSigDesc {
    num_parameters: u32,
    parameters: *const c_void,
    num_static_samplers: u32,
    static_samplers: *const c_void,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RenderTargetBlendDesc {
    blend_enable: i32,
    logic_op_enable: i32,
    src_blend: u32,
    dst_blend: u32,
    blend_op: u32,
    src_blend_alpha: u32,
    dst_blend_alpha: u32,
    blend_op_alpha: u32,
    logic_op: u8,
    write_mask: u8,
    pad: [u8; 2],
}

#[repr(C)]
struct BlendDesc {
    alpha_to_coverage: i32,
    independent_blend: i32,
    targets: [RenderTargetBlendDesc; 8],
}

#[repr(C)]
struct RasterizerDesc {
    fill_mode: u32,
    cull_mode: u32,
    front_counter_clockwise: i32,
    depth_bias: i32,
    depth_bias_clamp: f32,
    slope_scaled_depth_bias: f32,
    depth_bias_clip_enable: i32,
    multisample_enable: i32,
    antialiased_line_enable: i32,
    forced_sample_count: u32,
    conservative_raster: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DepthStencilOpDesc {
    fail_op: u32,
    depth_fail_op: u32,
    pass_op: u32,
    func: u32,
}

#[repr(C)]
struct DepthStencilDesc {
    depth_enable: i32,
    depth_write_mask: u32,
    depth_func: u32,
    stencil_enable: i32,
    stencil_read_mask: u8,
    stencil_write_mask: u8,
    front_face: DepthStencilOpDesc,
    back_face: DepthStencilOpDesc,
}

#[repr(C)]
struct CachedPso {
    ptr: *const c_void,
    len: usize,
}

#[repr(C)]
struct GraphicsPsoDesc {
    root_signature: *mut c_void,
    vs: ShaderBytecode,
    ps: ShaderBytecode,
    ds: ShaderBytecode,
    hs: ShaderBytecode,
    gs: ShaderBytecode,
    stream_output: [usize; 6],
    blend: BlendDesc,
    sample_mask: u32,
    pad0: u32,
    rasterizer: RasterizerDesc,
    depth_stencil: DepthStencilDesc,
    input_layout: ShaderBytecode,
    strip_cut: u32,
    topology: u32,
    num_render_targets: u32,
    rtv_formats: [u32; 8],
    dsv_format: u32,
    sample_count: u32,
    sample_quality: u32,
    node_mask: u32,
    cached_pso: CachedPso,
    flags: u32,
}

static mut ROOT_SIG: *mut c_void = std::ptr::null_mut();
static mut PSO: *mut c_void = std::ptr::null_mut();

fn default_blend() -> BlendDesc {
    let rt = RenderTargetBlendDesc {
        blend_enable: 1,
        logic_op_enable: 0,
        src_blend: 5,   // SRC_ALPHA
        dst_blend: 6,   // INV_SRC_ALPHA
        blend_op: 1,    // ADD
        src_blend_alpha: 1,
        dst_blend_alpha: 0,
        blend_op_alpha: 1,
        logic_op: 0,
        write_mask: 0x0F,
        pad: [0; 2],
    };
    let plain = RenderTargetBlendDesc {
        blend_enable: 0,
        logic_op_enable: 0,
        src_blend: 1,
        dst_blend: 0,
        blend_op: 1,
        src_blend_alpha: 1,
        dst_blend_alpha: 0,
        blend_op_alpha: 1,
        logic_op: 0,
        write_mask: 0x0F,
        pad: [0; 2],
    };
    let mut targets = [plain; 8];
    targets[0] = rt;
    BlendDesc { alpha_to_coverage: 0, independent_blend: 0, targets }
}

fn default_rasterizer() -> RasterizerDesc {
    RasterizerDesc {
        fill_mode: 3,          // SOLID
        cull_mode: 1,          // NONE
        front_counter_clockwise: 0,
        depth_bias: 0,
        depth_bias_clamp: 0.0,
        slope_scaled_depth_bias: 0.0,
        depth_bias_clip_enable: 0,
        multisample_enable: 0,
        antialiased_line_enable: 0,
        forced_sample_count: 0,
        conservative_raster: 0,
    }
}

fn default_depth() -> DepthStencilDesc {
    let op = DepthStencilOpDesc { fail_op: 1, depth_fail_op: 1, pass_op: 1, func: 8 };
    DepthStencilDesc {
        depth_enable: 0,
        depth_write_mask: 0,
        depth_func: 1,
        stencil_enable: 0,
        stencil_read_mask: 0xFF,
        stencil_write_mask: 0xFF,
        front_face: op,
        back_face: op,
    }
}

/// # Safety
/// `device` is an ID3D12Device* from the present info; both blobs come from compile_panel_shaders.
pub unsafe fn ensure_pipeline(device: *mut c_void, vs: *mut c_void, vs_len: usize, ps: *mut c_void, ps_len: usize) -> bool {
    crate::log("coop: ensure_pipeline entered");
    if !ROOT_SIG.is_null() && !PSO.is_null() {
        return true;
    }
    if device.is_null() || vs.is_null() || ps.is_null() {
        return false;
    }
    let devt = *(device as *const *const usize);
    if devt.is_null() {
        return false;
    }
    // CreateRootSignature
    #[repr(C)]
    struct Guid { a: u32, b: u16, c: u16, d: [u8; 8] }
    const IID_ROOT_SIG: Guid = Guid {
        a: 0x34AB_647B, b: 0x3FC8, c: 0x46AC,
        d: [0x8B, 0x05, 0xC0, 0xC9, 0xB6, 0xC3, 0x9C, 0x7E],
    };
    let create_rs: unsafe extern "system" fn(*mut c_void, u32, *const c_void, usize, *const Guid, *mut *mut c_void) -> i32 =
        std::mem::transmute(*devt.add(16));
    let desc = RootSigDesc { num_parameters: 0, parameters: std::ptr::null(), num_static_samplers: 0, static_samplers: std::ptr::null(), flags: 1 };
    let mut rs: *mut c_void = std::ptr::null_mut();
    let hr_rs = create_rs(device, 0, &desc as *const _ as *const c_void, std::mem::size_of::<RootSigDesc>(), &IID_ROOT_SIG, &mut rs);
    crate::log(&format!("coop: CreateRootSignature hr=0x{:08X} sig={:p}", hr_rs, rs));
    if rs.is_null() {
        return false;
    }
    ROOT_SIG = rs;
    // CreateGraphicsPipelineState
    let create_pso: unsafe extern "system" fn(*mut c_void, *const c_void, *const c_void, *mut *mut c_void) -> i32 =
        std::mem::transmute(*devt.add(10));
    let pso_desc = GraphicsPsoDesc {
        root_signature: rs,
        vs: ShaderBytecode { ptr: vs as *const u8, len: vs_len },
        ps: ShaderBytecode { ptr: ps as *const u8, len: ps_len },
        ds: ShaderBytecode { ptr: std::ptr::null(), len: 0 },
        hs: ShaderBytecode { ptr: std::ptr::null(), len: 0 },
        gs: ShaderBytecode { ptr: std::ptr::null(), len: 0 },
        stream_output: [0; 6],
        blend: default_blend(),
        sample_mask: 0xFFFF_FFFF,
        pad0: 0,
        rasterizer: default_rasterizer(),
        depth_stencil: default_depth(),
        input_layout: ShaderBytecode { ptr: std::ptr::null(), len: 0 },
        strip_cut: 0,
        topology: 3,          // TRIANGLE
        num_render_targets: 1,
        rtv_formats: [28, 0, 0, 0, 0, 0, 0, 0],
        dsv_format: 0,
        sample_count: 1,
        sample_quality: 0,
        node_mask: 0,
        cached_pso: CachedPso { ptr: std::ptr::null(), len: 0 },
        flags: 0,
    };
    let mut pso: *mut c_void = std::ptr::null_mut();
    let hr_pso = create_pso(device, &pso_desc as *const _ as *const c_void, std::ptr::null(), &mut pso);
    crate::log(&format!("coop: CreateGraphicsPipelineState hr=0x{:08X} pso={:p}", hr_pso, pso));
    if pso.is_null() {
        return false;
    }
    PSO = pso;
    true
}

/// Records the panel quad. Caller must have saved the game's state.
pub unsafe fn draw_quad(list: *mut c_void) {
    let vt = vtable_of(list);
    if vt.is_null() || PSO.is_null() || ROOT_SIG.is_null() {
        return;
    }
    let set_pso: unsafe extern "system" fn(*mut c_void, *mut c_void) = std::mem::transmute(*vt.add(VT_SET_PIPELINE_STATE));
    let set_root: unsafe extern "system" fn(*mut c_void, *mut c_void) = std::mem::transmute(*vt.add(VT_SET_GRAPHICS_ROOT_SIGNATURE));
    let set_topo: unsafe extern "system" fn(*mut c_void, u32) = std::mem::transmute(*vt.add(VT_IASET_PRIMITIVE_TOPOLOGY));
    let draw: unsafe extern "system" fn(*mut c_void, u32, u32, u32, u32) = std::mem::transmute(*vt.add(VT_DRAW_INSTANCED));
    set_pso(list, PSO);
    set_root(list, ROOT_SIG);
    set_topo(list, 4);      // TRIANGLESTRIP
    draw(list, 4, 1, 0, 0);
}

/// Puts the game's pipeline state back after the panel was recorded.
pub unsafe fn restore_state(list: *mut c_void, pso: *mut c_void, root: *mut c_void) {
    let vt = vtable_of(list);
    if vt.is_null() {
        return;
    }
    if !pso.is_null() {
        let set_pso: unsafe extern "system" fn(*mut c_void, *mut c_void) = std::mem::transmute(*vt.add(VT_SET_PIPELINE_STATE));
        set_pso(list, pso);
    }
    if !root.is_null() {
        let set_root: unsafe extern "system" fn(*mut c_void, *mut c_void) = std::mem::transmute(*vt.add(VT_SET_GRAPHICS_ROOT_SIGNATURE));
        set_root(list, root);
    }
}

/// Queries the game's current state so it can be restored.
pub unsafe fn query_state(list: *mut c_void) -> (*mut c_void, *mut c_void) {
    let vt = vtable_of(list);
    if vt.is_null() {
        return (std::ptr::null_mut(), std::ptr::null_mut());
    }
    let get_pso: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) = std::mem::transmute(*vt.add(26));
    let get_root: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) = std::mem::transmute(*vt.add(31));
    let mut pso: *mut c_void = std::ptr::null_mut();
    let mut root: *mut c_void = std::ptr::null_mut();
    get_pso(list, &mut pso);
    get_root(list, &mut root);
    (pso, root)
}
