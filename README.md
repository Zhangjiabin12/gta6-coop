# GTA VI Co-op (story mode, larp + ViceHook)

A co-op mod for GTA VI's story mode on PC (the Xbox Series 1.0.2.1 dump running under
`larp`). One player hosts, friends join over TCP; each connected player gets a body in
the host's world, with their name over their head.

This repository is the *source* of what we run: no game files, no binaries.

## What is in here

| Folder | What it is |
|---|---|
| `plugin-rust/` | `coop.asi` — the session (handshake, encrypted transport, poses, chat, kick, session spawn point) and the in-game panel (F5, Chinese/English). Built with Cargo. |
| `body-vicehook/` | `CoopBody.asi` — makes the peer's body. Runs on **ViceHook** (`scriptRegister` + `nativeInit`/`nativeCall`), the only host in which ped creation works in this build. |
| `legacy-shvi-spawn/` | The earlier attempt to create the body from an shvi plugin. Kept as a record: creation from an shvi plugin callback is refused by the game (see `docs`). |
| `docs/` | Engine notes gathered while building this. |

## How the pieces talk

```
client ──TCP 27120 (encrypted)── host  coop.asi
                                      │  UDP 127.0.0.1:27122
                                      ▼
                               CoopBody.asi (ViceHook)
                                      │  CREATE_PED + ped task token
                                      ▼
                                 the peer's body
```

UDP packets used by `coop.asi` -> `CoopBody.asi` (`127.0.0.1:27122`):

| Packet | Meaning |
|---|---|
| `CREA` (4 bytes) | make the peer's body |
| `SPWN` + `f32 x,y,z` (16 bytes) | where the body belongs (the session spawn) |
| `POSE` + `f32 x,y,z,heading` (20 bytes) | where the peer is now (far packets are ignored) |
| `KILL` (4 bytes) | the peer left: delete the body |

## Why the body is made on ViceHook

In this build the game refuses entity creation unless the call comes from a script
fiber that carries a ped *task type*. Kerosene's route (scan the engine TLS slots for
the program, look up the ped task token, call `CREATE_PED` with 14 cells, pin the task,
wait for status 5, read the entity at `task+0x28`) works — but only from a script fiber
registered with ViceHook. From an shvi plugin callback the same calls return
`status = 5` / `owner instance 0`.

## Install (Windows)

1. `larp` with GTA VI (Xbox Series) working.
2. ViceHook: `mods\ViceHook.dll` (build it from https://github.com/0x000NULL/vicehook, or
   use the Kerosene release zip).
3. `mods\CoopBody.asi` (from `body-vicehook/`), `mods\CoopBody.model` (hex ped key).
4. `bin\shvi\plugins\coop.asi` (from `plugin-rust/`).
5. Start the game, press **F5** for the co-op panel.

`CoopBody.model` holds the ped key to spawn. `0x32EDCFD0174003E8` is
`a_m_m_aa_bigshot_beachpop_mixed_high_00`. Story models (Jason / Lucia) cannot be
created a second time, so they are not usable here.

## Build

```powershell
# the session plugin
cargo build --release --manifest-path plugin-rust/Cargo.toml      # -> coop.dll, copy as coop.asi

# the body plugin (needs the ViceHook SDK headers and ViceHook.lib)
cl /LD /O2 /std:c++17 /EHsc /EHa /I <vicehook>\sdk\inc body-vicehook\coopbody.cpp `
   /Fe:CoopBody.asi /link <vicehook>\build\ViceHook.lib ws2_32.lib psapi.lib user32.lib
```

## Status

- session, encryption, poses, chat, kick, session spawn point, panel: working
- peer body appears at the session spawn point, visible, not hostile: working
- body follows the peer, name over the head, deletion when the peer leaves: in progress

## Licence

MIT for our code. ViceHook and the game are other people's work; nothing from the game
is included here.
