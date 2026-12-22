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
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CollabLockPackage
!macroend

!macro NSIS_HOOK_POSTINSTALL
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
