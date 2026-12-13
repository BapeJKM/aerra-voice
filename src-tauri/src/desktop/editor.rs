//! Local text editing. A private loopback server lives only while in use.
use crate::{
    engines::{job_for, wait_for_http},
    models::ModelStore,
    postprocess,
    settings::{Device, Settings},
};
use serde_json::{json, Value};
use std::{
    fs::File,
    net::TcpListener,
    os::windows::{io::OwnedHandle, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
const FAILED: &str = "local_edit_failed";
type Result<T> = std::result::Result<T, &'static str>;

struct Server {
    child: Child,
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

impl Server {
    fn start(store: &ModelStore, id: &str, device: Device, cancelled: &AtomicBool) -> Result<Self> {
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
        let gpu = (device != Device::Cpu)
            .then(|| probe(&exe, cancelled))
            .flatten();
        active(cancelled)?;
        let mut command = Command::new(&exe);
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
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        if id.starts_with("edit-ow-") {
            command.args(["--spec-type", "ngram-cache", "--spec-draft-n-max", "32"]);
        }
        let mut child = command.spawn().map_err(|_| FAILED)?;
        let Some(job) = job_for(&child) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(FAILED);
        };
        let mut server = Self {
            child,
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
                return Err(FAILED);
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
        Err(FAILED)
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
                return Err(FAILED);
            }
            if !owns_listener(self.child.id(), self.port) {
                return Err(FAILED);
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
                        .map_err(|_| FAILED)?
                        .json()
                        .await
                        .map_err(|_| FAILED)
                },
                || active(cancelled),
            )?;
            let choice = &response["choices"][0];
            if choice["finish_reason"] != "stop" {
                return Err(FAILED);
            }
            let clean = choice["message"]["content"].as_str().ok_or(FAILED)?.trim();
            if clean.is_empty() && part.split_whitespace().count() > 4 {
                return Err(FAILED);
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
pub(super) struct Editor(Option<Server>);

impl Editor {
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
        self.prepare(store, id, s, c, loading)?;
        let mut server = self.0.take().ok_or(FAILED)?;
        let result = server.edit(text, s, c, continuation)?;
        self.0 = Some(server);
        Ok(result)
    }
    pub fn prepare(
        &mut self,
        store: &ModelStore,
        id: &str,
        s: &Settings,
        c: &AtomicBool,
        mut loading: impl FnMut(bool),
    ) -> Result<()> {
        active(c)?;
        self.reap(Some(id), s.device);
        if self
            .0
            .as_mut()
            .is_some_and(|s| !matches!(s.child.try_wait(), Ok(None)))
        {
            self.0 = None;
        }
        let server = match self.0.take() {
            Some(server) if server.id == id && server.device == s.device => server,
            old => {
                drop(old);
                loading(true);
                let result = Server::start(store, id, s.device, c);
                loading(false);
                result?
            }
        };
        self.0 = Some(server);
        Ok(())
    }
    pub fn reap(&mut self, selected: Option<&str>, device: Device) {
        if self.0.as_ref().is_some_and(|s| {
            s.device != device
                || Some(s.id.as_str()) != selected
                || s.used.elapsed() >= Duration::from_secs(120)
        }) {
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
    let store = ModelStore::new(
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("AerraVoice/models"),
    );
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
fn local_editor_cold_warm_and_reset() {
    let store = ModelStore::new(
        std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("AerraVoice/models"),
    );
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
