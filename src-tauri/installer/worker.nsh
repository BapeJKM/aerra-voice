; The optional CUDA runtime loads the same worker and speech DLL beside its own provider DLLs.
; Refresh only an existing installation. A CPU-only install must not create cuda/.
!macro NSIS_HOOK_POSTINSTALL
  IfFileExists "$INSTDIR\cuda\aerra-voice-cpu.exe" 0 +3
    CopyFiles /SILENT "$INSTDIR\aerra-voice-cpu.exe" "$INSTDIR\cuda"
    CopyFiles /SILENT "$INSTDIR\sherpa-onnx-c-api.dll" "$INSTDIR\cuda"
!macroend
