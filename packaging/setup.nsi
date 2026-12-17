Unicode True
!searchparse /file "${__FILEDIR__}/../assets/update-trust.json" '"channel": "' CHANNEL '"'
!if "${CHANNEL}" == "beta"
  Name "SparkLine Studio ${VERSION} beta ${REVISION}"
  !define DISPLAY_VERSION "${VERSION}-beta.${REVISION}"
!else if "${CHANNEL}" == "stable"
  Name "SparkLine Studio ${VERSION}"
  !define DISPLAY_VERSION "${VERSION}"
!else
  !error "Unsupported update channel"
!endif
OutFile "SparkLine-Studio-Windows-x64-${REVISION}-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\SparkLine Studio"
RequestExecutionLevel user
Icon "SparkLine.ico"
VIProductVersion "${VERSION}.${REVISION}"
VIAddVersionKey "ProductVersion" "${VERSION}.${REVISION}"
VIAddVersionKey "OriginalFilename" "SparkLine-Studio-Windows-x64-${REVISION}-Setup.exe"
VIAddVersionKey "ProductName" "SparkLine Studio"
VIAddVersionKey "FileDescription" "SparkLine Studio Setup"
VIAddVersionKey "FileVersion" "${VERSION}.${REVISION}"
VIAddVersionKey "LegalCopyright" "SparkLine Studio contributors"
!ifdef SIGN_UNINSTALLER
!uninstfinalize 'python3 -B windows_signing.py "%1"' = 0
!endif
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\SparkLineStudio"
Section
 SetOutPath "$INSTDIR"
 File /r "payload/*"
 WriteUninstaller "$INSTDIR\Uninstall.exe"
 CreateShortcut "$SMPROGRAMS\SparkLine Studio.lnk" "$INSTDIR\sparkline-studio.exe"
 WriteRegStr HKCU "${KEY}" "DisplayName" "SparkLine Studio"
 WriteRegStr HKCU "${KEY}" "DisplayVersion" "${DISPLAY_VERSION}"
 WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
SectionEnd
Section "Uninstall"
 Delete "$SMPROGRAMS\SparkLine Studio.lnk"
 !include "remove.nsh"
 Delete "$INSTDIR\Uninstall.exe"
 RMDir "$INSTDIR"
 DeleteRegKey HKCU "${KEY}"
SectionEnd
