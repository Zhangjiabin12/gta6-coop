# 引擎笔记：GTA VI（Xbox Series 1.0.2.1）里"造人"的实测记录

本文件只记**验证过的事实**，供 `body_spawn` 和联机 mod 使用。build = `1794606036`（1.0.2.1），
映像基址运行期随机（例如 `0x7FFBA7D40000`），下列 RVA 相对 `0x140000000`。

---

## 1. 创建通道

### 1.1 脚本包装函数（推荐）

| 项 | 值 |
|---|---|
| 程序哈希 | `0x48391B87` = `joaat("native")`（joaat 已验证：`joaat("native") == 0x48391B87`） |
| 创建 ped 的函数偏移 | `0x18247` |
| 创建 object 的函数偏移 | `0x1BE38`（未在本模块使用） |
| 参数个数 | 13 |

参数布局（与脚本里调用 native 的写法一致）：

```
a[0]  model          64 位模型键（例：Jason 0xFBF1DAE41545B75D，Lucia 0x6B13B6B43F959856）
a[1]  pos.xy         两个 float 打包成 64 位
a[2]  pos.z          float 位模式
a[3]  heading        float 位模式
a[4]  0
a[5]  0
a[6]  1              ← 出厂脚本里就是 1
a[7]  0
a[8]  0
a[9]  1              ← 同上
a[10] 0
a[11] 0
a[12] 0
```

> 注意：`a[10]` 与 `a[6]` 的位置来自 trainer 文档对出厂脚本 `lib_C3607FD5 func_06F906` 的对照。

### 1.2 返回值是"任务"，不是 ped

- 任务对象里：`task + 0x28` 起 16 字节 = 实体引用 `{lo, hi}`；
- 状态字：`((q[2] >> 16) & 0xFF)`，`3` = 运行中，`5` = 已完成；
- **已完成但没有引用 = 请求被引擎拒绝**（`creation refused at once`）。

### 1.3 任务必须 pin

`script_object_pin(task, &pin)`（ABI 1.7）。默认句柄表是**弱引用**，任务约 30ms 后即被回收，
请求随之消失；pin 之后才能等到 `+0x28` 出现引用。

---

## 2. 为什么会被拒

ScriptHook 核心日志：

```
gta6: ped creation owner check: TLS object 0000000D32AC78A0, instance id 2 -> 0000000D32AC2450,
      state 2, may-create rva 0x4810 -> 0
```

- `may-create` 是**当前脚本实例的虚函数**；对某些实例它直接是 `0x140004810: xor eax,eax; ret`（恒假）；
- 也就是说"能否拥有实体"由**这一 tick 跑的是哪段脚本**决定；
- 因此：**同一个请求在不同 tick 结果不同**，必须重试；强改那个函数（把入口 patch 成 `mov eax,1; ret`）会破坏其内部状态，**直接导致游戏退出**（实测）。

---

## 3. 让成功率变高的配置

| 文件 | 值 | 说明 |
|---|---|---|
| `shvi\thread_context.txt` | `tls` | 换用真实游戏线程的 TLS 脚本线程；`scope` 也试过，成功率明显低 |
| `shvi\script_heap.txt` | `2` | `script_function_call` 在 heap 2 下执行（heap 0 的池表里没有 `Task<T>` 类型） |

实测：`tls` + heap 2 下，40 次尝试中出现 15 次 `status 3`（成功）；单次命中也有。

---

## 4. 移动：任务而不是坐标

| 目的 | native | hash |
|---|---|---|
| 走向目标 | `TASK_GO_TO_COORD_ANY_MEANS` | `0x8705C177A43BB734` |
| 移动混合比（走/跑/冲刺） | `SET_PED_DESIRED_MOVE_BLEND_RATIO` | `0x8E96ED3AE167D537` |
| 最大混合比 | `SET_PED_MAX_MOVE_BLEND_RATIO` | `0xBD882D146BFE0D2D` |
| 期望朝向 | `SET_PED_DESIRED_HEADING` | `0xD557018F55A58131` |

- `TASK_GO_TO_COORD_ANY_MEANS` 参数：`(Ped, Vector3, float speed, Entity veh, BOOL keepMoving, Hash heading, float slide)` → 10 个单元；
- blend：`1.0` 走、`2.0` 跑、`3.0` 冲刺；
- **每帧写 `SET_ENTITY_COORDS` 会让模型滑行/瞬移**，看起来"没有腿"；
- 每 33ms 重发任务 + 目标点做 0.25s 速度预测，走起来连续、不顿。

---

## 5. 动作类 native（联机要用的那批）

全部 401 条见 `_src/re/ped_natives.txt`。常用：

| 类 | 例子 |
|---|---|
| 战斗 | `TASK_COMBAT_PED` 0xF8453B7B0E991B7B、`TASK_SHOOT_WITH_WEAPON` 0xD675188DF7556A17、`TASK_DRIVE_BY` 0xD88C5E8ED0750F17 |
| 载具 | `TASK_ENTER_VEHICLE` 0xB92F63573DF1AF55、`TASK_VEHICLE_DRIVE_TO_COORD` 0x9A6288581D5D55D0 |
| 交互 | `TASK_OPEN_VEHICLE_DOOR` 0x5B775F9D69A86E56、`TASK_CARRIABLE` 0x0CA3380A0F4B08A6 |
| 反应 | `TASK_REACT` 0x6DF1E48F3B3CD3CE、`TASK_COWER`、`TASK_DUCK` |

---

## 6. 玩家槽（"两个真玩家"的前提）

存在的证据（native 表）：

```
GET_PLAYER_PED(int)                 0x2DFE46C8D8A0DAA1
IS_PLAYER_PLAYING(int)              0x93551A734004CA67
SET_PLAYER_MODEL(int, Hash, BOOL)   0x895CEAF912BFC7FF
VI_GET_SECONDARY_PLAYER_PED()       0xDA47D31E9BE29968
NETWORK_IS_PLAYER_INDEX_VALID(int)  0xA1256E98DAA5A109
NETWORK_IS_PLAYER_ACTIVE(int)       0x968C1ECA47202CF2
NETWORK_IS_PLAYER_A_PARTICIPANT(int)0x4834287BC35A7093
```

网络实体/归属（34 条 `NETWORK_*`）：`NETWORK_GET_ENTITY_IS_NETWORKED`、
`NETWORK_HAS_CONTROL_OF_NETWORK_ID`、`NETWORK_REQUEST_CONTROL_OF_NETWORK_ID`、
`NETWORK_UNREGISTER_NETWORKED_ENTITY`、`_NETWORK_GET_PLAYER_OWNER_OF_NETWORK_ID`、
`NETWORK_SPAWN_CONFIG_SET_*`。

**没有** `NETWORK_SESSION_*`（会话层一条都没有）→ FiveM 那种"自建会话"走不通；
要做"两个真玩家"，只能激活**第二玩家槽**，否则只是"网络实体身体"。

---

## 7. 踩过的坑（按时间）

1. **每 300ms 覆盖任务** → 引擎成功创建 15 个 ped，调用方却一个引用都没拿到（屏幕上出现 10 个 Jason）。
2. **不 pin** → 任务 30ms 后被回收，`+0x28` 永远是 0。
3. **直接 patch 所有权函数** → 游戏立刻退出（该函数维护内部状态）。
4. **`PrepareBody` 里调了不存在的 native** → `invoker: native … faulted (bad arguments?)`，随后**黑屏**（渲染被破坏）。结论：身体不需要 mission-entity 标记也能被任务驱动。
5. **未流式加载的模型 + TLS 上下文** → 引擎在创建里去等流式加载，而线程被我们占着 → **卡死**。
6. **PowerShell 里改 C++ 源码**：缩进不匹配导致 `if (...) Probe();` 没插进去，匿名命名空间里的函数被编译器**整段丢弃**（DLL 里搜不到字符串）。改完一定验证产物字符串。

## 世界坐标 → 屏幕坐标（头顶名字用）

参考实现 `vicex-coop`（`src/gta6/GameActions.cpp` 的 `GameActions::Project`）用的是**常量哈希**，
不是名字查找：

```cpp
constexpr std::uint64_t kGetScreenCoordFromWorldCoord = 0x3374F13934AF2850;

alignas(16) std::uint64_t sx[2] = {}, sy[2] = {};
const std::uint64_t args[4] = {PackXy(x, y), FloatBits(z),
                               (std::uint64_t)sx, (std::uint64_t)sy};
std::uint64_t ok[4] = {};
Native(kGetScreenCoordFromWorldCoord, args, 4, ok);
if ((ok[0] & 0xFF) == 0) return false;          // 成功与否在返回值里
out[0] = AsFloat(sx[0]);                        // 低 32 位当 f32
out[1] = AsFloat(sy[0]);
```

我们先前用 `engine_hash("GET_SCREEN_COORD_FROM_WORLD_COORD")` 去查，查到的不是这个 native，
所以两个输出一直是 `-1.000 -1.000`，名字永远显示不出来（2026-12-07 第 78 轮实测确认）。
现在改成同一个常量哈希、同样的 4 参数、16 字节对齐的 `u64[2]` 输出槽，并用返回值低位判断成功。
