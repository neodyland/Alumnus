#ifndef Version
  #error Version is required
#endif
#ifndef Binary
  #error Binary is required
#endif
#ifndef Output
  #error Output is required
#endif
#ifndef Notices
  #error Notices is required
#endif
#ifndef OutputSuffix
  #define OutputSuffix ""
#endif

[Setup]
AppId={{42B21C94-6DE4-4D2B-B7E5-9CC8A5E4A3E4}
AppName=Alumnus
AppVersion={#Version}
AppPublisher=neodyland
AppPublisherURL=https://github.com/neodyland/Alumnus
DefaultDirName={localappdata}\Programs\Alumnus
DefaultGroupName=Alumnus
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#Output}
OutputBaseFilename=Alumnus-{#Version}-windows-x64{#OutputSuffix}-setup
Compression=lzma2
SolidCompression=yes
SetupLogging=yes
WizardStyle=modern
SetupIconFile=..\icons\alumnus.ico
UninstallDisplayIcon={app}\alumnus.exe

[Files]
Source: "{#Binary}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Notices}"; DestDir: "{app}"; DestName: "THIRD-PARTY-LICENSES.txt"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"

[Icons]
Name: "{autoprograms}\Alumnus"; Filename: "{app}\alumnus.exe"
