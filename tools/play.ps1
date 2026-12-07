<#
  play.ps1 — 一键开游戏（可选自动连一个假客机）。

  用法：
    powershell -ExecutionPolicy Bypass -File play.ps1              # 只开游戏，等进世界就报告
    powershell -ExecutionPolicy Bypass -File play.ps1 -Peer 40     # 进世界后再挂 40 秒假客机
    powershell -ExecutionPolicy Bypass -File play.ps1 -Peer 40 -Actors

  -Actors 会让假客机同时通报 3 个测试 actor（需要 coop-mirror.txt = 1 才会在主机制造镜像）。
#>
param(
  [string]$GameDir = "D:\AAA\GTA6\_dl\larp",
  [int]$Peer = 0,
  [switch]$Actors,
  [string]$Pass = "changeme",
  [int]$Port = 27120
)
$ErrorActionPreference = "Stop"

$game = Get-Process larp -ErrorAction SilentlyContinue
if (-not $game) {
  Write-Host "启动游戏…" -ForegroundColor Cyan
  Start-Process -FilePath (Join-Path $GameDir "Play-Larp-2x.cmd") -WorkingDirectory $GameDir | Out-Null
} else {
  Write-Host ("游戏已在运行 (PID " + $game.Id + ")") -ForegroundColor Cyan
}

$log = Join-Path $GameDir "bin\shvi\shvi.log"
Write-Host "等待进入世界（最多 180 秒，账户界面记得按 Shift）…"
$deadline = (Get-Date).AddSeconds(180)
$ready = $false
while ((Get-Date) -lt $deadline) {
  if (Test-Path $log) {
    $tail = Get-Content $log -Tail 60 -ErrorAction SilentlyContinue
    if ($tail -match "coop: self ") { $ready = $true; break }
    if (Select-String -Path $log -Pattern "listening on 127\.0\.0\.1:$Port" -Quiet) { $ready = $true }
  }
  Start-Sleep -Seconds 3
  Write-Host "." -NoNewline
}
Write-Host ""

if (-not (Get-Process larp -ErrorAction SilentlyContinue)) { Write-Host "游戏没起来或已退出。" -ForegroundColor Red; exit 1 }
Write-Host "插件已装载：$ready" -ForegroundColor Green
$self = (Get-Content $log -Tail 80 | Select-String -Pattern "coop: self " | Select-Object -Last 1)
if ($self) { Write-Host ("  " + $self.Line.Trim()) }
$spawn = Get-Content (Join-Path $GameDir "coop-spawn.txt") -ErrorAction SilentlyContinue
if ($spawn) { Write-Host ("  集合点: " + $spawn) }
$mirror = Get-Content (Join-Path $GameDir "coop-mirror.txt") -ErrorAction SilentlyContinue
Write-Host ("  NPC 镜像: " + $(if ($mirror -and $mirror.Trim().StartsWith("1")) { "开" } else { "关（主机权威）" }))

if ($Peer -gt 0) {
  $bot = Join-Path $GameDir "bin\shvi\plugins\coopbot.exe"
  $action = if ($Actors) { "actors_many" } else { "walk" }
  Get-Process coopbot -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Write-Host ("接入假客机 ${Peer}s（action=" + $action + "）…") -ForegroundColor Cyan
  $c = Start-Process $bot -ArgumentList "127.0.0.1:$Port", $Pass, "player1", $action -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
  Start-Sleep -Seconds $Peer
  Stop-Process -Id $c.Id -Force -ErrorAction SilentlyContinue
  Write-Host "假客机已退出。" -ForegroundColor Cyan
}
Write-Host ""
Write-Host "最近日志：" -ForegroundColor Cyan
Get-Content $log -Tail 8 | ForEach-Object { Write-Host ("  " + $_) }