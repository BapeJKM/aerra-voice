mod cloud;
mod hotwords;
mod local;
#[cfg(all(windows, feature = "desktop"))]
mod worker;
#[cfg(all(windows, feature = "desktop"))]
pub(crate) use worker::job_for;
#[cfg(all(windows, any(feature = "desktop", feature = "cpu-worker")))]
mod worker_protocol;
#[cfg(all(windows, feature = "desktop"))]
pub use worker::{run_gpu_probe, GPU_PROBE_ARGUMENT};
#[cfg(all(windows, any(feature = "desktop", feature = "cpu-worker")))]
pub use worker_protocol::{run_local_worker, LOCAL_WORKER_ARGUMENT};

use crate::{
    secrets,
    settings::{Engine as EngineId, Provider, Settings},
};
use serde::Serialize;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

pub use cloud::{check_key, client, Cloud, CloudModel, KeyLimit, SpeechModel};
pub(crate) use cloud::{transcription_client, wait_for_http};

pub const PARAKEET_ID: &str = "parakeet-v3";
pub const PARAKEET_ULTRA_ID: &str = "parakeet-ultra";
pub const PARAKEET_REDUX_ID: &str = "parakeet-redux";
pub const PARAKEET_PSY2_ID: &str = "parakeet-psy2";
pub const PARAKEET_FILES: [&str; 4] = [
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];
pub const PARAKEET_REDUX_FILES: [&str; 4] =
    ["encoder.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt"];
pub const GIGAAM_ID: &str = "gigaam-ml-2";
pub const GIGAAM_FILES: [&str; 4] = ["encoder.int8.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt"];

fn parakeet_files(id: &str) -> Option<&'static [&'static str; 4]> {
    match id {
        PARAKEET_ID | PARAKEET_ULTRA_ID | PARAKEET_PSY2_ID | "ribbon-1" | "nemotron-35" => {
            Some(&PARAKEET_FILES)
        }
        PARAKEET_REDUX_ID => Some(&PARAKEET_REDUX_FILES),
        GIGAAM_ID => Some(&GIGAAM_FILES),
        _ => None,
    }
}

/// Local sherpa-onnx models pick the spoken language themselves and take no language hint.
pub fn automatic_language(id: &str) -> bool {
    parakeet_files(id).is_some()
}
// Mixed devices are intentional. The optional CUDA runtime can predate GigaAM,
// and Ribbon spends more time setting up CUDA than decoding a short phrase.
fn prefer_cpu(s: &Settings) -> bool {
    use crate::settings::Device;
    s.device == Device::Cpu
        || (s.device == Device::Auto && matches!(s.local_model.as_str(), "ribbon-1" | GIGAAM_ID))
}

pub const WHISPER_FILE: &str = "model.bin";
type EngineResult<T> = Result<T, &'static str>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Gpu {
    pub backend: GpuBackend,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    #[default]
    Cpu,
    Vulkan,
    Cuda,
    #[cfg(target_os = "macos")]
    Metal,
}

#[derive(Default)]
pub struct Transcript {
    pub text: String,
    /// Geometric mean of the recognizer's own token probabilities, from 0 to 1. None when the
    /// engine reports none, such as a cloud model or an older worker.
    pub confidence: Option<f32>,
    pub cpu_fallback: bool,
}

/// None for no tokens: silence says nothing about how sure the model is.
pub(crate) fn confidence(log_probs: &[f32]) -> Option<f32> {
    (!log_probs.is_empty()).then(|| (log_probs.iter().sum::<f32>() / log_probs.len() as f32).exp())
}

pub trait Engine: Send {
    fn is_ready(&self, settings: &Settings) -> EngineResult<()>;
    fn finalize(
        &mut self,
        audio: &[f32],
        settings: &Settings,
        cancelled: Arc<AtomicBool>,
    ) -> EngineResult<Transcript> {
        self.finalize_with_progress(audio, settings, cancelled, &mut |_| {})
    }
    fn finalize_with_progress(
        &mut self,
        audio: &[f32],
        settings: &Settings,
        cancelled: Arc<AtomicBool>,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<Transcript>;
}

/// Share the startup probe, never the active model or its lock.
#[cfg(all(windows, feature = "desktop"))]
pub(crate) struct WorkerSetup {
    root: PathBuf,
    executable: PathBuf,
    adapter: Option<(i32, String)>,
}

#[cfg(all(windows, feature = "desktop"))]
impl WorkerSetup {
    pub(crate) fn new(root: PathBuf, executable: PathBuf) -> Self {
        let adapter = worker::probe(&executable);
        Self { root, executable, adapter }
    }

    pub(crate) fn open(&self) -> EngineBank {
        let mut bank = EngineBank::new(self.root.clone());
        bank.configure_workers(self.executable.clone(), self.adapter.clone());
        bank
    }
}

pub struct EngineBank {
    local: Mutex<local::Local>,
    base_gpu: Gpu,
    pub cloud: Cloud,
}

impl EngineBank {
    // A caption session must be able to release its input even during long dictation.
    // Tolerate short maintenance locks, then surface contention instead of queuing audio.
    #[cfg(feature = "desktop")]
    pub(crate) fn caption_engine(
        &self,
        cancelled: &AtomicBool,
    ) -> EngineResult<std::sync::MutexGuard<'_, local::Local>> {
        for _ in 0..16 {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            match self.local.try_lock() {
                Ok(engine) => return Ok(engine),
                Err(std::sync::TryLockError::Poisoned(_)) => return Err("recognition_failed"),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(16));
                }
            }
        }
        Err("recognition_busy")
    }

    pub fn new(settings_dir: PathBuf) -> Self {
        let local = local::Local::new(settings_dir.join("models"));
        let base_gpu = local.gpu(&Settings::default());
        Self {
            local: Mutex::new(local),
            base_gpu,
            cloud: Cloud::new(settings_dir),
        }
    }

    pub fn finalize(&self, audio: &[f32], settings: &Settings) -> EngineResult<Transcript> {
        self.finalize_cancellable(audio, settings, Arc::new(AtomicBool::new(false)))
    }

    pub fn finalize_cancellable(
        &self,
        audio: &[f32],
        settings: &Settings,
        cancelled: Arc<AtomicBool>,
    ) -> EngineResult<Transcript> {
        self.finalize_with_progress(audio, settings, cancelled, &mut |_| {})
    }

    pub(crate) fn finalize_with_progress(
        &self,
        audio: &[f32],
        settings: &Settings,
        cancelled: Arc<AtomicBool>,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<Transcript> {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        match settings.engine {
            EngineId::Local => {
                let mut local = match self.local.try_lock() {
                    Ok(local) => local,
                    Err(_) => {
                        loading(true);
                        let result = self.local.lock();
                        loading(false);
                        result.map_err(|_| "recognition_failed")?
                    }
                };
                local.finalize_with_progress(audio, settings, cancelled, loading)
            }
            EngineId::Openrouter => self
                .cloud
                .finalize(audio, settings, &cancelled)
                .map(|text| Transcript { text, ..Default::default() }),
        }
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn prepare_local(&self, settings: &Settings, cancelled: Arc<AtomicBool>) {
        if settings.engine == EngineId::Local {
            if let Ok(mut local) = self.local.try_lock() {
                local.prepare(settings, cancelled);
            }
        }
    }

    pub fn cloud_ready(&self) -> EngineResult<()> {
        secrets::get(Provider::Openrouter)?
            .map(|_| ())
            .ok_or("key_missing")
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub fn isolate_gpu(&mut self, executable: PathBuf) {
        let adapter = worker::probe(&executable);
        self.configure_workers(executable, adapter);
    }

    #[cfg(all(windows, feature = "desktop"))]
    fn configure_workers(&mut self, executable: PathBuf, adapter: Option<(i32, String)>) {
        let local = self.local.get_mut().expect("local engine lock");
        local.isolate_gpu(executable, adapter);
        self.base_gpu = local.gpu(&Settings::default());
    }

    pub fn adapter(&self) -> Option<String> {
        self.base_gpu.name.clone()
    }
    pub fn gpu(&self, settings: &Settings) -> Gpu {
        if prefer_cpu(settings) {
            return Gpu::default();
        }
        self.local
            .try_lock()
            .map_or_else(|_| self.base_gpu.clone(), |local| local.gpu(settings))
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn timing_context(&self, settings: &Settings) -> Option<(GpuBackend, bool)> {
        if settings.engine == EngineId::Openrouter {
            return Some((GpuBackend::Cpu, false));
        }
        let local = self.local.try_lock().ok()?;
        Some((local.gpu(settings).backend, !local.has_model(settings)))
    }

    pub fn tick(&self, settings: &Settings) {
        if let Ok(mut local) = self.local.try_lock() {
            local.reap_idle(settings.model_idle_timeout());
        }
    }
}

fn selected_language(settings: &Settings) -> Option<&str> {
    (settings.language != "auto").then_some(settings.language.as_str())
}
