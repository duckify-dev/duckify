#ifndef AppVersion
  #define AppVersion "0.13.0"
#endif
#ifndef ReleaseTag
  #define ReleaseTag AppVersion
#endif
; x64 or arm64
#ifndef Arch
  #define Arch "x64"
#endif

#define AppExeName "Duckify.exe"

[Setup]
AppId={{63F62DA4-7B4A-4B93-9010-23C78F23F60B}
AppName=Duckify
AppVersion={#AppVersion}
AppPublisher=Duckify
DefaultDirName={localappdata}\Programs\Duckify
DefaultGroupName=Duckify
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
; Windows 10 on ARM does not run x64 programs, which Soloist is.
MinVersion=10.0.22000
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
CloseApplications=yes
OutputDir=..\..\target\release
OutputBaseFilename=Duckify-{#ReleaseTag}-windows-{#Arch}-setup
SetupLogging=yes
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\icons\duckify.ico
UninstallDisplayIcon={app}\{#AppExeName}

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"

[Files]
Source: "..\..\target\release\duckify.exe"; DestDir: "{app}"; DestName: "{#AppExeName}"; Flags: ignoreversion
; An update replaces these too (crates/integrations/update/src/install.rs).
Source: "..\..\target\release\Duckify-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\Duckify-THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Duckify"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\{#AppExeName}"
Name: "{autodesktop}\Duckify"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch Duckify"; Flags: postinstall nowait skipifsilent

[UninstallDelete]
; The program that an update replaced; Duckify removes it at its next start.
Type: files; Name: "{app}\Duckify.old.exe"
; Not known to the uninstaller if an update added them.
Type: files; Name: "{app}\Duckify-LICENSE.txt"
Type: files; Name: "{app}\Duckify-THIRD-PARTY-NOTICES.txt"

[Code]
const
  // Held while Duckify runs (bin/duckify/src/instance.rs).
  RunningMutex = 'Local\Duckify.SingleInstance';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

// CloseApplications is only for Setup. A running Duckify, also one that is only in the
// tray, keeps its files and Soloist open and would write some of them again.
function InitializeUninstall: Boolean;
begin
  Result := True;
  while Result and CheckForMutexes(RunningMutex) do
    Result := SuppressibleMsgBox(
      'Duckify is still running. Quit it from its icon in the system tray, then click OK to continue.',
      mbError, MB_OKCANCEL, IDCANCEL) = IDOK;
end;

// "Open in the background at startup" (crates/integrations/autostart). Another copy of
// Duckify, for example one from the zip, keeps its own.
procedure RemoveAutostart;
var
  Command: String;
begin
  if RegQueryStringValue(HKEY_CURRENT_USER, RunKey, 'Duckify', Command)
    and (Pos(Lowercase(ExpandConstant('"{app}\{#AppExeName}"')), Lowercase(Command)) = 1) then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, RunKey, 'Duckify');
    RegDeleteValue(HKEY_CURRENT_USER, RunApprovedKey, 'Duckify');
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ResultCode: Integer;
begin
  if CurUninstallStep = usUninstall then
    RemoveAutostart;
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
  begin
    if MsgBox(
      'Do you also want to delete Duckify settings, cached songs and covers, Soloist, and saved sign-in data? This cannot be undone.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    begin
      DelTree(ExpandConstant('{userappdata}\duckify'), True, True, True);
      DelTree(ExpandConstant('{localappdata}\duckify'), True, True, True);
      Exec(ExpandConstant('{sys}\cmdkey.exe'), '/delete:secrets.duckify', '',
        SW_HIDE, ewWaitUntilTerminated, ResultCode);
    end;
  end;
end;
