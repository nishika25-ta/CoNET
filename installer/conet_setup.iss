; CoNET installer (Inno Setup 6). Build: ISCC.exe /DHostExe=... /DApk=... installer\conet_setup.iss

#define MyAppName "CoNET"
#define MyAppVersion "1.0.1"
#define MyAppExeName "conet-host.exe"
#define VddDir "{sd}\VirtualDisplayDriver"

[Setup]
AppId={{7B0C1C0E-6C0A-4E0B-9B53-2D6E0C4A51F7}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher=CoNET
DefaultDirName={autopf}\{#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename=CoNET-Setup-{#MyAppVersion}
SetupIconFile=..\host\assets\conet.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.18362
UninstallDisplayIcon={app}\{#MyAppExeName}
VersionInfoVersion={#MyAppVersion}
CloseApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start CoNET when I sign in to Windows"
Name: "firewall"; Description: "Let tablets on the cable and on private Wi-Fi reach CoNET (Windows Firewall)"
Name: "usbtetherroute"; Description: "Keep this PC's own internet connection when a tablet is plugged in"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#HostExe}"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Flags: ignoreversion
Source: "redist\vdd\*"; DestDir: "{app}\driver\vdd"; Flags: ignoreversion
; XDisplay may already have put its settings there; the two are the same.
Source: "..\driver\vdd_settings.xml"; DestDir: "{#VddDir}"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "..\scripts\setup_usb_tethering.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "{#Apk}"; DestDir: "{app}\android"; DestName: "CoNET.apk"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\licenses\THIRD_PARTY_LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
; Only when no other program has told the driver where its settings are.
Root: HKLM; Subkey: "SOFTWARE\MikeTheTech\VirtualDisplayDriver"; ValueType: string; ValueName: "VDDPATH"; ValueData: "{#VddDir}"; Flags: createvalueifdoesntexist
; The same value the app's own switch writes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#MyAppName}"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "schtasks.exe"; Parameters: "/Create /TN ""CoNET\Detach Virtual Display"" /TR ""\""{app}\{#MyAppExeName}\"" --detach-display-if-host-absent"" /SC ONLOGON /RL LIMITED /F"; Flags: runhidden
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (cable TCP)"""; Flags: runhidden
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (cable UDP)"""; Flags: runhidden
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (Wi-Fi TCP)"""; Flags: runhidden
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (Wi-Fi UDP)"""; Flags: runhidden
; Cable: Windows may call a tablet's network public, so every profile, but wired and same subnet only.
Filename: "netsh.exe"; Parameters: "advfirewall firewall add rule name=""CoNET (cable TCP)"" dir=in action=allow program=""{app}\{#MyAppExeName}"" protocol=TCP profile=any interfacetype=lan remoteip=localsubnet"; Flags: runhidden; Tasks: firewall
Filename: "netsh.exe"; Parameters: "advfirewall firewall add rule name=""CoNET (cable UDP)"" dir=in action=allow program=""{app}\{#MyAppExeName}"" protocol=UDP localport=59201 profile=any interfacetype=lan remoteip=localsubnet"; Flags: runhidden; Tasks: firewall
; Wi-Fi: never on public networks.
Filename: "netsh.exe"; Parameters: "advfirewall firewall add rule name=""CoNET (Wi-Fi TCP)"" dir=in action=allow program=""{app}\{#MyAppExeName}"" protocol=TCP profile=private,domain remoteip=localsubnet"; Flags: runhidden; Tasks: firewall
Filename: "netsh.exe"; Parameters: "advfirewall firewall add rule name=""CoNET (Wi-Fi UDP)"" dir=in action=allow program=""{app}\{#MyAppExeName}"" protocol=UDP localport=59201 profile=private,domain remoteip=localsubnet"; Flags: runhidden; Tasks: firewall
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\setup_usb_tethering.ps1"" -HostExe ""{app}\{#MyAppExeName}"" -TaskOnly -Quiet"; Flags: runhidden; Tasks: usbtetherroute
; Through Explorer, so CoNET never inherits administrator rights, even when setup itself was started as administrator.
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#MyAppExeName}"""; Description: "{cm:LaunchProgram,{#MyAppName}}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallRun]
Filename: "schtasks.exe"; Parameters: "/Delete /TN ""CoNET\Detach Virtual Display"" /F"; Flags: runhidden; RunOnceId: "Task1"
Filename: "schtasks.exe"; Parameters: "/Delete /TN ""CoNET\USB Tethering Route Priority"" /F"; Flags: runhidden; RunOnceId: "Task2"
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (cable TCP)"""; Flags: runhidden; RunOnceId: "Fw1"
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (cable UDP)"""; Flags: runhidden; RunOnceId: "Fw2"
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (Wi-Fi TCP)"""; Flags: runhidden; RunOnceId: "Fw3"
Filename: "netsh.exe"; Parameters: "advfirewall firewall delete rule name=""CoNET (Wi-Fi UDP)"""; Flags: runhidden; RunOnceId: "Fw4"

[Code]
const
  StateKey = 'Software\CoNET';
  WM_COMMAND = $0111;

var
  DriverNeedsRestart: Boolean;

// Asks an app to quit through its own menu command, so it puts its monitor away, and waits.
function CloseByWindow(ClassName: String; Command: Longint): Boolean;
var
  I: Integer;
  Wnd: HWND;
begin
  Wnd := FindWindowByClassName(ClassName);
  Result := Wnd = 0;
  if Result then
    Exit;
  PostMessage(Wnd, WM_COMMAND, Command, 0);
  for I := 1 to 60 do
  begin
    Sleep(100);
    if FindWindowByClassName(ClassName) = 0 then
    begin
      Sleep(500);
      Result := True;
      Exit;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  // XDisplay uses the same virtual monitor, so it may not be running while CoNET is set up.
  if not CloseByWindow('XDisplayDashboardClass', 1003) then
    Result := 'XDisplay did not close. Quit it from its tray icon, then go back and try again.';
  if not CloseByWindow('CoNETWindow', 1004) then
    Exec('taskkill.exe', '/IM {#MyAppExeName} /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure InstallDisplayDriver();
var
  Exe: String;
  Code: Integer;
begin
  Exe := ExpandConstant('{app}\{#MyAppExeName}');
  // --query-display-driver exits 0 when the driver is there already: then leave it alone.
  if Exec(Exe, '--query-display-driver', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) then
    Exit;
  WizardForm.StatusLabel.Caption := 'Installing the virtual display driver...';
  RegWriteDWordValue(HKLM, StateKey, 'CreatedDisplayDevice', 1);
  if not Exec(Exe, '--install-display-driver "' + ExpandConstant('{app}\driver\vdd\MttVDD.inf') + '"', '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := -1;
  if Code = 3010 then
    DriverNeedsRestart := True
  else if Code <> 0 then
    SuppressibleMsgBox('The virtual display driver could not be installed (code ' + IntToStr(Code) + '). Run the installer again.', mbError, MB_OK, IDOK);
  Exec(Exe, '--detach-display-if-host-absent', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    InstallDisplayDriver();
end;

function NeedRestart(): Boolean;
begin
  Result := DriverNeedsRestart;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Created: Cardinal;
  Code: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    if not CloseByWindow('CoNETWindow', 1004) then
      Exec('taskkill.exe', '/IM {#MyAppExeName} /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
    // Remove the driver only if CoNET brought it.
    if RegQueryDWordValue(HKLM, StateKey, 'CreatedDisplayDevice', Created) and (Created = 1) then
      Exec(ExpandConstant('{app}\{#MyAppExeName}'), '--uninstall-display-driver', '', SW_HIDE, ewWaitUntilTerminated, Code);
    RegDeleteKeyIncludingSubkeys(HKLM, StateKey);
  end;
end;
