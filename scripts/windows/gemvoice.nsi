; GemVoice for Windows: a per-user installer (no administrator rights, nothing outside the user's
; profile). Built by scripts\windows\build-installer.ps1 with NSIS 3:
;   makensis /DVERSION=0.2.1 /DSRC=<packaged GemVoice folder> /DOUTFILE=<setup.exe> gemvoice.nsi
;
; Install: %LOCALAPPDATA%\Programs\GemVoice, a Start menu shortcut and an uninstall entry under
; HKCU. Upgrade: the same folder; a running copy started from it is stopped first; the user's data
; (%APPDATA%\com.thuongtin.gemvoice) is never touched. Uninstall: removes the program, the shortcut,
; the uninstall entry and the opt-in "launch at login" value; the data and the API key in the
; Credential Manager stay unless "Remove my GemVoice data" is checked (or /DELETEDATA when silent).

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
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define CREDENTIAL "${APP_ID}/GEMINI_API_KEY"

!include "MUI2.nsh"
!include "FileFunc.nsh"

Name "${APP}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
BrandingText "${APP} ${VERSION}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP} installer"
VIAddVersionKey "LegalCopyright" "Thuong Tin"

!define MUI_ICON "${SRC}\nsh\icon.ico"
!define MUI_UNICON "${SRC}\nsh\icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP}.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open ${APP}"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_COMPONENTS
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Stops a GemVoice started from $INSTDIR (and only that one), so its files can be replaced. The
; installer is 32-bit and so is the PowerShell it starts, which cannot read a 64-bit process's Path;
; Win32_Process.ExecutablePath works from both.
!macro StopRunning
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Where-Object { $$_.Name -eq '${APP}.exe' -and $$_.ExecutablePath -eq '$INSTDIR\${APP}.exe' } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force }"`
  Pop $0
  Sleep 800
!macroend

Section "${APP}" SecApp
  SectionIn RO
  SetShellVarContext current
  !insertmacro StopRunning
  SetOutPath "$INSTDIR"
  ; An upgrade replaces the program files only; stale bundle files go first.
  RMDir /r "$INSTDIR\nsh"
  ClearErrors
  File /r "${SRC}\*.*"
  IfErrors 0 +3
    MessageBox MB_ICONSTOP "${APP} is still running and could not be replaced. Quit it from the tray and run Setup again." /SD IDOK
    Abort
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${APP}.exe" "" "$INSTDIR\${APP}.exe" 0
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Thuong Tin"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP}.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "un.${APP}" UnSecApp
  SectionIn RO
  SetShellVarContext current
  !insertmacro StopRunning
  ; Launch at login is opt-in; its value goes with the program.
  DeleteRegValue HKCU "${RUN_KEY}" "${APP}"
  Delete "$SMPROGRAMS\${APP}.lnk"
  RMDir /r "$INSTDIR\nsh"
  Delete "$INSTDIR\${APP}.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd

; Off by default: history, vocabulary, settings, logs and the saved API key stay for a reinstall.
Section /o "un.Remove my GemVoice data and API key" UnSecData
  SetShellVarContext current
  RMDir /r "$APPDATA\${APP_ID}"
  nsExec::Exec 'cmdkey.exe /delete:${CREDENTIAL}'
  Pop $0
SectionEnd

Function un.onInit
  ; Silent uninstall keeps the data unless /DELETEDATA is given.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/DELETEDATA" $R1
  IfErrors done
  SectionSetFlags ${UnSecData} ${SF_SELECTED}
  done:
FunctionEnd
