; Makes target\Ribbon-<version>-setup.exe from a release build. The installer does not ask for an administrator.
#define Exe SourcePath + "..\target\release\Ribbon.exe"
#define Version GetStringFileInfo(Exe, "ProductVersion")

[Setup]
AppId=com.ephraimduncan.ribbon
AppName=Ribbon
AppVersion={#Version}
AppPublisher=Ephraim Duncan
AppPublisherURL=https://github.com/ephraimduncan/ribbon
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={autopf}\Ribbon
DisableProgramGroupPage=yes
WizardStyle=modern
SetupIconFile=..\assets\logo\icon.ico
UninstallDisplayIcon={app}\Ribbon.exe
OutputDir=..\target
OutputBaseFilename=Ribbon-{#Version}-setup

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\fonts\OFL-*.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Ribbon"; Filename: "{app}\Ribbon.exe"
Name: "{autodesktop}\Ribbon"; Filename: "{app}\Ribbon.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Ribbon.exe"; Description: "{cm:LaunchProgram,Ribbon}"; Flags: nowait postinstall skipifsilent
