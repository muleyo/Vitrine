; Built with: iscc /DVersion=0.1.0 packaging\windows\vitrine.iss
#ifndef Version
  #define Version "0.0.0"
#endif

[Setup]
AppId={{6E1B7C52-94E5-4C0A-9E0E-5B8C4C1D7F21}
AppName=Vitrine
AppVersion={#Version}
AppPublisher=muleyo
AppPublisherURL=https://github.com/muleyo/Vitrine
SourceDir=..\..
OutputDir=dist
OutputBaseFilename=Vitrine-{#Version}-setup
SetupIconFile=assets\vitrine.ico
UninstallDisplayIcon={app}\vitrine.exe
LicenseFile=LICENSE
DefaultDirName={autopf}\Vitrine
DisableProgramGroupPage=yes
; Installs for the current user, so no administrator is needed.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "target\release\vitrine.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"
Source: "THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\Vitrine"; Filename: "{app}\vitrine.exe"
Name: "{autodesktop}\Vitrine"; Filename: "{app}\vitrine.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\vitrine.exe"; Description: "{cm:LaunchProgram,Vitrine}"; Flags: nowait postinstall skipifsilent
; Vitrine starts this installer for an update and expects to be back afterwards.
Filename: "{app}\vitrine.exe"; Flags: nowait; Check: IsUpdate

[Code]
function IsUpdate: Boolean;
begin
  Result := ExpandConstant('{param:update|no}') = 'yes';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Tries: Integer;
begin
  Result := '';
  if not IsUpdate then
    Exit;
  // A running program cannot be written to, so this waits until Vitrine has ended.
  for Tries := 1 to 150 do
    try
      TFileStream.Create(ExpandConstant('{app}\vitrine.exe'), fmOpenReadWrite).Free;
      Exit;
    except
      Sleep(200);
    end;
end;
