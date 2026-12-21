# Install the optional NVIDIA speech runtime without changing system DLLs or PATH.
param(
    [string] $AppDirectory = (Join-Path $env:LOCALAPPDATA 'Aerra Voice'),
    [string] $Cache = (Join-Path $env:LOCALAPPDATA 'AerraVoiceBench\cuda-2.0.4'),
    [string] $Worker = (Join-Path $AppDirectory 'aerra-voice-cpu.exe')
)
$ErrorActionPreference = 'Stop'
if (!(Test-Path -LiteralPath $Worker -PathType Leaf)) { throw "Missing speech worker: $Worker" }
$destination = Join-Path $AppDirectory 'cuda'
if (Test-Path -LiteralPath $destination) { throw 'A CUDA installation already exists.' }
$packages = Join-Path $Cache 'packages'
New-Item -ItemType Directory -Force $packages | Out-Null
$stage = Join-Path $AppDirectory ('.cuda-' + [guid]::NewGuid())
New-Item -ItemType Directory -Path $stage | Out-Null

function Get-VerifiedArchive($path, $url, $digest) {
    if (!(Test-Path -LiteralPath $path)) {
        curl.exe --fail --location --proto '=https' --retry 3 --output $path $url
        if ($LASTEXITCODE) {throw "Download failed: $url"}
    }
    if ((Get-FileHash -LiteralPath $path).Hash -ne $digest) {throw "Checksum mismatch: $path"}
}

$archive = Join-Path $Cache 'sherpa.tar.bz2'
Get-VerifiedArchive $archive 'https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-cuda-12.x-cudnn-9.x-onnxruntime1.28.2-win-x64-cuda.tar.bz2' '86a80e72f1decb73cd287c811d95c9bacbd604c3957eefa51f53346484ec42e3'
tar.exe -xf $archive -C $stage --strip-components 2 '*/lib/onnxruntime.dll' '*/lib/onnxruntime_providers_cuda.dll' '*/lib/onnxruntime_providers_shared.dll'
if ($LASTEXITCODE) {throw 'Failed to extract CUDA speech libraries.'}

$hashes = @{
    'nvidia-cudnn-cu12/9.29.0.40' = '69e3b98a4307d9981cdb9503e252a9c7d1d760ded838b5728db98b714ba97088'
    'nvidia-cublas-cu12/12.9.2.10' = '623f43027d40d44ceadf0043f002bd25cf353e8f13ce90b9a87057019f560661'
    'nvidia-cuda-runtime-cu12/12.9.79' = '8e018af8fa02363876860388bd10ccb89eb9ab8fb0aa749aaf58430a9f7c4891'
}
foreach ($key in $hashes.Keys) {
    $package, $version = $key.Split('/')
    $name = $package.Replace('-', '_') + '-' + $version + '-py3-none-win_amd64.whl'
    $wheel = Join-Path $packages $name
    if (!(Test-Path -LiteralPath $wheel)) {
        $url = ((Invoke-RestMethod "https://pypi.org/pypi/$key/json").urls | Where-Object filename -eq $name).url
        if (!$url) {throw "Missing wheel: $name"}
    }
    Get-VerifiedArchive $wheel $url $hashes[$key]
    tar.exe -xf $wheel -C $stage --strip-components 3 'nvidia/*/bin/*.dll'
    if ($LASTEXITCODE) {throw "Failed to extract $name"}
    tar.exe -xf $wheel -C $stage '*.dist-info/licenses/*'
    if ($LASTEXITCODE) {throw "Missing license for $name"}
}
Copy-Item -LiteralPath $Worker -Destination (Join-Path $stage 'aerra-voice-cpu.exe')
# The app's patched speech DLL also serves CUDA (see sherpa/README.md).
Copy-Item -LiteralPath (Join-Path $AppDirectory 'sherpa-onnx-c-api.dll') -Destination $stage
foreach($file in 'cudnn64_9.dll','cublas64_12.dll','cublasLt64_12.dll','cudart64_12.dll','onnxruntime_providers_cuda.dll','sherpa-onnx-c-api.dll') {
    if (!(Test-Path -LiteralPath (Join-Path $stage $file))) { throw "Missing library: $file" }
}
Rename-Item -LiteralPath $stage -NewName 'cuda'
Write-Output 'CUDA installed. Restart Aerra Voice to activate it.'
