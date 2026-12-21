//! Local text editing. A private loopback server lives only while in use.
#[cfg(windows)]
use crate::engines::job_for;
use crate::{
    engines::wait_for_http,
    models::ModelStore,
    postprocess,
    settings::{Device, Settings},
};
use serde_json::{json, Value};
#[cfg(windows)]
use std::os::windows::{io::OwnedHandle, process::CommandExt};
use std::{
    fs::File,
    net::TcpListener,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
const FAILED: &str = "local_edit_failed";
// Specific failure codes for the log; the user always sees local_edit_failed.
const SPAWN: &str = "editor_spawn_failed";
const EXITED_ON_START: &str = "editor_exited_on_start";
const START_TIMEOUT: &str = "editor_start_timeout";
const EXITED: &str = "editor_exited";
const NO_LISTENER: &str = "editor_no_listener";
const HTTP: &str = "editor_http_failed";
const UNFINISHED: &str = "editor_unfinished";
const EMPTY: &str = "editor_empty_reply";
type Result<T> = std::result::Result<T, &'static str>;

struct Server {
    child: Child,
    #[cfg(windows)]
    _job: OwnedHandle,
    _files: Vec<File>,
    id: String,
    device: Device,
    url: String,
    port: u16,
    token: String,
    client: reqwest::Client,
    used: Instant,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn active(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Acquire) {
        Err("cancelled")
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn owns_listener(pid: u32, port: u16) -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    let mut size = 0;
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            2,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if size < 4 {
            return false;
        }
        let mut buf = vec![0u32; (size as usize).div_ceil(4)];
        if GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
            2,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        ) != 0
        {
            return false;
        }
        let rows = &buf[1..];
        let count = buf[0] as usize;
        if count > std::mem::size_of_val(rows) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>() {
            return false;
        }
        let rows = std::slice::from_raw_parts(rows.as_ptr().cast::<MIB_TCPROW_OWNER_PID>(), count);
        rows.iter().any(|r| {
            r.dwOwningPid == pid
                && r.dwLocalAddr.to_ne_bytes() == [127, 0, 0, 1]
                && u16::from_be(r.dwLocalPort as u16) == port
        })
    }
}

#[cfg(windows)]
fn probe(exe: &std::path::Path, cancelled: &AtomicBool) -> Option<u32> {
    let mut child = Command::new(exe)
        .arg("--list-devices")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let Some(_job) = job_for(&child) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let start = Instant::now();
    loop {
        if child.try_wait().ok()?.is_some() {
            break;
        }
        if start.elapsed() > Duration::from_secs(8) || cancelled.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(40));
    }
    let output = child.wait_with_output().ok()?;
    let mut lines = output.stdout;
    lines.extend(output.stderr);
    String::from_utf8_lossy(&lines)
        .lines()
        .filter_map(|line| {
            let (device, detail) = line.trim().split_once(':')?;
            let index = device.strip_prefix("Vulkan")?.parse::<u32>().ok()?;
            let dedicated = detail.contains("NVIDIA")
                || detail.contains("Radeon RX")
                || detail.contains("Intel Arc");
            Some((dedicated, std::cmp::Reverse(index)))
        })
        .max()
        .map(|(_, i)| i.0)
}

#[cfg(target_os = "macos")]
fn owns_listener(pid: u32, port: u16) -> bool {
    // Match both the child and its loopback listener before sending any text.
    Command::new("/usr/sbin/lsof")
        .args([
            "-nP",
            "-a",
            "-p",
            &pid.to_string(),
            &format!("-iTCP@127.0.0.1:{port}"),
            "-sTCP:LISTEN",
            "-Fp",
        ])
        .output()
        .is_ok_and(|r| {
            r.status.success()
                && String::from_utf8_lossy(&r.stdout)
                    .lines()
                    .any(|s| s == format!("p{pid}"))
        })
}
impl Server {
    fn start(store: &ModelStore, id: &str, device: Device, cancelled: &AtomicBool) -> Result<Self> {
        #[cfg(target_os = "macos")]
        let exe = std::env::current_exe()
            .map_err(|_| FAILED)?
            .with_file_name("llama-server");
        #[cfg(windows)]
        let exe = std::env::current_exe()
            .map_err(|_| FAILED)?
            .with_file_name("editor")
            .join("llama-server.exe");
        #[cfg(test)]
        let exe = std::env::var_os("AERRA_TEST_EDITOR")
            .map(std::path::PathBuf::from)
            .unwrap_or(exe);
        let files = store.lock_verified_files(id, || active(cancelled))?;
        let path = store.editor_path(id).ok_or("model_missing")?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| FAILED)?;
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|s| s.local_addr())
            .map_err(|_| FAILED)?
            .port();
        let token = uuid::Uuid::new_v4().to_string();
        // The editor runtime can enumerate Vulkan devices in a different order than Whisper.
        #[cfg(windows)]
        let gpu = (device != Device::Cpu)
            .then(|| probe(&exe, cancelled))
            .flatten();
        active(cancelled)?;
        let mut command = Command::new(&exe);
        #[cfg(target_os = "macos")]
        if device == Device::Cpu {
            command.args(["--device", "none", "-ngl", "0"]);
        }
        #[cfg(windows)]
        if let Some(index) = gpu {
            command.args(["--device", &format!("Vulkan{index}")]);
        } else {
            command.args(["--device", "none", "-ngl", "0"]);
        }
        command
            .current_dir(exe.parent().ok_or(FAILED)?)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--parallel",
                "1",
                "--no-ui",
                "--jinja",
                "--ctx-size",
                "4096",
                "-b",
                "256",
                "-ub",
                "128",
                "--fit",
                "on",
                "--fit-target",
                "512",
                "--fit-ctx",
                "4096",
                "--api-key",
                &token,
                "--model",
            ])
            .arg(path)
            .env_remove("OPENROUTER_API_KEY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            command.creation_flags(CREATE_NO_WINDOW);
            // One active slot. Keep its prompt, without retaining separate idle snapshots.
            command.args(["--poll", "0", "--cache-ram", "0"]);
            if gpu.is_none() && id == "edit-ow-2" {
                // Use the mapped weights directly instead of keeping a second CPU layout.
                command.arg("--no-repack");
            }
        }
        // OpenWhispr mostly copies consecutive tokens. On the Windows CPU runtime,
        // verify short runs from the current input instead of building a cross-request cache.
        #[cfg(windows)]
        let copy_runs = gpu.is_none() && id == "edit-ow-2";
        #[cfg(not(windows))]
        let copy_runs = false;
        if copy_runs {
            command.args([
                "--spec-type", "ngram-simple",
                "--spec-ngram-simple-size-n", "2",
                "--spec-ngram-simple-size-m", "12",
                "--spec-draft-n-max", "12",
            ]);
            // The measured 16-thread configuration benefits from 12 decode threads.
            // Keep the runtime default on unmeasured CPU configurations.
            if thread::available_parallelism().is_ok_and(|n| n.get() == 16) {
                command.args(["--threads", "12"]);
            }
        } else if id.starts_with("edit-ow-") {
            command.args(["--spec-type", "ngram-cache", "--spec-draft-n-max", "32"]);
        }
        let child = command.spawn().map_err(|_| SPAWN)?;
        #[cfg(windows)]
        let Some(job) = job_for(&child) else {
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            return Err(FAILED);
        };
        let mut server = Self {
            child,
            #[cfg(windows)]
            _job: job,
            _files: files,
            id: id.to_owned(),
            device,
            port,
            url: format!("http://127.0.0.1:{port}"),
            token,
            client,
            used: Instant::now(),
        };
        while server.used.elapsed() < Duration::from_secs(60) {
            active(cancelled)?;
            if server.child.try_wait().map_err(|_| FAILED)?.is_some() {
                return Err(EXITED_ON_START);
            }
            if !owns_listener(server.child.id(), port) {
                thread::sleep(Duration::from_millis(80));
                continue;
            }
            let request = server
                .client
                .get(format!("{}/health", server.url))
                .timeout(Duration::from_millis(500));
            if wait_for_http(
                async {
                    request
                        .send()
                        .await
                        .map(|r| r.status().is_success())
                        .map_err(|_| FAILED)
                },
                || active(cancelled),
            )
            .unwrap_or(false)
            {
                return Ok(server);
            }
            thread::sleep(Duration::from_millis(80));
        }
        Err(START_TIMEOUT)
    }

    fn edit(
        &mut self,
        text: &str,
        settings: &Settings,
        cancelled: &AtomicBool,
        continuation: bool,
    ) -> Result<String> {
        let mut output = Vec::new();
        for part in chunks(text) {
            active(cancelled)?;
            if self.child.try_wait().map_err(|_| FAILED)?.is_some() {
                return Err(EXITED);
            }
            if !owns_listener(self.child.id(), self.port) {
                return Err(NO_LISTENER);
            }
            let body = json!({"messages":postprocess::messages(part,settings,self.id.starts_with("edit-ow-"),continuation && output.is_empty()),
                "temperature":0.0,"max_tokens":1600,"cache_prompt":true,"chat_template_kwargs":{"enable_thinking":false}});
            let request = self
                .client
                .post(format!("{}/v1/chat/completions", self.url))
                .bearer_auth(&self.token)
                .json(&body)
                .timeout(Duration::from_secs(50));
            let response: Value = wait_for_http(
                async {
                    request
                        .send()
                        .await
                        .and_then(reqwest::Response::error_for_status)
                        .map_err(|_| HTTP)?
                        .json()
                        .await
                        .map_err(|_| HTTP)
                },
                || active(cancelled),
            )?;
            let choice = &response["choices"][0];
            if choice["finish_reason"] != "stop" {
                return Err(UNFINISHED);
            }
            let clean = choice["message"]["content"].as_str().ok_or(FAILED)?.trim();
            if clean.is_empty() && part.split_whitespace().count() > 4 {
                return Err(EMPTY);
            }
            if !clean.is_empty() {
                output.push(clean.to_string())
            }
        }
        self.used = Instant::now();
        Ok(output.join(" "))
    }
}

fn chunks(mut text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    while let Some((limit, _)) = text.char_indices().nth(1050) {
        let prefix = &text[..limit];
        let split = prefix
            .rfind(['.', '!', '?', '\n'])
            .filter(|i| *i > limit / 2)
            .map(|i| i + 1)
            .or_else(|| prefix.rfind(char::is_whitespace).filter(|i| *i > 0))
            .unwrap_or(limit);
        parts.push(&text[..split]);
        text = text[split..].trim_start();
    }
    if !text.is_empty() {
        parts.push(text)
    }
    parts
}

#[derive(Default)]
pub(super) struct Editor(Option<Server>, Option<&'static str>);

impl Editor {
    pub fn loaded(&self, id: &str, device: Device) -> bool {
        self.0.as_ref().is_some_and(|s| {
            s.id == id && s.device == device && s.used.elapsed() < Duration::from_secs(120)
        })
    }

    pub fn edit(
        &mut self,
        store: &ModelStore,
        id: &str,
        text: &str,
        s: &Settings,
        c: &AtomicBool,
        continuation: bool,
        loading: impl FnMut(bool),
    ) -> Result<String> {
        let mut loading = loading;
        self.prepare(store, id, s, c, &mut loading)?;
        let mut server = self.0.take().ok_or(FAILED)?;
        match server.edit(text, s, c, continuation) {
            Ok(result) => {
                self.0 = Some(server);
                Ok(result)
            }
            Err("cancelled") => Err("cancelled"),
            Err(code) => {
                // A server that just failed (a first request after loading, a child that died
                // while idle) is replaced once, so the dictation still gets its edit.
                self.1 = Some(code);
                drop(server);
                self.prepare(store, id, s, c, &mut loading)?;
                let mut server = self.0.take().ok_or(FAILED)?;
                let result = server.edit(text, s, c, continuation)?;
                self.0 = Some(server);
                Ok(result)
            }
        }
    }

    /// The failure a retry recovered from, for the log; cleared when read.
    pub fn take_failure(&mut self) -> Option<&'static str> {
        self.1.take()
    }
    pub fn prepare(
        &mut self,
        store: &ModelStore,
        id: &str,
        s: &Settings,
        c: &AtomicBool,
        loading: impl FnMut(bool),
    ) -> Result<()> {
        self.prepare_device(store, id, s.editor_device, c, loading)
    }

    pub(super) fn complete(&mut self, prompt: &str, check: impl Fn() -> Result<()>) -> Result<String> {
        let server = self.0.as_mut().ok_or(FAILED)?;
        check()?;
        if !owns_listener(server.child.id(), server.port) {
            return Err(NO_LISTENER);
        }
        let request = server.client.post(format!("{}/completion", server.url))
            .bearer_auth(&server.token)
            .json(&json!({"prompt":prompt, "temperature":0, "n_predict":1900,
                "stop":["<end_of_turn>"], "cache_prompt":true}))
            .timeout(Duration::from_secs(120));
        let reply: Value = wait_for_http(async {
            request.send().await.and_then(reqwest::Response::error_for_status)
                .map_err(|_| HTTP)?.json().await.map_err(|_| HTTP)
        }, check)?;
        server.used = Instant::now();
        if reply["truncated"] == true || !matches!(reply["stop_type"].as_str(), Some("eos" | "word")) {
            return Err(UNFINISHED);
        }
        reply["content"].as_str().filter(|s| !s.trim().is_empty())
            .map(str::to_owned).ok_or(EMPTY)
    }

    pub(super) fn prepare_device(&mut self, store: &ModelStore, id: &str, device: Device,
        c: &AtomicBool, mut loading: impl FnMut(bool)) -> Result<()> {
        active(c)?;
        self.reap(Some(id), device);
        if self
            .0
            .as_mut()
            .is_some_and(|s| !matches!(s.child.try_wait(), Ok(None)))
        {
            self.0 = None;
        }
        let server = match self.0.take() {
            Some(server) if server.id == id && server.device == device => server,
            old => {
                drop(old);
                loading(true);
                let result = Server::start(store, id, device, c);
                loading(false);
                result?
            }
        };
        self.0 = Some(server);
        Ok(())
    }
    /// Mark a loaded server as in use so idle reaping keeps it for a running session.
    pub(super) fn keep(&mut self, id: &str, device: Device) {
        if let Some(server) = self.0.as_mut().filter(|s| s.id == id && s.device == device) {
            server.used = Instant::now();
        }
    }

    pub fn reap(&mut self, selected: Option<&str>, device: Device) {
        if !selected.is_some_and(|id| self.loaded(id, device)) {
            self.0 = None;
        }
    }
}

#[test]
fn long_input_preserves_unicode() {
    let text = "Їжак говорить. ".repeat(200);
    let parts = chunks(&text);
    assert!(parts.iter().all(|s| s.chars().count() <= 1050));
    assert_eq!(parts.join(" ").trim(), text.trim());
}

#[test]
#[ignore = "requires installed GGUF files and a local runtime"]
fn verify_editors() {
    let store = ModelStore::new(test_models());
    let mut editor = Editor::default();
    let cancelled = AtomicBool::new(false);
    for id in [
        "edit-ow-08",
        "edit-ow-2",
        "edit-ow-4",
        "edit-qwen-2",
        "edit-qwen-4",
    ] {
        let text = editor
            .edit(
                &store,
                id,
                "Um, send the report by Thursday, no wait, Friday.",
                &Settings::default(),
                &cancelled,
                false,
                |_| {},
            )
            .unwrap();
        println!("{id}: {text}");
        assert!(!text.is_empty());
    }
}

#[test]
#[ignore = "requires installed OpenWhispr 2B and AERRA_TEST_EDITOR"]
fn prompt_actions_local_fixture() {
    let store = ModelStore::new(test_models());
    let mut editor = Editor::default();
    let mut s = Settings::default();
    s.ai_cleanup.enabled = true;
    s.ai_cleanup.local_model = Some("edit-ow-2".into());
    for prompt in s.translate.prompts.clone() {
        s.ai_cleanup.prompt = Some(prompt.instruction.clone());
        let text = editor.edit(&store, "edit-ow-2", "Um, please write a report for Friday. It should cover the sales numbers and include three examples.", &s,
            &AtomicBool::new(false), false, |_| {}).unwrap();
        let text = prompt.format_result(text);
        if prompt.name == "Prompt" { assert!(text.starts_with(['#','-','*'])); }
        assert!(text.to_lowercase().contains("friday"));
        eprintln!("{} heading={} lines={}", prompt.name, text.contains('#'),text.lines().count());
    }
}

#[test]
#[ignore = "requires installed OpenWhispr 2B and AERRA_TEST_EDITOR"]
fn local_editor_cold_warm_and_reset() {
    let store = ModelStore::new(test_models());
    let mut editor = Editor::default();
    let mut s = Settings::default();
    s.ai_cleanup.enabled = true;
    s.ai_cleanup.local_model = Some("edit-ow-2".into());
    let cancelled = AtomicBool::new(false);
    for cold in [true, false, true] {
        let mut events = vec![];
        let text = editor
            .edit(
                &store,
                "edit-ow-2",
                "Um, send the report by Friday.",
                &s,
                &cancelled,
                false,
                |on| events.push(on),
            )
            .unwrap();
        assert!(text.to_lowercase().contains("friday"));
        assert_eq!(events, if cold { vec![true, false] } else { vec![] });
        if !cold {
            editor.0.as_mut().unwrap().used = Instant::now() - Duration::from_secs(121);
            s.ai_cleanup.prompt = None;
        } else {
            s.ai_cleanup.prompt =
                Some("Clean this dictated sentence. Remove fillers and keep all dates.".into());
        }
    }
}

#[cfg(test)]
fn test_models() -> std::path::PathBuf {
    #[cfg(windows)]
    let path = std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap());
    #[cfg(target_os = "macos")]
    let path = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
        .join("Library/Application Support");
    path.join("AerraVoice/models")
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "downloads verified OpenWhispr weights on the disposable macOS runner"]
fn mac_editor_fixture() {
    use crate::models::ModelEvent;
    let root = std::path::PathBuf::from(std::env::var_os("AERRA_SMOKE_ROOT").unwrap());
    let store = ModelStore::new(root.join("models"));
    let (tx, rx) = std::sync::mpsc::channel();
    let id = "edit-ow-08";
    store
        .download(
            id,
            std::sync::Arc::new(move |event| {
                let result = match event {
                    ModelEvent::Progress { .. } => return,
                    ModelEvent::Done { .. } => Ok(()),
                    ModelEvent::Failed { error_key, .. } => Err(error_key),
                };
                let _ = tx.send(result);
            }),
        )
        .unwrap();
    rx.recv_timeout(Duration::from_secs(240)).unwrap().unwrap();
    let mut editor = Editor::default();
    let mut s = Settings::default();
    s.editor_device = Device::Cpu;
    s.ai_cleanup.enabled = true;
    s.ai_cleanup.local_model = Some(id.into());
    let clean = editor
        .edit(
            &store,
            id,
            "Um, send the report by Friday.",
            &s,
            &AtomicBool::new(false),
            false,
            |_| {},
        )
        .unwrap();
    assert!(clean.to_lowercase().contains("friday"));
}
