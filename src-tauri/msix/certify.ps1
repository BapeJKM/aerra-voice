# Windows App Certification Kit on the newest package folder. Run in PowerShell as administrator,
# with Developer Mode on and Aerra Voice closed. Installs the package, tests it, removes it.
#   ./src-tauri/msix/certify.ps1 -TargetDirectory C:\Temp\av-slate-target
param([Parameter(Mandatory)] [string] $TargetDirectory)

$ErrorActionPreference = 'Stop'
$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (!$me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Run PowerShell as administrator.' }
if (Get-Process aerra-voice -ErrorAction SilentlyContinue) { throw 'Quit Aerra Voice from the tray first.' }
$kit = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\App Certification Kit\appcert.exe'
$build = Get-ChildItem (Join-Path $TargetDirectory 'release\msix') -Directory | Sort-Object LastWriteTime | Select-Object -Last 1
$name = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'identity.json') | ConvertFrom-Json).name
if (Get-AppxPackage $name) { throw "$name is already installed. Remove it first." }
$report = Join-Path $build.FullName "certification-$(Get-Date -Format 'HHmmss').xml"

# The kit starts the app, and a package shares the settings of an installed copy: put them back.
$settings = Join-Path $env:APPDATA 'AerraVoice\settings.json'
$saved = if (Test-Path -LiteralPath $settings) { [IO.File]::ReadAllBytes($settings) }

# Privacy tools make Windows start taskkill instead of aitstatic.exe, the import reader of the kit.
# Three tests then fail with "Failed to extract imported API information". Lift that for the run.
$block = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\aitstatic.exe'
$debugger = if (Test-Path -LiteralPath $block) { (Get-Item -LiteralPath $block).GetValue('Debugger') }

Add-AppxPackage -Register (Join-Path $build.FullName 'layout\AppxManifest.xml')
try {
    if ($debugger) { Remove-ItemProperty -LiteralPath $block -Name Debugger }
    & $kit reset | Out-Null
    & $kit test -packagefullname (Get-AppxPackage $name).PackageFullName -reportoutputpath $report
} finally {
    if ($debugger) { Set-ItemProperty -LiteralPath $block -Name Debugger -Value $debugger }
    Get-AppxPackage $name | Remove-AppxPackage
    if ($saved) { [IO.File]::WriteAllBytes($settings, $saved) }
}
if (!(Test-Path -LiteralPath $report)) { throw 'The kit wrote no report.' }
Write-Host "Result: $(([xml](Get-Content -Raw -LiteralPath $report)).REPORT.OVERALL_RESULT). Report: $report"
