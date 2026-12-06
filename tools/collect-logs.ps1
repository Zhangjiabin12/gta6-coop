<#
  collect-logs.ps1 — 把排查所需的日志一次打包成一个文本文件。

  用途：测试完（或出问题时）跑这个，然后把生成的报告发给对面看。
  不需要游戏在运行；文件写到 _dist\coop-report-<时间>.txt。
#>
param(
  [string]$GameDir = "D:\AAA\GTA6\_dl\larp",
  [string]$OutDir  = "D:\AAA\GTA6\_dist",
  [int]$Tail = 60
)
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$out = Join-Path $OutDir "coop-report-$stamp.txt"

function Section($title) { Add-Content $out ""; Add-Content $out ("=== " + $title + " ===") }
function TailOf($path, $n) {
  if (Test-Path $path) { Get-Content $path -Tail $n | Add-Content $out }
  else { Add-Content $out "(missing: $path)" }
}

Add-Content $out ("GTA VI co-op report  " + (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'))
Add-Content $out ("game folder: $GameDir")

Section "deployed files"
foreach ($p in @(
  (Join-Path $GameDir 'mods\ViceHook.dll'),
  (Join-Path $GameDir 'mods\CoopBody.asi'),
  (Join-Path $GameDir 'mods\CoopBody.model'),
  (Join-Path $GameDir 'bin\shvi\plugins\coop.asi'),
  (Join-Path $GameDir 'bin\shvi\plugins\coopbot.exe'),
  (Join-Path $GameDir 'coop-spawn.txt'))) {
  if (Test-Path $p) { $i = Get-Item $p; Add-Content $out ("{0,-18} {1,10} bytes  {2}" -f $i.Name, $i.Length, $i.LastWriteTime) }
  else { Add-Content $out ("MISSING            $p") }
}

Section "CoopBody.log (tail $Tail)"
TailOf (Join-Path $GameDir 'mods\CoopBody.log') $Tail

Section "shvi.log — co-op lines (tail $Tail)"
$shvi = Join-Path $GameDir 'bin\shvi\shvi.log'
if (Test-Path $shvi) { Get-Content $shvi -Tail 400 | Where-Object { $_ -match 'coop|CoopBody' } | Select-Object -Last $Tail | Add-Content $out }
else { Add-Content $out "(missing: $shvi)" }

Section "ViceHook.log (tail 20)"
TailOf (Join-Path $GameDir 'mods\ViceHook.log') 20

Section "play.log — mod loading (tail 20)"
$play = Join-Path $GameDir 'logs\play.log'
if (Test-Path $play) { Get-Content $play -Tail 300 | Where-Object { $_ -match 'mod loaded|failed to load|Kerosene|CoopBody|ViceHook' } | Select-Object -Last 20 | Add-Content $out }
else { Add-Content $out "(missing: $play)" }

Write-Host "report written: $out"
Write-Host ""
Get-Content $out | Select-Object -Last 12
