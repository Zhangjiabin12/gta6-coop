<#
  selftest.ps1 — 不需要游戏的联机自测。

  它做三件事：
    1. 在 27122 上抓 CoopBody 的输入报文；
    2. 从 larp 目录启动假主机（能读到 coop-spawn.txt，所以会发 SPWN）；
    3. 启动假客机绕集合点走动 6 秒后关闭（触发 KILL）。

  通过标准：CREA >= 2、SPWN >= 1、POSE >= 10、KILL >= 1。
  用法：powershell -ExecutionPolicy Bypass -File tools\selftest.ps1 [-Port 27195]
#>
param(
  [int]$Port = 27195,
  [string]$Plugins = "D:\AAA\GTA6\_dl\larp\bin\shvi\plugins",
  [string]$GameDir = "D:\AAA\GTA6\_dl\larp"
)

# the mirror path is what this test checks; it is off by default in the game folder
$mirrorFile = Join-Path $GameDir "coop-mirror.txt"
$mirrorWas = if (Test-Path $mirrorFile) { (Get-Content $mirrorFile -Raw).Trim() } else { $null }
Set-Content $mirrorFile "1" -Encoding ascii

# the UDP capture needs port 27122, which CoopBody owns while the game runs
$game = Get-Process larp, game_scarlett_master -ErrorAction SilentlyContinue
if ($game) {
  Write-Host "the game must be closed: CoopBody holds UDP 27122 while it runs." -ForegroundColor Red
  Write-Host ("  close it (or run this before play.ps1) and try again; game PID " + $game.Id)
  exit 2
}

$bot = Join-Path $Plugins 'coopbot.exe'
if (-not (Test-Path $bot)) { Write-Host "coopbot.exe not found at $bot" -ForegroundColor Red; exit 1 }

$cap = Join-Path $env:TEMP "coop-selftest.txt"
Remove-Item $cap -Force -ErrorAction SilentlyContinue

$listener = Start-Job -ScriptBlock {
  param($out)
  $u = New-Object System.Net.Sockets.UdpClient 27122
  $end = (Get-Date).AddSeconds(40)
  while ((Get-Date) -lt $end) {
    try {
      $ep = New-Object System.Net.IPEndPoint([System.Net.IPAddress]::Any, 0)
      $d = $u.Receive([ref]$ep)
      $tag = [System.Text.Encoding]::ASCII.GetString($d, 0, 4)
      Add-Content $out ("{0} len={1} tag={2}" -f (Get-Date -Format 'HH:mm:ss.fff'), $d.Length, $tag)
    } catch { Start-Sleep -Milliseconds 50 }
  }
  $u.Close()
} -ArgumentList $cap

Start-Sleep -Seconds 1
$hostProc = Start-Process $bot -ArgumentList 'host',"127.0.0.1:$Port",'probe' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 2
$client = Start-Process $bot -ArgumentList "127.0.0.1:$Port",'probe','tester','walk' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 6
Stop-Process -Id $client.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 3
Stop-Process -Id $hostProc.Id -Force -ErrorAction SilentlyContinue
Wait-Job $listener -Timeout 50 | Out-Null
Remove-Job $listener -Force -ErrorAction SilentlyContinue

$rows = @()
if (Test-Path $cap) {
  $rows = Get-Content $cap | ForEach-Object {
    if ($_ -match 'len=(\d+) tag=(\S*)') { [pscustomobject]@{ tag = $matches[2]; len = [int]$matches[1] } }
  }
}

$expect = @{ CREA = @{ min = 2; len = 4 }; SPWN = @{ min = 1; len = 16 }; POSE = @{ min = 10; len = 24 }; KILL = @{ min = 1; len = 4 } }
$fail = 0
Write-Host ""
Write-Host "packet  expected          found  result"
Write-Host "------  ----------------  -----  ------"
foreach ($k in 'CREA', 'SPWN', 'POSE', 'KILL') {
  $n = ($rows | Where-Object { $_.tag -eq $k }).Count
  $lenOk = (($rows | Where-Object { $_.tag -eq $k } | Select-Object -First 1).len -eq $expect[$k].len)
  $ok = ($n -ge $expect[$k].min) -and $lenOk
  if (-not $ok) { $fail++ }
  "{0,-7} len={1,-4} >={2,-4}   {3,-5}  {4}" -f $k, $expect[$k].len, $expect[$k].min, $n, $(if ($ok) { 'PASS' } else { 'FAIL' })
}

# --- kick phase: the host asks the peer to leave, the peer must report it -------------------
$kickLog = Join-Path $env:TEMP "coop-selftest-kick-host.txt"
$kickCli = Join-Path $env:TEMP "coop-selftest-kick-client.txt"
Remove-Item $kickLog,$kickCli -Force -ErrorAction SilentlyContinue
$h3 = Start-Process $bot -ArgumentList 'host',"127.0.0.1:$Port",'probe','kick' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden -RedirectStandardOutput $kickLog
Start-Sleep -Seconds 2
$kc = Start-Process $bot -ArgumentList "127.0.0.1:$Port",'probe','victim' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden -RedirectStandardOutput $kickCli
Start-Sleep -Seconds 7
Stop-Process -Id $kc.Id -Force -ErrorAction SilentlyContinue
Stop-Process -Id $h3.Id -Force -ErrorAction SilentlyContinue

$kickText = if (Test-Path $kickLog) { Get-Content $kickLog -Raw } else { "" }
$kickCliText = if (Test-Path $kickCli) { Get-Content $kickCli -Raw } else { "" }
$kickOk = ($kickText -match 'the peer was kicked') -and ($kickCliText -match 'kicked by the host')

# --- session features: world keys and actor mirroring (separate runs, one action each) ---
$hostLog = Join-Path $env:TEMP "coop-selftest-host.txt"
Remove-Item $hostLog -Force -ErrorAction SilentlyContinue
$h2 = Start-Process $bot -ArgumentList 'host',"127.0.0.1:$Port",'probe' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden -RedirectStandardOutput $hostLog
Start-Sleep -Seconds 2
$c1 = Start-Process $bot -ArgumentList "127.0.0.1:$Port",'probe','world1','world' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 6
Stop-Process -Id $c1.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500
# chat client: the host must print the line it receives
$c1b = Start-Process $bot -ArgumentList "127.0.0.1:$Port",'probe','chatty','chat' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 6
Stop-Process -Id $c1b.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

$c2 = Start-Process $bot -ArgumentList "127.0.0.1:$Port",'probe','actor1','actors_many' -WorkingDirectory $GameDir -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 6
Stop-Process -Id $c2.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
Stop-Process -Id $h2.Id -Force -ErrorAction SilentlyContinue

$hostText = if (Test-Path $hostLog) { Get-Content $hostLog -Raw } else { "" }
$worldOk = $hostText -match 'world keys: \d+ entrie'
$actorOk = $hostText -match 'actor herd of 3 entit'
$chatOk = $hostText -match '\[chat\] hello from the bot'
Write-Host ""
Write-Host "session   expected                result"
Write-Host "--------  ----------------------  ------"
"{0,-9} {1,-22} {2}" -f 'world', 'world keys from the peer', $(if ($worldOk) { 'PASS' } else { 'FAIL' })
"{0,-9} {1,-22} {2}" -f 'actors', 'mirrored actor announced', $(if ($actorOk) { 'PASS' } else { 'FAIL' })
"{0,-9} {1,-22} {2}" -f 'chat', 'message delivered', $(if ($chatOk) { 'PASS' } else { 'FAIL' })
"{0,-9} {1,-22} {2}" -f 'kick', 'peer told to leave', $(if ($kickOk) { 'PASS' } else { 'FAIL' })
if (-not $worldOk) { $fail++ }
if (-not $actorOk) { $fail++ }
if (-not $chatOk) { $fail++ }
if (-not $kickOk) { $fail++ }

# --- mirror packets (§8.3): the host must ask CoopBody for a body for each heard actor ------
# --- mirror (§8.3): the host must ask CoopBody for a body for each actor it hears -----------
# The request is visible in the host's own log; the packets themselves are covered by the manual
# checks in TEST-PLAN (ACRE len=20, then AMOV len=20 four times a second).
$acreOk = ([regex]::Matches($hostText, 'mirror 0x[0-9A-F]+ requested')).Count -ge 3
# the test actors must sit near the session spawn, or the host could never see them
$nearOk = ([regex]::Matches($hostText, 'mirror 0x[0-9A-F]+ requested at -2\d\d\d\.')).Count -ge 1
Write-Host ""
Write-Host "mirror    expected                result"
Write-Host "--------  ----------------------  ------"
"{0,-9} {1,-22} {2}" -f 'ACRE', '3 mirrors requested', $(if ($acreOk) { 'PASS' } else { 'FAIL' })
"{0,-9} {1,-22} {2}" -f 'near', 'mirror is near the spawn', $(if ($nearOk) { 'PASS' } else { 'FAIL' })
if (-not $acreOk) { $fail++ }
if (-not $nearOk) { $fail++ }

Write-Host ""
if ($null -eq $mirrorWas) { Remove-Item $mirrorFile -Force -ErrorAction SilentlyContinue }
else { Set-Content $mirrorFile $mirrorWas -Encoding ascii }

if ($fail -eq 0) { Write-Host "SELFTEST PASS - the plugin and CoopBody speak the same protocol" -ForegroundColor Green; exit 0 }
Write-Host "SELFTEST FAIL ($fail item(s)) - see $cap" -ForegroundColor Red
exit 1
