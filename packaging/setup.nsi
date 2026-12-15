Unicode True
Name "SparkLine Studio 0.2.0 beta 783"
OutFile "/out/SparkLine-Studio-Windows-x64-783-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\SparkLine Studio"
RequestExecutionLevel user
Icon "/checkout/assets/icons/SparkLine.ico"
VIProductVersion "0.2.0.783"
VIAddVersionKey "ProductName" "SparkLine Studio"
VIAddVersionKey "FileDescription" "SparkLine Studio Setup"
VIAddVersionKey "FileVersion" "0.2.0.783"
VIAddVersionKey "LegalCopyright" "SparkLine Studio contributors"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\SparkLineStudio"
Section
 SetOutPath "$INSTDIR"
 File /r "/tmp/win783/*"
 WriteUninstaller "$INSTDIR\Uninstall.exe"
 CreateShortcut "$SMPROGRAMS\SparkLine Studio.lnk" "$INSTDIR\sparkline-studio.exe"
 WriteRegStr HKCU "${KEY}" "DisplayName" "SparkLine Studio"
 WriteRegStr HKCU "${KEY}" "DisplayVersion" "0.2.0-beta.783"
 WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
SectionEnd
Section "Uninstall"
 Delete "$SMPROGRAMS\SparkLine Studio.lnk"
 !include "/tmp/remove783.nsh"
 Delete "$INSTDIR\Uninstall.exe"
 RMDir "$INSTDIR"
 DeleteRegKey HKCU "${KEY}"
SectionEnd
