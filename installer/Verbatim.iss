; Verbatim Windows Installer Script (Inno Setup 6)
#define MyAppName "Verbatim"
#define MyAppVersion "0.1.1"
#define MyAppPublisher "Verbatim"
#define MyAppExeName "Verbatim.exe"

[Setup]
AppId={{8D6E4B1A-9F2C-4E7A-A1D5-3C8B2F7E9A01}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=Verbatim-Setup-{#MyAppVersion}-x64
SetupIconFile=..\assets\verbatim.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

; Keep the payload explicit. Never include a directory or wildcard.
[Files]
Source: "..\dist\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\verbatim.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\fonts\OFL.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\verbatim.ico"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\verbatim.ico"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.verbatim.json"; ValueType: string; ValueName: ""; ValueData: "VerbatimProject"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\VerbatimProject"; ValueType: string; ValueName: ""; ValueData: "Verbatim Transcription Project"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\VerbatimProject\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\verbatim.ico,0"
Root: HKA; Subkey: "Software\Classes\VerbatimProject\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
