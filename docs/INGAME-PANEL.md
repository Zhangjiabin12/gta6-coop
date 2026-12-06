# In-game panel: what the present callback gives us, and what drawing still needs

Verified in game (2026-12-06 20:17):
    coop: present_register -> 0
    coop: present callback fired: 3840x2160 format 28 (command list 0x280e2984da0)

`shvi_present_info` hands us an **open** `ID3D12GraphicsCommandList*` with the back buffer already
bound as RTV 0, on the present thread, every frame. Natives are refused there.

## What drawing text needs (not yet built)

1. **A root signature and a PSO** — D3D12 will not draw anything without them. Two options:
   * build our own (blob compiler at runtime via d3dcompiler_47, or a pre-compiled shader blob in the
     DLL): a tiny VS/PS pair that maps a triangle strip to a texture quad, plus a root signature with
     one SRV table;
   * reuse the game's own UI pipeline: not exposed through shvi, and its descriptor heaps are not
     reachable from the info struct.
2. **A font atlas**: a DIB-built 8-bit strip in the DLL (CJK included, or Latin first) uploaded to a
   committed resource; a shader constant for the quad rect.
3. **Descriptor heap / RTV-agnostic state**: the panel must save and restore
   `OMGetRenderTargets`, the current PSO, root signature, viewport, scissor and descriptor heaps, or
   the game's next draw will break. `OMSetRenderTargets` with the same RTV is the safe minimum.
4. **Per-frame upload**: quad vertices either written into a persistently mapped upload buffer or
   pushed as constants (`SetGraphicsRoot32BitConstants`).

## Decision for this milestone

The layered-window panel (ui.rs) already provides the full §9 functionality today. The in-game
drawing is therefore a **self-contained graphics subsystem** (PSO + atlas + state save/restore),
scheduled after the remaining gameplay items (§8 entity mirroring, §6 key write-back, §7.3 restore
playback). The present callback stays registered — it costs nothing and it is the hook the drawing
will use.
