; NSIS hooks (bundle.windows.nsis.installerHooks).

; The updater starts us and exits at once; a launcher still exiting can't be killed, so the
; template's check right after the hook aborted. Wait up to 20 s; the check kills what is left.
!macro SHARDX_WAIT_FOR_LAUNCHER
  Push $R8
  Push $R9
  StrCpy $R9 0
  shardx_wait_for_launcher: ; labels are per section: one each in install and uninstall
    !if "${INSTALLMODE}" == "currentUser"
      nsis_tauri_utils::FindProcessCurrentUser "${MAINBINARYNAME}.exe"
    !else
      nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
    !endif
    Pop $R8
    ${If} $R8 = 0
    ${AndIf} $R9 < 40
      Sleep 500
      IntOp $R9 $R9 + 1
      Goto shardx_wait_for_launcher
    ${EndIf}
  Pop $R9
  Pop $R8
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro SHARDX_WAIT_FOR_LAUNCHER
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro SHARDX_WAIT_FOR_LAUNCHER
!macroend
