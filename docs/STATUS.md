# 当前状态与证据

最后更新：2026-12-07 05:30 左右（本轮）

## 结论

代码侧已完成；**游戏内还有四项未验收**（需要实机，见下）。

## 已用证据确认的

| 项 | 方法 | 证据 |
|---|---|---|
| 会话握手 / 加密 / 位姿 / 存档隔离 | 假主机 + 假客机（无游戏） | `'tester' joined session 'GTA6'`、`link up`、`save_part`、`first pose` |
| 插件 → CoopBody 的四种指令 | UDP 抓包（27122） | `CREA len=4 x6`、`SPWN len=16 x3`、`POSE len=20 x83`、`KILL len=4 x3` |
| 世界键交换（§6） | 假客机发 `world` | 主机日志 `world keys: 2 entrie(s), 2 known` |
| 镜像 NPC 通告（§8） | 假客机发 `actors` | 主机日志 `actor herd of 1 entity(ies) received` |
| 客机离开释放存档占用 | 连续两个客机接入同一主机 | 第二个不再被 `save in use` 拒绝 |
| 造身体（Kerosene 路径） | 实机（2026-12-07 04:33） | `player_story…` 模型加载 `is_ped 1`、`program 0x1E11800000 token 43802`、`created 0x…`、`after create: at -2352.7 -5522.4 8.0 visible 1`、`visible + passive` |
| 假客机远方位姿被忽略 | 同上 | `pose 4 1 ignored: far from the join place` |

## 未验收（需实机）

| 项 | 判定方式 |
|---|---|
| §4 客机加入 → 集合点出人 | `CoopBody.log`：`created 0x…` + `after create … visible 1`，画面有人 |
| §5 头顶名字 | `shvi.log`：`the peer body reports its place` + `name label at … over the body at <同坐标>` |
| §6 跟随 | 假客机绕集合点走，身体跟着移动 |
| §7 离开删除 | `asked CoopBody to delete` + `body deleted (peer left)`，名字同时消失 |
| §2.5 面板 10 行 | TEST-PLAN 里的表，逐行对日志 |

## 已知风险

1. 本轮之后 `coop.asi` 做过多次改动（存档释放、重建身体、标签触发条件），**没有实机复验**；
   `CoopBody.asi` 只加了"实体被游戏收走"的检测，创建路径未改。
2. 标签只在 CoopBody 上报过坐标后才会画；若看不到名字，先确认上报日志。
3. 假客机的位姿在集合点周围 4 m 绕圈，若想测"远距离瞬移"，给它显式坐标即可。

## 防回归闸门（2026-12-07 第 47-48 轮加入）

| 脚本 | 作用 |
|---|---|
| `tools/check-strings.ps1 -Path <coop.dll>` | 检查插件二进制是否含 BODY 上报 / 监听 / KILL / 重建 / 集合点下发 |
| `tools/check-strings.ps1 -Kind body -Path <CoopBody.asi>` | 检查造人插件是否含 集合点 / 创建 / 模型加载 / 可见保活 / 删除 / 实体消失检测 |
| `tools/build-all.cmd` | 编译后自动跑上面两检查，任何一条缺失 → 构建失败 |
| `tools/deploy.cmd` | 部署前再跑一次，缺失 → 不复制 |

刚才两处校验都是 `STRINGS OK`（源码产物与部署中的文件都通过）。

## 发布仓库可以独立构建（2026-12-07 第 74 轮实测）

在 `D:\AAA\GTA6\_src\gta6-coop` 目录下直接跑：

```powershell
tools\build-all.cmd
```

结果：cargo 编译 → 插件字符串闸门 PASS → MSVC 编译 CoopBody → 造人插件字符串闸门 PASS →
`Built: src\coop-plugin\target\release\coop.dll, src\coopbody\CoopBody.asi`。

产物大小与已部署文件一致（`coop.dll` 430,080 B、`CoopBody.asi` 162,304 B）。
哈希不同属正常：Rust/MSVC 会写入构建标识与时间戳，内容等价以大小为判据。

结论：**明天只要 clone 这个仓库 + 跑 build-all.cmd + deploy.cmd 就能复现**，不依赖本机的 `_src\coop-rs`。

## 复验命令

```powershell
powershell -ExecutionPolicy Bypass -File tools\check-install.ps1
powershell -ExecutionPolicy Bypass -File tools\selftest.ps1
# 然后 Play-Larp-2x.cmd → F5 → 设置集合点 → coopbot.exe
```

## 全量自动检查（2026-12-07 第 75 轮，游戏未启动状态下）

```
tools\check-install.ps1        → INSTALL OK（六个文件在位，coop-spawn.txt = -2352.71 -5522.37 7.02 0）
tools\check-strings.ps1        → 插件 5 项 STRINGS OK
tools\check-strings.ps1 -Kind body → 造人插件 9 项 STRINGS OK
tools\selftest.ps1             → SELFTEST PASS（九项，含 3 个 actor 的 herd 与 3 次 ACRE）
tools\stress-reconnect.ps1     → STRESS PASS（5 轮进出，0 拒绝、0 残留）
cargo test                      → 9 passed
tools\deploy.cmd               → 部署成功（coop.asi 430,080 B、CoopBody.asi 162,304 B）
```

部署时间：coop.asi 07:27:29、CoopBody.asi 07:27:31。

## 只剩实机验收

四项都不能离线判定，且**游戏必须由人正常前台启动**（我试过最小化自动起，D3D12 设备创建阶段在
nvwgf2umx.dll 崩溃，与插件无关；见第 65 轮记录）：

| 项 | 判定依据 |
|---|---|
| §4 出人 | CoopBody.log: created 0x… / visible 1 / visible + passive |
| §5 名字 | 屏幕上身体头顶出现队友名 |
| §6 跟随 | 客机移动，主机的身体跟着走（不瞬移） |
| §7 删除 | 客机断开后身体消失，日志 body deleted / N mirror(s) dropped |
| §8 镜像 | 主机侧出现 CoopBody.model 模型的人偶，客机走远后被删 |

一条命令取证：

```powershell
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\collect-logs.ps1
```
