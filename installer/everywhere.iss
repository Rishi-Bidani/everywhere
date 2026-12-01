; The setup program, built by installer\build.ps1. Per user, so it needs no admin, and it installs
; to the same place as `--install`, so either can update the other.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6F3C2A8E-4B1D-4E7A-9C55-2D8E1F0B7A41}
AppName=Everywhere
AppVersion={#AppVersion}
AppVerName=Everywhere {#AppVersion}
AppPublisher=Rishi
VersionInfoDescription=Everywhere Setup
PrivilegesRequired=lowest
DefaultDirName={autopf}\Everywhere
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; It is stopped before files are copied, so there is nothing for Windows to close.
CloseApplications=no
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\everywhere.exe
UninstallDisplayName=Everywhere
WizardStyle=modern
OutputDir=..\target\installer
OutputBaseFilename=EverywhereSetup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes

[Tasks]
Name: startup; Description: "Start Everywhere when I sign in"
Name: desktopicon; Description: "Add a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\target\release\everywhere.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Everywhere"; Filename: "{app}\everywhere.exe"
Name: "{autoprograms}\Uninstall Everywhere"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Everywhere"; Filename: "{app}\everywhere.exe"; Tasks: desktopicon

[Registry]
; The same startup entry `--install` writes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Everywhere"; ValueData: """{app}\everywhere.exe"" --background"; Flags: uninsdeletevalue; Tasks: startup
; Choosing startup overrides having switched it off in Task Manager earlier.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueName: "Everywhere"; Flags: deletevalue uninsdeletevalue; Tasks: startup
; Unticked on an update means no longer starting at sign-in.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Everywhere"; Flags: deletevalue; Tasks: not startup

[Run]
Filename: "{app}\everywhere.exe"; Description: "Open Everywhere"; Flags: postinstall nowait skipifsilent
; A silent install or update still leaves it running in the tray.
Filename: "{app}\everywhere.exe"; Parameters: "--background"; Flags: nowait; Check: WizardSilent

[UninstallDelete]
; The index, recent files and settings. All of it can be rebuilt.
Type: filesandordirs; Name: "{localappdata}\Everywhere"
; Only folders setup made are removed by itself, and `--install` may have made this one.
Type: dirifempty; Name: "{app}"

[Code]
{ Waits for any running copy to exit, using the new exe so it works on a first install too. }
function StopRunning(Exe: String): Boolean;
var
  Code: Integer;
begin
  Result := Exec(Exe, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  ExtractTemporaryFile('everywhere.exe');
  if StopRunning(ExpandConstant('{tmp}\everywhere.exe')) then
    Result := ''
  else
    Result := 'Everywhere is still running. Quit it from its tray icon, then try again.';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopRunning(ExpandConstant('{app}\everywhere.exe'));
end;
