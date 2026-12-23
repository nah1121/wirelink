; WireLink installer hooks: allow the discovery and transfer ports once, at install time,
; so a freshly plugged-in cable works without any manual firewall setup.
; Runs elevated because the installer uses installMode "perMachine".
;
; Each rule covers one program, one port and only computers on the same local network or
; cable (LocalSubnet includes automatic link-local addresses). All profiles are needed:
; Windows treats a direct cable as an unidentified network, which is "Public".

!macro WIRELINK_NETSH ARGS
  Push $0
  nsExec::ExecToLog '"$SYSDIR\netsh.exe" advfirewall firewall ${ARGS}'
  Pop $0 ; exit code, ignored: deleting a rule that does not exist is not an error
  Pop $0
!macroend

; Every rule name any version has used. Deleting by name also removes duplicates.
!macro WIRELINK_DELETE_RULES
  !insertmacro WIRELINK_NETSH 'delete rule name="WireLink TCP"'
  !insertmacro WIRELINK_NETSH 'delete rule name="WireLink UDP Discovery"'
  !insertmacro WIRELINK_NETSH 'delete rule name="WireLink App"'
  ; Windows adds this one, open to every port, when the user answers its own firewall prompt.
  !insertmacro WIRELINK_NETSH 'delete rule name="WireLink" program="$INSTDIR\${MAINBINARYNAME}.exe"'
!macroend

; "Send with WireLink" when right-clicking files and folders. "Player" keeps it for selections of
; more than 15 files.
!macro WIRELINK_MENU CLASS
  WriteRegStr SHCTX "Software\Classes\${CLASS}\shell\WireLink" "" "Send with WireLink"
  WriteRegStr SHCTX "Software\Classes\${CLASS}\shell\WireLink" "Icon" "$INSTDIR\${MAINBINARYNAME}.exe"
  WriteRegStr SHCTX "Software\Classes\${CLASS}\shell\WireLink" "MultiSelectModel" "Player"
  WriteRegStr SHCTX "Software\Classes\${CLASS}\shell\WireLink\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --send "%1"'
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro WIRELINK_MENU "*"
  !insertmacro WIRELINK_MENU "Directory"
  !insertmacro WIRELINK_DELETE_RULES
  !insertmacro WIRELINK_NETSH 'add rule name="WireLink TCP" dir=in action=allow program="$INSTDIR\${MAINBINARYNAME}.exe" protocol=TCP localport=54321 remoteip=LocalSubnet profile=any enable=yes'
  !insertmacro WIRELINK_NETSH 'add rule name="WireLink UDP Discovery" dir=in action=allow program="$INSTDIR\${MAINBINARYNAME}.exe" protocol=UDP localport=54322 remoteip=LocalSubnet profile=any enable=yes'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  DeleteRegKey SHCTX "Software\Classes\*\shell\WireLink"
  DeleteRegKey SHCTX "Software\Classes\Directory\shell\WireLink"
  !insertmacro WIRELINK_DELETE_RULES
!macroend
