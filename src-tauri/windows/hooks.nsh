; Akari Desktop: additions to Tauri's NSIS installer (bundle.windows.nsis.installerHooks).
;
; "Start at sign-in" is one value in this user's Run key, written by the app
; itself (src-tauri/src/autostart.rs). Uninstalling removes it, so Windows does
; not try to start an app that is no longer there.
;
; Tauri's own template deletes the same value (it is named after the product);
; this hook keeps that true if the template ever changes.
;
; $UpdateMode is set only when the uninstaller gets /UPDATE, which only Tauri's
; updater passes. Akari has no updater: a newer setup.exe run by hand, with its
; default "uninstall before installing", runs the old uninstaller without
; /UPDATE, so the value is removed and start at sign-in has to be switched on
; again after such an upgrade (DEVELOPMENT.md, "配布").
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Akari"
  ${EndIf}
!macroend
