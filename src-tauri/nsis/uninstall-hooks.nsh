; Uninstall hooks for Melomae (ticket 27).
;
; The Tauri NSIS template removes the program files, the shortcuts,
; and the registry keys in every uninstall. It removes the app data
; folders only when the Delete app data check box is selected or
; the uninstaller runs with the DELETEAPPDATA switch. The template
; guards that removal with the update mode, so an update keeps the
; app data folders.
;
; Two folders hold data that a fresh install can make again. The
; downloaded GPU runtime is large. The files of stopped restores
; are large. A user who uninstalls expects the disk space back.
; The post uninstall hook below removes those folders in every
; uninstall that is not an update. It keeps the database with the
; history and the settings. It keeps the rest of the app data and
; cache folders.
;
; The hook removes only exact folder paths that the app itself
; uses. Each path in the macro calls below has a literal folder
; name. No path comes from a setting. The hook calls no removal
; when the exact path is a junction or a symbolic link. The
; kernel32 call reads the file attributes of the exact path. The
; reparse point bit in the attributes (0x400, decimal 1024) marks
; a junction or a symbolic link. A missing path reads back -1 and
; the hook skips it.
;
; The paths:
;   GPU runtime, installed set:
;     $LOCALAPPDATA\io.github.whitelicorice.melomae\v1.31.1-cuda12
;   GPU runtime, download archives:
;     $LOCALAPPDATA\io.github.whitelicorice.melomae\downloads\v1.31.1-cuda12
;   Stopped restores of the app, beside the database:
;     $APPDATA\io.github.whitelicorice.melomae\resume
;   Stopped restores of the command line entry point:
;     $TEMP\melomae-resume
;
; An update runs the uninstaller with the UPDATE switch. The
; template sets the update mode variable from that switch. The
; hook then does nothing. The check box block of the template
; also stays inactive during an update.
;
; The hook never touches an output folder or an input file. No
; removed path comes from a setting. The output folder is a
; setting in the database, and the database stays.

!macro MelomaeRemoveExactFolder path
  System::Call 'kernel32::GetFileAttributesW(w "${path}") i .r0'
  ${If} $0 <> -1
    IntOp $1 $0 & 1024
    ${If} $1 = 0
      RMDir /r "${path}"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    SetShellVarContext current
    !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\v1.31.1-cuda12
    !insertmacro MelomaeRemoveExactFolder $LOCALAPPDATA\io.github.whitelicorice.melomae\downloads\v1.31.1-cuda12
    !insertmacro MelomaeRemoveExactFolder $APPDATA\io.github.whitelicorice.melomae\resume
    !insertmacro MelomaeRemoveExactFolder $TEMP\melomae-resume
  ${EndIf}
!macroend
