# 协议

## TCP（客机 ↔ 主机，27120）

帧：`u32 len | u16 type | payload`，握手完成后 payload 加密。

加密（设计 §2）：

1. 双方各生成临时 X25519 密钥对，交换公钥；
2. `K = X25519(自己的私钥, 对方公钥)`；
3. `key = BLAKE2b-384(K, "COOP1 c2s" ‖ transcript)` 取前 32 字节，`nonce = 后 8 字节`；
4. 之后所有帧用 ChaCha20-Poly1305，AAD = 帧类型。

消息类型（部分）：

| 值 | 名称 | 方向 | 说明 |
|---|---|---|---|
| 0x0100 | HELLO | c→s | 名字、公钥、密码证明 |
| 0x0101 | CHALLENGE | s→c | 挑战 |
| 0x0102 | AUTH | c→s | 证明响应 |
| 0x0110 | ADMIT | s→c | 接纳（保存名、槽位） |
| 0x0111 | REFUSE | s→c | 拒绝原因 |
| 0x0200 | POSE | 双向 | x,y,z,heading |
| 0x0201 | LIFE | 双向 | 血量/状态 |
| 0x0202 | IN_VEHICLE | 双向 | 载具/座位 |
| 0x0203 | WEAPON | 双向 | 武器/弹药/瞄准 |
| 0x0300 | CHAT | 双向 | 文本 |
| 0x0400 | TP_TO_PEER | s→c | 主机让客机传送到自己（宿主已实现自动发送） |
| 0x0401 | BRING_PEER | s→c | 主机把客机拉过来 |
| 0x0402 | KICK | s→c | 踢出 |
| 0x0500 | WORLD_PART / ACTOR_* | 双向 | 世界键与镜像 NPC（设计 §8） |

## UDP（本地，同一台机器内）

### coop.asi → CoopBody.asi（127.0.0.1:27122）

| 报文 | 长度 | 内容 |
|---|---|---|
| `CREA` | 4 | 造对端身体 |
| `SPWN` | 16 | `SPWN` + `f32 x,y,z`：身体应该出现的位置 |
| `POSE` | 20 | `POSE` + `f32 x,y,z,heading`：对端当前位置（>100 m 会被忽略） |
| `KILL` | 4 | 对端离开，删除身体 |

### CoopBody.asi → coop.asi（127.0.0.1:27123）

| 报文 | 长度 | 内容 |
|---|---|---|
| `BODY` | 16 | `BODY` + `f32 x,y,z`：身体真实坐标（每 10 帧一次），名字标签用它 |
