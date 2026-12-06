<#
  check-strings.ps1 — 构建后自检：确认 coop.dll 里真的包含关键功能的字符串。

  背景：2026-12-07 曾发生"用被回滚的源码重新构建并部署"，把 BODY 监听、KILL、
  标签锚点等功能悄悄退回，而日志表面上一切正常。这个脚本用来在部署前拦住它。

  用法：powershell -File tools\check-strings.ps1 <coop.dll 路径>
#>
param(
  [Parameter(Mandatory=$true)][string]$Path,
  [ValidateSet('plugin','body')][string]$Kind = 'plugin'
)
if (-not (Test-Path $Path)) { Write-Host "MISSING: $Path" -ForegroundColor Red; exit 1 }
$text = [System.Text.Encoding]::UTF8.GetString([System.IO.File]::ReadAllBytes($Path))
$need = if ($Kind -eq 'body') {
  @(
    'join place',
    'create requested',
    'model loaded, is_ped',
    'visible + passive',
    'body deleted (peer left)',
    'body is gone (the game removed it)',
    'mirror 0x',
    'mirror(s) dropped with the peer',
    'vanished; it will be requested again'
  )
} else {
  @(
    'the peer body reports its place',
    'listening for the body position',
    'asked CoopBody to delete',
    'asked CoopBody to rebuild',
    'told CoopBody the join place'
  )
}
$fail = 0
foreach ($s in $need) {
  $ok = $text.Contains($s)
  if (-not $ok) { $fail++ }
  "{0}  {1}" -f $(if ($ok) { 'ok    ' } else { 'MISSING' }), $s
}
if ($fail -eq 0) { Write-Host "STRINGS OK" -ForegroundColor Green; exit 0 }
Write-Host "STRINGS FAIL ($fail) - the build does not contain the co-op features" -ForegroundColor Red
exit 1
