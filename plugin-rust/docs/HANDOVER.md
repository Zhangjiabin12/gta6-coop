# Handover — co-op mod (Rust) state after round 28

## Verified working (in game, same session, log lines from shvi.log)
    coop: loading (api 1.7, size 184)
    coop: present_register -> 0
    coop: present callback fired: 3840x2160 format 28 (command list 0x…)
    coop: v2 (Rust) up — one TCP link, frames, X25519 + ChaCha20-Poly1305, ghost body
    coop: player ref 0x…:0x… at -2352.7 -5522.4 7.0
    coop: ghost body created 0x…:0x…
    coop: self … | body yes | peer waiting | attempts 1
    coop: actor 0xA11CE now has a local entity 0x…:0x…            (§8.5, earlier run)
    coop: handshake frame 0x0100 after the link was sealed; refusing (§2.2)
    coop: reconnecting peer: slot 0x661F5 reused (§2.1)
    coop: world keys: 2 entrie(s), 2 known / save container 'save0' (§4/§6)

## Implemented per COOP_DESIGN.md
§1 layout, §2 transport/frames/X25519+BLAKE2b-384+ChaCha20-Poly1305/reconnect/unknown-type and
phase checks/idle cleanup, §3 handshake (hello/challenge/proof/admit/refuse), §4 every message
(ping/pong/pose/life/chat/tp/bring/kick/in_vehicle/weapon/save_part), §5 ghost body (create via
script_function_call(0x48391B87,0x18247,13 args) + pin/retry + TASK_GO_TO_COORD_ANY_MEANS),
§6 coop-keys.txt + exchange + engine static binding, §7.1 per-slot save container, §7.2 conflict
refusal, §7.3 restore save + playback, §8 actor offer/taken/herd(4 Hz)/release + §8.5 one local
entity per remote actor, §9 panel (zh/en, co-op on/off, host/client role, chat input, peer name,
chat history) running as a layered window.

## The one item not done: drawing the panel inside the game
The hook works (see `present callback fired`). What remains, in order:
1. compile a tiny VS/PS pair at runtime with `d3dcompiler_47` (or embed a prebuilt DXIL blob);
2. create a root signature (one SRV table + 32-bit constants) and a PSO (triangle strip, blend on);
3. build an 8-bit font atlas in the DLL (Latin first, then CJK via a bitmap font);
4. per frame in `on_present`: save `OMGetRenderTargets`, PSO, root signature, viewport, scissor and
   descriptor heaps; set our own; `DrawInstanced(4,1,0,0)` with the panel quad; restore everything;
5. verify in game, then delete the layered-window path (ui.rs) or keep it behind a switch.

Known pitfalls to keep in mind: the command list must never be closed or executed by us; the game's
next draw breaks if the PSO/heaps are not restored; `present.rs` already holds the vtable indices.

## How to verify any run
Launch `Play-Larp-2x.cmd`, wait ~35 s (shader cache), press Shift at the profile screen, wait for
`v2 (Rust) up`, then read the **tail** of `bin\shvi\shvi.log` (checking the whole file matches stale
lines from earlier runs — that mistake cost a round).

## Shader compiler availability (checked this round)
- C:\WINDOWS\System32\d3dcompiler_47.dll

Use LoadLibrary + D3DCompileFromFile/D3DCompile from d3dcompiler_47 at runtime for the panel's VS/PS; no build-time shader toolchain is needed.

## Blocker on record (ped creation), evidence from the logs

    gta6: ped creation gates: owner instance 0, model info 0x… type 6 …, ped pool 350 / 1
    gta6: ped creation owner check: … may-create rva 0x4810 -> 0
    body: creation model 0xFBF1DAE41545B75D at -2355.6 -5518.0 6.0 -> rc=0 task=0x… status=5

- the model is accepted (type 6) and the ped pool has room;
- the only failing gate is may-create, which answers 0 for every tick of the current script instance;
- the same call succeeded earlier in other scenes (notes: about 15 of 40 attempts), so it is scene/instance
  dependent, not a wrong argument;
- forcing the gate open at start-up crashed the title during load (earlier experiment); forcing it only
  around the creation call (GateGuard in body_spawn) still returned status 5;
- both implementations (body_spawn.asi, and the Rust port) hit the same answer, so the arguments are not
  the difference.

Next thing worth trying: run the creation from the same context ghst-trainer uses (its hook of the title's
once-a-frame cheat input function, rame_hook), or check whether ghst-trainer itself can spawn a ped in
this scene - that would tell whether the gate can be answered in this build at all.
