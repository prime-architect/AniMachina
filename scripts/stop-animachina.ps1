# Stops the resident animachina process (the logon task stays registered;
# animachina will start again at the next logon, or run
# Start-ScheduledTask -TaskName AniMachina to bring it back now).
Stop-Process -Name animachina -Force -ErrorAction SilentlyContinue
Write-Host "animachina stopped."
