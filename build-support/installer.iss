; Shared by the apps' installers (Inno Setup 6). Before including this file, define
; MyAppName, MyAppVersion, MyAppPublisher, MyAppExeName, MyAppIcon (a file name in ..\assets)
; and MyAppMutex (what the app holds while it runs: its instance_name).

[Setup]
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename={#MyAppName}-Setup-{#MyAppVersion}-x64
; Installing and uninstalling ask to close a running copy first.
AppMutex={code:RunningApp}
SetupIconFile=..\assets\{#MyAppIcon}
UninstallDisplayIcon={app}\{#MyAppExeName}
; Installed apps list shows only the name; the version has its own column.
UninstallDisplayName={#MyAppName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\{#MyAppIcon}"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\{#MyAppIcon}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
function RelaunchAfterUpdate: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

// The name that shows whether the app is running. An in-app update starts this installer first and
// closes the app then, so it gets a minute for that. If it is still open after that, no name is
// checked and /CLOSEAPPLICATIONS closes it.
function RunningApp(Param: String): String;
var
  I: Integer;
begin
  Result := '{#MyAppMutex}';
  if not RelaunchAfterUpdate then
    Exit;
  for I := 1 to 600 do
  begin
    if not CheckForMutexes(Result) then
      Exit;
    Sleep(100);
  end;
  Result := '';
end;

// Without these Windows files the app closes at its start with a message few people understand.
function InitializeSetup: Boolean;
var
  Missing: String;
begin
  Result := True;
  Missing := '';
  if not FileExists(ExpandConstant('{sys}\vulkan-1.dll')) then
    Missing := Missing + #13#10#13#10 + 'Vulkan: install the latest driver for your graphics card from NVIDIA, AMD or Intel.';
  if not FileExists(ExpandConstant('{sys}\msvcp140.dll')) or not FileExists(ExpandConstant('{sys}\msvcp140_1.dll'))
    or not FileExists(ExpandConstant('{sys}\vcruntime140.dll')) or not FileExists(ExpandConstant('{sys}\vcruntime140_1.dll')) then
    Missing := Missing + #13#10#13#10 + 'Microsoft Visual C++ Redistributable (x64): get it from https://aka.ms/vs/17/release/vc_redist.x64.exe';
  if Missing <> '' then
    SuppressibleMsgBox('This PC is missing something {#MyAppName} needs to start. You can install {#MyAppName} now and add it afterwards.' + Missing, mbInformation, MB_OK, IDOK);
end;

var
  Finished: Boolean;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssDone then
    Finished := True;
end;

// An in-app update closes the app first. If it fails, bring the app back and say so.
procedure DeinitializeSetup;
var
  App: String;
  Code: Integer;
begin
  if Finished or not RelaunchAfterUpdate then
    Exit;
  try
    App := ExpandConstant('{app}\{#MyAppExeName}');
  except
    App := '';
  end;
  if (App <> '') and FileExists(App) then
    Exec(App, '', '', SW_SHOWNORMAL, ewNoWait, Code);
  MsgBox('{#MyAppName} could not be updated. Try again later, or download the installer from the release page.', mbError, MB_OK);
end;

// The app lists the NVIDIA GPU pack files it placed beside itself, one name per line.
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
