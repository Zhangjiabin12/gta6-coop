# GTA VI Co-op（故事模式 / larp + ViceHook）

GTA VI 故事模式的联机 mod（PC，Xbox Series 1.0.2.1 dump，用 `larp` 启动）。
一人做主机，朋友通过 TCP 连进来；每个连上的玩家在主机世界里有一个身体，头顶显示名字。

本仓库只放**源码与文档**，不含任何游戏文件或二进制。

## 目录

```
src/
  coop-plugin/          coop.asi —— 会话（握手/加密/位姿/聊天/踢人/集合点）+ F5 面板（中/英）
  coopbody/             CoopBody.asi —— 造对端身体（运行在 ViceHook 上）
docs/
  TEST-PLAN.md          明天照着测的清单（每一项都有判定方法与日志行）
  ARCHITECTURE.md       组件、数据流、为什么身体必须由 ViceHook 造
  PROTOCOL.md           TCP 帧格式 + UDP 报文（CREA/SPWN/POSE/KILL/BODY）
  INGAME-PANEL.md       F5 面板的键位与布局
  PRESENT-ABI.md        present 回调相关 ABI 笔记
  HISTORY-HANDOVER.md   开发过程记录（走过的弯路，供以后查）
  engine-notes/         引擎逆向笔记
tools/
  build-all.cmd         编两个插件
  deploy.cmd            复制到游戏目录
```

## 组件与数据流

```
客机 ──TCP 27120（加密）──> coop.asi（主机）
                                │ UDP 127.0.0.1:27122
                                ▼
                          CoopBody.asi（ViceHook 脚本纤程）
                                │ CREATE_PED + ped task token
                                ▼
                            对方身体 ──BODY 坐标──> coop.asi（27123，名字标签用）
```

## 安装（Windows）

1. `larp` 能正常跑 GTA VI（Xbox Series）。
2. `mods\ViceHook.dll`（从 https://github.com/0x000NULL/vicehook 自行编译，或取 Kerosene 发行包）。
3. `mods\CoopBody.asi` + `mods\CoopBody.model`（十六进制模型键）。
4. `bin\shvi\plugins\coop.asi`。
5. 进游戏按 **F5** 打开联机面板。

`CoopBody.model` 是要生成的 ped 键，默认 `0x32EDCFD0174003E8`
（`a_m_m_aa_bigshot_beachpop_mixed_high_00`）。剧情主角模型（Jason/Lucia）不允许第二份，不能用于这里。

## 构建

```powershell
# 会话插件
cargo build --release --manifest-path src/coop-plugin/Cargo.toml   # coop.dll -> coop.asi

# 身体插件（需要 ViceHook SDK 头文件与 ViceHook.lib）
cl /LD /O2 /std:c++17 /EHsc /EHa /I <vicehook>/sdk/inc src/coopbody/coopbody.cpp `
   /Fe:CoopBody.asi /link <vicehook>/build/ViceHook.lib ws2_32.lib psapi.lib user32.lib
```

## 状态

| 项 | 状态 |
|---|---|
| 会话/加密/位姿/聊天/踢人/集合点/面板 | 已实现 |
| 客机加入 → 身体出现在集合点（可见、不攻击） | 已实机验证 |
| 名字标签跟随身体（BODY 上报） | 已实现，待验收 |
| 客机离开 → 删除身体（KILL） | 已实现，待验收 |
| 身体跟随客机移动 | 已实现（远距忽略），需真实客机验收 |

## 许可

我们自己的代码：MIT。ViceHook、Kerosene、游戏本身均为他人作品，本仓库不包含游戏内容。
