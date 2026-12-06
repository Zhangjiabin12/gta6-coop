# tools

| 文件 | 作用 |
|---|---|
| `build-all.cmd` | 编译 `coop.asi`（Cargo）与 `CoopBody.asi`（MSVC，需要 ViceHook SDK 与 `ViceHook.lib`） |
| `deploy.cmd` | 把两个产物复制到游戏目录（`GAME_DIR` 可覆盖，默认 `D:\AAA\GTA6\_dl\larp`），并补齐 `CoopBody.model` |

`VICEHOOK_SDK` 可指向任意含 `sdk\inc` 的 ViceHook 检出（默认 `D:\AAA\GTA6\_src\vicehook`）。
构建脚本假定 `ViceHook.lib` 在 `<vicehook>\build_manual\`（我们自己手工编译时放那里）；若用 CMake 构建，改成 `build\Release`。
