//! The translator edits its own textarea. Never simulate keys in our WebView.
use super::*;
use tauri::Manager;
use tokio::sync::oneshot;

#[derive(Clone, Copy, PartialEq)]
struct Target {
    serial: usize,
    win: usize,
    focus: usize,
    from: usize,
}

impl Target {
    fn capture(core: &Core, window: &tauri::WebviewWindow) -> Option<Self> {
        if window.label() != "quick" {
            return None;
        }
        let win = window.hwnd().ok()?.0 as usize;
        let serial = SERIAL.load(Ordering::Acquire);
        let cfg = core.settings().translate;
        if !cfg.layout_fix || !current(core, serial, win) {
            return None;
        }
        if !cfg.layout_exclusions.is_empty() {
            let name = executable(std::process::id())?;
            if cfg
                .layout_exclusions
                .iter()
                .any(|n| n.to_lowercase() == name)
            {
                return None;
            }
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetGUIThreadInfo(0, &mut info) == 0
                || info.hwndFocus.is_null()
                || GetAncestor(info.hwndFocus, GA_ROOT) as usize != win
            {
                return None;
            }
            // WebView2 can give focus to a child on a different input thread.
            let tid = GetWindowThreadProcessId(info.hwndFocus, std::ptr::null_mut());
            if tid == 0 {
                return None;
            }
            let from = GetKeyboardLayout(tid);
            profile(from)?;
            remember_keyboard(from);
            Some(Self {
                serial,
                win,
                focus: info.hwndFocus as usize,
                from: from as usize,
            })
        }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Suggestion {
    serial: usize,
    original: String,
    text: String,
}

struct Job {
    target: Target,
    context: String,
    typed: usize,
    reply: oneshot::Sender<Option<(Suggestion, usize)>>,
}

fn suggest(
    services: &mut Services,
    target: Target,
    context: &str,
    typed: usize,
) -> Option<(Suggestion, usize)> {
    let recent = recent_text(context, typed)?;
    let edit =
        services.candidate_in(context, recent, target.from as HKL, context.ends_with(' '))?;
    let count = edit.text.chars().count();
    let start = recent.char_indices().rev().nth(count.checked_sub(1)?)?.0;
    let original = recent[start..].to_owned();
    Some((
        Suggestion {
            serial: target.serial,
            original,
            text: edit.text,
        },
        edit.layout as usize,
    ))
}

// One lazy COM apartment keeps spell checkers off the UI and async runtime threads.
static INPUT: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
static PENDING: Mutex<Option<(Target, usize)>> = Mutex::new(None);

#[cfg(test)]
pub(super) fn test_suggest(
    services: &mut Services,
    from: HKL,
    context: &str,
    typed: usize,
) -> Option<(String, HKL)> {
    let target = Target {
        serial: 8,
        win: 1,
        focus: 2,
        from: from as usize,
    };
    let (edit, layout) = suggest(services, target, context, typed)?;
    assert!(context.ends_with(&edit.original));
    assert_eq!(edit.serial, target.serial);
    Some((edit.text, layout as HKL))
}

fn worker() -> mpsc::SyncSender<Job> {
    let (tx, rx) = mpsc::sync_channel::<Job>(1);
    thread::spawn(move || {
        let Some(mut services) = Services::open() else {
            return;
        };
        for job in rx {
            if SERIAL.load(Ordering::Acquire) != job.target.serial || job.reply.is_closed() {
                continue;
            }
            let result = suggest(&mut services, job.target, &job.context, job.typed);
            let _ = job.reply.send(result);
        }
    });
    tx
}

#[tauri::command]
pub(crate) async fn quick_layout_suggest(
    window: tauri::WebviewWindow,
    context: String,
    typed: usize,
) -> Option<Suggestion> {
    if !(3..=CONTEXT as usize).contains(&typed) || context.encode_utf16().count() > CONTEXT as usize
    {
        return None;
    }
    let core = window.state::<Arc<Core>>();
    let target = Target::capture(&core, &window)?;
    let (reply, result) = oneshot::channel();
    INPUT
        .get_or_init(worker)
        .try_send(Job {
            target,
            context,
            typed,
            reply,
        })
        .ok()?;
    let (edit, layout) = result.await.ok()??;
    if Target::capture(&core, &window)? != target {
        return None;
    }
    *PENDING.lock().ok()? = Some((target, layout));
    Some(edit)
}

fn confirmed_layout(
    pending: &mut Option<(Target, usize)>,
    target: Target,
    serial: usize,
) -> Option<usize> {
    if serial != target.serial {
        return None;
    }
    pending
        .take_if(|(old, _)| *old == target)
        .map(|(_, layout)| layout)
}

#[tauri::command]
pub(crate) async fn quick_layout_applied(window: tauri::WebviewWindow, serial: usize) {
    let core = window.state::<Arc<Core>>();
    let Some(target) = Target::capture(&core, &window) else {
        return;
    };
    let layout = PENDING
        .lock()
        .ok()
        .and_then(|mut slot| confirmed_layout(&mut slot, target, serial));
    if let Some(layout) = layout {
        unsafe {
            if current(&core, serial, target.win) {
                PostMessageW(
                    target.focus as _,
                    WM_INPUTLANGCHANGEREQUEST,
                    0,
                    layout as isize,
                );
            }
        }
    }
}

#[cfg(test)]
mod native_test;
