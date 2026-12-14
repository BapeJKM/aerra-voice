param(
    [Parameter(Mandatory)] [string] $TargetDirectory,
    [switch] $SignedUpdates,
    # Builds sign updates whenever the signing key is on this computer; this opts out.
    [switch] $Unsigned
)

$ErrorActionPreference = 'Stop'
$repository = Split-Path -Parent $PSScriptRoot
$env:CARGO_TARGET_DIR = [IO.Path]::GetFullPath($TargetDirectory)
$release = Join-Path $env:CARGO_TARGET_DIR 'release'
$signingNames = 'TAURI_SIGNING_PRIVATE_KEY', 'TAURI_SIGNING_PRIVATE_KEY_PASSWORD'
$signing = @{}
$updater = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'updater.json') | ConvertFrom-Json
if (!$Unsigned -and !$SignedUpdates -and ($env:TAURI_SIGNING_PRIVATE_KEY -or (Test-Path -LiteralPath (Join-Path $HOME '.tauri/aerra-voice-updater.key')))) {
    # An unsigned build cannot check for updates; never ship one by accident.
    $SignedUpdates = [switch]::Present
}
$version = (Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'tauri.conf.json') | ConvertFrom-Json).version
if ($SignedUpdates) {
    # Endpoint and public key are committed in updater.json; the private key stays outside the repo.
    if (!$env:AERRA_VOICE_UPDATE_URL) { $env:AERRA_VOICE_UPDATE_URL = $updater.endpoint }
    if (!$env:AERRA_VOICE_UPDATE_PUBKEY) { $env:AERRA_VOICE_UPDATE_PUBKEY = $updater.pubkey }
    $defaultKey = Join-Path $HOME '.tauri/aerra-voice-updater.key'
    if (!$env:TAURI_SIGNING_PRIVATE_KEY -and (Test-Path -LiteralPath $defaultKey -PathType Leaf)) {
        $env:TAURI_SIGNING_PRIVATE_KEY = $defaultKey
    }
    foreach ($name in 'AERRA_VOICE_UPDATE_URL', 'AERRA_VOICE_UPDATE_PUBKEY', 'TAURI_SIGNING_PRIVATE_KEY') {
        if ([string]::IsNullOrWhiteSpace([Environment]::GetEnvironmentVariable($name))) {
            throw "Signed updates require $name."
        }
    }
}

Push-Location $repository
try {
    foreach ($name in $signingNames) {
        $signing[$name] = [Environment]::GetEnvironmentVariable($name)
        [Environment]::SetEnvironmentVariable($name, $null)
    }
    cargo build --locked --release --no-default-features --features cpu-worker --bin aerra-voice-cpu --manifest-path src-tauri/Cargo.toml
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    cargo build --locked --release --manifest-path src-tauri/Cargo.toml --features custom-protocol
    if ($LASTEXITCODE) { exit $LASTEXITCODE }

    $runtimeHashes = @{
        'onnxruntime.dll' = '7F66F939A881BAF4F46A2216496798EDF4A1429878B646D12674AA62F27D8A25'
        'onnxruntime_providers_shared.dll' = '551D0E1FE4C227D8542314BA718D52F4379E0C7BFE729A37C59833A884E27B4D'
        'sherpa-onnx-c-api.dll' = '31E8F5556639C8688DEE865499F7684F40751BF4B7FFBC506BFDD5D1181991E4'
    }
    $resources = @{ (Join-Path $release 'aerra-voice-cpu.exe') = 'aerra-voice-cpu.exe' }
    . (Join-Path $PSScriptRoot 'editor-runtime.ps1')
    foreach ($file in (Get-ChildItem -LiteralPath $editor -File)) {
        if ($file.Name -in $editorFiles.Name -or $file.Name -eq 'LICENSE-llama.cpp') {
            $resources[$file.FullName] = "editor/$($file.Name)"
        }
    }
    foreach ($name in $runtimeHashes.Keys) {
        $dll = Join-Path $release $name
        if (!(Test-Path -LiteralPath $dll -PathType Leaf) -or
            (Get-FileHash -LiteralPath $dll -Algorithm SHA256).Hash -ne $runtimeHashes[$name]) {
            throw "Missing or unexpected sherpa-onnx 2.0.4 runtime: $dll"
        }
        $resources[$dll] = $name
    }
    if (!$env:VCToolsRedistDir) { throw 'Start the package build from the x64 Visual Studio developer environment.' }
    $crt = Get-ChildItem (Join-Path $env:VCToolsRedistDir 'x64') -Directory -Filter 'Microsoft.VC*.CRT' |
        Sort-Object Name -Descending | Select-Object -First 1
    if (!$crt) { throw 'The redistributable x64 Visual C++ runtime was not found.' }
    foreach ($dll in Get-ChildItem $crt.FullName -Filter '*.dll' -File) {
        $resources[$dll.FullName] = $dll.Name
    }
    $config = @{
        bundle = @{ resources = $resources; createUpdaterArtifacts = $SignedUpdates.IsPresent }
    }
    if ($SignedUpdates) {
        $config.plugins = @{ updater = @{
            pubkey = $env:AERRA_VOICE_UPDATE_PUBKEY
            endpoints = @($env:AERRA_VOICE_UPDATE_URL)
            requireSignedVersion = $true
        } }
    }
    $override = Join-Path $env:CARGO_TARGET_DIR 'aerra-bundle.json'
    $config | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 -LiteralPath $override
    $cli = Join-Path $env:CARGO_TARGET_DIR 'aerra-bundle-cli'
    npm.cmd install --prefix $cli --ignore-scripts --no-audit --no-fund '@tauri-apps/cli@2.13.0'
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    if ($SignedUpdates) {
        foreach ($name in $signingNames) {
            [Environment]::SetEnvironmentVariable($name, $signing[$name])
        }
    }
    & (Join-Path $cli 'node_modules/.bin/tauri.cmd') bundle --bundles nsis --ci --config $override
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    if ($SignedUpdates) {
        # Release files: the installer under its public name and latest.json, the manifest the
        # installed apps read from the newest GitHub release.
        $nsis = Join-Path $release "bundle/nsis/Aerra Voice_${version}_x64-setup.exe"
        $signature = "$nsis.sig"
        if (!(Test-Path -LiteralPath $signature -PathType Leaf)) { throw "Missing update signature: $signature" }
        $out = Join-Path $release 'update'
        New-Item -ItemType Directory -Force -Path $out | Out-Null
        Copy-Item -LiteralPath $nsis -Destination (Join-Path $out "AerraVoiceSetup-$version.exe") -Force
        $manifest = [ordered]@{
            version = $version
            notes = "Aerra Voice $version"
            pub_date = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ", [Globalization.CultureInfo]::InvariantCulture)
            platforms = [ordered]@{
                'windows-x86_64' = [ordered]@{
                    signature = (Get-Content -Raw -LiteralPath $signature).Trim()
                    url = $updater.releaseUrl.Replace('{version}', $version)
                }
            }
        }
        $json = $manifest | ConvertTo-Json -Depth 4
        [IO.File]::WriteAllText((Join-Path $out 'latest.json'), $json, [Text.UTF8Encoding]::new($false))
        Write-Host "Update files: $out"
    }
    exit 0
}
finally {
    foreach ($name in $signing.Keys) {
        [Environment]::SetEnvironmentVariable($name, $signing[$name])
    }
    Pop-Location
}
