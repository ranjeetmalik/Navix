; NAVIX installer (NSIS) - per-user install, no admin rights.
; NAVIX is based on Arke (AGPL-3.0); see LICENSE.txt installed alongside.
; Build (from the repository root):
;   makensis -DVERSION=1.0.0 -DEXE=path\to\NAVIX.exe packaging\NAVIX.nsi
Unicode True
RequestExecutionLevel user
!ifndef VERSION
  !define VERSION "1.0.0"
!endif
!ifndef EXE
  !define EXE "NAVIX.exe"
!endif
Name "NAVIX - Navigate everything ${VERSION}"
OutFile "NAVIX-Setup-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\NAVIX"
InstallDirRegKey HKCU "Software\NAVIX" "InstallDir"
SetCompressor /SOLID lzma
Icon "..\crates\app\assets\brand\navix.ico"
UninstallIcon "..\crates\app\assets\brand\navix.ico"

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "NAVIX" SecMain
  SetOutPath "$INSTDIR"
  File "/oname=NAVIX.exe" "${EXE}"
  ; Ship the icon next to the exe and point every shortcut at it explicitly.
  ; Without an explicit IconLocation, Start search showed a generic icon for
  ; NAVIX even though the exe carries the NAVIX icon resource.
  File "/oname=navix.ico" "..\crates\app\assets\brand\navix.ico"
  File "/oname=LICENSE.txt" "..\LICENSE"
  File "/oname=NAVIX.md" "..\NAVIX.md"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; Remove shortcuts from earlier installs first so no stale .lnk (with a
  ; cached generic icon) survives the upgrade.
  Delete "$DESKTOP\NAVIX.lnk"
  Delete "$SMPROGRAMS\NAVIX.lnk"
  Delete "$SMPROGRAMS\NAVIX\NAVIX.lnk"
  Delete "$SMPROGRAMS\NAVIX\Uninstall NAVIX.lnk"
  CreateShortcut "$DESKTOP\NAVIX.lnk" "$INSTDIR\NAVIX.exe" "" "$INSTDIR\navix.ico" 0
  CreateDirectory "$SMPROGRAMS\NAVIX"
  CreateShortcut "$SMPROGRAMS\NAVIX.lnk" "$INSTDIR\NAVIX.exe" "" "$INSTDIR\navix.ico" 0
  CreateShortcut "$SMPROGRAMS\NAVIX\NAVIX.lnk" "$INSTDIR\NAVIX.exe" "" "$INSTDIR\navix.ico" 0
  CreateShortcut "$SMPROGRAMS\NAVIX\Uninstall NAVIX.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\navix.ico" 0
  WriteRegStr HKCU "Software\NAVIX" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NAVIX" "DisplayName" "NAVIX - Navigate everything ${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NAVIX" "DisplayIcon" "$INSTDIR\navix.ico,0"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NAVIX" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NAVIX" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NAVIX" "Publisher" "NAVIX - Navigate everything (based on Arke, AGPL-3.0)"
  ; Tell Explorer/Start search the shortcuts changed so icons refresh.
  System::Call 'shell32::SHChangeNotify(i 0x8000000, i 0, i 0, i 0)'
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\NAVIX.lnk"
  Delete "$SMPROGRAMS\NAVIX.lnk"
  Delete "$SMPROGRAMS\NAVIX\NAVIX.lnk"
  Delete "$SMPROGRAMS\NAVIX\Uninstall NAVIX.lnk"
  RMDir "$SMPROGRAMS\NAVIX"
  Delete "$INSTDIR\NAVIX.exe"
  Delete "$INSTDIR\navix.ico"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\NAVIX.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NAVIX"
  DeleteRegKey HKCU "Software\NAVIX"
  System::Call 'shell32::SHChangeNotify(i 0x8000000, i 0, i 0, i 0)'
SectionEnd
