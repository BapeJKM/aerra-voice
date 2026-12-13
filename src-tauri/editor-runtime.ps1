# Pin the offline editor runtime separately from the model downloads.
$editorZip = Join-Path $env:CARGO_TARGET_DIR 'llama-b13171-bin-win-vulkan-x64.zip'
if (!(Test-Path -LiteralPath $editorZip)) {
    Invoke-WebRequest 'https://github.com/ggml-org/llama.cpp/releases/download/b13171/llama-b13171-bin-win-vulkan-x64.zip' -OutFile $editorZip
}
if ((Get-FileHash $editorZip).Hash -ne '71436f810fce3195ce5f90603184cc14da31f5401c60d1624ef8c723ff74a0cd') {throw 'Unexpected editor runtime'}
$unpack = Join-Path $env:CARGO_TARGET_DIR 'llama-b13171'
Expand-Archive -LiteralPath $editorZip -DestinationPath $unpack -Force
$editor = Join-Path $release 'editor'
New-Item -ItemType Directory -Force $editor | Out-Null
$editorFiles = Get-ChildItem -LiteralPath $unpack -File | Where-Object {
    $_.Name -match '^(ggml(-base|-cpu-.+|-vulkan)?|libomp|llama(-common|-server-impl)?|mtmd)\.dll$|^llama-server\.exe$|^LICENSE-LLVM-OpenMP$'
}
foreach($file in $editorFiles){
    Copy-Item -LiteralPath $file.FullName -Destination $editor -Force
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'LICENSE-llama.cpp') -Destination $editor -Force
