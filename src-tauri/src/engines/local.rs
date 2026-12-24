use super::{
    parakeet_files, selected_language, Engine, EngineResult, Gpu, GpuBackend, Transcript,
    WHISPER_FILE,
};
#[cfg(feature = "parakeet")]
use crate::audio::SAMPLE_RATE;
use crate::{
    models::ModelStore,
    settings::{Device, Settings},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

const GPU_RETRY_DELAY: Duration = Duration::from_secs(60);

enum Recognizer {
    Whisper(WhisperState),
    #[cfg(feature = "parakeet")]
    Nemotron(sherpa_onnx::OnlineRecognizer, super::hotwords::Vocabulary),
    #[cfg(feature = "parakeet")]
    Parakeet(sherpa_onnx::OfflineRecognizer, super::hotwords::Vocabulary),
}

struct Loaded {
    model: String,
    device: Device,
    /// Transducer decoding mode the recognizer was built with; Whisper ignores it.
    beam: bool,
    recognizer: Recognizer,
    last_used: Instant,
}

pub struct Local {
    root: PathBuf,
    models: ModelStore,
    loaded: Option<Loaded>,
    prefer_gpu: Option<(i32, String)>,
    cpu_fallback: Option<(String, Device, Instant)>,
    #[cfg(all(windows, feature = "desktop"))]
    worker: Option<super::worker::LocalWorker>,
    #[cfg(all(windows, feature = "desktop"))]
    cpu_worker: Option<super::worker::LocalWorker>,
    #[cfg(all(windows, feature = "desktop"))]
    cuda_worker: Option<super::worker::LocalWorker>,
}

impl Local {
    pub fn new(root: PathBuf) -> Self {
        whisper_rs::install_logging_hooks();
        #[cfg(all(feature = "vulkan", not(all(windows, feature = "desktop"))))]
        let prefer_gpu = preferred_vulkan();
        #[cfg(any(not(feature = "vulkan"), all(windows, feature = "desktop")))]
        let prefer_gpu = if cfg!(target_os = "macos") {
            Some((0, "Apple Metal".to_string()))
        } else {
            None
        };
        Self {
            models: ModelStore::new(root.clone()),
            root,
            loaded: None,
            prefer_gpu,
            cpu_fallback: None,
            #[cfg(all(windows, feature = "desktop"))]
            worker: None,
            #[cfg(all(windows, feature = "desktop"))]
            cpu_worker: None,
            #[cfg(all(windows, feature = "desktop"))]
            cuda_worker: None,
        }
    }

    pub fn gpu(&self, settings: &Settings) -> Gpu {
        match self.gpu_index(settings) {
            Some(_) => Gpu {
                backend: if parakeet_files(&settings.local_model).is_some() {
                    GpuBackend::Cuda
                } else {
                    #[cfg(target_os = "macos")]
                    {
                        GpuBackend::Metal
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        GpuBackend::Vulkan
                    }
                },
                name: self.prefer_gpu.as_ref().map(|(_, name)| name.clone()),
            },
            None => Gpu::default(),
        }
    }

    fn gpu_index(&self, settings: &Settings) -> Option<i32> {
        if super::prefer_cpu(settings) {
            return None;
        }
        if parakeet_files(&settings.local_model).is_some() {
            #[cfg(all(windows, feature = "desktop"))]
            if self.cuda_worker.is_none() {
                return None;
            }
            #[cfg(not(all(windows, feature = "desktop")))]
            return None;
        }
        if self.cpu_fallback
                .as_ref()
                .is_some_and(|(model, device, since)| {
                    model == &settings.local_model
                        && *device == settings.device
                        && since.elapsed() < GPU_RETRY_DELAY
                })
        {
            return None;
        }
        self.prefer_gpu.as_ref().map(|(index, _)| *index)
    }

    #[cfg(feature = "desktop")]
    pub(super) fn has_model(&self, settings: &Settings) -> bool {
        #[cfg(windows)]
        let worker = if self.gpu_index(settings).is_some() {
            if parakeet_files(&settings.local_model).is_some() {
                &self.cuda_worker
            } else {
                &self.worker
            }
        } else {
            &self.cpu_worker
        };
        #[cfg(windows)]
        if let Some(worker) = worker {
            return worker.has_model(&settings.local_model, settings.model_idle_timeout());
        }
        self.loaded.as_ref().is_some_and(|loaded| {
            loaded.model == settings.local_model
                && loaded.device == settings.device
                && loaded.last_used.elapsed() < settings.model_idle_timeout()
        })
    }

    pub fn reap_idle(&mut self, timeout: Duration) {
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(worker) = &mut self.cuda_worker {
            worker.reap_idle(timeout);
        }
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(worker) = &mut self.worker {
            worker.reap_idle(timeout);
        }
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(worker) = &mut self.cpu_worker {
            worker.reap_idle(timeout);
        }
        if self
            .loaded
            .as_ref()
            .is_some_and(|model| model.last_used.elapsed() >= timeout)
        {
            self.loaded = None;
        }
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub(super) fn isolate_gpu(&mut self, executable: PathBuf, adapter: Option<(i32, String)>) {
        if self.worker.is_none() {
            self.prefer_gpu = adapter;
            let cuda = executable
                .with_file_name("cuda")
                .join("aerra-voice-cpu.exe");
            if cuda.is_file()
                && self
                    .prefer_gpu
                    .as_ref()
                    .is_some_and(|(_, name)| name.to_uppercase().contains("NVIDIA"))
            {
                self.cuda_worker = Some(super::worker::LocalWorker::new(cuda, self.root.clone()));
            }
            let cpu = executable.with_file_name("aerra-voice-cpu.exe");
            self.cpu_worker = Some(super::worker::LocalWorker::new(cpu, self.root.clone()));
        }
        self.worker = Some(super::worker::LocalWorker::new(
            executable,
            self.root.clone(),
        ));
    }

    #[cfg(all(windows, any(feature = "desktop", feature = "cpu-worker")))]
    pub(super) fn transcribe_in_worker(
        &mut self,
        gpu: Option<i32>,
        audio: &[f32],
        settings: &Settings,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<Transcript> {
        self.is_ready(settings)?;
        self.recognize(
            audio,
            settings,
            gpu,
            Arc::new(AtomicBool::new(false)),
            loading,
        )
    }

    #[cfg(feature = "desktop")]
    pub(super) fn prepare(&mut self, settings: &Settings, cancelled: Arc<AtomicBool>) {
        if cancelled.load(Ordering::Acquire) || self.has_model(settings) {
            return;
        }
        // The CUDA folder gets the worker of every update (installer/worker.nsh), so it knows load-only requests.
        let gpu = self.gpu_index(settings);
        let _ = self.preferred_transcription(&[], settings, gpu, cancelled, &mut |_| {});
    }

    fn preferred_transcription(
        &mut self,
        audio: &[f32],
        settings: &Settings,
        gpu: Option<i32>,
        cancelled: Arc<AtomicBool>,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<Transcript> {
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(cuda) = &mut self.cuda_worker {
            if gpu.is_some() && parakeet_files(&settings.local_model).is_some() {
                if let Some(worker) = &mut self.worker {
                    worker.stop();
                }
                if let Some(worker) = &mut self.cpu_worker {
                    worker.stop();
                }
                // CUDA ordinals are independent of Vulkan adapter indices.
                return cuda.transcribe(Some(0), audio, settings, &cancelled, loading);
            }
            cuda.stop();
        }
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(worker) = &mut self.worker {
            if let Some(gpu) = gpu {
                self.loaded = None;
                if let Some(cpu) = &mut self.cpu_worker {
                    cpu.stop();
                }
                return worker.transcribe(Some(gpu), audio, settings, &cancelled, loading);
            }
            worker.stop();
        }
        #[cfg(all(windows, feature = "desktop"))]
        if let Some(cpu) = &mut self.cpu_worker {
            self.loaded = None;
            return cpu.transcribe(None, audio, settings, &cancelled, loading);
        }
        self.recognize(audio, settings, gpu, cancelled, loading)
    }

    fn recognize(
        &mut self,
        audio: &[f32],
        settings: &Settings,
        gpu: Option<i32>,
        cancelled: Arc<AtomicBool>,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<Transcript> {
        self.reap_idle(settings.model_idle_timeout());
        // Hotwords only work in beam search, which roughly doubles transducer decode time
        // (see docs/hotwords.md), so a recognizer starts greedy without terms.
        // Once in beam search it stays there: captions never send terms, and reloading the model
        // whenever captions and dictation alternate would take seconds each time.
        let beam = parakeet_files(&settings.local_model).is_some()
            && super::hotwords::score(&settings.local_model).is_some()
            && !settings.spelling(false).is_empty();
        if self.loaded.as_ref().is_none_or(|loaded| {
            loaded.model != settings.local_model
                || loaded.device != settings.device
                || (beam && !loaded.beam)
        }) {
            self.loaded = None;
            loading(true);
            let result: EngineResult<()> = (|| {
                let directory = self.root.join(&settings.local_model);
                #[cfg(any(windows, target_os = "macos"))]
                let weights = self.models.lock_files(&settings.local_model)?;
                let load = || {
                    if let Some(files) = parakeet_files(&settings.local_model) {
                        load_parakeet(&directory, files, gpu.is_some(), beam)
                    } else {
                        load_whisper(&directory.join(WHISPER_FILE), gpu)
                    }
                };
                #[cfg(any(windows, target_os = "macos"))]
                let check = || {
                    if cancelled.load(Ordering::Acquire) {
                        Err("cancelled")
                    } else {
                        Ok(())
                    }
                };
                // A damaged file can end the process that reads it. On Windows that is only the worker.
                #[cfg(windows)]
                let recognizer = weights.verify_while(check, load)?;
                #[cfg(target_os = "macos")]
                let recognizer = {
                    weights.verify(check)?;
                    load()?
                };
                #[cfg(not(any(windows, target_os = "macos")))]
                let recognizer = load()?;
                self.loaded = Some(Loaded {
                    model: settings.local_model.clone(),
                    device: settings.device,
                    beam,
                    recognizer,
                    last_used: Instant::now(),
                });
                Ok(())
            })();
            loading(false);
            result?;
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        // An internal zero-sample worker request loads verified weights without decoding.
        if audio.is_empty() {
            return Ok(Transcript::default());
        }
        let loaded = self.loaded.as_mut().expect("loaded recognizer");
        // A greedy recognizer never gets hotwords: sherpa-onnx applies them only in beam search.
        #[cfg(feature = "parakeet")]
        let terms = if loaded.beam {
            super::hotwords::terms(&settings.local_model, settings.spelling(false))
        } else {
            Vec::new()
        };
        let text = match &mut loaded.recognizer {
            Recognizer::Whisper(state) => whisper(state, audio, settings, cancelled),
            #[cfg(feature = "parakeet")]
            Recognizer::Nemotron(r, vocabulary) => {
                let hotwords = vocabulary.hotwords(&terms);
                let stream = if hotwords.is_empty() {
                    r.create_stream()
                } else {
                    r.create_stream_with_hotwords(&hotwords)
                };
                for chunk in audio
                    .chunks(16000)
                    .chain(std::iter::once(&[0.0; 16000][..]))
                {
                    stream.accept_waveform(SAMPLE_RATE as i32, chunk);
                    while r.is_ready(&stream) {
                        if cancelled.load(Ordering::Acquire) {
                            return Err("cancelled");
                        }
                        r.decode(&stream);
                    }
                }
                stream.input_finished();
                while r.is_ready(&stream) {
                    r.decode(&stream);
                }
                r.get_result(&stream)
                    .map(|result| Transcript { text: without_unknown(&result.text), ..Default::default() })
                    .ok_or("recognition_failed")
            }
            #[cfg(feature = "parakeet")]
            Recognizer::Parakeet(recognizer, vocabulary) => {
                parakeet(recognizer, &vocabulary.hotwords(&terms), audio, &cancelled)
            }
        };
        loaded.last_used = Instant::now();
        text
    }
}

#[cfg(feature = "vulkan")]
pub(super) fn preferred_vulkan() -> Option<(i32, String)> {
    let devices = whisper_rs::vulkan::list_devices();
    #[cfg(windows)]
    {
        use windows::Win32::Graphics::Dxgi::{
            CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory6, DXGI_ADAPTER_FLAG_SOFTWARE,
            DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
        };
        if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory6>() } {
            for index in 0.. {
                let adapter: windows::core::Result<IDXGIAdapter1> = unsafe {
                    factory.EnumAdapterByGpuPreference(index, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
                };
                let Ok(adapter) = adapter else { break };
                let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                    continue;
                };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    continue;
                }
                let end = desc
                    .Description
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..end]);
                if let Some(device) = devices
                    .iter()
                    .find(|device| device.name.trim().eq_ignore_ascii_case(name.trim()))
                {
                    return Some((device.id, device.name.clone()));
                }
            }
        }
    }
    devices
        .into_iter()
        .max_by_key(|device| device.vram.total)
        .map(|device| (device.id, device.name))
}

impl Engine for Local {
    fn is_ready(&self, settings: &Settings) -> EngineResult<()> {
        let folder = self.root.join(&settings.local_model);
        let installed = if let Some(files) = parakeet_files(&settings.local_model) {
            (cfg!(feature = "parakeet") || cfg!(all(windows, feature = "desktop")))
                && files.iter().all(|file| folder.join(file).is_file())
        } else {
            folder.join(WHISPER_FILE).is_file()
        };
        installed.then_some(()).ok_or("model_missing")
    }

    fn finalize_with_progress(
        &mut self,
        audio: &[f32],
        settings: &Settings,
        cancelled: Arc<AtomicBool>,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<Transcript> {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        self.is_ready(settings)?;
        if self
            .cpu_fallback
            .as_ref()
            .is_some_and(|(model, device, since)| {
                model != &settings.local_model
                    || *device != settings.device
                    || since.elapsed() >= GPU_RETRY_DELAY
            })
        {
            self.cpu_fallback = None;
        }
        if audio.is_empty() {
            return Ok(Transcript::default());
        }
        let gpu = self.gpu_index(settings);
        match self.preferred_transcription(audio, settings, gpu, Arc::clone(&cancelled), loading) {
            Ok(heard) => Ok(heard),
            Err(error)
                if gpu.is_none()
                    || matches!(
                        error,
                        "cancelled" | "checksum_mismatch" | "download_failed"
                    ) =>
            {
                Err(error)
            }
            // Older CUDA workers can report model_missing for newer models.
            // The CPU worker verifies every file again before opening it.
            Err(_) => {
                self.loaded = None;
                let heard =
                    self.preferred_transcription(audio, settings, None, cancelled, loading)?;
                self.cpu_fallback = Some((
                    settings.local_model.clone(),
                    settings.device,
                    Instant::now(),
                ));
                Ok(Transcript { cpu_fallback: true, ..heard })
            }
        }
    }
}

fn load_whisper(path: &Path, gpu: Option<i32>) -> EngineResult<Recognizer> {
    let mut params = WhisperContextParameters::default();
    params
        .use_gpu(gpu.is_some())
        .flash_attn(gpu.is_some())
        .gpu_device(gpu.unwrap_or(0));
    let context =
        WhisperContext::new_with_params(path, params).map_err(|_| "recognition_failed")?;
    context
        .create_state()
        .map(Recognizer::Whisper)
        .map_err(|_| "recognition_failed")
}

fn whisper(
    state: &mut WhisperState,
    audio: &[f32],
    settings: &Settings,
    cancelled: Arc<AtomicBool>,
) -> EngineResult<Transcript> {
    if settings.caption_session && audio.iter().all(|sample| *sample == 0.0) {
        // The silent warmup only has to load the model and create its state.
        return Ok(Transcript::default());
    }
    // Shortened CPU windows can make Turbo repeat the last sentence. Let it
    // use acoustic timestamps to stop decoding without deleting real repetitions.
    let timed = settings.device == Device::Cpu && settings.caption_session
        && settings.local_model == "large-v3-turbo";
    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: 1.0,
    });
    if settings.device == Device::Cpu {
        let threads = std::thread::available_parallelism().map_or(4, |cores| cores.get().min(8));
        params.set_n_threads(threads as i32);
        if settings.caption_session {
            let minimum = if timed { 750 } else { 384 };
            params.set_audio_ctx((audio.len().div_ceil(320) + 100).clamp(minimum, 1500) as i32);
            params.set_temperature_inc(0.0);
            params.set_single_segment(!timed);
            params.set_max_tokens(48);
        }
    }
    params.set_translate(settings.translate_audio);
    params.set_language(selected_language(settings));
    if settings.translate_audio && settings.device == Device::Cpu && audio.len() < 16_000 * 24 {
        params.set_audio_ctx((audio.len().div_ceil(320) + 150).clamp(512, 1500) as i32);
    }
    params.set_no_context(true);
    params.set_no_timestamps(!timed);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    let language_prompt = match settings.language.as_str() {
        "en" => {
            "Hello. This is careful dictation: with punctuation, capital letters and paragraphs."
        }
        "ru" => "Привет. Это аккуратная диктовка: с пунктуацией, заглавными буквами и абзацами.",
        "uk" => "Привіт. Це акуратна диктовка: з пунктуацією, великими літерами та абзацами.",
        _ => "",
    };
    let vocabulary = settings.spelling(false)
        .iter()
        .map(|term| term.replace('\0', ""))
        .filter(|term| !term.trim().is_empty())
        .take(32)
        .collect::<Vec<_>>()
        .join(", ");
    let prompt = format!("{language_prompt} {vocabulary}");
    if !settings.translate_audio && !prompt.trim().is_empty() {
        params.set_initial_prompt(prompt.trim());
    }
    unsafe extern "C" fn abort(data: *mut std::ffi::c_void) -> bool {
        unsafe { &*data.cast::<AtomicBool>() }.load(Ordering::Acquire)
    }
    // The local Arc outlives the synchronous call and its native worker threads.
    unsafe {
        params.set_abort_callback(Some(abort));
        params.set_abort_callback_user_data(Arc::as_ptr(&cancelled).cast_mut().cast());
    }
    let result = state.full(params, audio);
    if cancelled.load(Ordering::Acquire) {
        return Err("cancelled");
    }
    result.map_err(|_| "recognition_failed")?;
    // Ids from here on are control tokens and timestamps, which are not words.
    const END_OF_TEXT: i32 = 50257;
    let mut text = Vec::new();
    let mut log_probs = Vec::new();
    for segment in state.as_iter() {
        text.push(segment.to_str_lossy().map_err(|_| "recognition_failed")?.trim().to_owned());
        log_probs.extend((0..segment.n_tokens()).filter_map(|i| segment.get_token(i))
            .filter(|token| token.token_id() < END_OF_TEXT)
            .map(|token| token.token_probability().max(1e-9).ln()));
    }
    Ok(Transcript { text: text.join(" "), confidence: super::confidence(&log_probs), cpu_fallback: false })
}

#[cfg(feature = "parakeet")]
fn load_parakeet(
    directory: &Path,
    files: &[&str; 4],
    cuda: bool,
    beam: bool,
) -> EngineResult<Recognizer> {
    let id = directory.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let vocabulary = super::hotwords::Vocabulary::load(&directory.join(files[3]));
    // Beam search is what lets dictionary hotwords bias decoding; tokens arrive pretokenized,
    // and "cjkchar" makes sherpa-onnx look each space-separated piece up in tokens.txt.
    let method = if beam { "modified_beam_search" } else { "greedy_search" };
    if id == "nemotron-35" {
        let mut config = sherpa_onnx::OnlineRecognizerConfig::default();
        config.feat_config.feature_dim = 128;
        let model = &mut config.model_config;
        let path = |file: &str| directory.join(file).to_str().map(str::to_owned);
        model.transducer.encoder = path(files[0]);
        model.transducer.decoder = path(files[1]);
        model.transducer.joiner = path(files[2]);
        model.tokens = path(files[3]);
        model.provider = Some(if cuda { "cuda" } else { "cpu" }.into());
        model.num_threads = 4;
        model.modeling_unit = Some("cjkchar".into());
        config.decoding_method = Some(method.into());
        config.max_active_paths = super::hotwords::paths(id);
        config.hotwords_score = super::hotwords::score(id).unwrap_or_default();
        return sherpa_onnx::OnlineRecognizer::create(&config)
            .map(|r| Recognizer::Nemotron(r, vocabulary))
            .ok_or("recognition_failed");
    }
    let mut config = sherpa_onnx::OfflineRecognizerConfig::default();
    let model = &mut config.model_config;
    let model_path = |file: &str| directory.join(file).to_str().map(str::to_owned);
    model.transducer.encoder = model_path(files[0]);
    model.transducer.decoder = model_path(files[1]);
    model.transducer.joiner = model_path(files[2]);
    model.tokens = model_path(files[3]);
    model.model_type = Some("nemo_transducer".into());
    model.provider = Some(if cuda { "cuda" } else { "cpu" }.into());
    model.num_threads =
        std::thread::available_parallelism().map_or(4, |cores| cores.get().min(6)) as i32;
    model.modeling_unit = Some("cjkchar".into());
    config.decoding_method = Some(method.into());
    config.max_active_paths = super::hotwords::paths(id);
    config.hotwords_score = super::hotwords::score(id).unwrap_or_default();
    sherpa_onnx::OfflineRecognizer::create(&config)
        .map(|r| Recognizer::Parakeet(r, vocabulary))
        .ok_or("recognition_failed")
}

#[cfg(not(feature = "parakeet"))]
fn load_parakeet(
    _directory: &Path,
    _files: &[&str; 4],
    _cuda: bool,
    _beam: bool,
) -> EngineResult<Recognizer> {
    Err("model_missing")
}

#[cfg(feature = "parakeet")]
fn parakeet(
    recognizer: &sherpa_onnx::OfflineRecognizer,
    hotwords: &str,
    mut audio: &[f32],
    cancelled: &AtomicBool,
) -> EngineResult<Transcript> {
    let mut text = Vec::new();
    let mut log_probs = Vec::new();
    while !audio.is_empty() {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        let end = parakeet_split(audio);
        let (chunk, rest) = audio.split_at(end);
        audio = rest;
        let stream = if hotwords.is_empty() {
            recognizer.create_stream()
        } else {
            recognizer.create_stream_with_hotwords(hotwords)
        };
        stream.accept_waveform(SAMPLE_RATE as i32, chunk);
        recognizer.decode(&stream);
        let result = stream.get_result().ok_or("recognition_failed")?;
        let chunk = without_unknown(&result.text);
        log_probs.extend(result.ys_log_probs);
        if !chunk.is_empty() {
            text.push(chunk);
        }
    }
    Ok(Transcript { text: text.join(" "), confidence: super::confidence(&log_probs), cpu_fallback: false })
}

/// Greedy decoding writes "<unk>" for characters the model has no token for, such as some
/// Ukrainian quotes and dashes. It often stands where a space belongs.
#[cfg_attr(not(feature = "parakeet"), allow(dead_code))]
fn without_unknown(text: &str) -> String {
    text.replace("<unk>", " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn unknown_tokens_never_reach_the_text() {
    assert_eq!(without_unknown(" крики<unk>Батьку, нас!<unk> Так<unk>"), "крики Батьку, нас! Так");
    assert_eq!(without_unknown("<unk>"), "");
}

#[cfg(feature = "parakeet")]
fn parakeet_split(audio: &[f32]) -> usize {
    let rate = SAMPLE_RATE as usize;
    let maximum = 20 * rate;
    if audio.len() <= maximum {
        return audio.len();
    }
    let start = 12 * rate;
    let window = rate / 10;
    let mut best = (16 * rate, f32::INFINITY);
    for (index, samples) in audio[start..maximum].chunks_exact(window).enumerate() {
        let energy = samples.iter().map(|sample| sample * sample).sum::<f32>();
        if energy < best.1 {
            best = (start + index * window + window / 2, energy);
        }
    }
    best.0
}

#[test]
fn gpu_is_retried_after_cpu_fallback_expires() {
    let dir = tempfile::tempdir().unwrap();
    let mut local = Local::new(dir.path().to_owned());
    let settings = Settings::default();
    local.prefer_gpu = Some((0, "test".into()));
    local.cpu_fallback = Some((
        settings.local_model.clone(),
        settings.device,
        Instant::now(),
    ));
    assert_eq!(local.gpu_index(&settings), None);
    local.cpu_fallback.as_mut().unwrap().2 -= GPU_RETRY_DELAY;
    assert_eq!(local.gpu_index(&settings), Some(0));
}

#[test]
fn automatic_device_policy_respects_explicit_overrides() {
    for id in ["ribbon-1", super::GIGAAM_ID, "large-v3-turbo"] {
        let mut s = Settings { local_model: id.into(), ..Default::default() };
        assert_eq!(super::prefer_cpu(&s), id != "large-v3-turbo");
        s.device = Device::Gpu;
        assert!(!super::prefer_cpu(&s));
        s.device = Device::Cpu;
        assert!(super::prefer_cpu(&s));
    }
}

#[cfg(all(test, windows, feature = "desktop"))]
#[test]
#[ignore = "requires installed GigaAM, a local desktop executable and a Russian fixture"]
fn installed_gigaam_works_with_auto_cpu_and_gpu() {
    use std::env;
    let root = PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice");
    let bytes = std::fs::read(env::var_os("AERRA_SHORT_SPEECH_PCM").unwrap()).unwrap();
    let clip: Vec<_> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    let mut bank = super::EngineBank::new(root.clone());
    bank.isolate_gpu(PathBuf::from(env::var_os("AERRA_TEST_BINARY").unwrap()));
    let models = ModelStore::new(root.join("models"));
    assert!(models.is_installed(super::GIGAAM_ID));
    assert_eq!(models.readiness(super::GIGAAM_ID), Ok(()));
    let mut reference = None;
    for device in [Device::Auto, Device::Cpu, Device::Gpu] {
        let s = Settings { local_model: super::GIGAAM_ID.into(), device, ..Default::default() };
        let before = bank.gpu(&s).backend;
        if device == Device::Auto {
            bank.prepare_local(&s, Arc::new(AtomicBool::new(true)));
            assert!(bank.timing_context(&s).unwrap().1);
            bank.prepare_local(&s, Arc::new(AtomicBool::new(false)));
            assert!(!bank.timing_context(&s).unwrap().1);
        }
        let result = bank.finalize(&clip, &s).unwrap();
        assert!(!result.text.trim().is_empty());
        assert!(reference.get_or_insert(result.text.clone()) == &result.text);
        eprintln!("{device:?}: {before:?} -> {:?}, fallback={}", bank.gpu(&s).backend, result.cpu_fallback);
    }
}

#[cfg(all(test, windows, feature = "parakeet"))]
#[test]
#[ignore = "requires an installed transducer model and a speech fixture"]
fn installed_transducer_takes_dictionary_hotwords() {
    // AERRA_HOTWORD_PCM: 16 kHz mono f32le speech; AERRA_HOTWORD_TERM: a word the clip says.
    use std::env;
    let model = env::var("AERRA_HOTWORD_MODEL").unwrap_or_else(|_| super::PARAKEET_ULTRA_ID.into());
    let term = env::var("AERRA_HOTWORD_TERM").unwrap();
    let bytes = std::fs::read(env::var_os("AERRA_HOTWORD_PCM").unwrap()).unwrap();
    let clip: Vec<_> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    let root = PathBuf::from(env::var_os("APPDATA").unwrap()).join("AerraVoice").join("models");
    let mut local = Local::new(root);
    let mut run = |dictionary: Vec<String>| {
        let s = Settings { local_model: model.clone(), device: Device::Cpu, dictionary, ..Default::default() };
        local.transcribe_in_worker(None, &clip, &s, &mut |_| {}).unwrap().text
    };
    let plain = run(vec![]);
    // Untokenizable terms are skipped; recognition still succeeds.
    let skipped = run(vec!["\u{1F600}\u{1F600}".into(), "<unk>".into(), "C:#x".into()]);
    let hinted = run(vec!["\u{1F600}".into(), term.clone()]);
    eprintln!("plain:   {plain}\nskipped: {skipped}\nhinted:  {hinted}");
    assert!(!skipped.trim().is_empty());
    assert!(hinted.contains(&term), "{hinted}");
}
