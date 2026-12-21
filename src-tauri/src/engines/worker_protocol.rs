use super::local::Local;
use crate::{
    audio::MAX_RECORDING_SAMPLES,
    settings::{Device, Settings},
};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};

pub const LOCAL_WORKER_ARGUMENT: &str = "--local-worker";

#[derive(Serialize, Deserialize)]
pub(super) struct Request {
    pub(super) model: String,
    pub(super) language: String,
    pub(super) dictionary: Vec<String>,
    pub(super) samples: usize,
    #[serde(default)]
    pub(super) progress: bool,
    #[serde(default)]
    pub(super) caption_session: bool,
    #[serde(default)]
    pub(super) translate_audio: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) loading: Option<bool>,
    pub(super) text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) confidence: Option<f32>,
    pub(super) error: Option<String>,
}

pub fn run_local_worker(models: std::path::PathBuf, gpu: Option<i32>) -> io::Result<()> {
    let mut local = Local::new(models);
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let mut header = String::new();
    while input.read_line(&mut header)? != 0 {
        let request: Request = serde_json::from_str(&header)?;
        header.clear();
        if request.samples > MAX_RECORDING_SAMPLES {
            return Err(io::Error::other("Audio exceeds worker limit"));
        }
        let audio = read_audio(&mut input, request.samples)?;
        let settings = Settings {
            local_model: request.model,
            caption_session: request.caption_session,
            translate_audio: request.translate_audio,
            language: request.language,
            dictionary: request.dictionary,
            // The parent stops this process when the model has been idle too long; the worker
            // itself must never drop the model on its own clock.
            model_idle_minutes: 0,
            device: if gpu.is_some() {
                Device::Gpu
            } else {
                Device::Cpu
            },
            ..Settings::default()
        };
        let reply = match local.transcribe_in_worker(gpu, &audio, &settings, &mut |loading| {
            if request.progress {
                let signal = Reply {
                    loading: Some(loading),
                    text: None,
                    confidence: None,
                    error: None,
                };
                if serde_json::to_writer(&mut output, &signal).is_ok() {
                    let _ = output.write_all(b"\n").and_then(|_| output.flush());
                }
            }
        }) {
            Ok(heard) => Reply {
                loading: None,
                text: Some(heard.text),
                confidence: heard.confidence,
                error: None,
            },
            Err(error) => Reply {
                loading: None,
                text: None,
                confidence: None,
                error: Some(error.into()),
            },
        };
        serde_json::to_writer(&mut output, &reply)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
    Ok(())
}

fn read_audio(input: &mut impl Read, samples: usize) -> io::Result<Vec<f32>> {
    let mut audio = Vec::with_capacity(samples);
    let mut buffer = [0u8; 32768];
    while audio.len() < samples {
        let n = (samples - audio.len()).min(buffer.len() / 4) * 4;
        input.read_exact(&mut buffer[..n])?;
        audio.extend(
            buffer[..n]
                .chunks_exact(4)
                .map(|v| f32::from_le_bytes(v.try_into().unwrap())),
        );
    }
    Ok(audio)
}

#[test]
fn audio_blocks_preserve_samples_and_frame_boundaries() {
    let samples: Vec<_> = (0..8193).map(|v| v as f32).collect();
    let data: Vec<_> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    let mut input = data.as_slice();
    assert_eq!(read_audio(&mut input, 8193).unwrap(), samples);
    assert!(read_audio(&mut input, 1).is_err());
}
