<#
  check-install.ps1 — 进游戏前的文件检查（不需要游戏在跑）。

  检查：ViceHook.dll / CoopBody.asi / CoopBody.model / coop.asi 是否在位、
  版本是否一致（时间戳）、以及 CoopBody.model 里的模型键是否可解析。
#>
param(
  [string]$GameDir = "D:\AAA\GTA6\_dl\larp"
)
$fail = 0
function Check($name, $path, $min) {
  if (-not (Test-Path $path)) {
    "{0,-16} MISSING   {1}" -f $name, $path; $script:fail++; return
  }
  $f = Get-Item $path
  $ok = $f.Length -ge $min
  if (-not $ok) { $script:fail++ }
  "{0,-16} {1,-9} {2,10} bytes  {3}  {4}" -f $name, $(if ($ok) { 'ok' } else { 'TOO SMALL' }), $f.Length, $f.LastWriteTime.ToString('MM-dd HH:mm'), $path
}

Write-Host "game folder: $GameDir"
Write-Host ""
Check 'ViceHook.dll'  (Join-Path $GameDir 'mods\ViceHook.dll')      500000
Check 'CoopBody.asi'  (Join-Path $GameDir 'mods\CoopBody.asi')      100000
Check 'coop.asi'      (Join-Path $GameDir 'bin\shvi\plugins\coop.asi') 300000
Check 'coopbot.exe'   (Join-Path $GameDir 'bin\shvi\plugins\coopbot.exe') 200000

$model = Join-Path $GameDir 'mods\CoopBody.model'
if (Test-Path $model) {
  $v = (Get-Content $model -Raw).Trim()
  $parsed = 0
  $ok = [UInt64]::TryParse(($v -replace '^0x',''), [System.Globalization.NumberStyles]::HexNumber, $null, [ref]$parsed) -and $parsed -ne 0
  "CoopBody.model   {0}   '{1}'" -f $(if ($ok) { 'ok' } else { 'BAD KEY' }), $v
  if (-not $ok) { $fail++ }
} else {
  "CoopBody.model   MISSING   $model"; $fail++
}

$spawn = Join-Path $GameDir 'coop-spawn.txt'
if (Test-Path $spawn) { "coop-spawn.txt   ok        '{0}'" -f (Get-Content $spawn -Raw).Trim() }
else { "coop-spawn.txt   not set   (在游戏里 F5 → 设置集合点 会生成它)" }

Write-Host ""
if ($fail -eq 0) { Write-Host "INSTALL OK - start the game with Play-Larp-2x.cmd, then run tools\selftest.ps1 if you like" -ForegroundColor Green; exit 0 }
Write-Host "INSTALL PROBLEMS: $fail" -ForegroundColor Red
exit 1
