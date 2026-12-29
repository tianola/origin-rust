; Origin Rust — NSIS installer
; Per-user install to %LOCALAPPDATA%\Programs\OriginRust (no admin,
; no services). Protocol handlers (magnet:/stremio:) and autostart
; are OPT-IN components, unchecked by default: registering magnet:
; would steal links from the user's current torrent client, so it
; only ever happens when the user ticks the box. Silent upgrade
; (setup.exe /S) therefore never adds or removes those registrations.
; User data in
; %LOCALAPPDATA%\OriginRust\data is preserved on upgrade AND
; uninstall. Silent upgrade (auto-update): setup.exe /S
; Build: stage portable tree first (tools/package-windows.sh), then
;   makensis installer/origin-rust.nsi        (Windows or Linux)
; Unsigned: SmartScreen will warn until signing exists (see
; docs/SIGNING.md — SignPath application is owner's step).

Unicode True
!include "MUI2.nsh"
!include "LogicLib.nsh"

!define APPNAME "Origin Rust"
!define APPVERSION "0.8.0"
!define PUBLISHER "tianola"
!define STAGE "..\dist-windows\origin-rust_0.8.0_windows_portable"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust"
!define RUNKEY "Software\Microsoft\Windows\CurrentVersion\Run"

Name "${APPNAME} ${APPVERSION}"
OutFile "..\dist-windows\origin-rust_${APPVERSION}_windows_setup.exe"
InstallDir "$LOCALAPPDATA\Programs\OriginRust"
InstallDirRegKey HKCU "${UNINSTKEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "0.8.0.0"
VIAddVersionKey "ProductName" "${APPNAME}"
VIAddVersionKey "FileVersion" "${APPVERSION}"
VIAddVersionKey "ProductVersion" "${APPVERSION}"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "FileDescription" "${APPNAME} setup (unofficial, GPL-3.0)"

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Greek"

Function .onInit
  SetShellVarContext current
FunctionEnd

Section "Origin Rust (required)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${STAGE}\origin-rust.exe"
  File "${STAGE}\libmpv-2.dll"
  File "${STAGE}\libEGL.dll"
  File "${STAGE}\libGLESv2.dll"
  File "${STAGE}\README.md"
  File "${STAGE}\LICENSE"
  File /nonfatal "${STAGE}\THIRD-PARTY-NOTICES.md"
  SetOutPath "$INSTDIR\assets\fonts"
  File "${STAGE}\assets\fonts\*.ttf"
  SetOutPath "$INSTDIR\licenses"
  File /nonfatal "${STAGE}\licenses\*.*"
  CreateDirectory "$SMPROGRAMS\Origin Rust"
  CreateShortcut "$SMPROGRAMS\Origin Rust\Origin Rust.lnk" "$INSTDIR\origin-rust.exe"
  CreateShortcut "$SMPROGRAMS\Origin Rust\Uninstall Origin Rust.lnk" "$INSTDIR\uninstall.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${APPVERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$INSTDIR\origin-rust.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTKEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
SectionEnd

Section "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\Origin Rust.lnk" "$INSTDIR\origin-rust.exe"
SectionEnd

; ---- Opt-in shell integration (all unchecked by default) ----
; These mirror src/win_integration.rs exactly (same HKCU keys, same
; quoted command), so Settings can later report/remove what the
; installer created and vice versa. The /o flag = unchecked.

Section /o "Open magnet: links with Origin Rust" SecMagnet
  WriteRegStr HKCU "Software\Classes\magnet" "" "URL:Magnet Protocol"
  WriteRegStr HKCU "Software\Classes\magnet" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\magnet\DefaultIcon" "" '"$INSTDIR\origin-rust.exe",0'
  WriteRegStr HKCU "Software\Classes\magnet\shell\open\command" "" '"$INSTDIR\origin-rust.exe" "%1"'
SectionEnd

Section /o "Open stremio: links with Origin Rust" SecStremio
  WriteRegStr HKCU "Software\Classes\stremio" "" "URL:Stremio Protocol"
  WriteRegStr HKCU "Software\Classes\stremio" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\stremio\DefaultIcon" "" '"$INSTDIR\origin-rust.exe",0'
  WriteRegStr HKCU "Software\Classes\stremio\shell\open\command" "" '"$INSTDIR\origin-rust.exe" "%1"'
SectionEnd

Section /o "Start Origin Rust when I sign in" SecAutostart
  WriteRegStr HKCU "${RUNKEY}" "OriginRust" '"$INSTDIR\origin-rust.exe"'
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "Origin Rust application files"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Create a shortcut on the Desktop"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMagnet} "Register Origin Rust as your magnet: link handler (replaces your current torrent client's handler). Off by default."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecStremio} "Register Origin Rust as your stremio: link handler for addon install and detail links. Off by default."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} "Launch Origin Rust automatically when you sign in to Windows. Off by default."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  SetShellVarContext current
  ; Remove shell integration ONLY if it still points at this install:
  ; if another app has taken over magnet:/stremio: (or the Run entry)
  ; since, its registration is left exactly as found. This mirrors
  ; win_integration::unregister_protocol / set_autostart(false).
  ReadRegStr $0 HKCU "Software\Classes\magnet\shell\open\command" ""
  ${If} $0 == '"$INSTDIR\origin-rust.exe" "%1"'
    DeleteRegKey HKCU "Software\Classes\magnet"
  ${EndIf}
  ReadRegStr $0 HKCU "Software\Classes\stremio\shell\open\command" ""
  ${If} $0 == '"$INSTDIR\origin-rust.exe" "%1"'
    DeleteRegKey HKCU "Software\Classes\stremio"
  ${EndIf}
  ReadRegStr $0 HKCU "${RUNKEY}" "OriginRust"
  ${If} $0 == '"$INSTDIR\origin-rust.exe"'
    DeleteRegValue HKCU "${RUNKEY}" "OriginRust"
  ${EndIf}
  ; User data in %LOCALAPPDATA%\OriginRust\data is kept on purpose.
  Delete "$DESKTOP\Origin Rust.lnk"
  Delete "$SMPROGRAMS\Origin Rust\Origin Rust.lnk"
  Delete "$SMPROGRAMS\Origin Rust\Uninstall Origin Rust.lnk"
  RMDir "$SMPROGRAMS\Origin Rust"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTKEY}"
SectionEnd
