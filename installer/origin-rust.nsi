; Origin Rust — NSIS installer (Phase 4)
; Per-user install to %LOCALAPPDATA%\Programs\OriginRust, matching the
; reference packaging model. Build (Windows or Linux with NSIS):
;   makensis installer/origin-rust.nsi
; Expects dist-windows\ staged portable files beside this script's
; parent (run tools/package-windows.sh first, or stage manually).
; Unsigned: SmartScreen will warn until a signing cert exists (paid,
; out of scope). No admin rights, no services, no autostart.

Unicode True
!include "MUI2.nsh"
!include "LogicLib.nsh"

!define APPNAME "Origin Rust"
!define APPVERSION "0.6.0"
!define PUBLISHER "tianola"
!define STAGE "..\dist-windows\origin-rust_0.6.0_windows_portable"

Name "${APPNAME} ${APPVERSION}"
OutFile "..\dist-windows\origin-rust_${APPVERSION}_windows_setup.exe"
InstallDir "$LOCALAPPDATA\Programs\OriginRust"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Greek"

Section "Origin Rust" SecMain
  SetOutPath "$INSTDIR"
  File "${STAGE}\origin-rust.exe"
  File "${STAGE}\libmpv-2.dll"
  File "${STAGE}\libEGL.dll"
  File "${STAGE}\libGLESv2.dll"
  File "${STAGE}\README.md"
  File "${STAGE}\LICENSE"
  SetOutPath "$INSTDIR\assets\fonts"
  File "${STAGE}\assets\fonts\*.ttf"
  SetOutPath "$INSTDIR\licenses"
  File /nonfatal "${STAGE}\licenses\*.*"
  CreateShortcut "$DESKTOP\Origin Rust.lnk" "$INSTDIR\origin-rust.exe"
  CreateDirectory "$SMPROGRAMS\Origin Rust"
  CreateShortcut "$SMPROGRAMS\Origin Rust\Origin Rust.lnk" "$INSTDIR\origin-rust.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust" \
    "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust" \
    "DisplayVersion" "${APPVERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust" \
    "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust" \
    "UninstallString" "$INSTDIR\uninstall.exe"
SectionEnd

Section "Uninstall"
  ; User data in %LOCALAPPDATA%\OriginRust\data is kept on purpose.
  Delete "$DESKTOP\Origin Rust.lnk"
  Delete "$SMPROGRAMS\Origin Rust\Origin Rust.lnk"
  RMDir "$SMPROGRAMS\Origin Rust"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\OriginRust"
SectionEnd
