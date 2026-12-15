# OPTIONAL, separate from the animachina binary: installs Microsoft's
# Win32-OpenSSH server (official GitHub release) so the machine can
# also be reached over SSH from the tailnet. animachina itself does
# not depend on this script in any way; delete it and nothing
# about animachina changes.
#
# What it does:
#   1. Downloads the latest Win64 release ZIP of
#      microsoft/OpenSSH-Portable from GitHub.
#   2. Extracts it to $InstallDir (default: C:\Program Files\OpenSSH).
#   3. Runs the bundled install-sshd.ps1 (registers the sshd
#      service), sets it to Automatic, and starts it.
#   4. Adds a firewall rule allowing inbound TCP $Port (default 22)
#      from 100.64.0.0/10 (Tailscale) only.
#   5. Hardens sshd_config to key-only auth (password, keyboard-
#      interactive and empty-password logins disabled) and
#      restarts sshd.
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\setup-openssh.ps1
#         ... -Port 22 -InstallDir "D:\OpenSSH"
# Run from an elevated PowerShell (re-launches itself elevated).
#
# After it finishes, add your PUBLIC key(s):
#   - normal users:  %USERPROFILE%\.ssh\authorized_keys
#   - administrators: C:\ProgramData\ssh\administrators_authorized_keys
#     (for admins, sshd ignores the per-user file; the file's ACLs
#     must allow only SYSTEM and the Administrators group -
#     install-sshd.ps1 sets this up, keep it that way.)
param(
    [string]$InstallDir = (Join-Path $env:ProgramFiles "OpenSSH"),
    [int]$Port = 22
)

$ErrorActionPreference = "Stop"

# Re-launch elevated when not already administrator.
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    $args = @("-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"", "-InstallDir", "`"$InstallDir`"", "-Port", "$Port")
    Start-Process powershell.exe -Verb RunAs -ArgumentList $args | Out-Null
    return
}

# 1. Resolve the latest Win64 asset of microsoft/OpenSSH-Portable.
Write-Host "Finding the latest Win32-OpenSSH release..."
$headers = @{ "User-Agent" = "animachina-setup-openssh" }
$release = Invoke-RestMethod -Uri "https://api.github.com/repos/PowerShell/Win32-OpenSSH/releases/latest" -Headers $headers
$asset = $release.assets | Where-Object { $_.name -like "*Win64*.zip" } | Select-Object -First 1
if (-not $asset) { throw "No Win64 ZIP asset found on the latest Win32-OpenSSH release." }
Write-Host "Found $($asset.name) ($($release.tag_name))"

# 2. Download and extract.
$zipPath = Join-Path $env:TEMP $asset.name
Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $zipPath -Headers $headers
$stageDir = Join-Path $env:TEMP ("OpenSSH-" + [guid]::NewGuid().ToString("N"))
Expand-Archive -Path $zipPath -DestinationPath $stageDir -Force
$srcDir = Get-ChildItem $stageDir -Directory | Select-Object -First 1 -ExpandProperty FullName
if (-not $srcDir) { $srcDir = $stageDir }

# 3. Install into $InstallDir (replace previous install).
if (Test-Path $InstallDir) {
    Stop-Service sshd -ErrorAction SilentlyContinue
    Remove-Item $InstallDir -Recurse -Force
}
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item (Join-Path $srcDir "*") $InstallDir -Recurse -Force
Remove-Item $stageDir -Recurse -Force -ErrorAction SilentlyContinue

# 4. Register and start the sshd service.
& (Join-Path $InstallDir "install-sshd.ps1")
Set-Service sshd -StartupType Automatic
$sshdConfig = Join-Path $InstallDir "sshd_config"
if ($Port -ne 22) {
    (Get-Content $sshdConfig) -replace '^#?Port\s+\d+', "Port $Port" | Set-Content $sshdConfig
}

# 5. Key-only auth hardening.
$settings = @{
    "PubkeyAuthentication"        = "yes"
    "PasswordAuthentication"      = "no"
    "KbdInteractiveAuthentication" = "no"
    "ChallengeResponseAuthentication" = "no"
    "PermitEmptyPasswords"        = "no"
}
$configLines = Get-Content $sshdConfig
foreach ($key in $settings.Keys) {
    $found = $false
    for ($i = 0; $i -lt $configLines.Count; $i++) {
        if ($configLines[$i] -match "^\s*#?\s*$([regex]::Escape($key))\s+") {
            $configLines[$i] = "$key $($settings[$key])"
            $found = $true
            break
        }
    }
    if (-not $found) { $configLines += "$key $($settings[$key])" }
}
$configLines | Set-Content $sshdConfig

# 6. Firewall: tailnet only.
$ruleName = "OpenSSH (tailnet)"
Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue
New-NetFirewallRule -DisplayName $ruleName -Direction Inbound -Action Allow -Protocol TCP `
    -LocalPort $Port -RemoteAddress "100.64.0.0/10" -Profile Any -Enabled True | Out-Null

# 7. (Re)start with the hardened config.
Restart-Service sshd -Force
Write-Host ""
Write-Host "Win32-OpenSSH installed to $InstallDir, sshd running on port $Port (key-only auth, tailnet firewall rule set)."
Write-Host "Next: add your public key to %USERPROFILE%\.ssh\authorized_keys"
Write-Host "      (administrators: C:\ProgramData\ssh\administrators_authorized_keys)."
Write-Host "Test from the tailnet with: ssh <user>@<this-machine-tailnet-ip>"
