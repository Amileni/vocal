; NSIS hooks of the vocal installer (Tauri `bundle.windows.nsis.installerHooks`).

; "Start with Windows" (tauri-plugin-autostart) writes a value named "vocal" under the
; current user's Run key; the uninstaller removes it, with its enabled/disabled flag.
!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "vocal"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "vocal"
!macroend
