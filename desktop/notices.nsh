!include "${__FILEDIR__}\package-lock.nsh"

!define COLLAB_NOTICE_ID "Software\Classes\AppUserModelId\${BUNDLEID}"
!define COLLAB_NOTICE_URI "Software\Classes\collab"
!define COLLAB_NOTICE_COMMAND "${COLLAB_NOTICE_URI}\shell\open\command"

; In the generated Tauri CLI 2.12.6 installer.nsi, two writes run outside
; the hooks. Maintenance deletes the old uninstall.exe and tries to remove
; its empty directory after the old uninstaller exits (402–403). The finish
; page can retarget or create only Collab.lnk (960, 973–974) after POSTINSTALL
; releases the lock so Collab can launch. Check both on Tauri updates.
; An older uninstaller without these hooks cannot lock its own removal.
!macro NSIS_HOOK_PREINSTALL
  !insertmacro CollabLockPackage
  !insertmacro CollabWaitForCli
!macroend

; Another program can hold the CLI open just after it ran, for example a virus
; scan. NSIS would then ask about the file, also in a passive update, and
; Ignore or a silent install would leave the old CLI in a new package. Wait up
; to 30 seconds, then end before any change. Collab's own sessions hold the
; package lock, so they do not come this far.
!macro CollabWaitForCli
  Push $0
  Push $1
collab_cli_retry:
  StrCpy $1 0
  ${DoWhile} ${FileExists} "$INSTDIR\bin\collab.exe"
    ClearErrors
    FileOpen $0 "$INSTDIR\bin\collab.exe" a
    ${IfNot} ${Errors}
      FileClose $0
      ${ExitDo}
    ${EndIf}
    ${If} $1 >= 120
      ${If} $PassiveMode <> 1
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Another program is using $INSTDIR\bin\collab.exe. Close it, then select Retry." /SD IDCANCEL IDRETRY collab_cli_retry
      ${EndIf}
      SetErrorLevel 2
      Quit
    ${EndIf}
    Sleep 250
    IntOp $1 $1 + 1
  ${Loop}
  ClearErrors
  Pop $1
  Pop $0
!macroend

; The CLI writes the user's PATH: a PATH can be longer than an NSIS text.
; It takes no package lock, so it can run while we hold it. Only its folder
; goes on PATH, so the app and the uninstaller do not become commands.
Var CollabFinishText
!define MUI_FINISHPAGE_TEXT "$CollabFinishText"

!macro CollabPackagePath ACTION
  nsExec::ExecToLog '"$INSTDIR\bin\collab.exe" package-path ${ACTION}'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CollabLockPackage
  !insertmacro CollabWaitForCli
  ${If} $UpdateMode <> 1
    !insertmacro CollabPackagePath remove
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro CollabPackagePath add
  ${If} $0 == 0
    StrCpy $CollabFinishText "${PRODUCTNAME} has been installed on your computer.$\r$\n$\r$\nTo use it in a terminal, open a new terminal and type collab."
  ${Else}
    StrCpy $CollabFinishText "${PRODUCTNAME} has been installed on your computer.$\r$\n$\r$\nTo use it in a terminal, add this folder to your PATH:$\r$\n$INSTDIR\bin"
  ${EndIf}
  WriteRegStr HKCU "${COLLAB_NOTICE_ID}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${COLLAB_NOTICE_ID}" "IconUri" "$INSTDIR\notice-icon.png"
  WriteRegStr HKCU "${COLLAB_NOTICE_ID}" "CollabExecutable" "$INSTDIR\${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "${COLLAB_NOTICE_URI}" "" "URL:Collab notification"
  WriteRegStr HKCU "${COLLAB_NOTICE_URI}" "URL Protocol" ""
  WriteRegStr HKCU "${COLLAB_NOTICE_COMMAND}" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
  !insertmacro CollabUnlockPackage
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ReadRegStr $0 HKCU "${COLLAB_NOTICE_COMMAND}" ""
  StrCmp $0 '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"' 0 +2
    DeleteRegKey HKCU "${COLLAB_NOTICE_URI}"
  ReadRegStr $0 HKCU "${COLLAB_NOTICE_ID}" "CollabExecutable"
  StrCmp $0 "$INSTDIR\${MAINBINARYNAME}.exe" 0 +5
    DeleteRegValue HKCU "${COLLAB_NOTICE_ID}" "CollabExecutable"
    DeleteRegValue HKCU "${COLLAB_NOTICE_ID}" "DisplayName"
    DeleteRegValue HKCU "${COLLAB_NOTICE_ID}" "IconUri"
    DeleteRegKey /ifempty HKCU "${COLLAB_NOTICE_ID}"
  !insertmacro CollabUnlockPackage
!macroend
