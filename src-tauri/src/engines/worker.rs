use super::{
    worker_protocol::{Reply, Request, LOCAL_WORKER_ARGUMENT},
    EngineResult,
};
use crate::{
    audio::{MAX_RECORDING_SAMPLES, SAMPLE_RATE},
    settings::Settings,
};

use std::{
    io::{self, BufRead, BufReader, BufWriter, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    },
    Threading::CREATE_NO_WINDOW,
};

#[cfg(feature = "desktop")]
pub const GPU_PROBE_ARGUMENT: &str = "--local-gpu-probe";
const WORKER_ERROR: &str = "recognition_failed";

#[cfg(feature = "desktop")]
pub fn run_gpu_probe() -> io::Result<()> {
    whisper_rs::install_logging_hooks();
    #[cfg(feature = "vulkan")]
    let adapter = super::local::preferred_vulkan();
    #[cfg(not(feature = "vulkan"))]
    let adapter: Option<(i32, String)> = None;
    serde_json::to_writer(io::stdout().lock(), &adapter)?;
    Ok(())
}

#[cfg(feature = "desktop")]
pub(super) fn probe(executable: &std::path::Path) -> Option<(i32, String)> {
    let mut child = Command::new(executable)
        .arg(GPU_PROBE_ARGUMENT)
        .env_remove(crate::settings::Provider::Openrouter.env_var())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let Some(_job) = job_for(&child) else {
        let _ = child.kill();
        return None;
    };
    let output = child.stdout.take().expect("piped stdout");
    let (send, receive) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let adapter: Option<(i32, String)> = serde_json::from_reader(output).unwrap_or_default();
        let _ = send.send(adapter);
    });
    receive.recv_timeout(Duration::from_secs(8)).ok().flatten()
}

pub(crate) fn job_for(child: &Child) -> Option<OwnedHandle> {
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return None;
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        (configured != 0 && AssignProcessToJobObject(raw, child.as_raw_handle()) != 0)
            .then_some(job)
    }
}

pub struct LocalWorker {
    executable: PathBuf,
    models: PathBuf,
    process: Option<WorkerProcess>,
}

struct WorkerProcess {
    _job: OwnedHandle,
    requests: mpsc::Sender<(Request, mpsc::Receiver<Vec<f32>>)>,
    replies: mpsc::Receiver<EngineResult<Reply>>,
    gpu: Option<i32>,
    loaded_model: Option<String>,
    last_used: Instant,
}

impl LocalWorker {
    pub fn new(executable: PathBuf, models: PathBuf) -> Self {
        Self {
            executable,
            models,
            process: None,
        }
    }

    pub fn stop(&mut self) {
        self.process = None;
    }

    pub fn has_model(&self, model: &str, timeout: Duration) -> bool {
        self.process.as_ref().is_some_and(|p| {
            p.loaded_model.as_deref() == Some(model) && p.last_used.elapsed() < timeout
        })
    }

    pub fn reap_idle(&mut self, timeout: Duration) {
        if self
            .process
            .as_ref()
            .is_some_and(|worker| worker.last_used.elapsed() >= timeout)
        {
            self.stop();
        }
    }

    fn spawn(&self, gpu: Option<i32>) -> EngineResult<WorkerProcess> {
        let mut command = Command::new(&self.executable);
        command.arg(LOCAL_WORKER_ARGUMENT).arg(&self.models);
        if let Some(gpu) = gpu {
            command.arg(gpu.to_string());
        }
        let mut child = command
            .env_remove(crate::settings::Provider::Openrouter.env_var())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|_| WORKER_ERROR)?;
        let Some(job) = job_for(&child) else {
            let _ = child.kill();
            return Err(WORKER_ERROR);
        };
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let (requests, receive) = mpsc::channel();
        let (send, replies) = mpsc::channel();
        let write_status = send.clone();
        thread::spawn(move || {
            let mut input = BufWriter::new(input);
            for (request, audio) in receive {
                if write_request(&mut input, request, audio).is_err() {
                    let _ = write_status.send(Err(WORKER_ERROR));
                    break;
                }
            }
        });
        thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(reply) = serde_json::from_str::<Reply>(&line) else {
                    continue;
                };
                if send.send(Ok(reply)).is_err() {
                    return;
                }
            }
            let _ = send.send(Err(WORKER_ERROR));
        });
        Ok(WorkerProcess {
            _job: job,
            requests,
            replies,
            gpu,
            loaded_model: None,
            last_used: Instant::now(),
        })
    }

    pub fn transcribe(
        &mut self,
        gpu: Option<i32>,
        audio: &[f32],
        settings: &Settings,
        cancelled: &AtomicBool,
        loading: &mut dyn FnMut(bool),
    ) -> EngineResult<super::Transcript> {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if audio.len() > MAX_RECORDING_SAMPLES {
            return Err(WORKER_ERROR);
        }
        if self.process.as_ref().is_none_or(|worker| worker.gpu != gpu) {
            self.stop();
            self.process = Some(self.spawn(gpu)?);
        }
        let worker = self.process.as_mut().expect("local worker");
        let request = Request {
            model: settings.local_model.clone(),
            language: settings.language.clone(),
            dictionary: settings.spelling(false).iter().take(32).cloned().collect(),
            samples: audio.len(),
            progress: true,
            caption_session: settings.caption_session,
            translate_audio: settings.translate_audio,
        };
        let mut initializing = false;
        let result = exchange(worker, request, audio, cancelled, &mut |on| {
            initializing = on;
            loading(on);
        });
        if initializing {
            loading(false);
        }
        if result.is_ok() {
            worker.loaded_model = Some(settings.local_model.clone());
        } else {
            self.stop();
        }
        result
    }
}

fn write_request(
    input: &mut BufWriter<ChildStdin>,
    request: Request,
    audio: mpsc::Receiver<Vec<f32>>,
) -> io::Result<()> {
    serde_json::to_writer(&mut *input, &request)?;
    input.write_all(b"\n")?;
    for chunk in audio {
        let bytes: Vec<_> = chunk
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        input.write_all(&bytes)?;
    }
    input.flush()
}

fn exchange(
    worker: &mut WorkerProcess,
    request: Request,
    audio: &[f32],
    cancelled: &AtomicBool,
    loading: &mut dyn FnMut(bool),
) -> EngineResult<super::Transcript> {
    let audio_secs = audio.len() as u64 / u64::from(SAMPLE_RATE);
    let timeout = if worker.gpu.is_some() {
        60 + audio_secs
    } else {
        300 + 4 * audio_secs
    };
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let (send, receive) = mpsc::sync_channel(2);
    worker
        .requests
        .send((request, receive))
        .map_err(|_| WORKER_ERROR)?;
    for chunk in audio.chunks(32768) {
        let mut block = chunk.to_vec();
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            if Instant::now() >= deadline {
                return Err(WORKER_ERROR);
            }
            match send.try_send(block) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(WORKER_ERROR),
                Err(mpsc::TrySendError::Full(pending)) => {
                    block = pending;
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    drop(send);
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if Instant::now() >= deadline {
            return Err(WORKER_ERROR);
        }
        let reply = match worker.replies.recv_timeout(Duration::from_millis(25)) {
            Ok(reply) => reply?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(WORKER_ERROR),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
        };
        if let Some(on) = reply.loading {
            loading(on);
            continue;
        }
        worker.last_used = Instant::now();
        let confidence = reply.confidence;
        return reply.text.map(|text| super::Transcript { text, confidence, cpu_fallback: false }).ok_or(match reply.error.as_deref() {
            Some("model_missing") => "model_missing",
            Some("checksum_mismatch") => "checksum_mismatch",
            _ => WORKER_ERROR,
        });
    }
}
