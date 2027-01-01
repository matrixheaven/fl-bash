Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma
!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh
!ifdef FSH_SIGNCERT
!uninstfinalize '"${FSH_SIGNTOOL}" sign /fd SHA256 /sha1 ${FSH_SIGNCERT} "%1"' = 0
!endif
Name "fsh"
VIProductVersion "${FSH_NUMERIC}"
VIAddVersionKey "ProductName" "fsh"
VIAddVersionKey "ProductVersion" "${FSH_VERSION}"
VIAddVersionKey "FileVersion" "${FSH_VERSION}"
VIAddVersionKey "FileDescription" "fsh setup and uninstall"
VIAddVersionKey "LegalCopyright" "MIT license. See LICENSE."
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\fsh"
!ifndef SANDBOX
InstallDirRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\fsh" "InstallLocation"
!endif
Var selected
Var mode
Var params
Var want
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_COMPONENTSPAGE_TEXT_TOP "$(pick)"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"
LangString pick ${LANG_ENGLISH} "Select optional commands or choose Shell only. Commands share one image via NTFS hard links. Reopen your terminal after setup."
LangString pick ${LANG_SIMPCHINESE} "勾选需要的工具，选择「仅 Shell」可全部取消。工具通过 NTFS 硬链接共用一个程序。安装后请重新打开终端。"
LangString allTools ${LANG_ENGLISH} "Shell and all tools"
LangString allTools ${LANG_SIMPCHINESE} "Shell 和全部工具"
LangString shellOnly ${LANG_ENGLISH} "Shell only"
LangString shellOnly ${LANG_SIMPCHINESE} "仅 Shell"
LangString fail ${LANG_ENGLISH} "Close running programs and check the installation directory."
LangString fail ${LANG_SIMPCHINESE} "未能完成操作。请关闭正在使用的程序并检查安装目录。"
InstType "$(allTools)"
InstType "$(shellOnly)"

Section "fsh.exe"
  SectionIn 1 2 RO
  StrCpy $selected ","
  StrCpy $mode "user"
  ${GetParameters} $params
  ClearErrors
  ${GetOptions} $params "/PORTABLE" $0
  ${IfNot} ${Errors}
    StrCpy $mode "portable"
  ${EndIf}
  ClearErrors
  ${GetOptions} $params "/TOOLS=" $want
  ${IfNot} ${Errors}
    ${If} $want == ""
      SetErrorLevel 1
      Abort
    ${EndIf}
    ${If} $want != "none"
      StrCpy $selected ",$want,"
    ${EndIf}
  ${Else}
    StrCpy $want ""
  ${EndIf}
SectionEnd

!macro Tool tool
Section "${tool}"
  SectionIn 1
  ${If} $want == ""
    StrCpy $selected "$selected${tool},"
  ${EndIf}
SectionEnd
!macroend
!include commands.nsh

!macro Run action
  File Install.exe
  File tools.txt
  nsExec::ExecToStack '"$PLUGINSDIR\Install.exe" ${action} "$INSTDIR" "$selected" "$mode"'
  Pop $0
  Pop $1
  ${If} $0 != 0
    DetailPrint "$1"
    MessageBox MB_OK|MB_ICONSTOP "$(fail)$\r$\n$1" /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
!macroend

Section -Install
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File fsh.exe
  File LICENSE
  File NOTICE
  File THIRD_PARTY_LICENSE_TEXTS.txt
  ${If} $selected != ","
    File fsh-tools.exe
  ${EndIf}
  WriteUninstaller "$PLUGINSDIR\uninstall.exe"
  !insertmacro Run install
SectionEnd

Section "Uninstall"
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  !insertmacro Run remove
SectionEnd
