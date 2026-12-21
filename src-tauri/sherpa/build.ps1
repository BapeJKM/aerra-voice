# Rebuild sherpa-onnx-c-api.dll from upstream v2.0.4 plus beam-early-stop.patch.
# Run from the x64 Visual Studio developer environment with cmake and ninja on PATH.
param(
    [string] $WorkDirectory = (Join-Path $env:TEMP 'aerra-sherpa-onnx'),
    [int] $Jobs = 4
)
$ErrorActionPreference = 'Stop'
$source = Join-Path $WorkDirectory 'src'
$build = Join-Path $WorkDirectory 'build'
if (Test-Path -LiteralPath $source) { throw "Use an empty work directory: $WorkDirectory" }
git clone --quiet --depth 1 --branch v2.0.4 --config core.autocrlf=false https://github.com/k2-fsa/sherpa-onnx.git $source
if ($LASTEXITCODE) { throw 'Failed to download sherpa-onnx.' }
git -C $source apply --ignore-whitespace (Join-Path $PSScriptRoot 'beam-early-stop.patch')
if ($LASTEXITCODE) { throw 'The patch does not apply.' }
cmake -S $source -B $build -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_VS_PLATFORM_NAME=x64 `
    -DBUILD_SHARED_LIBS=ON -DSHERPA_ONNX_USE_PRE_INSTALLED_ONNXRUNTIME_IF_AVAILABLE=OFF `
    -DSHERPA_ONNX_ENABLE_BINARY=OFF -DSHERPA_ONNX_BUILD_C_API_EXAMPLES=OFF `
    -DSHERPA_ONNX_ENABLE_PORTAUDIO=OFF -DSHERPA_ONNX_ENABLE_WEBSOCKET=OFF -DSHERPA_ONNX_ENABLE_TTS=OFF
if ($LASTEXITCODE) { throw 'Failed to configure sherpa-onnx.' }
cmake --build $build -j $Jobs --target sherpa-onnx-c-api
if ($LASTEXITCODE) { throw 'Failed to build sherpa-onnx.' }
$dll = Join-Path $PSScriptRoot 'sherpa-onnx-c-api.dll'
Copy-Item -LiteralPath (Join-Path $build 'bin/sherpa-onnx-c-api.dll') -Destination $dll -Force
Get-FileHash -LiteralPath $dll -Algorithm SHA256
