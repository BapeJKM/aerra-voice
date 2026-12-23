# Microsoft Store package from a finished package.ps1 build: the same files as the installer.
#   ./src-tauri/msix/pack.ps1 -TargetDirectory C:\Temp\av-slate-target
# -Layout stops at the unpacked folder, for `Add-AppxPackage -Register` with Developer Mode on.
# Every run writes a new folder under release/msix and deletes nothing.
param(
    [Parameter(Mandatory)] [string] $TargetDirectory,
    [switch] $Layout
)

$ErrorActionPreference = 'Stop'
$source = Split-Path -Parent $PSScriptRoot
$target = [IO.Path]::GetFullPath($TargetDirectory)
$release = Join-Path $target 'release'
$exe = Join-Path $release 'aerra-voice.exe'
$identity = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $PSScriptRoot 'identity.json') | ConvertFrom-Json
$version = (Get-Content -Raw -LiteralPath (Join-Path $source 'tauri.conf.json') | ConvertFrom-Json).version

# package.ps1 checks the hashes of the runtime files and writes this list for the installer.
$list = Join-Path $target 'aerra-bundle.json'
foreach ($file in $exe, $list) {
    if (!(Test-Path -LiteralPath $file -PathType Leaf)) { throw "Run package.ps1 first: missing $file" }
}
$built = (Get-Item -LiteralPath $exe).VersionInfo.ProductVersion
if ($built -ne $version) { throw "The build is $built, tauri.conf.json says $version. Run package.ps1 again." }

# The Store refuses a version that starts with 0 and keeps the last part for itself.
$parts = $version.Split('.')
if ($parts.Count -ne 3) { throw "Expected major.minor.patch, got $version" }
$storeVersion = '{0}.{1}.{2}.0' -f ([int]$parts[0] + 1), [int]$parts[1], [int]$parts[2]

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Directory -Filter '10.*' |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'x64\makeappx.exe') } |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (!$sdk) { throw 'The Windows SDK with makeappx.exe was not found.' }
$tools = Join-Path $sdk.FullName 'x64'

$out = Join-Path $release "msix\$version-$(Get-Date -Format 'yyyyMMdd-HHmmss')"
$files = Join-Path $out 'layout'
New-Item -ItemType Directory -Path $files | Out-Null
Copy-Item -LiteralPath $exe -Destination $files
$resources = (Get-Content -Raw -LiteralPath $list | ConvertFrom-Json).bundle.resources
foreach ($file in $resources.PSObject.Properties) {
    $to = Join-Path $files $file.Value
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $to) | Out-Null
    Copy-Item -LiteralPath $file.Name -Destination $to
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'assets') -Destination $files -Recurse

$manifest = Get-Content -Raw -Encoding UTF8 -LiteralPath (Join-Path $PSScriptRoot 'AppxManifest.xml')
$values = @{
    name = $identity.name; publisher = $identity.publisher; version = $storeVersion
    publisherDisplayName = $identity.publisherDisplayName
}
foreach ($key in $values.Keys) {
    $manifest = $manifest.Replace("{$key}", [Security.SecurityElement]::Escape($values[$key]))
}
$packedManifest = Join-Path $files 'AppxManifest.xml'
[IO.File]::WriteAllText($packedManifest, $manifest, [Text.UTF8Encoding]::new($false))

# resources.pri tells Windows which icon belongs to which scale and size.
$config = Join-Path $out 'priconfig.xml'
& (Join-Path $tools 'makepri.exe') createconfig /cf $config /dq en-US /pv 10.0.0 | Out-Null
if ($LASTEXITCODE) { throw 'makepri createconfig failed.' }
# One resources.pri for every scale: a separate file per scale is only for bundles.
$xml = [xml](Get-Content -Raw -LiteralPath $config)
$packaging = $xml.SelectSingleNode('/resources/packaging')
if ($packaging) { [void]$packaging.ParentNode.RemoveChild($packaging) }
$xml.Save($config)
& (Join-Path $tools 'makepri.exe') new /pr $files /cf $config /mn $packedManifest /of (Join-Path $files 'resources.pri') | Out-Null
if ($LASTEXITCODE) { throw 'makepri new failed.' }

if ($Layout) { Write-Host "Package folder: $files"; exit 0 }
$package = Join-Path $out "AerraVoice-$version-store.msix"
& (Join-Path $tools 'makeappx.exe') pack /d $files /p $package /h SHA256 | Select-Object -Last 3
if ($LASTEXITCODE) { throw 'makeappx pack failed.' }
if (!$identity.reserved) {
    Write-Warning 'identity.json still has placeholders: the Store will refuse this package. See msix/README.md.'
}
Write-Host "Store package ${storeVersion}: $package"
