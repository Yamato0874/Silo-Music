; Установщик нативной версии Silo Player. Ставится отдельно от обычной версии (своя папка, свои ярлыки, свои данные).
Unicode true
!include "MUI2.nsh"

!define APP "Silo Player Native"
!define VER "1.3.5"
!define EXE "silo-native.exe"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\SiloPlayerNative"
!ifndef SRC
  !define SRC "..\..\target-native\release"
!endif
!ifndef OUT
  !define OUT "..\..\target-native\release\bundle"
!endif

Name "${APP}"
OutFile "${OUT}\Silo Player Native_${VER}_x64-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\SiloPlayerNative"
InstallDirRegKey HKCU "${UNKEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "Silo Player · native"

!define MUI_ICON "..\assets\icon.ico"
!define MUI_UNICON "..\assets\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Запустить Silo Player (native)"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "${VER}.0"
VIAddVersionKey /LANG=${LANG_RUSSIAN} "ProductName" "${APP}"
VIAddVersionKey /LANG=${LANG_RUSSIAN} "FileDescription" "Установщик Silo Player (native)"
VIAddVersionKey /LANG=${LANG_RUSSIAN} "FileVersion" "${VER}"
VIAddVersionKey /LANG=${LANG_RUSSIAN} "LegalCopyright" "© 2026 Silo"

Section "Silo Player Native"
  ; закрыть запущенную нативную версию (обычную версию не трогаем)
  nsExec::Exec 'taskkill /IM ${EXE} /F'
  ; подождать, пока закрытая программа отпустит файл (иначе exe не заменится)
  Sleep 2000
  SetOverwrite on
  SetOutPath "$INSTDIR"
  ClearErrors
  File "${SRC}\${EXE}"
  IfErrors 0 +3
    SetErrorLevel 1
    Abort
  ; лицензия и список сторонних компонентов лежат рядом с программой
  File "..\..\LICENSE"
  File "..\THIRD_PARTY_NATIVE.md"
  File "..\RELEASE_NOTES_1.3.5.md"
  ; встроенный yt-dlp (режим «Библиотека yt-dlp»): программа находит его рядом с собой
  !if /FileExists "${SRC}\yt-dlp\yt-dlp.exe"
    SetOutPath "$INSTDIR\yt-dlp"
    File /r "${SRC}\yt-dlp\*.*"
    SetOutPath "$INSTDIR"
  !endif
  !if /FileExists "${SRC}\runtime\node.exe"
    SetOutPath "$INSTDIR\runtime"
    File "${SRC}\runtime\node.exe"
    File "${SRC}\runtime\LICENSE"
    SetOutPath "$INSTDIR"
  !endif
  !if /FileExists "${SRC}\youtube-zapret\bin\winws2.exe"
    SetOutPath "$INSTDIR\youtube-zapret"
    File /r "${SRC}\youtube-zapret\*.*"
    SetOutPath "$INSTDIR"
  !endif
  ; генератор PO-токенов для yt-dlp (bgutil-ytdlp-pot-provider, GPL-3.0, работает при установленном Node.js)
  !if /FileExists "pot\server\build\generate_once.js"
    SetOutPath "$INSTDIR\pot"
    File /r "pot\server"
    File "pot\LICENSE"
    SetOutPath "$INSTDIR\yt-dlp\yt-dlp-plugins"
    File "pot\bgutil-ytdlp-pot-provider.zip"
    SetOutPath "$INSTDIR"
  !endif
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortCut "$SMPROGRAMS\Silo Player (native).lnk" "$INSTDIR\${EXE}"
  CreateShortCut "$DESKTOP\Silo Player (native).lnk" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "Silo Player (native)"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VER}"
  WriteRegStr HKCU "${UNKEY}" "Publisher" "Silo"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  nsExec::Exec 'taskkill /IM ${EXE} /F'
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$INSTDIR\yt-dlp.exe"
  Delete "$INSTDIR\runtime\node.exe"
  Delete "$INSTDIR\runtime\LICENSE"
  RMDir "$INSTDIR\runtime"
  RMDir /r "$INSTDIR\yt-dlp"
  RMDir /r "$INSTDIR\youtube-zapret"
  RMDir /r "$INSTDIR\pot"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\THIRD_PARTY_NATIVE.md"
  Delete "$INSTDIR\RELEASE_NOTES_1.3.2.md"
  Delete "$INSTDIR\RELEASE_NOTES_1.3.3.md"
  Delete "$INSTDIR\RELEASE_NOTES_1.3.4.md"
  Delete "$INSTDIR\RELEASE_NOTES_1.3.5.md"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Silo Player (native).lnk"
  Delete "$DESKTOP\Silo Player (native).lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "SiloPlayerNative"
  DeleteRegKey HKCU "${UNKEY}"
  ; данные (%APPDATA%\app.silo.player.native) остаются: плейлисты и лайки не пропадут при переустановке
SectionEnd
