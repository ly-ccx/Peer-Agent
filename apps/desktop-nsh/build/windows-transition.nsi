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

  ; Reuse prior per-user Electron InstallLocation unless /D=<dir> overrode $INSTDIR.
  IfFileExists "$INSTDIR\Peer Agent.exe" init_done 0
    ReadRegStr $R2 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "InstallLocation"
    StrCmp $R2 "" 0 apply_prev
    ReadRegStr $R2 HKCU "Software\Peer Agent" "InstallLocation"
    StrCmp $R2 "" init_done 0
  apply_prev:
    StrCpy $INSTDIR $R2
  init_done:
FunctionEnd

Section "Install"
  ; 1. Stop running legacy or current processes quietly before replacing files.
  nsExec::ExecToStack 'taskkill /F /IM "Peer Agent.exe" /T'
  Pop $0
  Pop $1
  nsExec::ExecToStack 'taskkill /F /IM "peer-native.exe" /T'
  Pop $0
  Pop $1
  Sleep 250

  SetOutPath "$INSTDIR"

  ; 2. Clean legacy Electron runtime artifacts inside $INSTDIR ONLY (never touch user data).
  Delete "$INSTDIR\resources\app.asar"
  Delete "$INSTDIR\resources\elevate.exe"
  RMDir /r "$INSTDIR\resources\app.asar.unpacked"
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

  ; 3. Copy pure-Rust NSH payload (Peer Agent.exe, resources\bin\*, capabilities, marketplace).
  File /r "${STAGE_DIR}\*.*"

  ; 4. Register peer:// deep-link protocol handler and Start Menu / Desktop shortcuts.
  WriteRegStr HKCU "Software\Classes\peer" "" "URL:Peer Agent Protocol"
  WriteRegStr HKCU "Software\Classes\peer" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\peer\DefaultIcon" "" '"$INSTDIR\Peer Agent.exe",0'
  WriteRegStr HKCU "Software\Classes\peer\shell\open\command" "" '"$INSTDIR\Peer Agent.exe" "%1"'

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\Peer Agent.exe"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\Peer Agent.exe"

  ; 5. Write uninstaller and Add/Remove Programs metadata.
  WriteUninstaller "$INSTDIR\Uninstall ${APP_NAME}.exe"
  WriteRegStr HKCU "Software\${APP_NAME}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Peer Agent"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall ${APP_NAME}.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall ${APP_NAME}.exe" /S'

  ; 6. Relaunch Peer Agent on silent upgrade (/S), --updated, or interactive completion.
  IfSilent launch_app 0
  StrCmp $IsUpdatedFlag "1" launch_app launch_app
  launch_app:
    Exec '"$INSTDIR\Peer Agent.exe"'
SectionEnd

Section "Uninstall"
  nsExec::ExecToStack 'taskkill /F /IM "Peer Agent.exe" /T'
  Pop $0
  Pop $1
  nsExec::ExecToStack 'taskkill /F /IM "peer-native.exe" /T'
  Pop $0
  Pop $1

  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  DeleteRegKey HKCU "Software\Classes\peer"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "Software\${APP_NAME}"
  RMDir /r "$INSTDIR\resources"
  Delete "$INSTDIR\Peer Agent.exe"
  Delete "$INSTDIR\Uninstall ${APP_NAME}.exe"
  RMDir "$INSTDIR"
SectionEnd
