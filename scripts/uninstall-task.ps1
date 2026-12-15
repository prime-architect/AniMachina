# Removes the AniMachina logon task and stops the resident process.
$ErrorActionPreference = "SilentlyContinue"
Stop-ScheduledTask -TaskName "AniMachina"
Stop-Process -Name animachina -Force
Unregister-ScheduledTask -TaskName "AniMachina" -Confirm:$false
Write-Host "Task 'AniMachina' removed and animachina stopped."
