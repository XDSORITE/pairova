; Per-user installer, so it needs no administrator rights.
; Build: iscc /DArch=x64|arm64 /DVersion=0.1.1 packaging\windows\pairova.iss
#ifndef Version
  #define Version "0.1.1"
#endif
#ifndef Arch
  #define Arch "x64"
#endif

[Setup]
AppId={{B0B9C6C2-3C7D-4B0F-9C1D-7A1E47110A01}
AppName=Pairova
AppVersion={#Version}
AppPublisher=XDSORITE
AppPublisherURL=https://xdsorite.github.io/pairova/
AppCopyright=Copyright (C) 2026 XDSORITE. GPL-3.0.
VersionInfoVersion={#Version}
VersionInfoProductName=Pairova
VersionInfoDescription=Pairova Setup
VersionInfoOriginalFileName=pairova-{#Version}-windows-{#Arch}-setup.exe
AppSupportURL=https://github.com/XDSORITE/pairova/issues
DefaultDirName={localappdata}\Programs\Pairova
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
LicenseFile=..\..\LICENSE
SetupIconFile=..\..\assets\pairova.ico
UninstallDisplayIcon={app}\pairova.exe
OutputDir=..\..\dist
OutputBaseFilename=pairova-{#Version}-windows-{#Arch}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
MinVersion=10.0.17763
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif

[Tasks]
Name: firewall; Description: "Let my other devices reach this PC through Windows Firewall (asks for administrator permission)"
Name: autostart; Description: "Start Pairova when I sign in"
Name: desktop; Description: "Add a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\..\dist\bin\pairova.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\NOTICE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Pairova"; Filename: "{app}\pairova.exe"; AppUserModelID: "XDSORITE.Pairova"
Name: "{autodesktop}\Pairova"; Filename: "{app}\pairova.exe"; AppUserModelID: "XDSORITE.Pairova"; Tasks: desktop

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Pairova"; ValueData: """{app}\pairova.exe"" daemon"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
; Block rules beat allow rules, and Windows makes them when someone cancels its firewall question.
Filename: "{sys}\cmd.exe"; Parameters: "/c ""{sys}\netsh.exe advfirewall firewall delete rule name=all program=""{app}\pairova.exe"" & {sys}\netsh.exe advfirewall firewall add rule name=""Pairova"" dir=in action=allow program=""{app}\pairova.exe"" profile=private,domain,public remoteip=localsubnet enable=yes"""; Verb: runas; Flags: shellexec runhidden waituntilterminated; Tasks: firewall; StatusMsg: "Adding the firewall rule"
Filename: "{app}\pairova.exe"; Description: "Open Pairova"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\pairova.exe"; Parameters: "quit"; Flags: runhidden waituntilterminated; RunOnceId: "quit"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=all program=""{app}\pairova.exe"""; Verb: runas; Flags: shellexec runhidden waituntilterminated; RunOnceId: "firewall"; Tasks: firewall
Filename: "{app}\pairova.exe"; Parameters: "remove"; Flags: runhidden waituntilterminated; RunOnceId: "menus"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  // Stop the running copy first, or its file can't be replaced.
  if FileExists(ExpandConstant('{app}\pairova.exe')) then begin
    Exec(ExpandConstant('{app}\pairova.exe'), 'quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
    Sleep(800);
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/f /im pairova.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  Result := '';
end;
