; Peer Agent Windows NSIS Transition Wrapper (ADR 166 §7.2 #3)
; Bridges legacy Electron NsisUpdater (/S, --updated, /D=<dir>) cleanly to the
; pure-Rust NSH installation without touching user data (%USERPROFILE%\.peer-agent).

Unicode True
!include "FileFunc.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.2.0-rc.1"
!endif
!ifndef STAGE_DIR
  !define STAGE_DIR "stage"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "Peer-Agent-Setup-${APP_VERSION}.exe"
!endif
!ifndef ICON_FILE
  !define ICON_FILE "icon.ico"
!endif

!define APP_NAME "Peer Agent"
!define APP_ID "com.peeragent.desktop"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
Icon "${ICON_FILE}"
UninstallIcon "${ICON_FILE}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"

Var IsUpdatedFlag

Function .onInit
  StrCpy $IsUpdatedFlag "0"
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "--updated" $R1
  IfErrors +2 0
    StrCpy $IsUpdatedFlag "1"

  ; NSIS applies /D after InstallDirRegKey. Never override it in .onInit.
FunctionEnd

!macro CloseInstalled
  ; Pass the directory as data, never as PowerShell source.
  System::Call 'kernel32::SetEnvironmentVariableW(w "PEER_INSTALL_ROOT", w "$INSTDIR") i.r0'
  StrCmp $0 0 busy
  nsExec::ExecToStack /TIMEOUT=20000 '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "$$ErrorActionPreference = $\'Stop$\'; $$targets = @([IO.Path]::Combine($$env:PEER_INSTALL_ROOT,$\'Peer Agent.exe$\'), [IO.Path]::Combine($$env:PEER_INSTALL_ROOT,$\'resources\bin\peer-native.exe$\')); $$apps = @(Get-Process | Where-Object { $$targets -contains $$_.Path }); foreach ($$app in $$apps) { [void]$$app.CloseMainWindow() }; foreach ($$app in $$apps) { if (-not $$app.WaitForExit(6000)) { exit 1 } }; exit 0"'
  Pop $0
  Pop $1
  StrCmp $0 0 stopped
  busy:
    MessageBox MB_OK|MB_ICONSTOP "Close Peer Agent in $INSTDIR and retry." /SD IDOK
    Abort
  stopped:
!macroend

Section "Install"
  IfFileExists "$INSTDIR\.peer-stage" blocked
  IfFileExists "$INSTDIR\.peer-backup" blocked
  IfFileExists "$INSTDIR\resources\*.*" 0 stage
  IfFileExists "$INSTDIR\Peer Agent.exe" stage blocked
  blocked:
    MessageBox MB_OK|MB_ICONSTOP "Check the existing installation and recovery files in $INSTDIR." /SD IDOK
    Abort
  stage:
  !insertmacro CloseInstalled
  ClearErrors
  SetOutPath "$INSTDIR\.peer-stage"
  File /r "${STAGE_DIR}\*.*"
  WriteUninstaller "$INSTDIR\.peer-stage\unins000.exe"
  SetOutPath "$INSTDIR"
  IfErrors failed
  IfFileExists "$INSTDIR\.peer-stage\Peer Agent.exe" 0 failed
  IfFileExists "$INSTDIR\.peer-stage\resources\bin\peer-native.exe" 0 failed
  IfFileExists "$INSTDIR\.peer-stage\resources\bin\peer-credential-helper.exe" 0 failed
  CreateDirectory "$INSTDIR\.peer-backup"
  IfErrors failed
  IfFileExists "$INSTDIR\Peer Agent.exe" 0 +3
    Rename "$INSTDIR\Peer Agent.exe" "$INSTDIR\.peer-backup\Peer Agent.exe"
    IfErrors rollback
  IfFileExists "$INSTDIR\resources" 0 +3
    Rename "$INSTDIR\resources" "$INSTDIR\.peer-backup\resources"
    IfErrors rollback
  IfFileExists "$INSTDIR\unins000.exe" 0 +3
    Rename "$INSTDIR\unins000.exe" "$INSTDIR\.peer-backup\unins000.exe"
    IfErrors rollback
  Rename "$INSTDIR\.peer-stage\resources" "$INSTDIR\resources"
  IfErrors rollback
  Rename "$INSTDIR\.peer-stage\Peer Agent.exe" "$INSTDIR\Peer Agent.exe"
  IfErrors undo_resources
  Rename "$INSTDIR\.peer-stage\unins000.exe" "$INSTDIR\unins000.exe"
  IfErrors undo_exe
  RMDir /r "$INSTDIR\.peer-backup"
  RMDir "$INSTDIR\.peer-stage"
  Goto installed
  undo_exe:
    Rename "$INSTDIR\Peer Agent.exe" "$INSTDIR\.peer-stage\Peer Agent.exe"
  undo_resources:
    Rename "$INSTDIR\resources" "$INSTDIR\.peer-stage\resources"
  rollback:
    Rename "$INSTDIR\.peer-backup\resources" "$INSTDIR\resources"
    Rename "$INSTDIR\.peer-backup\Peer Agent.exe" "$INSTDIR\Peer Agent.exe"
    Rename "$INSTDIR\.peer-backup\unins000.exe" "$INSTDIR\unins000.exe"
    RMDir "$INSTDIR\.peer-backup"
  failed:
    SetOutPath "$TEMP"
    RMDir /r "$INSTDIR\.peer-stage"
    MessageBox MB_OK|MB_ICONSTOP "Installation failed. Check $INSTDIR\.peer-backup before retrying." /SD IDOK
    Abort
  installed:
  ; 2. Clean legacy Electron runtime artifacts inside $INSTDIR ONLY (never touch user data).
  ; Legacy resources\app.asar was removed with the backed-up resources directory.
  Delete "$INSTDIR\chrome_100_percent.pak"
  Delete "$INSTDIR\chrome_200_percent.pak"
  Delete "$INSTDIR\resources.pak"
  Delete "$INSTDIR\icudtl.dat"
  Delete "$INSTDIR\ffmpeg.dll"
  Delete "$INSTDIR\libEGL.dll"
  Delete "$INSTDIR\libGLESv2.dll"
  Delete "$INSTDIR\vk_swiftshader.dll"
  Delete "$INSTDIR\vk_swiftshader_icd.json"
  Delete "$INSTDIR\vulkan-1.dll"
  Delete "$INSTDIR\d3dcompiler_47.dll"
  Delete "$INSTDIR\snapshot_blob.bin"
  Delete "$INSTDIR\v8_context_snapshot.bin"
  Delete "$INSTDIR\LICENSE.electron.txt"
  Delete "$INSTDIR\LICENSES.chromium.html"
  RMDir /r "$INSTDIR\locales"

  ; 4. Register peer:// deep-link protocol handler and Start Menu / Desktop shortcuts.
  WriteRegStr HKCU "Software\Classes\peer" "" "URL:Peer Agent Protocol"
  WriteRegStr HKCU "Software\Classes\peer" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\peer\DefaultIcon" "" '"$INSTDIR\Peer Agent.exe",0'
  WriteRegStr HKCU "Software\Classes\peer\shell\open\command" "" '"$INSTDIR\Peer Agent.exe" "%1"'

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\Peer Agent.exe"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\Peer Agent.exe"

  ; 5. Write uninstaller and Add/Remove Programs metadata.
  ; nsh-updater preserves uninsNNN.exe during native ZIP updates.
  WriteRegStr HKCU "Software\${APP_NAME}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Peer Agent"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\unins000.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\unins000.exe" /S'

  ; 6. Relaunch Peer Agent on silent upgrade (/S), --updated, or interactive completion.
  IfSilent launch_app 0
  StrCmp $IsUpdatedFlag "1" launch_app launch_app
  launch_app:
    Exec '"$INSTDIR\Peer Agent.exe"'
SectionEnd

Section "Uninstall"
  !insertmacro CloseInstalled
  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  DeleteRegKey HKCU "Software\Classes\peer"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "Software\${APP_NAME}"
  RMDir /r "$INSTDIR\resources"
  Delete "$INSTDIR\Peer Agent.exe"
  Delete "$INSTDIR\unins000.exe"
  RMDir "$INSTDIR"
SectionEnd
