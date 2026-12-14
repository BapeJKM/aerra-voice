mod cloud;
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
pub const PARAKEET_FILES: [&str; 4] = [
    "encoder.int8.onnx",
    "decoder.int8.onnx",
    "joiner.int8.onnx",
    "tokens.txt",
];
pub const PARAKEET_REDUX_FILES: [&str; 4] =
    ["encoder.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt"];

fn parakeet_files(id: &str) -> Option<&'static [&'static str; 4]> {
    match id {
        PARAKEET_ID | PARAKEET_ULTRA_ID | "ribbon-1" | "nemotron-35" => Some(&PARAKEET_FILES),
        PARAKEET_REDUX_ID => Some(&PARAKEET_REDUX_FILES),
        _ => None,
    }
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

pub struct Transcript {
    pub text: String,
    pub cpu_fallback: bool,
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

pub struct EngineBank {
    local: Mutex<local::Local>,
    base_gpu: Gpu,
    pub cloud: Cloud,
}

impl EngineBank {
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
                .map(|text| Transcript {
                    text,
                    cpu_fallback: false,
                }),
        }
    }

    pub fn cloud_ready(&self) -> EngineResult<()> {
        secrets::get(Provider::Openrouter)?
            .map(|_| ())
            .ok_or("key_missing")
    }

    #[cfg(all(windows, feature = "desktop"))]
    pub fn isolate_gpu(&mut self, executable: PathBuf) {
        let local = self.local.get_mut().expect("local engine lock");
        local.isolate_gpu(executable);
        self.base_gpu = local.gpu(&Settings::default());
    }

    pub fn adapter(&self) -> Option<String> {
        self.base_gpu.name.clone()
    }
    pub fn gpu(&self, settings: &Settings) -> Gpu {
        if settings.device == crate::settings::Device::Cpu {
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
