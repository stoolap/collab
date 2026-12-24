; Keep the profile path and lock range in step with src/platform/package.rs
; and Rust's Windows File::try_lock_shared. NSIS owns the handle, not a child.
Var CollabPackageLock

!macro CollabAbortPackage MODE
  !if "${MODE}" == "install"
    !insertmacro CollabRestartOldApp
  !endif
  SetErrorLevel 2
  Quit
!macroend

!macro CollabSkipLockPrompt MODE
  !if "${MODE}" == "install"
    ${If} $PassiveMode = 1
    ${AndIf} $UpdateMode = 1
      Goto collab_lock_refused
    ${EndIf}
  !endif
!macroend

!macro CollabLockPackage MODE
  Push $0
  Push $1
  StrCpy $CollabPackageLock -1
  StrCmp "$PROFILE" "" collab_lock_error
  StrCpy $0 "$PROFILE\.collab\desktop-install"
  CreateDirectory "$0"
  ; It must be a directory (0x10) and not a reparse point (0x400).
  System::Call 'kernel32::GetFileAttributesW(w r0)i.r1'
  IntOp $1 $1 & 0x410
  IntCmp $1 0x10 0 collab_lock_error collab_lock_error
  StrCpy $0 "$0\windows.lock"
  ; Read/write sharing, no delete sharing. Open or create without truncation.
  System::Call 'kernel32::CreateFileW(w r0, i 0xC0000000, i 3, p 0, i 4, i 0x00200000, p 0)p.s'
  Pop $CollabPackageLock
  StrCmp $CollabPackageLock -1 collab_lock_error
  System::Call 'kernel32::GetFileAttributesW(w r0)i.r1'
  IntOp $1 $1 & 0x410
  IntCmp $1 0 0 collab_lock_error collab_lock_error
  System::Call 'kernel32::GetFileType(p $CollabPackageLock)i.r1'
  IntCmp $1 1 0 collab_lock_error collab_lock_error
collab_lock_retry:
  ; LockFile takes an exclusive lock and returns immediately on contention.
  System::Call 'kernel32::LockFile(p $CollabPackageLock, i 0, i 0, i -1, i -1)i.r1 ?e'
  Pop $0
  StrCmp $1 0 0 collab_lock_acquired
  StrCmp $0 33 0 collab_lock_error ; ERROR_LOCK_VIOLATION
  !insertmacro CollabSkipLockPrompt ${MODE}
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Close Collab and its terminal sessions, then select Retry." /SD IDCANCEL IDRETRY collab_lock_retry
  Goto collab_lock_refused
collab_lock_error:
  !insertmacro CollabSkipLockPrompt ${MODE}
  MessageBox MB_OK|MB_ICONSTOP "Collab Setup could not open the package lock. Check your Collab profile directory and try again." /SD IDOK
collab_lock_refused:
  ; The file can be open without a lock. Close only our handle.
  StrCmp $CollabPackageLock -1 collab_lock_abort
  System::Call 'kernel32::CloseHandle(p $CollabPackageLock)'
collab_lock_abort:
  !insertmacro CollabAbortPackage ${MODE}
collab_lock_acquired:
  Pop $1
  Pop $0
!macroend

!macro CollabUnlockPackage
  ; Release before the installer restarts the desktop. Keep this after all
  ; package and registry writes. Do not remove the shared lock file.
  System::Call 'kernel32::UnlockFile(p $CollabPackageLock, i 0, i 0, i -1, i -1)'
  System::Call 'kernel32::CloseHandle(p $CollabPackageLock)'
!macroend
