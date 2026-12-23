# Aerra Voice Windows backend

The application uses Tauri's bundled static WebView assets from `../ui`. A normal build
enables Vulkan for Whisper and the sherpa-onnx CPU runtime for Parakeet. Both engines run
locally once their weights are installed. Parakeet uses the model's automatic language
selection. Whisper uses the configured speech language, or detects it when set to auto.

The recommended CPU alternatives are Parakeet Ultra (INT8) and Parakeet Redux (ternary
weights packed for ONNX Runtime). Existing Parakeet V3 installs and settings remain usable.
The downloader pins each file to a repository revision and verifies its SHA-256 before use.

- [Parakeet Ultra](https://huggingface.co/moondream/parakeet-ultra) and
  [Parakeet Redux](https://huggingface.co/moondream/parakeet-redux) by Moondream / M87 Labs,
  derived from [NVIDIA Parakeet TDT V3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3).
  The weights are under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- [GigaAM Multilingual v2](https://huggingface.co/ai-sage/GigaAM-Multilingual-v2) by ai-sage (SberDevices),
  MIT, through [mercxry's sherpa-onnx e2e INT8 export](https://huggingface.co/mercxry/sherpa-onnx-gigaam-multilingual-v2-e2e-int8).
  21 languages, no Ukrainian; it picks the language itself and returns cased, punctuated text.
- Ultra uses [mldecode's INT8 ONNX conversion](https://huggingface.co/mldecode/parakeet-ultra-onnx-int8).
  Redux uses [eschmidbauer's ONNX conversion](https://huggingface.co/eschmidbauer/parakeet-redux-onnx),
  [Codyfederer's sherpa-onnx packaging](https://huggingface.co/Codyfederer/sherpa-onnx-nemo-parakeet-redux)
  and the [Cohearo per-file mirror](https://huggingface.co/cohearo/sherpa-onnx-nemo-parakeet-redux).

The app loads one local model at a time. Vulkan inference runs in a child process that
keeps the active model warm. The CPU worker runs Parakeet and is built without Vulkan.
If the Vulkan process crashes or reports an inference error, the parent retains the audio
and retries once through that worker. An idle local model is unloaded after 30 minutes.

## Build and tests

Use an x64 MSVC developer shell with a Windows SDK, Rust stable, CMake, Clang and the
Vulkan SDK. Set `VULKAN_SDK` and add its `Bin` directory to the shell path. The default
sherpa-onnx build retrieves the matching Windows shared runtime for the CPU worker and
puts it next to that executable. Keep those DLLs with the worker even for unpackaged builds.

```powershell
cargo test --locked --no-default-features --manifest-path src-tauri/Cargo.toml
cargo build --locked --release --no-default-features --features cpu-worker --bin aerra-voice-cpu --manifest-path src-tauri/Cargo.toml
cargo test --locked --release --features custom-protocol --manifest-path src-tauri/Cargo.toml
& .\src-tauri\package.ps1 -TargetDirectory 'src-tauri/target'
```

The packaging command needs Node.js for the pinned Tauri CLI. It produces a per-user NSIS
installer and includes the CPU worker, the pinned sherpa-onnx and ONNX Runtime DLLs, and
the Visual C++ redistributable DLLs next to the executable.
Use `-SignedUpdates` with `AERRA_VOICE_UPDATE_URL`, `AERRA_VOICE_UPDATE_PUBKEY` and Tauri's
`TAURI_SIGNING_PRIVATE_KEY` in the build environment for updater-enabled artifacts.
The installer and update manifest must then be published at the configured HTTPS endpoint.

`msix/pack.ps1` turns the same build into a Microsoft Store package, see `msix/README.md`.

The ignored test in `tests/local_recognition.rs` exercises both installed local models and
the fallback path. Set `AERRA_SMOKE_ROOT` to an isolated settings directory containing
`models/large-v3-turbo` and `models/parakeet-v3`, `AERRA_SMOKE_PCM` to 16 kHz mono
float32 little-endian PCM, and `AERRA_SMOKE_EXPECT` to a phrase both should recognize.
`AERRA_SMOKE_GPU` optionally checks the Vulkan device name. Use the same `CARGO_TARGET_DIR`
for the CPU worker build and the desktop test, then run:

```powershell
cargo test --locked --release --features custom-protocol --manifest-path src-tauri/Cargo.toml --test local_recognition -- --ignored --nocapture
```

## Migration and Phase 3 proposals

The legacy single-key setting, numeric microphone index and compute type have no place in
the new settings schema. The migration reader still accepts single-key settings, translates
the modifier IDs, maps obsolete numeric microphone indices to the system default, and lets the
new engine pick compute type. Remove these legacy readers only when the old Python settings
format no longer needs to be imported.

The old Python CUDA package and direct cloud providers are candidates for removal when
retiring VoiceTyper. The legacy app and its settings for providers other than OpenRouter
can continue to be used independently.
