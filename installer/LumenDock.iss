; Lumen Dock - Windows x64 installer script (Inno Setup 6).
;
; Prerequisites: build the release binaries first:
;   cargo build --release --workspace
;
; Build the installer:
;   ISCC.exe installer\LumenDock.iss
; Output:
;   target\installer\output\LumenDock-Setup-0.1.1-x64.exe

#define AppName "Lumen Dock"
#define AppVersion "0.1.1"
#define AppPublisher "SorenLorn"
#define AppURL "https://github.com/SorenLorn/Genie"
#define AppId "{{A63A0EEB-09B3-4EED-9DC8-FA9F908D5282}"
#define ProjectRoot ".."

[Setup]
AppId={#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}
VersionInfoVersion={#AppVersion}.0
VersionInfoCompany={#AppPublisher}
VersionInfoDescription={#AppName} Setup
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersion}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
ShowLanguageDialog=auto
LanguageDetectionMethod=uilanguage
UsePreviousLanguage=no
OutputDir={#ProjectRoot}\target\installer\output
OutputBaseFilename=LumenDock-Setup-{#AppVersion}-x64
SetupIconFile={#ProjectRoot}\assets\logo\genie.ico
UninstallDisplayIcon={app}\lumendockd.exe
Compression=lzma2
SolidCompression=yes
LicenseFile={#ProjectRoot}\LICENSE

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"

[CustomMessages]
english.StartOnBoot=Start Lumen Dock when Windows starts
english.StartupGroup=Startup:
english.DaemonShortcutComment=Start the Lumen Dock daemon in the background (system tray icon; right-click to exit)
english.TestAppShortcutComment=Open the Lumen Dock test window
chinesesimplified.StartOnBoot=开机时启动 Lumen Dock(&W)
chinesesimplified.StartupGroup=启动：
chinesesimplified.DaemonShortcutComment=在后台启动 Lumen Dock 守护进程（系统托盘图标；右键退出）
chinesesimplified.TestAppShortcutComment=打开 Lumen Dock 测试窗口

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:StartOnBoot}"; GroupDescription: "{cm:StartupGroup}"; Flags: unchecked

[Files]
Source: "{#ProjectRoot}\target\release\lumendockd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\target\release\lumen-launch.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\target\release\lumen-uia-helper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\target\release\lumen_hook.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\target\release\lumen-test-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ProjectRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\lumen-launch.exe"; WorkingDir: "{app}"; IconFilename: "{app}\lumendockd.exe"; Comment: "{cm:DaemonShortcutComment}"
Name: "{autoprograms}\Lumen Test App"; Filename: "{app}\lumen-test-app.exe"; WorkingDir: "{app}"; IconFilename: "{app}\lumendockd.exe"; Comment: "{cm:TestAppShortcutComment}"
Name: "{autoprograms}\Uninstall {#AppName}"; Filename: "{uninstallexe}"; IconFilename: "{app}\lumendockd.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\lumen-launch.exe"; WorkingDir: "{app}"; IconFilename: "{app}\lumendockd.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Lumen Dock"; ValueData: """{app}\lumen-launch.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\lumen-launch.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent runasoriginaluser
