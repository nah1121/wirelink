; WireLink installer hooks: open the discovery and transfer ports once, at install time,
; so a freshly plugged-in cable works without any manual firewall setup.
; Runs elevated because the installer uses installMode "perMachine".

!macro NSIS_HOOK_POSTINSTALL
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="WireLink TCP"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="WireLink UDP Discovery"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="WireLink App"'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="WireLink TCP" dir=in action=allow protocol=TCP localport=54321 profile=any'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="WireLink UDP Discovery" dir=in action=allow protocol=UDP localport=54322 profile=any'
  nsExec::ExecToLog 'netsh advfirewall firewall add rule name="WireLink App" dir=in action=allow program="$INSTDIR\${MAINBINARYNAME}.exe" profile=any enable=yes'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="WireLink TCP"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="WireLink UDP Discovery"'
  nsExec::ExecToLog 'netsh advfirewall firewall delete rule name="WireLink App"'
!macroend
