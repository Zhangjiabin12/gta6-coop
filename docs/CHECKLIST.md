# 实机验收清单（打印/照着做）

> 目标：一次进游戏，把 §3–§8 全部验完，并且留下日志证据。
> 全程只需要一个游戏实例 + 假客机（`coopbot`）。要真人测试就看第 6 节。

---

## 0. 进游戏前（30 秒）

- [ ] 游戏**已关闭**（部署要覆盖 `coop.asi`）
- [ ] 跑一次自检，确认部署完整：

```powershell
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\check-install.ps1
```

期望：`INSTALL OK`。

- [ ] 记住当前集合点（脚本会用这个位置当"家"）：

```
D:\AAA\GTA6\_dl\larp\coop-spawn.txt     内容形如  -2352.71 -5522.37 7.02 0
```

---

## 1. 启动游戏（1 分钟）

- [ ] 双击 `D:\AAA\GTA6\_dl\larp\Play-Larp-2x.cmd`
  - **正常窗口启动**，不要最小化（最小化启动会在 D3D12 设备创建阶段崩在 `nvwgf2umx.dll`）
- [ ] 账户界面按 **Shift**
- [ ] 进到能自由走动的世界，等 10 秒让脚本线程稳定

---

## 2. 面板（先验最容易的一条）

- [ ] 按 **F5**：面板应**立刻**出现（不是等一秒才出来）
- [ ] 看到十行：模式 / 语言 / 传送到队友 / 拉队友过来 / 角色 / 踢人 / 重建身体 / 设置集合点 / 队友 / 关闭
- [ ] 按 **1** 切语言：中文 ↔ English 立即切换，且下次打开记得住
- [ ] 按 **7**（设置集合点）：面板上显示的坐标应该变成你**现在站的位置**
- [ ] 走两步再按 **7**：坐标要跟着更新（这条以前出过 bug）
- [ ] 按 **9** 关闭面板，画面恢复

> 判失败就记录：面板没出 / 坐标不变 / 语言不切。

---

## 3. 一键验收（自动，25 秒）

游戏在世界里之后，跑：

```powershell
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\verify-in-game.ps1
```

它起 `coopbot` 当客机（口令 `changeme`，同时发聊天、通报 3 个 NPC），等 25 秒后打印结果并打包日志到
`D:\AAA\GTA6\_dist\coop-report-*.txt`。

对照屏幕与输出：

| 项 | 期望 | 你的确认 |
|---|---|---|
| §3 客机入局 | 输出 `§3 客机入局 OK`（日志 `joined session`） | ☐ |
| §4 身体造出来 | `§4 身体造出来 OK`（`created 0x…`） | ☐ |
| §4 身体可见 | 屏幕上**真的出现一个人**，站在集合点附近 | ☐ |
| §5 头顶名字 | 那个人头顶有 `player1` 字样，跟着他移动 | ☐ |
| §6 跟随 | 那个人**走着**追你（不是贴脸瞬移） | ☐ |
| §8 镜像 | 场景里多出 3 个同款模型的 NPC（跟客机位置走） | ☐ |
| §7 断开清理 | 脚本结束后约 2 秒，人消失、多出来的 NPC 也消失 | ☐ |

---

## 4. 手动再验一遍关键项（可选，但推荐）

- [ ] 面板按 **7** 设一个新集合点（走远一点）
- [ ] 再跑一次 `verify-in-game.ps1`：新身体应出现在**新的集合点**，而不是老地方
- [ ] 面板按 **6**（重建身体）：旧身体消失 → 新身体在集合点重新出现
- [ ] 面板按 **3**（拉队友过来）：身体应走到你身边

---

## 5. 取证据（30 秒）

- [ ] 把 `D:\AAA\GTA6\_dist\coop-report-*.txt` 发给对面
- [ ] 如果某项失败，**同时**说明：屏幕上看到了什么 + 那一刻面板上显示什么

---

## 6. 如果要真人对真人（两个游戏实例）

1. 第一台：正常进世界，F5 面板确认模式是"主机"；
2. 第二台：把 `coop-pass.txt` 里的口令写成一样，模式改成"客机"，地址填第一台的 IP:27120；
3. 两边都进世界后，客机应出现在主机身边（或集合点），主机屏幕出现客体、头顶 `player1`。

> 当前默认口令是 `changeme`（环境变量 `COOP_PASS` 可改，端口 `COOP_PORT`）。

---

## 附：失败时最常用的三条命令

```powershell
# 1) 部署是否完整
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\check-install.ps1

# 2) 二进制里功能还在不在
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\check-strings.ps1 -Path D:\AAA\GTA6\_dl\larp\bin\shvi\plugins\coop.asi
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\check-strings.ps1 -Kind body -Path D:\AAA\GTA6\_dl\larp\mods\CoopBody.asi

# 3) 日志打包
powershell -ExecutionPolicy Bypass -File D:\AAA\GTA6\_src\gta6-coop\tools\collect-logs.ps1
```