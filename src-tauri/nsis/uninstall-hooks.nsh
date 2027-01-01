; Uninstall hooks for Melomae (ticket 27).
;
; The template removes the app data folders only for the Delete
; app data check box, /DELETEAPPDATA, or /UPDATE. This hook keeps
; the database always. It removes the GPU runtime folders and
; the resume folder beside the database in a normal uninstall.
; It removes nothing in an update.
;
; An update starts the uninstaller in place: the reinstall page
; runs it from the install folder with _?=. A normal uninstall
; starts a copy from a temp folder (NSIS exehead Main.c lines
; 329 to 419). The hook compares $EXEDIR $INSTDIR. Equal keeps
; the files. Unequal removes them. No decision keeps them.
; The compare needs no case folding. StrCmp without the case
; flag uses lstrcmpi in a Unicode build (NSIS exehead exec.c,
; EW_STRCMP case).
;
; Removal enumerates each exact folder. A reparse entry gets
; removed itself. Its target never opens. The recursive delete
; follows a junction inside the folder (NSIS util.c myDelete,
; FindFirstFile with recursion and no reparse check).
; Each entry gets a GetFileAttributesW check. Bit 1024 marks a
; junction or a symbolic link. The exact folder itself gets the
; same check first. A parent folder that is a link stops the
; removal inside it, because its target can hold other files.
; An empty $APPDATA or $LOCALAPPDATA removes nothing.
;
; The template removes the app folders with a recursive delete
; when the check box stands set. That delete follows links. The
; PREUNINSTALL hook keeps the box state in our variable and sets
; the template state to 0. The POSTUNINSTALL hook then removes
; the app folders with the safe walk and repeats the registry
; deletes of the template block. Nothing deletes before the
; app-running check of the template. An update never enters
; this path.

; Match the Modern UI header and Welcome/Finish surfaces to DESIGN.md
; (canvas-light #F4F1EC, ink-light #1C1A17) and place the header
; image on the right. Tauri includes this file before MUI_PAGE_WELCOME,
; so these defines run before MUI_INTERFACE applies its defaults.
!define MUI_BGCOLOR "F4F1EC"
!define MUI_TEXTCOLOR "1C1A17"
!define MUI_HEADERIMAGE_RIGHT

Var MelomaeKeepFiles
Var MelomaeDeleteAppData
Var MelomaeRealFolder

Function un.MelomaeTrimSlash
  ; $R0 in and out. Removes trailing backslashes. Keeps one char.
  ${While} $R0 != ""
    StrCpy $R3 "0"
    ${Do}
      StrCpy $R2 $R0 1 $R3
      ${If} $R2 == ""
        ${Break}
      ${EndIf}
      IntOp $R3 $R3 + 1
    ${Loop}
    ${If} $R3 <= 1
      ${Break}
    ${EndIf}
    StrCpy $R2 $R0 1 -1
    ${If} $R2 != "\"
      ${Break}
    ${EndIf}
    IntOp $R3 $R3 - 1
    StrCpy $R0 $R0 $R3
  ${EndWhile}
FunctionEnd

Function un.MelomaeDeleteTree
  ; $R0 holds the exact folder. The caller checked it is no link.
  ; Recursion deletes children before their folder. The path and
  ; the find handle stay on the stack across each recursive call.
  ClearErrors
  FindFirst $R1 $R2 "$R0\*.*"
  ${IfNot} ${Errors}
    ${Do}
      ${If} $R2 != "."
      ${AndIf} $R2 != ".."
        System::Call 'kernel32::GetFileAttributesW(w "$R0\$R2") i .r3'
        ${If} $3 <> -1
          IntOp $4 $3 & 1024
          ${If} $4 <> 0
            IntOp $4 $3 & 16
            ${If} $4 <> 0
              RMDir "$R0\$R2"
            ${Else}
              Delete "$R0\$R2"
            ${EndIf}
          ${Else}
            IntOp $4 $3 & 16
            ${If} $4 <> 0
              Push $R0
              Push $R1
              StrCpy $R0 "$R0\$R2"
              Call un.MelomaeDeleteTree
              Pop $R1
              Pop $R0
            ${Else}
              Delete "$R0\$R2"
            ${EndIf}
          ${EndIf}
        ${EndIf}
      ${EndIf}
      ClearErrors
      FindNext $R1 $R2
    ${LoopUntil} ${Errors}
    FindClose $R1
  ${EndIf}
  RMDir "$R0"
FunctionEnd

!macro MelomaeRemoveExactFolder path
  System::Call 'kernel32::GetFileAttributesW(w "${path}") i .r0'
  ${If} $0 <> -1
    IntOp $1 $0 & 1024
    ${If} $1 <> 0
      IntOp $1 $0 & 16
      ${If} $1 <> 0
        RMDir "${path}"
      ${Else}
        Delete "${path}"
      ${EndIf}
    ${Else}
      StrCpy $R0 "${path}"
      Call un.MelomaeDeleteTree
    ${EndIf}
  ${EndIf}
!macroend

; Sets $MelomaeRealFolder to 1 for a folder that is no link, else to 0.
!macro MelomaeCheckRealFolder path
  StrCpy $MelomaeRealFolder "0"
  System::Call 'kernel32::GetFileAttributesW(w "${path}") i .r0'
  ${If} $0 <> -1
    IntOp $1 $0 & 1040
    ${If} $1 = 16
      StrCpy $MelomaeRealFolder "1"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  StrCpy $MelomaeDeleteAppData $DeleteAppDataCheckboxState
  StrCpy $DeleteAppDataCheckboxState "0"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  StrCpy $MelomaeKeepFiles "1"
  ${If} $UpdateMode <> 1
    ${If} $EXEDIR != ""
    ${AndIf} $INSTDIR != ""
      StrCpy $R0 $EXEDIR
      Call un.MelomaeTrimSlash
      StrCpy $R5 $R0
      StrCpy $R0 $INSTDIR
      Call un.MelomaeTrimSlash
      StrCpy $R1 $R0
      StrCpy $R0 $R5
      ${If} $R0 != $R1
        StrCpy $MelomaeKeepFiles "0"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} $MelomaeKeepFiles = 0
    SetShellVarContext current
    ${If} $LOCALAPPDATA != ""
      !insertmacro MelomaeCheckRealFolder $LOCALAPPDATA\io.github.whitelicorice.melomae
      ${If} $MelomaeRealFolder = 1
        !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\v1.31.1-cuda12
        !insertmacro MelomaeCheckRealFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\downloads
        ${If} $MelomaeRealFolder = 1
          !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\downloads\v1.31.1-cuda12
        ${EndIf}
      ${EndIf}
    ${EndIf}
    ${If} $APPDATA != ""
      !insertmacro MelomaeCheckRealFolder $APPDATA\io.github.whitelicorice.melomae
      ${If} $MelomaeRealFolder = 1
        !insertmacro MelomaeRemoveExactFolder $APPDATA\io.github.whitelicorice.melomae\resume
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} $MelomaeDeleteAppData = 1
  ${AndIf} $UpdateMode <> 1
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
    SetShellVarContext current
    ${If} $APPDATA != ""
      !insertmacro MelomaeRemoveExactFolder $APPDATA\io.github.whitelicorice.melomae
    ${EndIf}
    ${If} $LOCALAPPDATA != ""
      !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae
    ${EndIf}
  ${EndIf}
!macroend
