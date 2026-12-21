# Patched sherpa-onnx 2.0.4

`sherpa-onnx-c-api.dll` replaces the upstream DLL in the Windows installer, next to the app and in
the optional `cuda` folder. It is upstream v2.0.4 (Apache-2.0,
https://github.com/k2-fsa/sherpa-onnx) with `beam-early-stop.patch` applied, built without
text-to-speech. It exports the same 197 functions and works with ONNX Runtime 1.28.2 on CPU and CUDA.

The patch changes beam search for NeMo transducers:

- Upstream turns the per-frame early stop off as soon as a stream has any hotword, which made
  GigaAM 3-4 times slower. The patch keeps it on and allows for the best score a hotword can add.
- The decoder output is reused while a hypothesis only consumes blanks. The text does not change.

Rebuild: load the build environment, then run `build.ps1`. Rebuilds are not byte-identical, so
update the hash in `package.ps1` and rerun the checks in `docs/hotwords.md`.
Drop this folder when upstream has an equivalent fix.
