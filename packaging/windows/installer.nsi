Unicode true
!include "MUI2.nsh"

!ifndef VERSION
  !define VERSION "0.1.1"
!endif
!ifndef SOURCE_DIR
  !define SOURCE_DIR "..\..\dist\windows\Clip"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\dist\clip-${VERSION}-windows-x64-setup.exe"
!endif
!ifndef ASSETS_DIR
  !define ASSETS_DIR "${__FILEDIR__}/assets"
!endif

!define APP_WEBSITE "https://diyyourdata.com"
!define BUG_EMAIL "tauseef@diyyourdata.com"

Name "Clip ${VERSION}"
Caption "Clip ${VERSION} Setup"
BrandingText "Clip ${VERSION} · diyyourdata.com"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Clip"
InstallDirRegKey HKCU "Software\Clip" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!define MUI_ICON "${ASSETS_DIR}/clip.ico"
!define MUI_UNICON "${ASSETS_DIR}/clip.ico"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "${ASSETS_DIR}/installer-header.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${ASSETS_DIR}/installer-welcome.bmp"

!define MUI_WELCOMEPAGE_TITLE "Welcome to Clip ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Clip is a local screen recorder and video editor for creators — no account, no subscription, no cloud.\r\n\r\nThis will install Clip ${VERSION} for your user account. No administrator rights are required.\r\n\r\nWebsite: ${APP_WEBSITE}\r\nReport a bug: ${BUG_EMAIL}\r\n\r\nClick Next to continue."

!define MUI_FINISHPAGE_RUN "$INSTDIR\clip.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Clip now"
!define MUI_FINISHPAGE_TITLE "Clip ${VERSION} is installed"
!define MUI_FINISHPAGE_TEXT "Clip ${VERSION} has been installed on your computer.\r\n\r\nWhen Clip starts, your browser opens the recorder at http://127.0.0.1:3001. Recordings and settings are saved in %LOCALAPPDATA%\Clip.\r\n\r\nWebsite: ${APP_WEBSITE}\r\nReport a bug: ${BUG_EMAIL}"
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

Section "Clip (required)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${SOURCE_DIR}/clip.exe"
  File "${SOURCE_DIR}/clip.ico"
  File "${SOURCE_DIR}/ffmpeg.exe"
  File "${SOURCE_DIR}/ffprobe.exe"
  File "${SOURCE_DIR}/README.txt"
  File "${SOURCE_DIR}/LICENSE"
  File "${SOURCE_DIR}/LICENSE-ffmpeg.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Clip"
  CreateShortcut "$SMPROGRAMS\Clip\Clip.lnk" "$INSTDIR\clip.exe" "" "$INSTDIR\clip.ico" 0
  CreateShortcut "$SMPROGRAMS\Clip\Uninstall Clip.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\clip.ico" 0
  CreateShortcut "$DESKTOP\Clip.lnk" "$INSTDIR\clip.exe" "" "$INSTDIR\clip.ico" 0

  WriteRegStr HKCU "Software\Clip" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "DisplayName" "Clip"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "Publisher" "diyyourdata"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "URLInfoAbout" "${APP_WEBSITE}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "Comments" "Clip ${VERSION}. Report a bug: ${BUG_EMAIL}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "DisplayIcon" "$INSTDIR\clip.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\Clip.lnk"
  Delete "$SMPROGRAMS\Clip\Clip.lnk"
  Delete "$SMPROGRAMS\Clip\Uninstall Clip.lnk"
  RMDir "$SMPROGRAMS\Clip"

  Delete "$INSTDIR\clip.exe"
  Delete "$INSTDIR\clip.ico"
  Delete "$INSTDIR\ffmpeg.exe"
  Delete "$INSTDIR\ffprobe.exe"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\LICENSE-ffmpeg.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Clip"
  DeleteRegKey HKCU "Software\Clip"
  ; %LOCALAPPDATA%\Clip (recordings, brand assets, database) is left in place on purpose.
SectionEnd
