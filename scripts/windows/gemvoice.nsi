; GemVoice for Windows: a per-user installer (no administrator rights, nothing outside the user's
; profile). Built by scripts\windows\build-installer.ps1 with NSIS 3:
;   makensis /DVERSION=0.2.1 /DSRC=<packaged GemVoice folder> /DOUTFILE=<setup.exe> gemvoice.nsi
;
; Install: %LOCALAPPDATA%\Programs\GemVoice, a Start menu shortcut and an uninstall entry under
; HKCU. Upgrade: the same folder; a running copy started from it is asked to quit first (the tray's
; Quit, through its single-instance window: microphone closed, volume restored, log written) and
; never killed: if it still runs after 10 s, Setup says so and offers Retry (silent: exit code 3,
; details in %TEMP%\GemVoice-setup.log, no file replaced). The user's data
; (%APPDATA%\com.thuongtin.gemvoice) is never touched. Uninstall is the app's own: the entry runs
; "GemVoice.exe --uninstall" (--quiet when silent, with --delete-data to also remove the data), a
; file every self-update brings, unlike an uninstaller next to it (an update replaces the folder:
; 0.2.2's Uninstall.exe was lost that way). It asks the running copy to quit the same way, then
; removes the shortcut, this copy's "launch at login" value, the entry and the program; the data and
; the API key in the Credential Manager stay unless the user chooses to remove them. The app keeps
; the entry current at every start (DisplayVersion after a self-update, and the command of an entry
; that 0.2.2 wrote).
;
; /DTEST_ID=1 builds a test installer that never meets the real one: its own uninstall entry,
; shortcut and quit-request id, no "launch at login" value and no user data touched. Install it only
; into a scratch folder (/D=...).

Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef VERSION
  !error "pass /DVERSION=x.y.z"
!endif
!ifndef SRC
  !error "pass /DSRC=<packaged GemVoice folder>"
!endif
!ifndef OUTFILE
  !define OUTFILE "GemVoice-${VERSION}-windows-x86_64-setup.exe"
!endif

!define APP "GemVoice"
!define APP_ID "com.thuongtin.gemvoice"
!ifdef TEST_ID
  !define ENTRY_ID "${APP_ID}.installtest"
  !define SHORTCUT "${APP} (install test)"
  !define DEFAULT_DIR "$TEMP\GemVoice-install-test"
!else
  !define ENTRY_ID "${APP_ID}"
  !define SHORTCUT "${APP}"
  !define DEFAULT_DIR "$LOCALAPPDATA\Programs\${APP}"
!endif
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ENTRY_ID}"

!include "MUI2.nsh"
!include "FileFunc.nsh"

Name "${APP}"
OutFile "${OUTFILE}"
InstallDir "${DEFAULT_DIR}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
BrandingText "${APP} ${VERSION}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP} installer"
VIAddVersionKey "LegalCopyright" "Thuong Tin"

!define MUI_ICON "${SRC}\nsh\icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP}.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open ${APP}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_LANGUAGE "English"

; Asks a GemVoice started from $INSTDIR (and only that one) to quit, so its files can be replaced,
; and waits up to 10 s. It is never killed: when it does not quit, the user gets Retry or Cancel; a
; silent run stops with exit code 3 before any file is touched. quit-running.ps1 matches the process
; by Win32_Process.ExecutablePath, which the 32-bit installer's PowerShell can read for a 64-bit app.
!macro QuitRunning ID
  InitPluginsDir
  File "/oname=$PLUGINSDIR\quit-running.ps1" "quit-running.ps1"
  quit_retry_${ID}:
  nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\quit-running.ps1" -InstallDir "$INSTDIR" -Prefix "${ENTRY_ID}" -WaitSeconds 10`
  Pop $0
  StrCmp $0 "0" quit_done_${ID}
  IfSilent quit_silent_${ID}
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${APP} is still running and did not quit. Choose Quit ${APP} in its tray menu, then click Retry." IDRETRY quit_retry_${ID}
  quit_silent_${ID}:
  DetailPrint "${APP} is still running; nothing was changed (see $TEMP\GemVoice-setup.log)."
  SetErrorLevel 3
  Abort "${APP} is still running"
  quit_done_${ID}:
!macroend

Section "${APP}" SecApp
  SectionIn RO
  SetShellVarContext current
  !insertmacro QuitRunning install
  SetOutPath "$INSTDIR"
  ; An upgrade replaces the program files only; stale bundle files go first.
  RMDir /r "$INSTDIR\nsh"
  ClearErrors
  File /r "${SRC}\*.*"
  IfErrors 0 +3
    MessageBox MB_ICONSTOP "${APP} is still running and could not be replaced. Quit it from the tray and run Setup again." /SD IDOK
    Abort
  ; 0.2.2 wrote an uninstaller here; the app uninstalls itself now.
  Delete "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${SHORTCUT}.lnk" "$INSTDIR\${APP}.exe" "" "$INSTDIR\${APP}.exe" 0
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${SHORTCUT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Thuong Tin"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP}.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\${APP}.exe" --uninstall'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\${APP}.exe" --uninstall --quiet'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd
