# Present-side drawing ABI (for the in-game panel)

typedef struct shvi_present_info {
    uint32_t struct_size;              /* sizeof(shvi_present_info), for growth */
    uint32_t width, height, format;    /* back buffer size; format is a DXGI_FORMAT */
    void* swap_chain;                  /* IDXGISwapChain3* */
    void* device;                      /* ID3D12Device* */
    void* queue;                       /* ID3D12CommandQueue* the swap chain presents on */
    void* command_list;                /* ID3D12GraphicsCommandList*, open; back buffer bound as RTV 0
                                          in RENDER_TARGET state. Record only: never Close or execute it. */
    uint32_t back_buffer_index;
} shvi_present_info;
typedef void (*shvi_present_fn)(const shvi_present_info* info, void* user);

/* GTA VI scripts hold entities as 16-byte references, not int handles. */
typedef struct shvi_entity_ref { uint64_t lo, hi; } shvi_entity_ref;
#define SHVI_ENTITY_PED     0
#define SHVI_ENTITY_VEHICLE 1
#define SHVI_ENTITY_OBJECT  2
#define SHVI_ENTITY_PICKUP  3

typedef struct shvi_api {
    /* --- header, never changes --------------------------------------- */
    uint32_t size;        /* sizeof(shvi_api) as built by the host        */
    uint16_t abi_major;
    uint16_t abi_minor;

    /* --- ABI 1.0 ------------------------------------------------------- */
    void        (*log)(const char* message);
    const char* (*game_name)(void);            /* profile name             */
    uint32_t    (*game_build)(void);           /* exe build number          */
    int         (*is_blocked)(void);           /* 1 once the guard latched  */

Notes for the next step: the panel currently lives in a layered window (ui.rs). To move it into the
game, register with present_register and record into info->command_list inside the callback
(natives are refused there; the callback runs on the present thread every frame).
