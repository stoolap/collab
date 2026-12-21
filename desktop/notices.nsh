!define COLLAB_NOTICE_ID "Software\Classes\AppUserModelId\${BUNDLEID}"
!define COLLAB_NOTICE_URI "Software\Classes\collab"
!define COLLAB_NOTICE_COMMAND "${COLLAB_NOTICE_URI}\shell\open\command"

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "${COLLAB_NOTICE_ID}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${COLLAB_NOTICE_ID}" "CollabExecutable" "$INSTDIR\${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "${COLLAB_NOTICE_URI}" "" "URL:Collab notification"
  WriteRegStr HKCU "${COLLAB_NOTICE_URI}" "URL Protocol" ""
  WriteRegStr HKCU "${COLLAB_NOTICE_COMMAND}" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ReadRegStr $0 HKCU "${COLLAB_NOTICE_COMMAND}" ""
  StrCmp $0 '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"' 0 +2
    DeleteRegKey HKCU "${COLLAB_NOTICE_URI}"
  ReadRegStr $0 HKCU "${COLLAB_NOTICE_ID}" "CollabExecutable"
  StrCmp $0 "$INSTDIR\${MAINBINARYNAME}.exe" 0 +4
    DeleteRegValue HKCU "${COLLAB_NOTICE_ID}" "CollabExecutable"
    DeleteRegValue HKCU "${COLLAB_NOTICE_ID}" "DisplayName"
    DeleteRegKey /ifempty HKCU "${COLLAB_NOTICE_ID}"
!macroend
