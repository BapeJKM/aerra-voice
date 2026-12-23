use crate::settings::{Gain, GainMode};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample,
};
use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub const SAMPLE_RATE: u32 = 16_000;
/// Keep transient CPU and network delays bounded without splicing over missing sound.
#[cfg(feature = "desktop")]
pub(crate) const CAPTION_QUEUE_LIMIT: usize = 12 * SAMPLE_RATE as usize;
pub(crate) const MAX_RECORDING_SAMPLES: usize = 2 * 60 * 60 * SAMPLE_RATE as usize;
const METER_SAMPLES: usize = SAMPLE_RATE as usize / 40;
pub const TAIL: Duration = Duration::from_millis(200);
type Reply<T> = mpsc::SyncSender<Result<T, &'static str>>;

#[derive(Clone, Debug, Serialize)]
pub struct Microphone {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

// WASAPI puts the Windows endpoint FriendlyName in extended metadata when
// the short device description (often just "Microphone") differs from it.
#[cfg(windows)]
fn microphone_name(description: &cpal::DeviceDescription) -> String {
    if let Some(full) = description
        .extended()
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
    {
        return full.to_owned();
    }
    let short = description.name().trim();
    if let Some(driver) = description
        .driver()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if short.is_empty() {
            return driver.to_owned();
        }
        if !short.to_lowercase().contains(&driver.to_lowercase()) {
            return format!("{short} ({driver})");
        }
    }
    short.to_owned()
}

#[cfg(not(windows))]
fn microphone_name(description: &cpal::DeviceDescription) -> String {
    description.name().to_owned()
}

pub fn microphones() -> Result<Vec<Microphone>, &'static str> {
    let host = cpal::default_host();
    let default = host
        .default_input_device()
        .and_then(|device| device.id().ok());
    Ok(host
        .input_devices()
        .map_err(|_| "no_microphone")?
        .filter_map(|device| {
            let id = device.id().ok()?;
            Some(Microphone {
                is_default: Some(&id) == default.as_ref(),
                id: id.to_string(),
                name: microphone_name(&device.description().ok()?),
            })
        })
        .collect())
}

#[derive(Default)]
struct Capture {
    preroll: VecDeque<f32>,
    preroll_samples: usize,
    recording: Option<Vec<f32>>,
    fallback: bool,
    meter: f32,
    meter_squared: f32,
    meter_samples: usize,
    meter_gain_db: f32,
    testing: bool,
    /// When sound last arrived, or when the stream was opened.
    last_data: Option<Instant>,
}

/// An open microphone delivers every 10 to 20 ms, silence too. Nothing for this long: the stream is dead.
const STREAM_SILENT: Duration = Duration::from_millis(500);

impl Capture {
    fn push(&mut self, data: impl AsRef<[f32]>) {
        self.push_limited(data, MAX_RECORDING_SAMPLES);
    }

    fn push_limited(&mut self, data: impl AsRef<[f32]>, limit: usize) {
        let mut data = data.as_ref();
        self.last_data = Some(Instant::now());
        if let Some(recording) = &self.recording {
            data = &data[..data.len().min(limit.saturating_sub(recording.len()))];
        }
        // Idle pre-roll only needs the rolling audio, never the level meter.
        if self.recording.is_none() && !self.testing {
            self.buffer_preroll(data);
            return;
        }
        for sample in data {
            self.meter_squared += sample * sample;
            self.meter_samples += 1;
            if self.meter_samples == METER_SAMPLES {
                self.meter = perceptual_level(
                    self.meter_squared / METER_SAMPLES as f32,
                    self.meter_gain_db,
                );
                self.meter_samples = 0;
                self.meter_squared = 0.0;
            }
        }
        if let Some(recording) = &mut self.recording {
            recording.extend_from_slice(data);
        } else {
            self.buffer_preroll(data);
        }
    }

    fn buffer_preroll(&mut self, data: &[f32]) {
        if self.preroll_samples > 0 {
            self.preroll.extend(data);
            let overflow = self.preroll.len().saturating_sub(self.preroll_samples);
            self.preroll.drain(..overflow);
        }
    }

    fn begin(&mut self) {
        self.clear_meter();
        self.recording = Some(self.preroll.drain(..).collect());
    }

    fn stop(&mut self) -> Vec<f32> {
        self.clear_meter();
        self.recording.take().unwrap_or_default()
    }

    /// Windows can stop a stream without an error, for example after sleep. The recording would stay empty.
    fn stalled(&self) -> bool {
        self.last_data.is_some_and(|at| at.elapsed() >= STREAM_SILENT)
    }

    fn clear_meter(&mut self) {
        self.meter = 0.0;
        self.meter_squared = 0.0;
        self.meter_samples = 0;
    }
}

enum Request {
    Configure(Option<String>, u32, f32),
    Begin(Reply<()>),
    Stop(Reply<Vec<f32>>),
    Test(bool, Reply<()>),
    StreamStopped,
}

pub struct Audio {
    tx: Arc<mpsc::Sender<Request>>,
    capture: Arc<Mutex<Capture>>,
}

impl Audio {
    pub fn spawn(notify: impl Fn(&'static str) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        let capture = Arc::new(Mutex::new(Capture::default()));
        let shared = Arc::clone(&capture);
        let tx = Arc::new(tx);
        let wake = Arc::downgrade(&tx);
        thread::spawn(move || capture_thread(rx, shared, notify, wake));
        Self { tx, capture }
    }

    pub fn configure(&self, device: Option<String>, preroll_ms: u32, gain: &Gain) {
        let meter_gain_db = if gain.mode == GainMode::Manual {
            gain.manual_db
        } else {
            0.0
        };
        let _ = self
            .tx
            .send(Request::Configure(device, preroll_ms, meter_gain_db));
    }

    pub fn begin(&self) -> Result<(), &'static str> {
        self.request(Request::Begin)
    }

    pub fn stop(&self) -> Result<Vec<f32>, &'static str> {
        self.request(Request::Stop)
    }

    #[cfg(feature = "desktop")]
    pub fn recording_chunk(&self, offset: usize, limit: usize) -> Vec<f32> {
        let capture = self.capture.lock().expect("capture lock");
        capture
            .recording
            .as_ref()
            .and_then(|samples| samples.get(offset..samples.len().min(offset + limit)))
            .unwrap_or_default()
            .to_vec()
    }

    pub fn mic_test(&self, on: bool) -> Result<(), &'static str> {
        self.request(|reply| Request::Test(on, reply))
    }

    pub fn at_limit(&self) -> bool {
        self.capture
            .lock()
            .expect("capture lock")
            .recording
            .as_ref()
            .is_some_and(|r| r.len() >= MAX_RECORDING_SAMPLES)
    }

    pub fn level(&self) -> Option<(f32, bool)> {
        let capture = self.capture.lock().ok()?;
        (capture.testing || capture.recording.is_some())
            .then_some((capture.meter, capture.fallback))
    }

    fn request<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T, &'static str> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx.send(request(tx)).map_err(|_| "no_microphone")?;
        rx.recv().map_err(|_| "no_microphone")?
    }
}

// A separate bounded queue, never the dictation recording or its current default device.
#[cfg(feature = "desktop")]
pub(crate) struct CaptionInput {
    stream: Input,
    capture: Arc<Mutex<Capture>>,
}

#[cfg(feature = "desktop")]
impl CaptionInput {
    const LIMIT: usize = CAPTION_QUEUE_LIMIT;

    pub(crate) fn open(id: &str) -> Result<Self, &'static str> {
        // Dictation also accepts legacy names. A caption source must match an exact input ID.
        if id.parse::<cpal::DeviceId>().is_err() || !microphones()?.iter().any(|m| m.id == id) {
            return Err("no_microphone");
        }
        let capture = Arc::new(Mutex::new(Capture {
            preroll_samples: Self::LIMIT + 1,
            ..Default::default()
        }));
        let stream = open_input(Some(id), &capture, Default::default())?;
        Ok(Self { stream, capture })
    }

    pub(crate) fn check(&self) -> Result<(), &'static str> {
        let data = self.capture.lock().map_err(|_| "no_microphone")?;
        Self::validate(&data, self.stream.stopped())
    }

    pub(crate) fn read(&self) -> Result<Vec<f32>, &'static str> {
        let mut data = self.capture.lock().map_err(|_| "no_microphone")?;
        Self::drain(&mut data, self.stream.stopped())
    }

    // Sample the disconnect flag after acquiring the queue, including before publishing.
    fn validate(data: &Capture, stopped: bool) -> Result<(), &'static str> {
        if stopped {
            return Err("no_microphone");
        }
        // The extra sample is a sentinel. Never stitch audio across a dropped interval.
        if data.preroll.len() > Self::LIMIT {
            return Err("caption_overrun");
        }
        Ok(())
    }

    fn drain(data: &mut Capture, stopped: bool) -> Result<Vec<f32>, &'static str> {
        Self::validate(data, stopped)?;
        Ok(data.preroll.drain(..).collect())
    }
}

#[cfg(all(test, feature = "desktop"))]
#[test]
fn disconnected_caption_microphone_never_emits_buffered_audio() {
    let mut capture = Capture::default();
    capture.preroll.push_back(0.5);
    assert_eq!(CaptionInput::drain(&mut capture, true), Err("no_microphone"));
    assert_eq!(CaptionInput::drain(&mut capture, false).unwrap(), [0.5]);
    // The device disappears while that chunk is being recognized.
    assert_eq!(CaptionInput::validate(&capture, true), Err("no_microphone"));
    let mut next = Capture::default();
    assert!(CaptionInput::drain(&mut next, false).unwrap().is_empty());
}

#[cfg(all(test, windows, feature = "desktop"))]
#[test]
#[ignore = "opens the default microphone twice briefly, without recognition or storage"]
fn caption_input_can_release_and_reopen_the_selected_endpoint() {
    let mic = microphones()
        .unwrap()
        .into_iter()
        .find(|m| m.is_default)
        .unwrap();
    for _ in 0..2 {
        let input = CaptionInput::open(&mic.id).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!input.read().unwrap().is_empty());
        drop(input);
    }
}

#[cfg(all(test, feature = "desktop"))]
#[test]
fn caption_input_is_bounded_and_never_uses_an_empty_device() {
    assert!(matches!(CaptionInput::open(""), Err("no_microphone")));
    let mut data = Capture {
        preroll_samples: CaptionInput::LIMIT + 1,
        ..Default::default()
    };
    data.push(vec![0.1, 0.2]);
    assert_eq!(CaptionInput::drain(&mut data, false).unwrap(), [0.1, 0.2]);
    assert!(CaptionInput::drain(&mut data, false).unwrap().is_empty());
    data.push(vec![0.0; CaptionInput::LIMIT * 2]);
    assert_eq!(data.preroll.len(), CaptionInput::LIMIT + 1);
    assert_eq!(CaptionInput::drain(&mut data, false), Err("caption_overrun"));
    assert!(data.recording.is_none());
}

struct Input {
    _stream: cpal::Stream,
    stopped: Arc<AtomicBool>,
}

impl Input {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

// Keep a working fallback alive until the preferred stream actually opens.
fn ensure_input<T>(
    stream: &mut Option<T>,
    capture: &Mutex<Capture>,
    device: Option<&str>,
    mut open: impl FnMut(Option<&str>) -> Result<T, &'static str>,
) -> Result<(), &'static str> {
    let retry = {
        let state = capture.lock().expect("capture lock");
        state.fallback && state.recording.is_none() && device.is_some()
    };
    if stream.is_some() && !retry {
        return Ok(());
    }
    let (next, fallback) = match open(device) {
        Ok(input) => (input, false),
        Err(_) if stream.is_some() => return Ok(()),
        Err(_) if device.is_some() => (open(None)?, true),
        Err(error) => return Err(error),
    };
    // Never hold the callback lock while dropping a stream.
    *stream = Some(next);
    let mut state = capture.lock().expect("capture lock");
    state.preroll.clear();
    state.clear_meter();
    state.fallback = fallback;
    state.last_data = Some(Instant::now());
    Ok(())
}

// Only throttle repeated device failures. Control requests bypass the retry delay.
fn next_request(rx: &mpsc::Receiver<Request>, retry_at: Instant) -> Option<Request> {
    let mut request = rx.recv().ok()?;
    while matches!(request, Request::StreamStopped) {
        let delay = retry_at.saturating_duration_since(Instant::now());
        if delay.is_zero() {
            break;
        }
        match rx.recv_timeout(delay) {
            Ok(next) => request = next,
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
    Some(request)
}

fn capture_thread(
    rx: mpsc::Receiver<Request>,
    capture: Arc<Mutex<Capture>>,
    notify: impl Fn(&'static str),
    wake: std::sync::Weak<mpsc::Sender<Request>>,
) {
    let open = |device: Option<&str>| open_input(device, &capture, wake.clone());
    let mut device = None::<String>;
    let mut preroll = 0;
    let mut stream: Option<Input> = None;
    let mut lost_during_recording = false;
    let mut retry_at = Instant::now();
    while let Some(request) = next_request(&rx, retry_at) {
        if stream.as_ref().is_some_and(Input::stopped) {
            retry_at = Instant::now() + Duration::from_millis(100);
            stream = None;
            let mut state = capture.lock().expect("capture lock");
            state.preroll.clear();
            state.clear_meter();
            let active = state.recording.is_some() || state.testing || preroll > 0;
            drop(state);
            if active {
                if ensure_input(&mut stream, &capture, device.as_deref(), open).is_err() {
                    notify("no_microphone");
                } else if capture.lock().expect("capture lock").fallback {
                    notify("mic_fallback");
                }
            }
            if stream.is_none() && capture.lock().expect("capture lock").recording.is_some() {
                lost_during_recording = true;
            }
        }
        match request {
            // A retired stream can issue a late error. Only the current flag matters.
            Request::StreamStopped => continue,
            Request::Configure(new_device, new_preroll, meter_gain_db) => {
                let changed = device != new_device;
                device = new_device;
                preroll = new_preroll;
                let mut state = capture.lock().expect("capture lock");
                if changed || state.meter_gain_db != meter_gain_db {
                    state.clear_meter();
                    state.meter_gain_db = meter_gain_db;
                }
                state.preroll_samples = (preroll * SAMPLE_RATE / 1000) as usize;
                let excess = state.preroll.len().saturating_sub(state.preroll_samples);
                state.preroll.drain(..excess);
                let needed = preroll > 0 || state.testing || state.recording.is_some();
                if changed {
                    state.preroll.clear();
                }
                drop(state);
                if changed || !needed {
                    stream = None;
                }
                if needed && ensure_input(&mut stream, &capture, device.as_deref(), open).is_err() {
                    if capture.lock().expect("capture lock").recording.is_some() {
                        lost_during_recording = true;
                    }
                    notify("no_microphone");
                }
            }
            Request::Begin(reply) => {
                if stream.is_some() && capture.lock().expect("capture lock").stalled() {
                    stream = None;
                }
                let result = ensure_input(&mut stream, &capture, device.as_deref(), open);
                if result.is_ok() {
                    lost_during_recording = false;
                    let fallback = {
                        let mut state = capture.lock().expect("capture lock");
                        state.begin();
                        state.fallback
                    };
                    if fallback {
                        notify("mic_fallback");
                    }
                }
                let _ = reply.send(result);
            }
            Request::Stop(reply) => {
                let mut state = capture.lock().expect("capture lock");
                let audio = state.stop();
                let keep_open = preroll > 0 || state.testing;
                drop(state);
                let lost = std::mem::take(&mut lost_during_recording)
                    || stream.as_ref().is_some_and(Input::stopped);
                if !keep_open {
                    stream = None;
                }
                let result = if lost && audio.len() < MAX_RECORDING_SAMPLES {
                    Err("no_microphone")
                } else {
                    Ok(audio)
                };
                let _ = reply.send(result);
            }
            Request::Test(on, reply) => {
                let result = if on {
                    ensure_input(&mut stream, &capture, device.as_deref(), open)
                } else {
                    Ok(())
                };
                let mut state = capture.lock().expect("capture lock");
                if on && !state.testing && state.recording.is_none() {
                    state.clear_meter();
                }
                state.testing = on && result.is_ok();
                let keep_open = preroll > 0 || state.testing || state.recording.is_some();
                drop(state);
                if !keep_open {
                    stream = None;
                }
                let _ = reply.send(result);
            }
        }
    }
}

fn open_input(
    requested: Option<&str>,
    capture: &Arc<Mutex<Capture>>,
    wake: std::sync::Weak<mpsc::Sender<Request>>,
) -> Result<Input, &'static str> {
    let stopped = Arc::new(AtomicBool::new(false));
    let host = cpal::default_host();
    let device = match requested {
        None => host.default_input_device(),
        Some(id) => {
            if let Ok(id) = id.parse::<cpal::DeviceId>() {
                host.device_by_id(&id)
            } else {
                let name = id.trim().to_lowercase();
                let mut short_match = None;
                let mut related = None;
                let devices = host.input_devices().map_err(|_| "no_microphone")?;
                for device in devices {
                    let Ok(description) = device.description() else {
                        continue;
                    };
                    let label = microphone_name(&description).to_lowercase();
                    if label == name {
                        short_match = Some(device);
                        break;
                    }
                    let short = description.name().trim().to_lowercase();
                    if short_match.is_none() && short == name {
                        short_match = Some(device);
                    } else if related.is_none()
                        && !name.is_empty()
                        && [label, short].iter().any(|part| {
                            !part.is_empty() && (part.contains(&name) || name.contains(part))
                        })
                    {
                        related = Some(device);
                    }
                }
                short_match.or(related)
            }
        }
    }
    .ok_or("no_microphone")?;
    let selected = device
        .supported_input_configs()
        .ok()
        .and_then(|mut configs| {
            configs
                .find(|range| {
                    range.channels() == 1
                        && range.min_sample_rate() <= SAMPLE_RATE
                        && range.max_sample_rate() >= SAMPLE_RATE
                        && range.sample_format() == SampleFormat::F32
                })
                .map(|range| range.with_sample_rate(SAMPLE_RATE))
        })
        .or_else(|| device.default_input_config().ok())
        .ok_or("no_microphone")?;
    let config = selected.config();
    let stream = match selected.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(&device, &config, capture, &stopped, wake),
        SampleFormat::I16 => input_stream::<i16>(&device, &config, capture, &stopped, wake),
        SampleFormat::I32 => input_stream::<i32>(&device, &config, capture, &stopped, wake),
        SampleFormat::U16 => input_stream::<u16>(&device, &config, capture, &stopped, wake),
        _ => return Err("no_microphone"),
    }
    .map_err(|_| "no_microphone")?;
    stream.play().map_err(|_| "no_microphone")?;
    Ok(Input {
        _stream: stream,
        stopped,
    })
}

fn mono_sample<T: SizedSample>(frame: &[T]) -> f32
where
    f32: FromSample<T>,
{
    if frame.len() == 1 {
        return f32::from_sample(frame[0]);
    }
    frame.iter().map(|&s| f32::from_sample(s)).sum::<f32>() / frame.len() as f32
}

fn input_stream<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    capture: &Arc<Mutex<Capture>>,
    stopped: &Arc<AtomicBool>,
    wake: std::sync::Weak<mpsc::Sender<Request>>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    f32: FromSample<T>,
{
    let capture = Arc::clone(capture);
    let stopped = Arc::clone(stopped);
    let channels = config.channels as usize;
    let mut resampler = Resampler::new(config.sample_rate);
    let mut output = Vec::new();
    device.build_input_stream(
        config,
        move |samples: &[T], _| {
            let mono = samples.chunks_exact(channels).map(mono_sample);
            resampler.push_into(mono, &mut output);
            if !output.is_empty() {
                capture.lock().expect("capture lock").push(&output);
            }
        },
        move |_| {
            if !stopped.swap(true, Ordering::AcqRel) {
                if let Some(tx) = wake.upgrade() {
                    let _ = tx.send(Request::StreamStopped);
                }
            }
        },
        Some(Duration::from_secs(2)),
    )
}

pub(crate) struct Resampler {
    rate: u64,
    frame: u64,
    next_output: u64,
    previous: f32,
}

impl Resampler {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            rate: rate.into(),
            frame: 0,
            next_output: 0,
            previous: 0.0,
        }
    }

    pub(crate) fn push(&mut self, input: impl Iterator<Item = f32>) -> Vec<f32> {
        let mut output = Vec::new();
        self.push_into(input, &mut output);
        output
    }

    fn push_into(&mut self, input: impl Iterator<Item = f32>, output: &mut Vec<f32>) {
        output.clear();
        let output_rate = u64::from(SAMPLE_RATE);
        let expected = (input.size_hint().0 as u64 * output_rate).div_ceil(self.rate);
        output.reserve(expected as usize);
        for sample in input {
            let sample = if sample.is_finite() {
                sample.clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let right = self.frame * output_rate;
            let left = right.saturating_sub(output_rate);
            while self.next_output <= right {
                let fraction = (self.next_output - left) as f32 / SAMPLE_RATE as f32;
                output.push(if self.frame == 0 {
                    sample
                } else {
                    self.previous + fraction * (sample - self.previous)
                });
                self.next_output += self.rate;
            }
            self.frame += 1;
            self.previous = sample;
        }
    }
}

fn rms(data: &[f32]) -> f32 {
    if data.is_empty() {
        return 0.0;
    }
    (data.iter().map(|sample| sample * sample).sum::<f32>() / data.len() as f32).sqrt()
}

fn perceptual_level(mean_square: f32, gain_db: f32) -> f32 {
    let dbfs = (10.0 * mean_square.log10() + gain_db).min(0.0);
    ((dbfs + 60.0) / 54.0).clamp(0.0, 1.0)
}

pub fn has_speech(data: &[f32], cancelled: impl Fn() -> bool) -> bool {
    use earshot::{Detector, FRAME_SIZE};

    // At 16 kHz, four matching frames cover 64 ms and reject isolated impulses.
    const MIN_VOICE_FRAMES: usize = 4;
    let mut detector = Detector::default();
    let mut voiced = 0;
    for frame in data.chunks(FRAME_SIZE) {
        if cancelled() {
            return false;
        }
        let mut tail = [0.0; FRAME_SIZE];
        let input = if frame.len() == FRAME_SIZE {
            frame
        } else {
            tail[..frame.len()].copy_from_slice(frame);
            &tail
        };
        if detector.predict(input).is_voice() {
            voiced += 1;
            if voiced == MIN_VOICE_FRAMES {
                return true;
            }
        } else {
            voiced = 0;
        }
    }
    false
}

pub fn gain(data: &mut [f32], config: &Gain) {
    let multiplier = match config.mode {
        GainMode::Manual => 10_f32.powf(config.manual_db / 20.0),
        GainMode::Auto => {
            let recorded = rms(data);
            if !(1e-5..0.05).contains(&recorded) {
                return;
            }
            let peak = data.iter().map(|sample| sample.abs()).fold(0.0, f32::max);
            (0.05 / recorded).min(50.0).min(0.99 / peak).max(1.0)
        }
    };
    for sample in data {
        *sample = (*sample * multiplier).clamp(-1.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn windows_endpoint_names_preserve_full_names_and_disambiguate_fallbacks() {
        use cpal::DeviceDescriptionBuilder as Builder;
        let endpoint = Builder::new("Microphone")
            .driver("USB")
            .add_extended_line("My desk mic")
            .build();
        assert_eq!(microphone_name(&endpoint), "My desk mic");
        let generic = Builder::new("РњРёРєСЂРѕС„РѕРЅ").driver("G435").build();
        assert_eq!(microphone_name(&generic), "РњРёРєСЂРѕС„РѕРЅ (G435)");
        let full = Builder::new("Mic (USB)").driver("USB").build();
        assert_eq!(microphone_name(&full), "Mic (USB)");
    }

    #[test]
    #[cfg(windows)]
    #[ignore = "requires a Windows audio session"]
    fn list_windows_capture_names() {
        for mic in microphones().unwrap() {
            println!("endpoint: {}", mic.name);
        }
    }

    #[test]
    fn preferred_device_returns_between_recordings_without_mixing_preroll() {
        let state = Mutex::new(Capture::default());
        let mut stream = None;
        let unavailable = |id: Option<&str>| {
            if id.is_some() {
                Err("no_microphone")
            } else {
                Ok("default")
            }
        };
        ensure_input(&mut stream, &state, Some("A"), unavailable).unwrap();
        assert_eq!(stream, Some("default"));
        assert!(state.lock().unwrap().fallback);
        state.lock().unwrap().preroll.push_back(1.);
        ensure_input(&mut stream, &state, Some("A"), unavailable).unwrap();
        assert_eq!(state.lock().unwrap().preroll.len(), 1);
        state.lock().unwrap().begin();
        ensure_input(&mut stream, &state, Some("A"), |_| {
            panic!("active recording switched")
        })
        .unwrap();
        assert_eq!(state.lock().unwrap().stop(), vec![1.]);
        state.lock().unwrap().preroll.push_back(2.);
        ensure_input(&mut stream, &state, Some("A"), |id| {
            assert_eq!(id, Some("A"));
            Ok("A")
        })
        .unwrap();
        assert_eq!(stream, Some("A"));
        let capture = state.lock().unwrap();
        assert!(!capture.fallback);
        assert!(capture.preroll.is_empty());
    }

    #[test]
    fn a_stream_without_sound_is_noticed_before_the_next_recording() {
        let mut capture = Capture::default();
        assert!(!capture.stalled(), "nothing was opened yet");
        capture.push([0.0; 160]);
        assert!(!capture.stalled(), "silence is sound too");
        capture.last_data = Instant::now().checked_sub(STREAM_SILENT);
        assert!(capture.stalled());
    }

    #[test]
    fn mono_and_multichannel_capture_include_all_channels() {
        assert_eq!(mono_sample(&[0.75f32]), 0.75);
        assert_eq!(mono_sample(&[0f32, 0.75]), 0.375);
        assert_eq!(mono_sample(&[0.75f32, 0.75]), 0.75);
        assert_eq!(mono_sample(&[0i16, 0, 0, 16384]), 0.125);
    }

    #[test]
    fn recording_cap_keeps_exact_prefix_and_resets() {
        let mut state = Capture {
            preroll_samples: 2,
            ..Default::default()
        };
        state.push(vec![1., 2.]);
        state.begin();
        state.push_limited(vec![3., 4., 5.], 4);
        state.push_limited(vec![6.], 4);
        assert_eq!(state.stop(), vec![1., 2., 3., 4.]);
        state.begin();
        state.push_limited(vec![7., 8.], 2);
        assert_eq!(state.stop(), vec![7., 8.]);
    }

    #[test]
    fn repeated_device_errors_do_not_delay_control_requests() {
        let (tx, rx) = mpsc::channel();
        tx.send(Request::StreamStopped).unwrap();
        tx.send(Request::StreamStopped).unwrap();
        tx.send(Request::Configure(None, 0, 0.0)).unwrap();
        drop(tx);
        let retry = Instant::now() + Duration::from_secs(5);
        assert!(matches!(next_request(&rx, retry), Some(Request::Configure(..))));
        assert!(next_request(&rx, retry).is_none());
    }

    #[test]
    fn idle_preroll_preserves_samples_without_meter_work() {
        let mut input = Capture { preroll_samples: 2, ..Default::default() };
        input.push(vec![0.1; METER_SAMPLES + 1]);
        assert_eq!((input.meter, input.meter_samples), (0.0, 0));
        input.begin();
        input.push(vec![0.3; METER_SAMPLES]);
        assert!(input.meter > 0.0);
        assert_eq!(&input.stop()[..2], &[0.1, 0.1]);
    }

    #[test]
    fn level_uses_a_twenty_five_millisecond_perceptual_window() {
        let mut input = Capture { testing: true, ..Default::default() };
        input.push(vec![0.01; METER_SAMPLES - 1]);
        assert_eq!(input.meter, 0.0);
        input.push(vec![0.01]);
        assert!((input.meter - 20.0 / 54.0).abs() < 0.001);
        assert_eq!(perceptual_level(0.0, 24.0), 0.0);
        assert_eq!(perceptual_level(1.0, 0.0), 1.0);
    }

    #[test]
    fn speech_gate_rejects_empty_recordings_and_background_noise() {
        assert!(!has_speech(&[], || false));
        let length = SAMPLE_RATE as usize / 2;
        assert!(!has_speech(&vec![0.0; length], || false));

        let mut state = 42u32;
        let noise: Vec<_> = (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as f32 / u32::MAX as f32 - 0.5) * 0.008
            })
            .collect();
        assert!(!has_speech(&noise, || false));
    }

    #[test]
    fn speech_gate_rejects_recording_cues_and_a_key_click() {
        let mut samples = vec![0.0; SAMPLE_RATE as usize / 2];
        for (start, frequency) in [(2400, 750.0), (4640, 500.0)] {
            for (index, sample) in samples[start..start + 800].iter_mut().enumerate() {
                let phase = std::f32::consts::TAU * frequency * index as f32 / SAMPLE_RATE as f32;
                *sample = 0.1 * phase.sin();
            }
        }
        samples[4600] = 0.5;
        assert!(!has_speech(&samples, || false));
    }

    #[test]
    fn speech_gate_stops_scanning_after_cancellation() {
        let checks = std::cell::Cell::new(0);
        assert!(!has_speech(&[0.0; SAMPLE_RATE as usize], || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        }));
        assert_eq!(checks.get(), 3);
    }

    #[test]
    fn preroll_keeps_the_exact_suffix_and_seeds_recording() {
        let mut buffer = Capture {
            preroll_samples: 3,
            ..Capture::default()
        };
        buffer.push(vec![0.1, 0.2]);
        buffer.push(vec![0.3, 0.4]);
        buffer.begin();
        buffer.push(vec![0.5]);
        assert_eq!(buffer.stop(), [0.2, 0.3, 0.4, 0.5]);
    }

    #[test]
    fn callback_storage_is_reused_without_replaying_samples() {
        let mut r = Resampler::new(SAMPLE_RATE);
        let mut output = Vec::new();
        r.push_into([0.25, 0.5].into_iter(), &mut output);
        let buffer = output.as_ptr();
        r.push_into([0.75].into_iter(), &mut output);
        assert_eq!(output, [0.75]);
        assert_eq!(buffer, output.as_ptr());
    }

    #[test]
    fn interpolation_keeps_its_phase_across_callbacks() {
        let mut resampler = Resampler::new(8_000);
        assert_eq!(resampler.push([0.0, 0.5].into_iter()), [0.0, 0.25, 0.5]);
        assert_eq!(resampler.push([1.0].into_iter()), [0.75, 1.0]);
    }
}
