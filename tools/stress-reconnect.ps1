<#
  stress-reconnect.ps1 — 客机反复进出，检查主机是否稳定。

  做 i 次：客机连上 1.8 秒后被杀掉；主机必须每次都收下（不因"存档被占用"拒绝）、
  每次都能发现断线、每次都能清理身体；结束时不能有残留进程。

  通过标准：joins -eq rounds、refusals -eq 0、drops -eq rounds、cleanups -eq rounds、残留 0。
#>
param(
  [int]$Rounds = 8,
  [int]$Port = 27420,
  [string]$Plugins = "D:\AAA\GTA6\_dl\larp\bin\shvi\plugins",
  [string]$GameDir = "D:\AAA\GTA6\_dl\larp"
)
$bot = Join-Path $Plugins 'coopbot.exe'
if (-not (Test-Path $bot)) { Write-Host "coopbot.exe not found" -ForegroundColor Red; exit 1 }

Get-Process coopbot -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
$log = Join-Path $env:TEMP "coop-stress-$Port.txt"
Remove-Item $log -Force -ErrorAction SilentlyContinue

$hostProc = Start-Process $bot -ArgumentList 'host',"127.0.0.1:$Port",'probe' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden -RedirectStandardOutput $log
Start-Sleep -Seconds 2
for ($i = 1; $i -le $Rounds; $i++) {
  $c = Start-Process $bot -ArgumentList "127.0.0.1:$Port",'probe',"ci$i" -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
  Start-Sleep -Milliseconds 1800
  Stop-Process -Id $c.Id -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 900
}
Stop-Process -Id $hostProc.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

$text = Get-Content $log -Raw
$joins    = ([regex]::Matches($text, 'joined session')).Count
$refusals = ([regex]::Matches($text, 'refused')).Count
$drops    = ([regex]::Matches($text, 'link dropped')).Count
$cleanups = ([regex]::Matches($text, "delete the peer's body")).Count
$leftover = (Get-Process coopbot -ErrorAction SilentlyContinue | Measure-Object).Count

Write-Host ""
Write-Host "check      expected   found  result"
Write-Host "---------  ---------  -----  ------"
function Row($name, $want, $got) {
  $ok = ($want -eq $got)
  "{0,-9}  {1,-9}  {2,-5}  {3}" -f $name, $want, $got, $(if ($ok) { 'PASS' } else { 'FAIL' })
  if (-not $ok) { $script:fail++ }
}
$fail = 0
Row 'joins'     $Rounds  $joins
Row 'refusals'  0        $refusals
Row 'drops'     $Rounds  $drops
Row 'cleanups'  $Rounds  $cleanups
Row 'leftover'  0        $leftover

Write-Host ""
if ($fail -eq 0) { Write-Host "STRESS PASS - $Rounds reconnects, nothing leaked" -ForegroundColor Green; exit 0 }
Write-Host "STRESS FAIL ($fail) - see $log" -ForegroundColor Red
exit 1
