use crate::{
    engines::GpuBackend,
    settings::write_json,
    settings::{Engine, Settings},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::{Path, PathBuf},
};

const WINDOW: usize = 20;
const PASTE_MS: f64 = 120.0;
// A one-time allowance until this device has measured a model load.
const FIRST_LOAD_MS: f64 = 2000.0;

#[derive(Serialize, Deserialize)]
struct Sample {
    audio_ms: u64,
    processing_ms: u64,
    cleanup_ms: Option<u64>,
    #[serde(default)]
    loaded_at_start: Option<bool>,
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    Some((values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0)
}

// Fixed latency must not be multiplied by the length of the next recording.
// Use the median pairwise slope only when durations vary enough to measure it.
fn cloud_time(samples: &[&Sample], audio: f64) -> f64 {
    let mut slopes = Vec::new();
    for (i, a) in samples.iter().enumerate() {
        for b in &samples[..i] {
            let delta = a.audio_ms as f64 - b.audio_ms as f64;
            if delta.abs() >= 3000.0 {
                slopes.push((a.processing_ms as f64 - b.processing_ms as f64) / delta);
            }
        }
    }
    let rate = if slopes.len() >= 5 {
        median(slopes).filter(|v| *v > 0.0).unwrap_or(0.05)
    } else {
        0.05
    };
    let latency = median(
        samples
            .iter()
            .map(|s| s.processing_ms as f64 - rate * s.audio_ms as f64)
            .collect(),
    )
    .unwrap_or(800.0);
    latency.max(0.0) + rate * audio
}

fn local_time(samples: &[&Sample], audio: f64, needs_load: bool, default_rate: f64) -> f64 {
    let ratio = |s: &Sample| s.processing_ms as f64 / s.audio_ms as f64;
    let warm: Vec<_> = samples
        .iter()
        .filter(|s| s.loaded_at_start == Some(true))
        .map(|s| ratio(s))
        .collect();
    // Legacy records mix model loading and recognition. Use the lower
    // quartile as a baseline to identify large one-off startup costs.
    let mut legacy: Vec<_> = samples
        .iter()
        .filter(|s| s.loaded_at_start.is_none())
        .map(|s| ratio(s))
        .collect();
    legacy.sort_by(f64::total_cmp);
    let baseline = median(warm.clone())
        .or_else(|| {
            legacy
                .get(legacy.len().saturating_sub(1) / 4)
                .copied()
                .map(|rate| rate.min(default_rate))
        })
        .unwrap_or(default_rate);
    let mut loads = Vec::new();
    let use_legacy = warm.len() < 3;
    let mut rates = warm;
    for s in samples {
        let extra = s.processing_ms as f64 - baseline * s.audio_ms as f64;
        match s.loaded_at_start {
            Some(false) => loads.push(extra.max(0.0)),
            None if extra > 1000.0 && ratio(s) > baseline * 2.0 => loads.push(extra),
            None if use_legacy => rates.push(ratio(s)),
            _ => (),
        }
    }
    let rate = median(rates).unwrap_or(default_rate);
    let startup = if needs_load {
        median(loads).unwrap_or(FIRST_LOAD_MS)
    } else {
        0.0
    };
    rate * audio + startup
}

pub struct Estimates {
    path: PathBuf,
    samples: BTreeMap<String, VecDeque<Sample>>,
}

impl Estimates {
    pub fn open(root: &Path) -> Self {
        let path = root.join("transcription-times.json");
        let samples = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { path, samples }
    }

    pub fn estimate(
        &self,
        settings: &Settings,
        gpu: GpuBackend,
        audio_ms: u64,
        needs_load: bool,
    ) -> Option<u64> {
        if audio_ms == 0 {
            return None;
        }
        let samples: Vec<_> = self
            .samples
            .get(&key(settings, gpu))
            .into_iter()
            .flatten()
            .rev()
            .filter(|s| s.audio_ms > 0 && s.processing_ms > 0)
            .take(WINDOW)
            .collect();
        let audio = audio_ms as f64;
        let processing = match settings.engine {
            Engine::Openrouter => cloud_time(&samples, audio),
            Engine::Local => {
                let default_rate = if gpu != GpuBackend::Cpu {
                    0.08
                } else if settings.local_model.starts_with("parakeet-")
                    || matches!(settings.local_model.as_str(), "ribbon-1" | "nemotron-35")
                {
                    0.06
                } else {
                    0.6
                };
                local_time(&samples, audio, needs_load, default_rate)
            }
        };
        let cleanup = if settings.ai_cleanup.enabled {
            median(
                samples
                    .iter()
                    .filter_map(|s| s.cleanup_ms.map(|ms| ms as f64))
                    .collect(),
            )
            .unwrap_or_default()
        } else {
            0.0
        };
        Some((processing + cleanup + PASTE_MS).round() as u64)
    }

    pub fn record(
        &mut self,
        settings: &Settings,
        gpu: GpuBackend,
        audio_ms: u64,
        processing_ms: u64,
        cleanup_ms: Option<u64>,
        needs_load: bool,
    ) {
        if audio_ms == 0 {
            return;
        }
        let samples = self.samples.entry(key(settings, gpu)).or_default();
        samples.push_back(Sample {
            audio_ms,
            processing_ms,
            cleanup_ms,
            loaded_at_start: Some(!needs_load),
        });
        while samples.len() > WINDOW {
            // Preserve a measured startup across long runs with the model in memory.
            let keep_startup = samples[0].loaded_at_start == Some(false)
                && !samples
                    .iter()
                    .skip(1)
                    .any(|s| s.loaded_at_start == Some(false));
            samples.remove(usize::from(keep_startup));
        }
        let _ = write_json(&self.path, &self.samples);
    }
}

fn key(settings: &Settings, gpu: GpuBackend) -> String {
    let (engine, model) = match settings.engine {
        Engine::Local => ("local", &settings.local_model),
        Engine::Openrouter => ("openrouter", &settings.cloud_model),
    };
    let device = if settings.engine == Engine::Local && gpu != GpuBackend::Cpu {
        ":vulkan"
    } else {
        ""
    };
    format!("{engine}:{model}{device}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_first_run_defaults_and_limits_the_persisted_window() {
        let dir = tempfile::tempdir().unwrap();
        let mut estimate = Estimates::open(dir.path());
        let settings = Settings::default();
        assert_eq!(
            estimate.estimate(&settings, GpuBackend::Vulkan, 1000, false),
            Some(200)
        );
        assert_eq!(
            estimate.estimate(&settings, GpuBackend::Cpu, 1000, false),
            Some(720)
        );
        let cloud = Settings {
            engine: Engine::Openrouter,
            ..settings.clone()
        };
        assert_eq!(
            estimate.estimate(&cloud, GpuBackend::Cpu, 1000, false),
            Some(970)
        );
        estimate.record(&settings, GpuBackend::Vulkan, 1000, 900, None, false);
        for _ in 0..20 {
            estimate.record(&settings, GpuBackend::Vulkan, 1000, 200, None, false);
        }
        let estimate = Estimates::open(dir.path());
        assert_eq!(
            estimate.estimate(&settings, GpuBackend::Vulkan, 2000, false),
            Some(520)
        );
    }

    #[test]
    fn legacy_startup_cost_is_not_multiplied_by_duration() {
        let samples: Vec<_> = [
            (4000, 2700),
            (7000, 350),
            (5000, 250),
            (3500, 180),
            (12000, 2800),
            (6000, 2400),
            (3300, 180),
            (7500, 4500),
        ]
        .into_iter()
        .map(|(audio_ms, processing_ms)| Sample {
            audio_ms,
            processing_ms,
            cleanup_ms: None,
            loaded_at_start: None,
        })
        .collect();
        let refs = samples.iter().collect::<Vec<_>>();
        let warm = local_time(&refs, 42000.0, false, 0.06);
        assert!((2000.0..3000.0).contains(&warm));
        assert!((4000.0..5500.0).contains(&local_time(&refs, 42000.0, true, 0.06)));
    }
    #[test]
    fn loaded_state_and_cleanup_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut estimates = Estimates::open(dir.path());
        let mut s = Settings::default();
        s.ai_cleanup.enabled = true;
        estimates.record(&s, GpuBackend::Cpu, 4000, 2200, Some(300), true);
        for _ in 0..WINDOW + 2 {
            estimates.record(&s, GpuBackend::Cpu, 4000, 200, Some(300), false);
        }
        let estimates = Estimates::open(dir.path());
        assert_eq!(
            estimates.estimate(&s, GpuBackend::Cpu, 40000, false),
            Some(2420)
        );
        assert_eq!(
            estimates.estimate(&s, GpuBackend::Cpu, 40000, true),
            Some(4420)
        );
    }
    #[test]
    fn sparse_history_does_not_scale_a_single_model_load() {
        let sample = Sample {
            audio_ms: 4000,
            processing_ms: 2700,
            cleanup_ms: None,
            loaded_at_start: None,
        };
        assert_eq!(local_time(&[&sample], 42000.0, false, 0.06), 2520.0);
        assert!(local_time(&[], 42000.0, true, 0.06) > local_time(&[], 42000.0, false, 0.06));
    }
    #[test]
    fn cloud_latency_is_paid_once_even_after_a_slow_request() {
        let samples: Vec<_> = [2000, 6000, 10000, 14000, 18000, 22000]
            .into_iter()
            .map(|audio_ms| Sample {
                audio_ms,
                processing_ms: if audio_ms == 6000 {
                    18000
                } else {
                    1000 + audio_ms / 25
                },
                cleanup_ms: None,
                loaded_at_start: None,
            })
            .collect();
        assert_eq!(
            cloud_time(&samples.iter().collect::<Vec<_>>(), 60000.0),
            3400.0
        );
    }
}
