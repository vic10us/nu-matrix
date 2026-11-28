; nu-matrix installer (Inno Setup 6.3 or later). Build the release binaries first:
;   cargo build --release
;   cargo build -p nm-vasio --release --target i686-pc-windows-msvc
;   iscc /DAppVersion=0.1.0 installer\nu-matrix.iss
; The installer is written to target\installer\.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define AppName "nu-matrix"
#define AppExe "nu-matrix.exe"
#define Bin "..\target\release"
#define Bin32 "..\target\i686-pc-windows-msvc\release"

[Setup]
AppId={{06B9D9AD-BFA9-46C0-A907-7972ED9B392B}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=vic10us
AppPublisherURL=https://github.com/vic10us/nu-matrix
AppSupportURL=https://github.com/vic10us/nu-matrix/issues
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; The virtual ASIO driver registers under HKLM.
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile=..\assets\brand\nu-matrix.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
OutputDir=..\target\installer
OutputBaseFilename={#AppName}-{#AppVersion}-x64-setup
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
ChangesAssociations=no

[Types]
Name: "full"; Description: "Full installation"
Name: "compact"; Description: "Application only"
Name: "custom"; Description: "Custom installation"; Flags: iscustom

[Components]
Name: "app"; Description: "nu-matrix application and engine"; Types: full compact custom; Flags: fixed
Name: "vasio"; Description: "Virtual ASIO driver (nu-matrix VASIO devices for DAWs)"; Types: full
Name: "vasio\x64"; Description: "For 64-bit hosts"; Types: full
Name: "vasio\x86"; Description: "For 32-bit hosts"; Types: full

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Bin}\nu-matrix.exe"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "{#Bin}\nm-matrix.exe"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "{#Bin}\nm-mcp.exe"; DestDir: "{app}"; Components: app; Flags: ignoreversion
; A DAW may hold the driver open: replace it after a restart if needed.
Source: "{#Bin}\nm_vasio.dll"; DestDir: "{app}"; Components: vasio\x64; Flags: ignoreversion regserver restartreplace uninsrestartdelete
Source: "{#Bin32}\nm_vasio.dll"; DestDir: "{app}\x86"; Components: vasio\x86; Flags: ignoreversion regserver 32bit restartreplace uninsrestartdelete
Source: "..\README.md"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "..\LICENSE-MIT"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "..\LICENSE-APACHE"; DestDir: "{app}"; Components: app; Flags: ignoreversion
Source: "..\docs\ROUTER.md"; DestDir: "{app}\docs"; Components: app; Flags: ignoreversion
Source: "..\docs\GUIDE.md"; DestDir: "{app}\docs"; Components: app; Flags: ignoreversion
Source: "..\docs\MCP.md"; DestDir: "{app}\docs"; Components: app; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
; "Start with Windows" (set from the tray menu): removed on uninstall.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "nu-matrix"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM {#AppExe} /F"; Flags: runhidden; RunOnceId: "StopApp"
Filename: "{sys}\taskkill.exe"; Parameters: "/IM nm-matrix.exe /F"; Flags: runhidden; RunOnceId: "StopEngine"
Filename: "{sys}\taskkill.exe"; Parameters: "/IM nm-mcp.exe /F"; Flags: runhidden; RunOnceId: "StopMcpBridge"
