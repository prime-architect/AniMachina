# Adds a Windows Firewall rule that allows inbound connections to
# the animachina listen port from the Tailscale CGNAT range
# (100.64.0.0/10) only. The app itself already binds only the
# tailnet address (or loopback); this rule is defense in depth so
# the port stays closed to every other network even if the bind
# configuration changes.
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\setup-firewall.ps1
#         ... -Port 18081
# The port defaults to the [server] port in
# %LOCALAPPDATA%\AniMachina\config.toml, or 18081 when unset.
# Run from an elevated PowerShell (the script re-launches itself
# elevated when needed). Idempotent: the rule is replaced.
param(
    [int]$Port = 0
)

$ErrorActionPreference = "Stop"

# Re-launch elevated when not already administrator.
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $args = @("-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    if ($Port -ne 0) { $args += @("-Port", "$Port") }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $args | Out-Null
    return
}

if ($Port -eq 0) {
    $Port = 18081
    $cfgPath = Join-Path $env:LOCALAPPDATA "AniMachina\config.toml"
    if (Test-Path $cfgPath) {
        $inServer = $false
        foreach ($line in Get-Content $cfgPath) {
            if ($line -match '^\s*\[([^\]]+)\]') { $inServer = ($Matches[1].Trim() -eq "server"); continue }
            if ($inServer -and $line -match '^\s*port\s*=\s*(\d+)') { $Port = [int]$Matches[1]; break }
        }
    }
}

$ruleName = "animachina (tailnet)"
Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue
New-NetFirewallRule -DisplayName $ruleName -Direction Inbound -Action Allow -Protocol TCP `
    -LocalPort $Port -RemoteAddress "100.64.0.0/10" -Profile Any -Enabled True | Out-Null

Write-Host "Firewall rule '$ruleName' created: inbound TCP $Port from 100.64.0.0/10 (Tailscale) only."
Write-Host "Note: this only opens the port to the tailnet. The app still requires its bearer token."
