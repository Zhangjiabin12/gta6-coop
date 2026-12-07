<#
  verify-in-game.ps1 — 游戏已经进到世界之后，跑这一个脚本即可。

  它做四件事：
    1. 确认游戏在跑（不在跑就直接告诉你，不会瞎连）；
    2. 起一个假客机（coopbot）连本机 27120，顺带发聊天 + 通报 3 个 actor；
    3. 等 25 秒，让主机把身体造出来、名字贴上去、镜像建起来；
    4. 打包日志到 _dist，并在屏幕上给出每一项的判定提示。

  注意：这份日志里的 §5（头顶名字）只能你自己看屏幕确认，脚本只能证明"插件认为名字该显示"。
#>
param(
  [string]$GameDir  = "D:\AAA\GTA6\_dl\larp",
  [string]$Plugins  = "D:\AAA\GTA6\_dl\larp\bin\shvi\plugins",
  [string]$Addr     = "127.0.0.1:27120",
  [string]$Pass     = "changeme",
  [int]$WaitSeconds = 25
)

$ErrorActionPreference = "Stop"

Write-Host ""
Write-Host "=== 1. 游戏是否在跑 ===" -ForegroundColor Cyan
$game = Get-Process larp, game_scarlett_master -ErrorAction SilentlyContinue
if (-not $game) {
  Write-Host "  游戏没在运行。" -ForegroundColor Red
  Write-Host "  请先正常启动游戏（Play-Larp-2x.cmd，账户界面按 Shift），进到能走动的世界后再跑本脚本。"
  exit 1
}
$game | ForEach-Object { Write-Host ("  " + $_.ProcessName + " PID " + $_.Id + " 启动于 " + $_.StartTime) }

Write-Host ""
Write-Host "=== 2. 起假客机（聊天 + 3 个 actor）===" -ForegroundColor Cyan
$bot = Join-Path $Plugins "coopbot.exe"
if (-not (Test-Path $bot)) { Write-Host "  找不到 coopbot.exe：$bot" -ForegroundColor Red; exit 1 }
Get-Process coopbot -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
$clientLog = Join-Path $env:TEMP "coop-verify-client.txt"
$client = Start-Process $bot -ArgumentList $Addr, $Pass, "player1", "actors_many" -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden -RedirectStandardOutput $clientLog
Write-Host ("  coopbot PID " + $client.Id + " -> " + $Addr)

Write-Host ""
Write-Host ("=== 3. 等 " + $WaitSeconds + " 秒（看主机造人/贴名字/建镜像）===") -ForegroundColor Cyan
for ($i = $WaitSeconds; $i -gt 0; $i -= 5) {
  Write-Host ("  还剩 " + $i + " 秒…")
  Start-Sleep -Seconds 5
}
Stop-Process -Id $client.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 2

Write-Host ""
Write-Host "=== 4. 打包日志 ===" -ForegroundColor Cyan
& (Join-Path $PSScriptRoot "collect-logs.ps1") | Out-Host

Write-Host ""
Write-Host "=== 结果速览（自动判定，§5 名字要你自己看屏幕）===" -ForegroundColor Cyan
$bodyLog = Join-Path $GameDir "mods\CoopBody.log"
$shviLog = Join-Path $GameDir "bin\shvi\shvi.log"
$body = if (Test-Path $bodyLog) { Get-Content $bodyLog -Raw } else { "" }
$shvi = if (Test-Path $shviLog) { Get-Content $shviLog -Tail 800 | Out-String } else { "" }

function Line($name, $ok, $hint) {
  $mark = if ($ok) { "OK  " } else { "??  " }
  $colour = if ($ok) { "Green" } else { "Yellow" }
  Write-Host ("  " + $mark + $name.PadRight(22) + $hint) -ForegroundColor $colour
}
Line "§3 客机入局"      ($shvi -match "joined session")                    "日志应出现 joined session"
Line "§4 身体造出来"    ($body -match "created 0x")                        "CoopBody.log: created 0x…"
Line "§4 身体可见"      ($body -match "visible \+ passive")                "CoopBody.log: visible + passive"
Line "§6 收到位姿"      ($shvi -match "first pose")                        "日志应出现 first pose"
Line "§5 名字有目标"    ($shvi -match "body anchor|told CoopBody the join place")  "屏幕上看头顶有没有 player1"
Line "§8 actor 采集"    ($shvi -match "actor herd of 3|became actors")     "3 个 actor 的 herd 或采集日志"
Line "§8 镜像请求"      ($shvi -match "mirror 0x")                         "日志应出现 mirror 0x… requested"
Line "§8 镜像已创建"    ($body -match "mirror 0x.+created")                "CoopBody.log: mirror 0x… created"
Line "§7 断开清理"      ($body -match "body deleted|mirror\(s\) dropped")  "客机断开后应出现"

Write-Host ""
Write-Host "把 _dist 里最新的 coop-report-*.txt 发给对面，就能逐项定位。" -ForegroundColor Cyan
