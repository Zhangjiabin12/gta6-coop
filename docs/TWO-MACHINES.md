# 两台机器真人联机（含 Windows 防火墙）

目标：主机开游戏 → 客机开游戏并连到主机 IP → 两边互相看到对方身体 + 头顶名字 + （可选）时间同步。

## 一、主机侧

1. 正常启动游戏（`Play-Larp-2x.cmd`，或 `tools\play.ps1`），账户界面按 Shift，进到世界；
2. 确认插件在监听：

```
shvi.log: coop: listening on 127.0.0.1:27120 (session 'GTA6')
```

> 注意：默认 `COOP_HOST=127.0.0.1` **只接受本机连接**。要让另一台机器连进来，
> 把启动脚本里的 `set "COOP_HOST=127.0.0.1"` 改成 `set "COOP_HOST=0.0.0.0"`（或直接删掉这一行，
> 插件默认仍是 127.0.0.1，所以必须显式改成 0.0.0.0）。

3. 查本机局域网 IP：

```powershell
Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' } | Select-Object IPAddress, InterfaceAlias
```

4. 放行端口（管理员 PowerShell）：

```powershell
New-NetFirewallRule -DisplayName "GTA6 coop 27120" -Direction Inbound -Protocol TCP -LocalPort 27120 -Action Allow
```

（仓库里也提供了 `tools\allow-firewall.ps1`，它会检查是否已存在、是否需要管理员。）

## 二、客机侧

1. 用**客机启动脚本** `Play-Larp-2x-client.cmd`（角色 `client`、名字 `player1`）；
2. 把主机 IP 写进 `coop-client.txt`：

```
D:\AAA\GTA6\_dl\larp\coop-client.txt      内容： 192.168.1.20:27120
```

3. 两边口令必须一致：环境变量 `COOP_PASS`（默认 `changeme`）。
4. 客机进世界后会自动每 2 秒尝试一次连接（主机没开也没关系，开着就会连上）。

## 三、连上之后应该看到

| 位置 | 现象 | 日志 |
|---|---|---|
| 双方 | 对方身体出现在集合点/身边 | `coop: 'player1' joined session`、`created 0x…` |
| 双方 | 头顶名字（不同玩家不同颜色） | `coop: label shown screen …` |
| 客机 | 游戏时间跟随主机 | `coop: our clock HH:MM pushed to the peer (§6)`（主机侧）/ `they follow the host's clock`（客机侧） |
| 主机 | 客机退出后身体 1~2 秒消失 | `body deleted (peer left)` |

## 四、排障对照表

| 现象 | 先看 | 处理 |
|---|---|---|
| 客机日志 `cannot reach …` | 主机 `COOP_HOST` 是否 0.0.0.0；防火墙是否放行 27120 | 改启动脚本 + 放行端口 |
| 连上但立刻断开 | 两边 `COOP_PASS` 是否一致 | 统一口令 |
| 有身体但没名字 | 客机是否发出 BODY 包 | 看 `the peer body reports its place` |
| 没身体 | CoopBody 是否加载 | `ViceHook.log: plugin CoopBody.asi loaded` |
| 两边都能动但互相看不见 | 是否在同一个集合点 | 面板第 7 行设集合点后重连 |

## 五、同一台机器开两个实例（自测用）

1. 复制一份游戏目录（或至少复制存档目录），避免存档冲突；
2. 一个用 `Play-Larp-2x.cmd`（host），一个用 `Play-Larp-2x-client.cmd`（client，`COOP_HOST=127.0.0.1`）；
3. 两个实例会争用 UDP 27122/27123（CoopBody 与插件通信端口）——**目前不支持同机双实例**，
   要同机测试请用 `coopbot`（无画面，但能验证除画面外的全部逻辑）。
