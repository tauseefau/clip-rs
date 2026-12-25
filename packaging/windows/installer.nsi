Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"

!ifndef VERSION
  !define VERSION "0.2.8"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "..\..\dist\windows\Kinemara"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\dist\kinemara-${VERSION}-windows-x64-setup.exe"
!endif
!ifndef ASSETS_DIR
  !define ASSETS_DIR "${__FILEDIR__}/assets"
!endif

!define APP_WEBSITE "https://diyyourdata.com"
!define BUG_EMAIL "tauseef@diyyourdata.com"

Name "Kinemara ${VERSION}"
Caption "Kinemara ${VERSION} Setup"
BrandingText "Kinemara ${VERSION} · diyyourdata.com"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Kinemara"
InstallDirRegKey HKCU "Software\Kinemara" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
; A locked file may only be retried or cancelled: "Ignore" left the old kinemara.exe in place while the
; uninstall entry already said the new version.
AllowSkipFiles off

; Windows will not replace a running kinemara.exe, so close every running copy first (ffmpeg children too).
!macro CLOSE_KINEMARA WHAT
  nsExec::Exec '"$SYSDIR\cmd.exe" /c tasklist /FI "IMAGENAME eq kinemara.exe" /NH | "$SYSDIR\find.exe" /I "kinemara.exe"'
  Pop $0
  ${If} $0 == 0
    MessageBox MB_OKCANCEL|MB_ICONINFORMATION "Kinemara is running and will be closed to ${WHAT}.$\r$\n$\r$\nFinish or stop any recording first, then click OK." /SD IDOK IDOK +2
    Abort "Kinemara is still running. Close it and run Setup again."
    nsExec::Exec '"$SYSDIR\taskkill.exe" /F /T /IM kinemara.exe'
    Pop $0
    Sleep 1500
  ${EndIf}
!macroend

!define MUI_ABORTWARNING
!define MUI_ICON "${ASSETS_DIR}/kinemara.ico"
!define MUI_UNICON "${ASSETS_DIR}/kinemara.ico"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "${ASSETS_DIR}/installer-header.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${ASSETS_DIR}/installer-welcome.bmp"

!define MUI_WELCOMEPAGE_TITLE "Welcome to Kinemara ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Kinemara — free screen recorder && video editor$\r$\n$\r$\nThis will install Kinemara ${VERSION} for your user account. No administrator rights are required.$\r$\n$\r$\nWebsite: ${APP_WEBSITE}$\r$\nReport a bug: ${BUG_EMAIL}$\r$\n$\r$\nClick Next to continue."

!define MUI_FINISHPAGE_RUN "$INSTDIR\kinemara.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Kinemara now"
!define MUI_FINISHPAGE_TITLE "Kinemara ${VERSION} is installed"
!define MUI_FINISHPAGE_TEXT "Kinemara ${VERSION} has been installed on your computer.$\r$\n$\r$\nWhen Kinemara starts, your browser opens the recorder at http://127.0.0.1:3001. Your existing recordings are kept.$\r$\n$\r$\nWebsite: ${APP_WEBSITE}$\r$\nReport a bug: ${BUG_EMAIL}"
!define MUI_FINISHPAGE_LINK "Visit diyyourdata.com"
!define MUI_FINISHPAGE_LINK_LOCATION "${APP_WEBSITE}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${SOURCE_DIR}/LICENSE"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Kinemara (required)" SecMain
  SectionIn RO
  !insertmacro CLOSE_KINEMARA "finish the update"
  IfFileExists "$LOCALAPPDATA\Programs\Clip\uninstall.exe" 0 install
    ClearErrors
    ExecWait '"$LOCALAPPDATA\Programs\Clip\uninstall.exe" /S _?=$LOCALAPPDATA\Programs\Clip' $0
    IfErrors failed
    StrCmp $0 0 cleanup
  failed:
    Abort "Could not uninstall Clip. Close it and try again."
  cleanup:
    Delete "$LOCALAPPDATA\Programs\Clip\uninstall.exe"
    RMDir "$LOCALAPPDATA\Programs\Clip"
  install:
  SetOutPath "$INSTDIR"
  File "${SOURCE_DIR}/kinemara.exe"
  File "${SOURCE_DIR}/kinemara.ico"
  File "${SOURCE_DIR}/ffmpeg.exe"
  File "${SOURCE_DIR}/ffprobe.exe"
  File "${SOURCE_DIR}/README.txt"
  File "${SOURCE_DIR}/LICENSE"
  File "${SOURCE_DIR}/LICENSE-ffmpeg.txt"
  File /r "${SOURCE_DIR}/whisper"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Kinemara"
  CreateShortcut "$SMPROGRAMS\Kinemara\Kinemara.lnk" "$INSTDIR\kinemara.exe" "" "$INSTDIR\kinemara.ico" 0
  CreateShortcut "$SMPROGRAMS\Kinemara\Uninstall Kinemara.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\kinemara.ico" 0
  CreateShortcut "$DESKTOP\Kinemara.lnk" "$INSTDIR\kinemara.exe" "" "$INSTDIR\kinemara.ico" 0

  WriteRegStr HKCU "Software\Kinemara" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "DisplayName" "Kinemara"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "Publisher" "diyyourdata"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "URLInfoAbout" "${APP_WEBSITE}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "Comments" "Kinemara ${VERSION}. Report a bug: ${BUG_EMAIL}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "DisplayIcon" "$INSTDIR\kinemara.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara" "NoRepair" 1
SectionEnd

Section "Uninstall"
  !insertmacro CLOSE_KINEMARA "remove it"
  Delete "$DESKTOP\Kinemara.lnk"
  Delete "$SMPROGRAMS\Kinemara\Kinemara.lnk"
  Delete "$SMPROGRAMS\Kinemara\Uninstall Kinemara.lnk"
  RMDir "$SMPROGRAMS\Kinemara"

  Delete "$INSTDIR\kinemara.exe"
  Delete "$INSTDIR\kinemara.ico"
  Delete "$INSTDIR\ffmpeg.exe"
  Delete "$INSTDIR\ffprobe.exe"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\LICENSE-ffmpeg.txt"
  RMDir /r "$INSTDIR\whisper"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinemara"
  DeleteRegKey HKCU "Software\Kinemara"
  ; %LOCALAPPDATA%\Kinemara (recordings, brand assets, database) is left in place on purpose.
SectionEnd
