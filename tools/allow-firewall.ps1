<#
  allow-firewall.ps1 - 放行 TCP 27120（联机端口），需要管理员。

  用法：右键 PowerShell「以管理员身份运行」，然后
    powershell -ExecutionPolicy Bypass -File allow-firewall.ps1
#>
param([int]$Port = 27120, [string]$Name = "GTA6 coop")

$admin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
  Write-Host "需要管理员权限：右键 PowerShell → 以管理员身份运行，再执行本脚本。" -ForegroundColor Red
  exit 1
}
$existing = Get-NetFirewallRule -DisplayName "$Name $Port" -ErrorAction SilentlyContinue
if ($existing) {
  Write-Host "规则已存在：$Name $Port" -ForegroundColor Green
  exit 0
}
New-NetFirewallRule -DisplayName "$Name $Port" -Direction Inbound -Protocol TCP -LocalPort $Port -Action Allow | Out-Null
Write-Host "已放行入站 TCP $Port" -ForegroundColor Green
