$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
# Win32-OpenSSH from its own releases: no Windows Update needed.
$msi = "$env:TEMP\openssh.msi"
Invoke-WebRequest "https://github.com/PowerShell/Win32-OpenSSH/releases/download/v9.8.3.0p2-Preview/OpenSSH-Win64-v9.8.3.0.msi" -OutFile $msi
Start-Process msiexec.exe -Wait -ArgumentList "/i", $msi, "/qn"
$keys = "C:\ProgramData\ssh\administrators_authorized_keys"
Set-Content -Path $keys -Value "__SSH_PUBLIC_KEY__" -Encoding ascii
icacls.exe $keys /inheritance:r /grant "Administrators:F" /grant "SYSTEM:F"
New-ItemProperty -Path "HKLM:\SOFTWARE\OpenSSH" -Name DefaultShell -Value "C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe" -PropertyType String -Force
New-NetFirewallRule -Name sshd -DisplayName "OpenSSH Server" -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22 -ErrorAction SilentlyContinue
Set-Service sshd -StartupType Automatic
Start-Service sshd
"ssh ready" | Out-File C:\OEM\ssh-ready.txt
