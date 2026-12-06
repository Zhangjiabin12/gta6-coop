# 设计对照表（COOP_DESIGN.md §1–§14 ↔ 代码）

"实现"一列的判定都来自代码检索与实机日志，不是凭印象。

| 设计章节 | 要求 | 实现位置 | 状态 |
|---|---|---|---|
| §1 进程与文件布局 | 插件放 shvi\plugins，数据放 mods | `coop.asi`、`CoopBody.asi`、`coop-spawn.txt`、`CoopBody.model` | ✅ |
| §2.1 传输 | 单条 TCP（默认 27120） | `net_thread` / `run_session` | ✅ |
| §2.2 帧 | `u32 len ‖ u16 type ‖ payload` | `write_frame` / `read_frame` | ✅ |
| §2.3 加密 | X25519 → BLAKE2b-384 → ChaCha20-Poly1305 | `handshake` 段 | ✅ 实机与自测均通过 |
| §3 握手与会话 | HELLO/CHALLENGE/AUTH/ADMIT/REFUSE | 同上 | ✅（含 save 冲突拒绝、重连复用槽位）|
| §4 消息表 | POSE/LIFE/IN_VEHICLE/WEAPON/CHAT/TP/BRING/KICK/WORLD/ACTOR | `msg::*` | ✅ |
| §5.1 ghost 游戏线程侧 | 每帧把 ghost 放到对端位姿 | `CoopBody.asi`（POSE → 20 m 内走路 / 外瞬移） | ✅ |
| §5.2 插值 | 位姿平滑 | `SMOOTH_POSE`，每包向目标靠 35% | ✅（本轮补上）|
| §5.3 ghost 生命周期 | 加入即建、离开即毁、被删可重建 | `CREA` / `KILL` / `DOES_ENTITY_EXIST` 检测 + 面板重建 | ✅ |
| §6.1 键表 | `coop-keys.txt` | `load_world_keys` | ✅ |
| §6.2 分发 | 加入时下发、变更广播 | `WORLD_PART` / `WORLD_SET` | ✅（自测验证主机收到 2 条）|
| §7.1 目录隔离 | 各自存档互不写入 | `save_part` 只记录不覆盖 | ✅ |
| §7.2 冲突检测 | 同名/同存档拒绝 | `save_conflict` + 离开释放 | ✅（本轮修复释放缺陷）|
| §7.3 还原点 | 断开后回到自己的位置 | `restore.txt` + `RESTORE_AT` | ✅ |
| §8.1 类表 | `coop-classes.txt` | `Actor { id, class, name_hash, pos, rot, owner, epoch }` 结构 + 协议帧 | ⚠️ **协议已实现；游戏侧采集未实现**：`ACTORS` 目前只被测试用的 `coopbot` 填充，插件里从未调用 `world_get_all`（该 FFI 已声明但未使用）。见下方"§8 的真实状态" |
| §8.2 id 与归属 | id 稳定、归属明确 | `ACTOR_OFFER / ACTOR_TAKEN / ACTOR_RELEASE` + `owner`；主机按 `mirror_sync()` 维护镜像（`ACRE` / `AMOV` / `ADEL` → CoopBody） | ✅ 镜像已实现（需实机验收） |
| §8.3 兴趣与批量 | 150 m 内才同步、按批发送 | `ACTOR_HERD`（4 Hz，每帧最多 200 条） | ⚠️ 部分：批发送已做；**距离过滤明确推迟**——当前单对端、镜像数量小，全量更简单可靠。多人化前必须补，实现点：`ACTORS` 克隆后按与 `SMOOTH_POSE` 的距离过滤 |
| §9 UI 与操作 | F5 面板、键位接管 | `ui.rs` + `iat.rs` | ✅（10 行、中英切换、游戏外不可见）|
| §10 失败处理 | 断线、重连、踢人、卡死 | `reconnecting peer: slot … reused`、`KICK`、`no traffic for 10 s; closing the link (§2.1)`、`read_exact_retry`（半个帧不会撕裂会话） | ✅ 断线/重连/踢人/静默超时都有；实机只验证过前两项 |
| §11 里程碑 | 见设计 | — | 代码侧完成，实机验收见 `STATUS.md` |
| §12 测试计划 | 见设计 | `docs/TEST-PLAN.md`（§0–§8） | ✅ 文档 + 三个自动脚本 |
| §13 风险 | 见设计 | `STATUS.md` 风险项 | ✅ 记录在案 |
| §14 与参考实现的关系 | 借鉴 rdr2-coop / Kerosene | `docs/ARCHITECTURE.md`：身体必须由 ViceHook 造 | ✅ |

## 两处明确的偏差

1. **§8.3 兴趣半径未实现**：目前单对端、actor 数量小，全量发送更简单可靠。多人化前必须补。
2. **§10 心跳超时踢人未实现**：TCP 断开会立刻发现，但"连上却卡死"的对端只能靠用户手动踢。

## 验收现状

- 已实机验证：造身体（04:33 日志：`created 0x…`、`visible + passive`）
- 自动验证：协议四报文、世界键、actor herd（`tools/selftest.ps1`）
- 待实机：名字、跟随、离开删除、面板逐行


## §8 的真实状态（2026-12-07 第 55 轮核实，第 56 轮补上采集）

用检索确认，不是推测：

```
ACTORS 的写入点：只有 lib.rs:2045，位于 coopbot 的 "actors"/"actors_far" 测试动作里
world_get_all：在 ShviApi 里声明了（lib.rs:57），但插件从未调用
```

所以"实体同步"当前是**协议完整、数据来源为空**：

1. **采集**（客户端把附近 NPC 变成 `Actor`）——**已实现**（第 56 轮）：脚本回调每秒调一次
   `world_get_all(0 /*peds*/, buf, 48)`，用 `GET_ENTITY_COORDS` 过滤 150 m、排除玩家，
   `id = ((lo ^ hi) as u32 | 1)`，最多 32 个写入 `ACTORS`；只有集合变化时才写，日志
   `coop: N ped(s) within 150 m became actors (§8.1)`。
2. **镜像**（主机按收到的 `ACTOR_HERD` 在本地造对应实体）——**已实现**（第 57 轮）：
   `CoopBody.asi` 现在有一张 24 槽的镜像表 + 待建队列（每 tick 最多建一个，避免阻塞收包），
   新增三个报文：`ACRE`（4+id+xyz）/ `AMOV`（同）/ `ADEL`（4+id）；
   插件侧 `mirror_sync()` 按收到的人偶表发这三条，人偶消失即 `ADEL`；`MIRROR_IDS` 在客机离开时清空
   （否则重连后会对不存在的镜像发 `AMOV`，导致新镜像永远建不出来——第 61 轮修掉）。
   实机验收要点见 `TEST-PLAN.md` 新增的 §8。

在这两步之前，`ACTOR_*` 帧只用于验收协议连通性（自测里的 `actors` PASS 指的就是这一点）。

## 结论

单对端联机（§1–§7、§9）已具备；§8 是将来多人/世界同步的基础，**目前是骨架**，文档如实标注，避免被当成已完成。
