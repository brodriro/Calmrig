; Hooks del instalador NSIS de Tauri (bundle.windows.nsis.installerHooks).
;
; El instalador es por equipo y corre elevado, así que la CLI puede escribir en HKLM.
; - Al instalar: la carpeta de FrameRush entra en el PATH del sistema (`framerush system-path`).
;   Lo hace la CLI y no NSIS, porque las cadenas de NSIS tienen un tope de 1024 caracteres y
;   podrían truncar un PATH largo.
; - Al instalar, si el driver PawnIO falta o es anterior a 2.0 (la mínima de LibreHardwareMonitor,
;   que lee `DisplayVersion` de su clave de desinstalación en la vista de 64 bits), se ofrece
;   instalarlo con su propio instalador (`PawnIO_setup.exe -install`, como LHM). Sin preguntar no
;   se instala: en modo silencioso o pasivo (actualizaciones) se omite. Si pide reiniciar
;   (`ERROR_SUCCESS_REBOOT_REQUIRED`, notas de PawnIO.Setup 2.2.0), se marca el reinicio.
;   Al desinstalar FrameRush, PawnIO se queda: es un driver compartido con su propio desinstalador.
; - Al desinstalar (no al actualizar, `$UpdateMode` del template de Tauri): se deshace todo
;   como «Restaurar» (`framerush revert`) y se quita la carpeta del PATH, antes de que se borren
;   los archivos.

!define PAWNIO_UNINSTALL_KEY "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO"
!define ERROR_SUCCESS_REBOOT_REQUIRED 3010

!macro NSIS_HOOK_POSTINSTALL
  nsExec::ExecToLog '"$INSTDIR\framerush.exe" system-path'
  Pop $0

  ${IfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
    SetRegView 64
    ReadRegStr $1 HKLM "${PAWNIO_UNINSTALL_KEY}" "DisplayVersion"
    SetRegView lastused
    StrCpy $2 2 ; 2 = falta o es anterior a 2.0
    ${If} $1 != ""
      ${VersionCompare} $1 "2.0.0.0" $2
    ${EndIf}
    ${If} $2 = 2
      ${If} $LANGUAGE = 1034
        StrCpy $3 "FrameRush puede leer la temperatura de la CPU y los ventiladores de la placa con el driver PawnIO (pawnio.eu), que no está instalado o es anterior a la 2.0.$\r$\n$\r$\n¿Instalarlo ahora?"
      ${Else}
        StrCpy $3 "FrameRush can read the CPU temperature and motherboard fans with the PawnIO driver (pawnio.eu), which is missing or older than 2.0.$\r$\n$\r$\nInstall it now?"
      ${EndIf}
      MessageBox MB_YESNO|MB_ICONQUESTION $3 /SD IDNO IDNO pawnio_done
        ExecWait '"$INSTDIR\pawnio\PawnIO_setup.exe" -install' $0
        ${If} $0 = ${ERROR_SUCCESS_REBOOT_REQUIRED}
          SetRebootFlag true
        ${EndIf}
      pawnio_done:
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    nsExec::ExecToLog '"$INSTDIR\framerush.exe" revert'
    Pop $0
    nsExec::ExecToLog '"$INSTDIR\framerush.exe" system-path --remove'
    Pop $0
  ${EndIf}
!macroend
