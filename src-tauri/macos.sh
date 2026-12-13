#!/bin/bash
set -euo pipefail
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]]
work="$RUNNER_TEMP/aerra"
mkdir -p "$work"
fetch() {
  curl -fsSL --retry 3 "$1" -o "$2"
  echo "$3  $2" | shasum -a 256 -c -
}
if [[ $1 == prepare ]]; then
  rustc --version
  cp ../ui/icons/logo-64.png icons/icon.png
  python3 macos_resources.py
  mkdir -p "$work/App.iconset"
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" icons/icon.png --out "$work/App.iconset/icon_${size}x$size.png" >/dev/null
    sips -z "$((size*2))" "$((size*2))" icons/icon.png --out "$work/App.iconset/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$work/App.iconset" -o icons/icon.icns
  fetch https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.4/sherpa-onnx-v2.0.4-osx-arm64-static-lib.tar.bz2 "$work/sherpa.tar.bz2" 9ad41dac6b0dec78a6750a494eb596c9eadce91e0f232bfe1b361b1ced7cd25e
  tar -xjf "$work/sherpa.tar.bz2" -C "$work"
  lib=$(find "$work" -name libsherpa-onnx-c-api.a -print -quit)
  test -n "$lib"
  echo "SHERPA_ONNX_LIB_DIR=$(dirname "$lib")" >> "$GITHUB_ENV"
  fetch https://github.com/ggml-org/llama.cpp/releases/download/b13171/llama-b13171-bin-macos-arm64.tar.gz "$work/editor.tar.gz" 2aabc6be47f7287c30c734c6af2118a765b8e1db17bde84af3a34c134561d84b
  mkdir -p "$work/editor" "$work/models/tiny"
  tar -xzf "$work/editor.tar.gz" -C "$work/editor"
  fetch https://huggingface.co/ggerganov/whisper.cpp/resolve/fb5ed9369c26eaf08392504d8446da431e0fffb9/ggml-tiny-q5_1.bin "$work/models/tiny/model.bin" 818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7
  say -o "$work/phrase.aiff" "Please send the report by Friday morning."
  afconvert -f WAVE -d LEF32@16000 -c 1 "$work/phrase.aiff" "$work/speech.wav"
  echo "AERRA_SMOKE_ROOT=$work" >> "$GITHUB_ENV"
  exit 0
fi
[[ $1 == package ]]
cargo build --locked --release --no-default-features --features macos-app --bin aerra-voice
version=$(plutil -extract version raw tauri.conf.json)
app="$work/image/Aerra Voice.app"
bin="$app/Contents/MacOS"
resources="$app/Contents/Resources"
mkdir -p "$bin" "$resources" dist
cp target/release/aerra-voice "$bin/"
cp icons/icon.icns LICENSE-llama.cpp "$resources/"
cp Info.plist "$app/Contents/"
plist="$app/Contents/Info.plist"
for entry in "CFBundleIdentifier=io.aerra.voice" "CFBundleName=Aerra Voice" "CFBundleDisplayName=Aerra Voice" "CFBundlePackageType=APPL" "CFBundleVersion=$version" "CFBundleShortVersionString=$version" "CFBundleExecutable=aerra-voice" "CFBundleIconFile=icon.icns" "LSMinimumSystemVersion=$MACOSX_DEPLOYMENT_TARGET"; do
  plutil -insert "${entry%%=*}" -string "${entry#*=}" "$plist"
done
plutil -lint "$plist"
editor=$(find "$work/editor" -name llama-server -type f -print -quit)
test -x "$editor"
cp "$editor" "$bin/"
# Copy the pinned server's runtime install names once, without the CLI tools
# or extra copies under every development symlink.
for lib in libllama-server-impl libllama-common.1 libmtmd.1 libllama.1 libggml.1 \
           libggml-cpu.1 libggml-blas.1 libggml-metal.1 libggml-rpc.1 libggml-base.1; do
  cp -L "$(dirname "$editor")/$lib.dylib" "$bin/"
done
find "$work/editor" -name 'LICENSE*' -exec cp {} "$resources/" \;
for file in "$bin"/*.dylib "$bin/llama-server" "$bin/aerra-voice"; do
  [[ -f "$file" ]] || continue
  lipo "$file" -verify_arch arm64
  otool -L "$file" | awk 'NR > 1 {print $1}' | while read -r dep; do
    case "$dep" in
      @rpath/*|@loader_path/*|@executable_path/*) test -f "$bin/${dep##*/}" ;;
      /usr/lib/*|/System/Library/*) ;;
      *) echo "Unexpected dependency $dep" >&2; exit 1 ;;
    esac
  done
  codesign --force --sign - "$file"
done
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose "$app"
"$bin/llama-server" --version
AERRA_TEST_EDITOR="$bin/llama-server" cargo test --locked --release --no-default-features --features macos-app --lib mac_editor_fixture -- --ignored
"$bin/aerra-voice" --smoke-test > "$work/start.log" 2>&1 &
pid=$!
for i in {1..40}; do
  kill -0 "$pid" || break
  if grep -q main-webview-connected "$work/start.log"; then break; fi
  sleep 1
done
if ! grep -q main-webview-connected "$work/start.log" || ! kill -0 "$pid"; then
  tail -n 25 "$work/start.log"
  exit 1
fi
echo "The main webview requested settings"
kill "$pid"
wait "$pid" || true
ln -s /Applications "$work/image/Applications"
dmg="dist/AerraVoice-$version-macOS-arm64.dmg"
hdiutil create -volname "Aerra Voice" -srcfolder "$work/image" -format UDZO "$dmg"
hdiutil verify "$dmg"
shasum -a 256 "$dmg"
