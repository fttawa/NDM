!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "Software\Google\Chrome\NativeMessagingHosts\com.ndm.launcher" "" "$INSTDIR\ndm-native-host.json"
  WriteRegStr HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.ndm.launcher" "" "$INSTDIR\ndm-native-host.json"
  WriteRegStr HKCU "Software\Chromium\NativeMessagingHosts\com.ndm.launcher" "" "$INSTDIR\ndm-native-host.json"
  ; Preserve an existing opt-in while updating its executable path.
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "NDM"
  ${If} $0 != ""
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "NDM" '$\"$INSTDIR\ndm.exe$\" --background'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
  ReadRegStr $0 HKCU "Software\Google\Chrome\NativeMessagingHosts\com.ndm.launcher" ""
  ${If} $0 == "$INSTDIR\ndm-native-host.json"
    DeleteRegKey HKCU "Software\Google\Chrome\NativeMessagingHosts\com.ndm.launcher"
  ${EndIf}
  ReadRegStr $0 HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.ndm.launcher" ""
  ${If} $0 == "$INSTDIR\ndm-native-host.json"
    DeleteRegKey HKCU "Software\Microsoft\Edge\NativeMessagingHosts\com.ndm.launcher"
  ${EndIf}
  ReadRegStr $0 HKCU "Software\Chromium\NativeMessagingHosts\com.ndm.launcher" ""
  ${If} $0 == "$INSTDIR\ndm-native-host.json"
    DeleteRegKey HKCU "Software\Chromium\NativeMessagingHosts\com.ndm.launcher"
  ${EndIf}
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "NDM"
  ${If} $0 == '$\"$INSTDIR\ndm.exe$\" --background'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "NDM"
  ${EndIf}
  ${EndIf}
!macroend
