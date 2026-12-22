; Verbatim Windows Installer Script (Inno Setup 6)
#define MyAppName "Verbatim"
#define MyAppVersion "0.1.15"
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
; Installed apps list shows "Verbatim"; the version has its own column.
UninstallDisplayName={#MyAppName}
AppPublisherURL=https://github.com/PixFPS/Verbatim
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

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\verbatim.ico"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\verbatim.ico"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.verbatim.json"; ValueType: string; ValueName: ""; ValueData: "VerbatimProject"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\VerbatimProject"; ValueType: string; ValueName: ""; ValueData: "Verbatim Transcription Project"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\VerbatimProject\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\verbatim.ico,0"
Root: HKA; Subkey: "Software\Classes\VerbatimProject\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""
Root: HKA; Subkey: "Software\Verbatim"; ValueType: dword; ValueName: "InstallerCheckForUpdates"; ValueData: 1; Tasks: updatecheck; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Verbatim"; ValueType: dword; ValueName: "InstallerCheckForUpdates"; ValueData: 0; Tasks: not updatecheck; Flags: uninsdeletekey

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
; In-app updates run this installer with /SILENT /relaunch=1 and reopen Verbatim afterwards.
Filename: "{app}\{#MyAppExeName}"; Flags: nowait; Check: RelaunchAfterUpdate

[Code]
function RelaunchAfterUpdate: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

// Verbatim lists the NVIDIA GPU pack files it placed beside itself, one name per line.
// Remove only those, and put back any file that was there before.
function RemoveGpuPackFile(Name: String): Boolean;
var
  Path: String;
begin
  Path := ExpandConstant('{app}\') + Name;
  Result := not FileExists(Path) or DeleteFile(Path);
  if Result and FileExists(Path + '.before-gpu-pack') then
    Result := RenameFile(Path + '.before-gpu-pack', Path);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Marker, Left: String;
  Names: TArrayOfString;
  I: Integer;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  Marker := ExpandConstant('{app}\onnxruntime_providers.nvidia-gpu-pack');
  if not LoadStringsFromFile(Marker, Names) then
    Exit;
  Left := '';
  for I := 0 to GetArrayLength(Names) - 1 do
    if (Names[I] = 'onnxruntime_providers_cuda.dll') or (Names[I] = 'onnxruntime_providers_shared.dll') then
      if not RemoveGpuPackFile(Names[I]) then
        Left := Left + Names[I] + #10;
  // A file still in use stays on the list, so a later install knows it belongs to the pack.
  if Left = '' then
    DeleteFile(Marker)
  else
    SaveStringToFile(Marker, Left, False);
end;
