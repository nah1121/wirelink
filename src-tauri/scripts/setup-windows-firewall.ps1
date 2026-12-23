#Requires -RunAsAdministrator
# Adds the same firewall rules as the WireLink setup program. Only needed if WireLink was
# installed another way (for example from the MSI). Run this script once as administrator;
# WireLink itself never needs administrator rights.

param(
    [string]$ProgramPath = (Join-Path $env:ProgramFiles 'WireLink\wirelink.exe'),
    [ValidateRange(1, 65535)][int]$TcpPort = 54321,
    [ValidateRange(1, 65535)][int]$UdpPort = 54322
)

$ErrorActionPreference = 'Stop'
if (-not (Test-Path -LiteralPath $ProgramPath -PathType Leaf)) {
    throw "WireLink was not found at '$ProgramPath'. Pass its location with -ProgramPath."
}
$ProgramPath = (Resolve-Path -LiteralPath $ProgramPath).ProviderPath

# Remove rules from earlier versions, including duplicates.
Get-NetFirewallRule -DisplayName 'WireLink TCP', 'WireLink UDP Discovery', 'WireLink App' -ErrorAction SilentlyContinue |
    Remove-NetFirewallRule

# One program, one port, and only computers on the same local network or cable. All profiles,
# because Windows treats a direct cable as a public network.
$common = @{
    Direction     = 'Inbound'
    Action        = 'Allow'
    Program       = $ProgramPath
    RemoteAddress = 'LocalSubnet'
    Profile       = 'Any'
}
New-NetFirewallRule -DisplayName 'WireLink TCP' -Protocol TCP -LocalPort $TcpPort @common | Out-Null
New-NetFirewallRule -DisplayName 'WireLink UDP Discovery' -Protocol UDP -LocalPort $UdpPort @common | Out-Null
Write-Host "Firewall rules added for $ProgramPath"
