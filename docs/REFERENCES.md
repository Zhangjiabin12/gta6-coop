# 参考实现：世界同步到底怎么做的（源码/二进制取证）

两个参考都读过，结论一致：**主机权威 + 按半径同步区域**，玩家身体是"ghost/copy"，不是把两个世界拼在一起。

## 1. BigCheeseThe3st/rdr2-coop（C#，有源码）

**权威选择** `src/Net/Authority.cs`：

> Which game runs the area around a player. Every game runs its own player's surroundings unless
> another player is close: then one game runs the shared area (**the host's if the host is there**,
> so missions work; else the lowest player id) and the others show copies of its NPCs.

- `JoinRadius = 200f`，`LeaveRadius = 300f`（滞回，避免边界抖动）
- `AwayMs = 20000`（暂停/加载中不参与）

**主机世界** `src/Net/WorldShare.cs`（0.9.0-beta.9，`[Gameplay] HostWorld`）：

> a guest plays in the host's story (chapter, camp, finished missions, world state) while keeping
> their own player (cash, honor, horse, clothes, items), with no Load Game. The story lives in
> **nine blocks of save globals (Global_40..36307, 36268 slots)** … the host streams what changes.
> Protocol: `want` → `full <part> <sha16> <base64>` → `diff` → `sums <crc32 per 1024 slots>` → `reswap`

即：**保存档全局变量**（36k 槽）一次性传，之后发增量，每 1024 槽 CRC 校验。

**其它网络模块**（`src/Net/`）：`Doors`（门）、`Trains`（火车 puppet）、`Law`（通缉）、`Explosions`、
`MissionMap`、`SaveGuard`（客机不让存盘，避免写坏存档）。

## 2. RDR2_Together（StoryCoop.asi，无源码，字符串取证）

```
WorldState  WorldFlags  WorldDatagram  DoorSync  Sync.TrainPuppets  Sync.MaxPuppets
WorldReset  host world reset, epoch %u
local world reset: %u owned entities dropped, remote copies will be re-created
the host is somewhere your world cannot load
Guest mode is disabled: saves could not be protected
```

同样是：主机世界 + epoch 版本号 + 客机只显示副本 + 客机禁止存盘。

## 3. LeonidaMenu v0.6 的 ViceOnline（PS5，GTA VI 本体！）

菜单项（`CHANGELOG.txt`）：

> Session options: **Host the world**, **Sync area (peds + traffic)**, **Shared world up to (m)**,
> Friendly fire, Teleport … this is a test version for exploring the world with a friend

二进制里的关键字符串（`LeonidaLoader_v0.6.elf`）：

```
online: roster v%u: %d members, host m%u epoch %u
world host / host session / host replicates
popctl: host picks %d peds %d vehicles (candidates %d, gone %d)     ← 主机挑要复制哪些人/车
mpw: local time / weather request dropped (synced from host)         ← 时间天气跟主机
: too slow, the bulk channel (Sync area) is not carried              ← 区域同步有独立"批量通道"
mp: ghost made %x, model %x                                          ← 玩家用 ghost 表示
mpr: peer bulk session %x role %d
gone on the host
```

**这就是我们要对齐的模型**（GTA VI 上已被验证可行）：

1. 主机**选**周围哪些 ped/载具要复制（`popctl`），不是全量；
2. 时间、天气跟主机（`mpw`）；
3. 玩家用 ghost（我们叫 body）表示；
4. 有 roster + epoch（版本号），世界重置时 `epoch` 递增，客机据此重建副本。

## 我们现在的进度对照

| 能力 | 参考 | 我们 |
|---|---|---|
| 玩家 ghost/body | 有 | ✅ 有（`CoopBody` 造人 + 名字 + 跟随） |
| 主机权威 | 有 | ✅ 已定（`coop-mirror.txt=0` 时不做镜像） |
| 按半径同步 NPC | 有（200/300 m 滞回） | ⚠️ 代码有，默认关闭；半径固定 150 m，缺滞回 |
| 时间/天气跟主机 | 有 | ❌ 未做（native 探测已加，等日志确认可用性） |
| epoch / 世界重置 | 有 | ❌ 未做 |
| 存档保护（客机不存） | 有 | ⚠️ 只做了"记录不覆盖" |
| 门/载具/任务标记同步 | 有 | ❌ 未做（`WORLD_*` 通道已就绪） |

## 4. FiveM（GTA V 的联机框架，只作架构参考）

官网要点（fivem.net，抓到的事实）：

- 仅支持 **GTA V Legacy / Enhanced（PC）**，主机平台明确不支持；
- 「Sync quality: FiveM uses **Rockstar Games' network code** with improvements」——它的同步质量来自**复用
  R* 自己的网络代码**，不是自研协议；
- 有 **OneSync**：面向高玩家人数的实体同步（按玩家裁剪 + 实体归属/迁移）；
- 服务端脚本（Lua / JS / C#）、资源流式下发、state bags。

**对我们有用的四条设计**（代码用不上，GTA VI 不归它管）：

1. **服务端/主机是权威**，客户端只负责表现；
2. **每个实体同一时刻只有一个 owner**，换 owner 就是"迁移"，避免两头同时模拟；
3. **每个玩家按半径裁剪**（culling），远处不同步；
4. **state bags**：世界级键值（时间、天气、门、任务阶段）由权威方写，其他人订阅。

我们已有的对应物：

| FiveM | 我们 |
|---|---|
| 服务端权威 | 主机权威（`coop-mirror.txt=0` 时不做镜像） |
| 客户端表现（ghost） | `CoopBody` 的 body |
| 裁剪半径 | `collect_nearby_actors` 的 150 m（待加 200/300 滞回） |
| state bags | `WORLD_PART` / `WORLD_SET` 通道（每 5 s 可推一次） |
| 实体 owner 迁移 | ❌ 未做（开启镜像后需要） |

## 5. joeplenty/menyoo-dx12（同一套运行环境里的 DX12 覆盖 + P2P 联机）

仓库：https://github.com/joeplenty/menyoo-dx12

### 与我们的环境同构

> `mods\` Folder Mode: 把 `dxgi.dll` 改名成 **`MenyooDX12.dll`** 放进 runner 的 `mods\` 目录即可；
> 换名加载时它自己 hook DXGI，还支持"游戏已经开着再注入"的 late-attach。

我们同样是 `mods\` + DX12 runner（larp）。它证明了**在本作里用 DX12 直接画 UI 可行**（4K HUD、
多矩形 dirty region 上传、HDR），我们现在用的是分层窗口。

### 联机设计（可直接照抄）

| 项 | 他们的做法 |
|---|---|
| 端口 | UDP **7788** 游戏数据、UDP **27016** 局域网发现、UDP **27019** 中继 |
| 加入方式 | **6 位房间码**（`K7M-9P2`）+ 中继；或直连 IP；或局域网自动发现；支持 IPv6 |
| 中继 | `menyoo-relay.exe --bind 0.0.0.0:27019`，每端点限速 `1200 pps`、`60 s` 超时；公开/私有房间列表 |
| 端口映射 | **只有主机需要**（Playit.gg 隧道或 VPS 中继均可） |
| 同机自测 | `Loopback Test Peer ([::1] IPv6)` |

### 网络与表现（我们正在抖的那块）

> RTT（`RLY_PING`/`RLY_PONG`）、自适应抖动缓冲 **55–260 ms**、**Cubic Hermite 样条插值**、
> 阻尼外推 **≤180 ms**、弹簧收敛 **≤12 m**；远端角色 12 m 内用原生走/跑动画；周期性物理/portal
> 刷新避免"隐形队友"；座位 warp + 停车保持避免穿模；**250 m 流式气泡**；60 Hz 下每个远端更新都有
> live-pool 守卫。

→ 我们已把"固定 35%/包"换成**临界阻尼弹簧**（`PoseSpring`，带单测）；下一步是抖动缓冲与样条。

### 他们同步什么（对照我们的缺口）

| 已同步 | 未同步 |
|---|---|
| 玩家位置/姿态（站蹲趴）/瞄准/布娃娃/外观服装 | 街上的车流与随机行人（除非打开 Proximity Sync） |
| 载具（转向、灯、警笛、门、涂装、改装、多座位） | 可破坏道具、室内门、**本地天气粒子** |
| PvP 伤害、通缉等级、**主机任务目标**、共享任务敌人伤害 | 客户端自动触发过场 |
| 聊天、队友指南针、比赛、共享 Spooner 地图 | 内置语音 |

→ 他们**没有同步天气**，所以我们把天气降级为"可选"。
→ "主机任务目标 + 通缉等级 + 共享任务敌人伤害"正是我们 §6 要接的内容。
