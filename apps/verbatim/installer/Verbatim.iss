; Verbatim Windows Installer Script (Inno Setup 6)
#define MyAppName "Verbatim"
#define MyAppVersion "0.2.1-beta.2"
#define MyAppPublisher "Verbatim"
#define MyAppExeName "Verbatim.exe"
#define MyAppIcon "verbatim.ico"
#define MyAppMutex "Verbatim.SingleInstance"
#include "..\..\..\build-support\installer.iss"

[Setup]
AppId={{8D6E4B1A-9F2C-4E7A-A1D5-3C8B2F7E9A01}
AppPublisherURL=https://github.com/PixFPS/Verbatim

[Tasks]
; Opt-out. Verbatim reads this choice once on its next start; Settings can change it later.
Name: "updatecheck"; Description: "Check for updates when Verbatim starts"; GroupDescription: "Updates:"

; Keep the payload explicit. Never include a directory or wildcard.
[Files]
Source: "..\dist\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\DirectML.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\verbatim.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\fonts\OFL.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES"; DestDir: "{app}"; Flags: ignoreversion

[Registry]
; Earlier versions registered .verbatim.json, which Windows never used: it only looks at .json.
Root: HKA; Subkey: "Software\Classes\.verbatim.json"; Flags: deletekey dontcreatekey
Root: HKA; Subkey: "Software\Classes\VerbatimProject"; Flags: deletekey dontcreatekey
; An in-app update keeps the choice made in Settings.
Root: HKA; Subkey: "Software\Verbatim"; ValueType: dword; ValueName: "InstallerCheckForUpdates"; ValueData: 1; Tasks: updatecheck; Flags: uninsdeletekey; Check: not RelaunchAfterUpdate
Root: HKA; Subkey: "Software\Verbatim"; ValueType: dword; ValueName: "InstallerCheckForUpdates"; ValueData: 0; Tasks: not updatecheck; Flags: uninsdeletekey; Check: not RelaunchAfterUpdate

[Run]
; In-app updates run this installer with /SILENT /relaunch=1 and reopen Verbatim afterwards.
Filename: "{app}\{#MyAppExeName}"; Flags: nowait; Check: RelaunchAfterUpdate
