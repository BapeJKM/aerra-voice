# Register the unpacked Aerra Translator extension for this Windows user.
# Pass the ID shown for this copy in chrome://extensions. No wildcard origins.
param([Parameter(Mandatory)][ValidatePattern('^[a-p]{32}$')][string]$ExtensionId)
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:APPDATA 'AerraVoice'
$exe = Join-Path $env:LOCALAPPDATA 'Aerra Voice/aerra-voice.exe'
# The Microsoft Store package has no stable path of its own, only this alias.
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { $exe = Join-Path $env:LOCALAPPDATA 'Microsoft/WindowsApps/aerra-voice.exe' }
if (!(Get-Item -LiteralPath $exe -ErrorAction SilentlyContinue)) { throw 'Install Aerra Voice first.' }
$path = Join-Path $root 'tab-host.json'
$key = 'HKCU:\Software\Google\Chrome\NativeMessagingHosts\io.aerra.voice'
if ((Test-Path -LiteralPath $key) -and (Get-Item -LiteralPath $key).GetValue('') -ne $path) {
    throw 'Another host is already registered for Aerra Voice.'
}
$origin = "chrome-extension://$($ExtensionId.ToLowerInvariant())/"
if ((Test-Path -LiteralPath $path) -and ((Get-Content -Raw -LiteralPath $path | ConvertFrom-Json).allowed_origins[0] -ne $origin)) {
    throw 'A different extension is already linked to Aerra Voice.'
}
New-Item -Path $root -ItemType Directory -Force | Out-Null
$manifest = @{
    name = 'io.aerra.voice'
    description = 'Aerra Voice tab captions'
    path = $exe
    type = 'stdio'
    allowed_origins = @($origin)
}
[IO.File]::WriteAllText($path, ($manifest | ConvertTo-Json), [Text.UTF8Encoding]::new($false))
if (!(Test-Path -LiteralPath $key)) { New-Item -Path $key -Force | Out-Null }
Set-Item -LiteralPath $key -Value $path
if ((Get-Item -LiteralPath $key).GetValue('') -ne $path) { throw 'Chrome host registration failed.' }
Write-Output "Registered Aerra Voice for $origin"
