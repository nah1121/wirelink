# Run from an elevated (Administrator) PowerShell on Windows 11
# Configures firewall rules for WireLink and sets optional MTU 9000 on USB4/Thunderbolt.

param(
    [string]$InterfaceName = "",
    [int]$TargetMtu = 9000,
    [int]$TcpPort = 54321,
    [int]$UdpPort = 54322
)

Write-Host "Adding Windows Defender Firewall rules for WireLink..." -ForegroundColor Cyan
netsh advfirewall firewall add rule name="WireLink TCP" dir=in action=allow protocol=TCP localport=$TcpPort | Out-Null
netsh advfirewall firewall add rule name="WireLink UDP Discovery" dir=in action=allow protocol=UDP localport=$UdpPort | Out-Null

if ($InterfaceName -ne "") {
    Write-Host "Setting MTU=$TargetMtu on '$InterfaceName'..." -ForegroundColor Cyan
    netsh interface ipv4 set subinterface "$InterfaceName" mtu=$TargetMtu store=active
} else {
    Write-Host "Detected wired/USB4 adapters:" -ForegroundColor Yellow
    Get-NetAdapter | Where-Object { $_.Status -eq 'Up' } | Format-Table Name, InterfaceDescription, LinkSpeed -AutoSize
    Write-Host "Re-run with -InterfaceName '<name>' to match MTU 9000 for Mac <-> Windows USB4." -ForegroundColor Gray
}
