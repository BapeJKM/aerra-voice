//! One explicit Chrome tab share. Chrome launches this executable as a short-lived
//! native host. Only an armed captions session creates a local, single-use pipe.
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::ServerOptions,
};
use uuid::Uuid;

const FRAME: usize = 1280;
const LIMIT: usize = 4096;
const LOST: &str = "tab_disconnected";
type Result<T> = std::result::Result<T, &'static str>;

fn root() -> io::Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("APPDATA").ok_or(io::ErrorKind::NotFound)?)
            .join("AerraVoice"),
    )
}
fn pipe_name(id: Uuid) -> String {
    format!(r"\\.\pipe\AerraVoice-tab-{id}")
}

// Native messages use a little-endian u32 byte count on Windows. The desktop
// controls the rate: the host acknowledges only packets accepted by the pipe.
fn reply(state: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let data = serde_json::to_vec(&serde_json::json!({"state":state}))?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(&data)?;
    out.flush()
}

pub fn host(origin: &str) -> io::Result<()> {
    let dir = root()?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("tab-host.json"))?)?;
    if manifest["allowed_origins"][0].as_str() != Some(origin) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let Ok(id) = fs::read_to_string(dir.join("tab-session"))
        .and_then(|s| Uuid::parse_str(s.trim()).map_err(|_| io::ErrorKind::InvalidData.into()))
    else {
        return reply("inactive");
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let Ok(mut pipe) =
                tokio::net::windows::named_pipe::ClientOptions::new().open(pipe_name(id))
            else {
                return reply("inactive");
            };
            // Blocking reads and writes on duplicated synchronous pipe handles serialize on
            // Windows. Overlapped I/O keeps the acknowledgement and packet paths independent.
            let (tx, mut rx) = tokio::sync::mpsc::channel(4);
            thread::spawn(move || {
                let mut input = io::stdin().lock();
                while let Ok(packet) = read_packet(&mut input) {
                    if tx.blocking_send(packet).is_err() {
                        break;
                    }
                }
            });
            loop {
                tokio::select! {
                    packet = rx.recv() => {
                        let Some(packet) = packet else { return Ok(()); };
                        pipe.write_u32_le(packet.len() as u32).await?;
                        pipe.write_all(&packet).await?;
                    }
                    ack = pipe.read_u8() => match ack {
                        Ok(1) => reply("ready")?,
                        Ok(2) => reply("ack")?,
                        _ => return Ok(()),
                    }
                }
            }
        })
}

fn read_packet(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let len = u32::from_le_bytes(size) as usize;
    if !(1..=LIMIT).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0; len];
    input.read_exact(&mut buf)?;
    Ok(buf)
}

fn decode(bytes: &[u8]) -> Result<Vec<f32>> {
    let packet: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| LOST)?;
    let raw = STANDARD
        .decode(packet["pcm"].as_str().ok_or(LOST)?)
        .map_err(|_| LOST)?;
    if raw.len() != FRAME * 2 {
        return Err(LOST);
    }
    Ok(raw
        .chunks_exact(2)
        .map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.)
        .collect())
}

pub struct TabInput {
    rx: mpsc::Receiver<Vec<f32>>,
    cancelled: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}
impl Drop for TabInput {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}
impl TabInput {
    pub fn open(cancelled: Arc<AtomicBool>, failure: Arc<std::sync::OnceLock<&'static str>>) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(150); // At most twelve seconds of PCM.
        let (first, wait) = mpsc::sync_channel(1);
        let closed = Arc::new(AtomicBool::new(false));
        let input = Self {
            rx,
            cancelled: cancelled.clone(),
            closed: closed.clone(),
        };
        thread::spawn(move || {
            let mut first = Some(first);
            let run = async {
                let id = Uuid::new_v4();
                let mut pipe = ServerOptions::new()
                    .first_pipe_instance(true)
                    .reject_remote_clients(true)
                    .create(pipe_name(id))
                    .map_err(|_| LOST)?;
                let file = root().map_err(|_| LOST)?.join("tab-session");
                fs::write(&file, id.to_string()).map_err(|_| LOST)?;
                tokio::time::timeout(Duration::from_secs(90), pipe.connect())
                    .await
                    .map_err(|_| "tab_wait_timeout")?
                    .map_err(|_| LOST)?;
                pipe.write_u8(1).await.map_err(|_| "tab_no_audio")?;
                loop {
                    let packet = async {
                        let len = pipe.read_u32_le().await.map_err(|_| LOST)? as usize;
                        if !(1..=LIMIT).contains(&len) {
                            return Err(LOST);
                        }
                        let mut buf = [0; LIMIT];
                        pipe.read_exact(&mut buf[..len]).await.map_err(|_| LOST)?;
                        decode(&buf[..len])
                    };
                    let deadline = if first.is_some() { 12 } else { 4 };
                    let data = tokio::time::timeout(Duration::from_secs(deadline), packet)
                        .await
                        .unwrap_or(Err(LOST))
                        .map_err(|_| if first.is_some() { "tab_no_audio" } else { LOST })?;
                    match tx.try_send(data) {
                        Ok(()) => {}
                        Err(mpsc::TrySendError::Full(_)) => return Err("caption_overrun"),
                        Err(mpsc::TrySendError::Disconnected(_)) => return Ok(()),
                    }
                    if let Some(signal) = first.take() {
                        let _ = signal.send(());
                    }
                    pipe.write_u8(2).await.map_err(|_| LOST)?;
                }
            };
            let stop = async {
                while !cancelled.load(Ordering::Acquire) && !closed.load(Ordering::Acquire) {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            };
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(async {
                    tokio::select! {
                        result = run => {
                            if let Err(code) = result {
                                if !closed.load(Ordering::Acquire) {
                                    let _ = failure.set(code);
                                    cancelled.store(true, Ordering::Release);
                                }
                            }
                        }
                        _ = stop => {}
                    }
                });
            }
        });
        wait.recv().map_err(|_| {
            if input.cancelled.load(Ordering::Acquire) { "cancelled" } else { LOST }
        })?;
        Ok(input)
    }
    pub fn read(&self) -> Result<Vec<f32>> {
        self.check()?;
        match self.rx.try_recv() {
            Ok(data) => Ok(data),
            Err(mpsc::TryRecvError::Empty) => Ok(vec![]),
            Err(_) => Err(LOST),
        }
    }
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(LOST)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a release binary and an isolated APPDATA"]
    fn native_tab_roundtrip() {
        use std::process::{Command, Stdio};
        let root = root().unwrap();
        fs::create_dir(&root).expect("run with a fresh temporary APPDATA");
        let origin = "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/";
        fs::write(
            root.join("tab-host.json"),
            serde_json::json!({"allowed_origins":[origin]}).to_string(),
        )
        .unwrap();
        let token = Arc::new(AtomicBool::new(false));
        let copy = token.clone();
        let failure = Arc::new(std::sync::OnceLock::new());
        let report = failure.clone();
        let input = thread::spawn(move || TabInput::open(copy, report));
        for _ in 0..100 {
            if fs::read_to_string(root.join("tab-session")).is_ok_and(|s| s.len() == 36) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let scenario = std::env::var("AERRA_TAB_CASE").unwrap_or_default();
        if scenario == "stop" {
            token.store(true, Ordering::Release);
            assert!(matches!(input.join().unwrap(), Err("cancelled")));
            assert!(failure.get().is_none());
            return;
        }
        if scenario == "timeout" {
            assert!(input.join().unwrap().is_err());
            assert_eq!(failure.get(), Some(&"tab_wait_timeout"));
            return;
        }
        let mut child = Command::new(std::env::var_os("AERRA_TAB_BINARY").unwrap())
            .arg(origin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.stdout.as_mut().unwrap();
        assert_eq!(read_packet(output).unwrap(), br#"{"state":"ready"}"#);
        if scenario == "no_audio" {
            drop(child.stdin.take());
            assert!(child.wait().unwrap().success());
            assert!(input.join().unwrap().is_err());
            assert_eq!(failure.get(), Some(&"tab_no_audio"));
            return;
        }
        let pcm = vec![64u8; FRAME * 2];
        let packet = serde_json::to_vec(&serde_json::json!({"pcm":STANDARD.encode(pcm)})).unwrap();
        let packets = if scenario == "overrun" { 151 } else { 12 };
        for index in 0..packets {
            let tx = child.stdin.as_mut().unwrap();
            tx.write_all(&(packet.len() as u32).to_le_bytes()).unwrap();
            tx.write_all(&packet).unwrap();
            if index == 150 {
                assert!(read_packet(output).is_err());
                assert_eq!(failure.get(), Some(&"caption_overrun"));
                drop(child.stdin.take());
                assert!(child.wait().unwrap().success());
                return;
            }
            assert_eq!(read_packet(output).unwrap(), br#"{"state":"ack"}"#);
        }
        let input = input.join().unwrap().unwrap();
        for _ in 0..12 {
            assert_eq!(input.read().unwrap(), vec![16448.0 / 32768.0; FRAME]);
        }
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        for _ in 0..100 {
            if token.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(input.check(), Err(LOST));
        assert_eq!(failure.get(), Some(&LOST));
    }

    #[test]
    fn tab_audio_accepts_only_one_complete_mono_frame() {
        let mut pcm = [0u8; FRAME * 2];
        pcm[..4].copy_from_slice(&[0, 128, 0, 64]);
        let payload = serde_json::json!({"pcm":STANDARD.encode(pcm)});
        let audio = decode(&serde_json::to_vec(&payload).unwrap()).unwrap();
        assert_eq!(&audio[..2], &[-1., 0.5]);
        assert!(decode(br#"{"pcm":"AA=="}"#).is_err());
        assert!(decode(b"{}").is_err());
        assert!(read_packet(&mut &u32::MAX.to_le_bytes()[..]).is_err());
    }
}
