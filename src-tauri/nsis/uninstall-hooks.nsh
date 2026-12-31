; Uninstall hooks for Melomae (ticket 27, R75 fixes).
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
;
; Removal enumerates each exact folder and skips reparse entries.
; The recursive delete follows a junction inside the folder
; (NSIS util.c myDelete, FindFirstFile with recursion and no
; reparse check).
; Each entry gets a GetFileAttributesW check. Bit 1024 marks a
; junction or a symbolic link. The exact folder itself gets the
; same check first. A parent junction is not checked: its target
; holds our own files, so removal through it is correct.

Var MelomaeKeepFiles
Var MelomaeWorkDepth
Var MelomaeRmdirDepth
Var MelomaeLowerOut

Function un.MelomaeLower
  ; $R0 in and out. ASCII letters A to Z become a to z. Other
  ; characters stay. The System plugin string calls crashed the
  ; uninstaller in probes, so this stays pure NSIS logic.
  StrCpy $MelomaeLowerOut ""
  StrCpy $R3 "0"
  ${Do}
    StrCpy $R2 $R0 1 $R3
    ${If} $R2 == ""
      ${Break}
    ${EndIf}
    ${If} $R2 == "A"
      StrCpy $R2 "a"
    ${ElseIf} $R2 == "B"
      StrCpy $R2 "b"
    ${ElseIf} $R2 == "C"
      StrCpy $R2 "c"
    ${ElseIf} $R2 == "D"
      StrCpy $R2 "d"
    ${ElseIf} $R2 == "E"
      StrCpy $R2 "e"
    ${ElseIf} $R2 == "F"
      StrCpy $R2 "f"
    ${ElseIf} $R2 == "G"
      StrCpy $R2 "g"
    ${ElseIf} $R2 == "H"
      StrCpy $R2 "h"
    ${ElseIf} $R2 == "I"
      StrCpy $R2 "i"
    ${ElseIf} $R2 == "J"
      StrCpy $R2 "j"
    ${ElseIf} $R2 == "K"
      StrCpy $R2 "k"
    ${ElseIf} $R2 == "L"
      StrCpy $R2 "l"
    ${ElseIf} $R2 == "M"
      StrCpy $R2 "m"
    ${ElseIf} $R2 == "N"
      StrCpy $R2 "n"
    ${ElseIf} $R2 == "O"
      StrCpy $R2 "o"
    ${ElseIf} $R2 == "P"
      StrCpy $R2 "p"
    ${ElseIf} $R2 == "Q"
      StrCpy $R2 "q"
    ${ElseIf} $R2 == "R"
      StrCpy $R2 "r"
    ${ElseIf} $R2 == "S"
      StrCpy $R2 "s"
    ${ElseIf} $R2 == "T"
      StrCpy $R2 "t"
    ${ElseIf} $R2 == "U"
      StrCpy $R2 "u"
    ${ElseIf} $R2 == "V"
      StrCpy $R2 "v"
    ${ElseIf} $R2 == "W"
      StrCpy $R2 "w"
    ${ElseIf} $R2 == "X"
      StrCpy $R2 "x"
    ${ElseIf} $R2 == "Y"
      StrCpy $R2 "y"
    ${ElseIf} $R2 == "Z"
      StrCpy $R2 "z"
    ${EndIf}
    StrCpy $MelomaeLowerOut "$MelomaeLowerOut$R2"
    IntOp $R3 $R3 + 1
  ${Loop}
  StrCpy $R0 $MelomaeLowerOut
FunctionEnd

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
  StrCpy $MelomaeWorkDepth "0"
  StrCpy $MelomaeRmdirDepth "0"
  Push $R0
  IntOp $MelomaeWorkDepth $MelomaeWorkDepth + 1
  ${While} $MelomaeWorkDepth > 0
    Pop $R0
    IntOp $MelomaeWorkDepth $MelomaeWorkDepth - 1
    ClearErrors
    FindFirst $R1 $R2 "$R0\*.*"
    ${IfNot} ${Errors}
      ${Do}
        ${If} $R2 != "."
        ${AndIf} $R2 != ".."
          System::Call 'kernel32::GetFileAttributesW(w "$R0\$R2") i .r3'
          ${If} $R3 <> -1
            IntOp $R4 $R3 & 1024
            ${If} $R4 = 0
              IntOp $R4 $R3 & 16
              ${If} $R4 <> 0
                Push "$R0\$R2"
                IntOp $MelomaeWorkDepth $MelomaeWorkDepth + 1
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
    Push $R0
    IntOp $MelomaeRmdirDepth $MelomaeRmdirDepth + 1
  ${EndWhile}
  ${While} $MelomaeRmdirDepth > 0
    Pop $R0
    IntOp $MelomaeRmdirDepth $MelomaeRmdirDepth - 1
    RMDir "$R0"
  ${EndWhile}
FunctionEnd

!macro MelomaeRemoveExactFolder path
  System::Call 'kernel32::GetFileAttributesW(w "${path}") i .r0'
  ${If} $0 <> -1
    IntOp $1 $0 & 1024
    ${If} $1 = 0
      StrCpy $R0 "${path}"
      Call un.MelomaeDeleteTree
    ${EndIf}
  ${EndIf}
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
        Call un.MelomaeLower
        StrCpy $R5 $R0
        StrCpy $R0 $R1
        Call un.MelomaeLower
        StrCpy $R1 $R0
        StrCpy $R0 $R5
        ${If} $R0 != $R1
          StrCpy $MelomaeKeepFiles "0"
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} $MelomaeKeepFiles = 0
    SetShellVarContext current
    !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\v1.31.1-cuda12
    !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\downloads\v1.31.1-cuda12
    !insertmacro MelomaeRemoveExactFolder $APPDATA\io.github.whitelicorice.melomae\resume
  ${EndIf}
!macroend
