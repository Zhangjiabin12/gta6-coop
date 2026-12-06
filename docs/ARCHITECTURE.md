# 架构

## 三个进程内角色

| 角色 | 文件 | 运行位置 | 职责 |
|---|---|---|---|
| 会话插件 | `coop.asi`（Rust，shvi 插件） | shvi 的插件脚本回调 | TCP 会话、加密、位姿收发、聊天、踢人、集合点、F5 面板、名字标签 |
| 身体插件 | `CoopBody.asi`（C++，ViceHook 插件） | ViceHook 的脚本纤程 | 造/删对端身体、把身体放到集合点、按位姿驱动、上报身体坐标 |
| 宿主 | `ViceHook.dll` | 游戏进程 | 提供 `scriptRegister`/`nativeInit`/`nativeCall` 与脚本纤程 |

## 为什么造身体必须走 ViceHook

这个 build 里实体创建要经过"脚本任务"，而任务需要一个 **ped task type token**，token 只能从
"带脚本上下文的 TLS 槽里的 program" 查到。实测：

- 从 **shvi 插件回调**里调 `CREATE_PED`：`status=5`、`owner instance 0`（被拒）；
- 从 **ViceHook 脚本纤程**里用同一套调用（Kerosene 的路径）：`status=3`，实体在 `task+0x28`。

所以身体的创建、删除、驱动都放在 `CoopBody.asi`，会话插件只通过 UDP 下指令。

## 通信

- **客机 ↔ 主机**：TCP 27120，帧格式见 `PROTOCOL.md`。
- **coop.asi → CoopBody.asi**：UDP 127.0.0.1:27122，报文 `CREA` / `SPWN` / `POSE` / `KILL`。
- **CoopBody.asi → coop.asi**：UDP 127.0.0.1:27123，报文 `BODY`（身体真实坐标，供名字标签使用）。

## 身体驱动的频率

- 位姿每收到一包就更新（插件侧 35% 插值，见 §5.2）；
- CoopBody 对 4 m 内的目标**每 250 ms** 才下一次 `TASK_GO_TO_COORD_ANY_MEANS`
  （每帧重下会和 ped 自己的行走任务打架，表现为原地抽搐）；
- 超过 20 m 直接 `SET_ENTITY_COORDS` 瞬移，超过 100 m 的位姿整体忽略。

## 坐标规则

- 集合点（spawn）由主机在面板里设定，写入 `coop-spawn.txt`，加入时通过 `SPWN` 下发；
- 对端位姿与集合点相距 > 100 m 时视为无效（假客机常在世界原点），不驱动身体、也不用它做名字锚点；
- 身体的真实坐标优先（`BODY` 上报，3 秒内有效），其次集合点，最后才是对端位姿。

## 关键常量（ped 任务创建）

```
ped task type hash  0x50C400F33D4A0D55
CREATE_PED native   0x84FAC91ED5FE7B56
pin / unpin (rva)   0x381A110 / 0x205D410
实例 id / 线程       instance+0x348 / instance+0x388
引擎 TLS            gs:[0x58] → block[]，block+slot*8 → context，context+0x1478
当前脚本线程        TLS+0x1478
任务状态            *(task+0x10)&0xFF == 5 表示完成，错误码在 q[4]，实体在 q[5],q[6]
```
