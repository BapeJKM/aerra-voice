//! Exercise the real quick-window permission boundary in an invisible WebView2.
//! Only the foreground and layout switch are replaced by test endpoints.
use super::{
    oneshot, profile, thread, worker, Duration, GetKeyboardLayoutList, Job, Ordering, Suggestion,
    Target, INPUT, SERIAL,
};
use tauri::{AppHandle, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

#[tauri::command]
fn get_settings(window: WebviewWindow) -> serde_json::Value {
    window
        .eval(
            r#"(async () => {
        const invoke = window.__TAURI__.core.invoke;
        let result = 'suggest';
        try {
            const edit = await invoke('quick_layout_suggest', {context: 'рун ', typed: 4});
            result = 'edit';
            if (edit.original === 'рун ' && edit.text === 'hey ') {
                result = 'apply';
                await invoke('quick_layout_applied', {serial:edit.serial});
                result = 'pass';
            }
        } catch (e) { console.error(e); }
        await invoke('close_quick', {result});
    })()"#,
        )
        .unwrap();
    serde_json::json!({"translate":{"layout_fix":true}})
}

#[tauri::command]
async fn quick_layout_suggest(context: String, typed: usize) -> Option<Suggestion> {
    let from = {
        let mut layouts = [std::ptr::null_mut(); 64];
        let n = unsafe { GetKeyboardLayoutList(64, layouts.as_mut_ptr()) };
        layouts[..n as usize]
            .iter()
            .copied()
            .find(|&l| profile(l).is_some_and(|p| p.lang == "ru"))? as usize
    };
    let target = Target {
        serial: SERIAL.load(Ordering::Acquire),
        win: 1,
        focus: 2,
        from,
    };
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
    Some(result.await.ok()??.0)
}

#[tauri::command]
fn quick_layout_applied(serial: usize) {
    assert_eq!(serial, SERIAL.load(Ordering::Acquire));
}

#[tauri::command]
fn close_quick(app: AppHandle, result: String) {
    app.exit(match result.as_str() {
        "pass" => 0,
        "suggest" => 10,
        "edit" => 11,
        _ => 12,
    });
}

#[test]
#[ignore = "requires Windows WebView2 and installed RU/EN layouts, run in a separate process"]
fn quick_layout_permissions() {
    let app = tauri::Builder::default()
        .any_thread()
        .invoke_handler(tauri::generate_handler![
            self::get_settings,
            self::quick_layout_suggest,
            self::quick_layout_applied,
            self::close_quick
        ])
        .setup(|app| {
            WebviewWindowBuilder::new(app, "quick", WebviewUrl::App("quick.html".into()))
                .visible(false)
                .focused(false)
                .skip_taskbar(true)
                .data_directory(std::env::temp_dir().join("AerraVoiceQuickPermissionTest"))
                .build()?;
            let handle = app.handle().clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(15));
                handle.exit(13);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .unwrap();
    assert_eq!(
        app.run_return(|_, _| {}),
        0,
        "10 suggestion denied, 11 wrong edit, 12 acknowledgement denied, 13 timeout"
    );
}

#[test]
fn only_confirm_the_unchanged_target_once() {
    use super::confirmed_layout;
    let original = Target {
        serial: 3,
        win: 4,
        focus: 5,
        from: 6,
    };
    let mut slot = Some((original, 7));
    for changed in [
        Target {
            serial: 9,
            ..original
        },
        Target { win: 9, ..original },
        Target {
            focus: 9,
            ..original
        },
        Target {
            from: 9,
            ..original
        },
    ] {
        assert_eq!(confirmed_layout(&mut slot, changed, changed.serial), None);
    }
    assert_eq!(confirmed_layout(&mut slot, original, 2), None);
    assert_eq!(confirmed_layout(&mut slot, original, 3), Some(7));
    assert_eq!(confirmed_layout(&mut slot, original, 3), None);
}
