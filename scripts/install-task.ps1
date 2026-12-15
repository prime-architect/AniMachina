# Registers the AniMachina logon task: animachina starts (tray-resident)
# when the user logs on, in the interactive session.
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\install-task.ps1
#         ... -ExePath "C:\path\to\animachina.exe"
param(
    [string]$ExePath = ""
)
if ([string]::IsNullOrWhiteSpace($ExePath)) {
    # Release-zip layout first (exe beside scripts\); dev tree fallback.
    $releaseSibling = Join-Path $PSScriptRoot "..\animachina.exe"
    if (Test-Path $releaseSibling) { $ExePath = $releaseSibling } else { $ExePath = Join-Path $PSScriptRoot "..\animachina\target\release\animachina.exe" }
}
$ErrorActionPreference = "Stop"
$ExePath = [IO.Path]::GetFullPath($ExePath)
if (-not (Test-Path $ExePath)) { throw "animachina.exe not found: $ExePath (build it first: cargo build --release)" }
$action = New-ScheduledTaskAction -Execute $ExePath
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
# Fork change (spec sections 2 and 8): the app runs pre-elevated via
# its logon task, in the interactive session, with no console window.
# Registering a Highest principal needs elevation; fall back to
# Limited with a warning when this script itself is not elevated.
$runLevel = "Highest"
try {
    $principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Highest
    Register-ScheduledTask -TaskName "AniMachina" -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
} catch {
    $runLevel = "Limited (fallback: re-run this script from an elevated PowerShell for Highest)"
    $principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
    Register-ScheduledTask -TaskName "AniMachina" -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force | Out-Null
    Write-Warning "Could not register the task at Highest run level ($($_.Exception.Message)). Registered at Limited instead."
}
Write-Host "Task 'AniMachina' registered ($runLevel) -> $ExePath"
Write-Host "It will start at the next logon. To start it now: Start-ScheduledTask -TaskName AniMachina"
