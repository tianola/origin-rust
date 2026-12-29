; Origin Rust — NSIS installer
; Per-user install to %LOCALAPPDATA%\Programs\OriginRust (no admin,
; no services, no autostart). User data in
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
!define APPVERSION "0.7.0"
!define PUBLISHER "tianola"
!define STAGE "..\dist-windows\origin-rust_0.7.0_windows_portable"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust"

Name "${APPNAME} ${APPVERSION}"
OutFile "..\dist-windows\origin-rust_${APPVERSION}_windows_setup.exe"
InstallDir "$LOCALAPPDATA\Programs\OriginRust"
InstallDirRegKey HKCU "${UNINSTKEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "0.7.0.0"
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

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "Origin Rust application files"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Create a shortcut on the Desktop"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  SetShellVarContext current
  ; User data in %LOCALAPPDATA%\OriginRust\data is kept on purpose.
  Delete "$DESKTOP\Origin Rust.lnk"
  Delete "$SMPROGRAMS\Origin Rust\Origin Rust.lnk"
  Delete "$SMPROGRAMS\Origin Rust\Uninstall Origin Rust.lnk"
  RMDir "$SMPROGRAMS\Origin Rust"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTKEY}"
SectionEnd
