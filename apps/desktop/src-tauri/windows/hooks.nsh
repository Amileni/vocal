; NSIS hooks of the vocal installer (Tauri `bundle.windows.nsis.installerHooks`).

; "Start with Windows" (tauri-plugin-autostart) writes a value named "vocal" under the current
; user's Run key. Tauri's uninstaller already deletes that value, except when the updater runs
; it (/UPDATE). Here, also outside updates, the enabled/disabled flag Windows keeps for it.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "vocal"
  ${EndIf}
!macroend
