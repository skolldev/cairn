; Cairn's Windows installer, for Inno Setup 6. packaging\windows\package.ps1 builds the files and
; passes Version, Stage (the folder that holds them) and Output.
;
; It installs for the current user only, so it never asks for administrator rights.

#ifndef Version
  #error Run packaging\windows\package.ps1 instead of compiling this directly
#endif

[Setup]
; Names the installation, so that a newer version replaces an older one. Never change it.
AppId={{51735317-0C30-46D6-86E3-CBEAFE8E6197}
AppName=Cairn
AppVersion={#Version}
AppVerName=Cairn {#Version}
AppPublisher=The Cairn developers
AppPublisherURL=https://github.com/skolldev/cairn
AppSupportURL=https://github.com/skolldev/cairn/issues
PrivilegesRequired=lowest
DefaultDirName={autopf}\Cairn
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.18362
; A running Cairn is asked to close, which waits for the git commands that change a repository.
CloseApplications=yes
RestartApplications=no
ChangesEnvironment=yes
SetupIconFile=..\..\assets\icon\cairn.ico
UninstallDisplayIcon={app}\cairn.exe
UninstallDisplayName=Cairn
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Output}
OutputBaseFilename=Cairn-{#Version}-windows-x64-setup

[Tasks]
Name: contextmenu; Description: "Add ""Open in Cairn"" to the menu of folders in File Explorer"; Flags: unchecked
Name: addtopath; Description: "Add ""cairn"" to PATH, to open repositories from a terminal"; Flags: unchecked

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Cairn"; Filename: "{app}\cairn.exe"

[Registry]
; The folder clicked on, and the empty space inside an open one.
Root: HKCU; Subkey: "Software\Classes\Directory\shell\Cairn"; ValueType: string; ValueData: "Open in Cairn"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\Cairn"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\cairn.exe"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\Cairn\command"; ValueType: string; ValueData: """{app}\cairn.exe"" ""%V"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\Cairn"; ValueType: string; ValueData: "Open in Cairn"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\Cairn"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\cairn.exe"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\Cairn\command"; ValueType: string; ValueData: """{app}\cairn.exe"" ""%V"""; Tasks: contextmenu

[Run]
Filename: "{app}\cairn.exe"; Description: "{cm:LaunchProgram,Cairn}"; Flags: nowait postinstall skipifsilent

[Code]
const
  EnvironmentKey = 'Environment';

{ The user's PATH without Cairn's folder, and whether it was there. Every other entry keeps its
  spelling and place. }
function PathWithoutCairn(Path: string; var Found: Boolean): string;
var
  Entry: string;
  At: Integer;
begin
  Result := '';
  Found := False;
  while Path <> '' do
  begin
    At := Pos(';', Path);
    if At = 0 then
      At := Length(Path) + 1;
    Entry := Copy(Path, 1, At - 1);
    Delete(Path, 1, At);
    if CompareText(RemoveBackslash(Entry), ExpandConstant('{app}')) = 0 then
      Found := True
    else if Entry <> '' then
    begin
      if Result <> '' then
        Result := Result + ';';
      Result := Result + Entry;
    end;
  end;
end;

procedure SetOnPath(Wanted: Boolean);
var
  Before, After: string;
  Found: Boolean;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Before) then
  begin
    { A PATH that exists but can't be read must not be overwritten. }
    if RegValueExists(HKEY_CURRENT_USER, EnvironmentKey, 'Path') then
      Exit;
    Before := '';
  end;
  After := PathWithoutCairn(Before, Found);
  if Found = Wanted then
    Exit;
  if Wanted then
  begin
    if After <> '' then
      After := After + ';';
    After := After + ExpandConstant('{app}');
  end;
  RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', After);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    SetOnPath(WizardIsTaskSelected('addtopath'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    SetOnPath(False);
end;
