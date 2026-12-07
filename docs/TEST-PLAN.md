# 测试清单（明天照着做）

每一节都有：怎么操作 → 看哪里 → 通过标准。所有日志都是纯文本，`Get-Content <文件> -Tail 30` 即可。

## 0. 前置检查（10 秒，脚本）

```powershell
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\check-install.ps1
```

输出示例：

```
ViceHook.dll     ok            907776 bytes  12-07 04:02
CoopBody.asi     ok            158720 bytes  12-07 05:25
coop.asi         ok            424448 bytes  12-07 05:22
coopbot.exe      ok            372224 bytes  12-07 05:22
CoopBody.model   ok   '0x32EDCFD0174003E8'
coop-spawn.txt   ok   '-2352.71 -5522.37 7.02 0'

INSTALL OK - start the game with Play-Larp-2x.cmd, then run tools\selftest.ps1 if you like
```

任何一项 `MISSING` / `TOO SMALL` / `BAD KEY` 都先修它，再往下走。

## 0.1 手工核对（可选）

```powershell
# 文件是否就位
Get-ChildItem D:\AAA\GTA6\_dl\larp\mods -Filter '*.asi' | Select Name,Length,LastWriteTime
Get-ChildItem D:\AAA\GTA6\_dl\larp\bin\shvi\plugins -Filter 'coop.asi' | Select Length,LastWriteTime
```

| 应存在 | 说明 |
|---|---|
| `mods\ViceHook.dll` | ViceHook 宿主（必需，没有它 CoopBody 不加载） |
| `mods\CoopBody.asi` | 造身体 |
| `mods\CoopBody.model` | 一行十六进制模型键，例如 `0x32EDCFD0174003E8` |
| `bin\shvi\plugins\coop.asi` | 联机插件 |

启动用 `Play-Larp-2x.cmd`。

---

## 0.4 单元测试（不需要游戏，1 秒）

```powershell
cargo test --release --manifest-path D:\AAA\GTA6\_src\coop-rs\Cargo.toml
```

九项，覆盖协议、会话与标签定位最容易出错的地方：

```
test frame_tests::a_split_frame_is_read_whole           ... ok   一个帧分两片到达也能完整读出
test frame_tests::an_empty_socket_returns_would_block   ... ok   没有数据时立刻返回，不卡住发送
test frame_tests::sealed_frames_round_trip              ... ok   加密帧往返一致，nonce 计数器推进
test frame_tests::the_frame_type_is_authenticated       ... ok   帧类型是 AAD，改一个字节就解不开
test frame_tests::spawn_text_is_parsed                  ... ok   coop-spawn.txt 的解析规则
test frame_tests::an_actor_round_trips                  ... ok   Actor 编解码一致（曾经差 4 字节）
test frame_tests::a_taken_save_is_refused               ... ok   同存档被占用 → 拒绝；同名重连不算冲突
test frame_tests::a_released_save_is_free_again         ... ok   离开后释放 → 下一个人能进
test frame_tests::the_name_follows_the_body             ... ok   名字锚点顺序：身体(3 s 内) → 集合点 → 对端位姿
```

## 0.5 协议自测（不需要游戏，10 秒）

> **游戏必须关掉**：CoopBody 运行时占用 UDP 27122，自测抓不到包。当前版本会直接提示并退出（exit 2）。

一条命令跑完，脚本在 `tools\selftest.ps1`：

```powershell
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\selftest.ps1
```

它会让假客机一次通报 **3 个 actor**（能暴露编解码错位的问题），在 27122 上抓报文、从 larp 目录启动假主机（读得到 `coop-spawn.txt`，所以会发 SPWN）、
启动假客机绕集合点走 6 秒再关掉（触发 KILL），最后打一张表：

```
packet  expected          found  result
CREA    len=4    >=2      6      PASS
SPWN    len=16   >=1      3      PASS
POSE    len=20   >=10     87     PASS
KILL    len=4    >=1      3      PASS

session   expected                result
world     world keys from the peer PASS
actors    herd of 3 announced      PASS
chat      message delivered      PASS
kick      peer told to leave     PASS

mirror    expected                result
ACRE      3 mirrors requested    PASS

SELFTEST PASS - the plugin and CoopBody speak the same protocol
```

前四项是"插件 → CoopBody 的指令"，后四项是会话层（世界键、镜像 NPC、聊天、踢人）（世界键交换、镜像 NPC 通告）。
**九项全 PASS 才进游戏**；任何一项 FAIL 说明底层还没通，先修它再谈画面。

可调参数：`-Port 27195`（假主机端口）、`-Plugins <plugins 目录>`、`-GameDir <larp 目录>`。

---

## 1. 插件是否加载

**看**：`mods\CoopBody.log` 与 `bin\shvi\shvi.log` 的开头几行。

通过标准：

```
CoopBody.log:  CoopBody up (ViceHook host), model 0x…
CoopBody.log:  listening on UDP 27122 (CREA / SPWN)
shvi.log:      coop: listening for the body position on 127.0.0.1:27123
shvi.log:      coop: listening on 127.0.0.1:27120 (session 'GTA6')
```

失败时：
- `CoopBody.log` 不存在 → `mods\ViceHook.dll` 缺失或 larp 没加载它。
- `shvi.log` 无 coop 行 → `plugins\coop.asi` 没加载（检查文件名/是否被 `.off`）。

---

## 2. F5 面板

**操作**：进世界后按 F5。

通过标准：
- 右上角出现面板，10 行：联机模式 / 界面语言 / 传送到队友 / 把队友拉过来 / 角色 / 踢出队友 / 重建对方身体 / 设置集合点 / 队友 / 关闭；
- ↑↓ 选择、Enter 确认、L 切语言、M 开关联机、F5/Esc 关闭；
- 面板打开时游戏收不到这些按键（`shvi.log` 有 `GetAsyncKeyState import rewrite`），关闭后按键正常。

---

## 2.5 面板每一行的作用（逐条自检）

| 行 | 按 Enter 后应发生 | 判定 |
|---|---|---|
| 联机模式 | 开/关切换 | 日志 `mode off` / `mode on` |
| 界面语言 | 中/英切换 | 面板文字立刻变，日志 `ui language -> English` |
| 传送到队友 | 你被挪到对端位姿 | `coop: the player was moved to the peer` |
| 把队友拉过来 | 身体被搬到脚下（同时通知客机过来） | `coop: asked CoopBody to bring the body to us` + `body: brought to the player at …` |
| 角色 | 主机/客机切换 | 日志 `coop: role -> client/host` |
| 踢出队友 | 断开该客机 | `coop: kicked …` / 客机侧 `kicked by the host` |
| 重建对方身体 | 删掉旧身体再造一个 | `coop: asked CoopBody to rebuild the peer's body (KILL + CREA)`，随后 `CoopBody.log` 出现 `body deleted` + `created 0x…` |
| 设置集合点 | 写入 `coop-spawn.txt` | `coop: session spawn set to …` |
| 队友 | 只读 | `coop: the peer row is read-only` |
| 关闭 | 关面板 | 面板消失，游戏按键恢复 |


---

## 3. 设置集合点

**操作**：站到想让队友出现的位置 → F5 → 选中「设置集合点」→ Enter。

通过标准：
- 面板该行显示你的坐标（例如 `-2033 -5677 3`）；
- `shvi.log` 出现 `coop: session spawn set to …`；
- 目录下生成/更新 `coop-spawn.txt`（内容 `x y z heading`）。

---

## 4. 客机加入 → 身体出现（核心）

**操作**：

```powershell
& "D:\AAA\GTA6\_dl\larp\bin\shvi\plugins\coopbot.exe" 127.0.0.1:27120 changeme player1
```

通过标准（`mods\CoopBody.log`）：

```
join place -2033.8 -5679.1 3.1
create requested
model loaded, is_ped 1
program 0x… token 43802 (tls slot N)
created 0x…:0x…
after create: at -2033.8 -5679.1 4.0 visible 1
visible + passive
```

并且画面里**集合点站着一个人**（不攻击你）。

失败对照：

| 日志 | 含义 | 处理 |
|---|---|---|
| `model did not load` | 模型键不被这个 build 接受 | 换 `CoopBody.model`（用 Kerosene 的 `peds.txt` 里 Ambient 类名字算键） |
| `no script program on any TLS slot` | 不在脚本纤程里 | 确认 `ViceHook.dll` 在位、CoopBody 由它加载 |
| `this program has no ped task type` | 扫到的 program 不对 | 需要继续对齐 Kerosene 的 slot 选择 |
| `game refused the create (err N)` | 引擎拒绝 | 记录 N，对照 Kerosene `finish()` 的错误分支 |

---

## 5. 头顶名字

**看**：画面（`player1` 是否贴在身体头顶）+ `shvi.log`。

通过标准：

```
shvi.log: coop: the peer body reports its place: -2033.8 -5679.1 4.0 (the name label uses it)
shvi.log: coop: name label at 0.5xx 0.5yy over the body at -2033.8 -5679.1 4.0
```

判定：名字应随身体位置变化而移动，不飘在原点。

触发条件（这是关键，别用错日志判断）：名字只在 **CoopBody 上报过身体坐标** 后才会画出来。
所以如果看不到名字，先确认 §5 的这两行是否存在；没有它们说明身体坐标没传到插件，
和"标签画错了"是两回事。客机离开时 `LABEL_ON` 会被清零，名字随身体一起消失。

---

## 6. 身体跟随

假客机现在**默认围绕集合点走动**（半径 4 m 的圆），所以不需要第二台电脑：

```powershell
& "D:\AAA\GTA6\_dl\larp\bin\shvi\plugins\coopbot.exe" 127.0.0.1:27120 changeme player1
```

启动时会打印 `walking around the session spawn in …coop-spawn.txt: x y z`，说明它读到了你设的集合点。

也可以手动指定中心（第 5–7 个参数）：`coopbot.exe 127.0.0.1:27120 changeme player1 walk X Y Z`。

通过标准：身体在 **400 m 内** 会走过去，**400 m 外**会瞬移（`TASK_GO_TO_COORD_ANY_MEANS` / `SET_ENTITY_COORDS`）。

---

## 7. 客机离开 → 身体消失

**操作**：关掉 `coopbot`。

通过标准：

```
shvi.log:      coop: asked CoopBody to delete the peer's body
CoopBody.log:  body deleted (peer left)
```

画面里人消失。

---

## 8. 回归检查（别把已通过的弄坏）

| 项 | 判定 |
|---|---|
| 没有客机时世界里**没有**多余的人 | 进游戏站 10 秒，`CoopBody.log` 无 `create requested` |
| F5 秒开 | 按键到面板出现 ≤ 1 帧（日志 `panel painted N ms after F5`） |
| 面板在游戏外不可见 | Alt+Tab 到桌面，面板不应停留在桌面 |
| 关闭联机（M）后不刷人 | `CoopBody.log` 不再出现 `create requested` |

---

## 8. 实体同步（镜像 NPC）

**操作**：主机进游戏，客机连上（`coopbot` 或真实客户端均可）。

通过标准（`shvi.log`）：

```
coop: N ped(s) within 150 m became actors (§8.1)     ← 客机侧采集到附近 ped
coop: actor herd of N entity(ies) received            ← 主机侧收到人偶表
coop: mirror 0x… requested at x y                       ← 主机向 CoopBody 要镜像
```

`CoopBody.log`：

```
mirror 0x… created at x y z
```

判定：主机世界里应该出现与客机附近**数量相当**的 ped（都用 `CoopBody.model` 指定的模型），
客机走远后它们会被 `ADEL` 删掉；**客机断开时全部镜像一起消失**：

```
CoopBody.log: body deleted (peer left)
CoopBody.log: N mirror(s) dropped with the peer
```

限制：镜像模型统一用 `CoopBody.model`（没有类别→模型表），所以外观不对；数量上限 24。

## 附：测完把日志打包

```powershell
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\collect-logs.ps1
```

生成 `_dist\coop-report-<时间>.txt`，含：部署文件与时间戳、`CoopBody.log` 尾部、
`shvi.log` 里的 coop 行、`ViceHook.log`、`play.log` 的加载结果。把它发出来即可定位问题。

## 附：常用命令

```powershell
# 实时看身体插件日志
Get-Content D:\AAA\GTA6\_dl\larp\mods\CoopBody.log -Tail 30 -Wait

# 实时看联机插件日志
Get-Content D:\AAA\GTA6\_dl\larp\bin\shvi\shvi.log -Tail 40 -Wait

# 热重载 ViceHook 插件（游戏内按 Insert 等效）
# 注意：重载后 UDP 端口可能需要重启游戏才干净

# 编译 + 部署
D:\AAA\GTA6\_src\gta6-coop\tools\build-all.cmd
D:\AAA\GTA6\_src\gta6-coop\tools\deploy.cmd
```
