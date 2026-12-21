//! Verify native hit testing and the real two-window hide / restore sequence.
use super::{place, Rect};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU8, Ordering};
use tauri::{AppHandle, Manager, WebviewWindow};
#[tauri::command]
fn caption_status() -> Value {
    json!({"session":1,"phase":"listening","language":"auto","source":"Test",
           "error_key":null,"theme":"system","ui_language":"en"})
}

#[tauri::command]
fn control_captions() {}

fn area(window: &WebviewWindow) -> [i32; 4] {
    // The work area the page lays out in: the window's size when the test opens it.
    static AREA: std::sync::OnceLock<[i32; 4]> = std::sync::OnceLock::new();
    *AREA.get_or_init(|| {
        let p = window.outer_position().unwrap();
        let s = window.inner_size().unwrap();
        [p.x, p.y, s.width as i32, s.height as i32]
    })
}

#[tauri::command]
fn caption_layout(
    app: AppHandle,
    window: WebviewWindow,
    frame: Rect,
    rects: Vec<Rect>,
    ink: Vec<super::ink::Ink>,
    hidden: bool,
) {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT},
    };
    let stage = app.state::<AtomicU8>();
    let desktop = area(&window);
    let layer = app.get_webview_window("caption-ink").unwrap();
    super::ink::render(&window, desktop, frame, &rects, &ink, hidden, 1, true).unwrap();
    if ink.is_empty() {
        return;
    }
    let center = |[l, t, r, b]: Rect| POINT {
        x: desktop[0] + (l + r) / 2,
        y: desktop[1] + (t + b) / 2,
    };
    let owner = |point| unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
    let text = center(rects[0]);
    let controls = window.hwnd().unwrap().0;
    assert_ne!(owner(text), controls);
    assert_ne!(owner(text), layer.hwnd().unwrap().0);
    if !hidden {
        assert_eq!(owner(center(*rects.last().unwrap())), controls);
    }
    match stage.load(Ordering::Acquire) {
        0 if !hidden => {
            stage.store(1, Ordering::Release);
            // Gate the click on a painted, nonempty node in the other WebView.
            window
                .eval(
                    r#"
                window.probe = new BroadcastChannel('caption-test');
                window.probe.onmessage = () => {
                  window.probe.close();
                  document.querySelector('.cc-bar .cc-tool:nth-last-child(2)').click();
                };
            "#,
                )
                .unwrap();
            layer
                .eval(
                    r#"
                window.paintCheck = setInterval(() => {
                  const node = document.querySelector('.cc-text');
                  if (node?.textContent && node.clientWidth && node.clientHeight) {
                    const channel = new BroadcastChannel('caption-test');
                    channel.postMessage(true);
                    channel.close();
                  }
                }, 100);
            "#,
                )
                .unwrap();
        }
        1 if hidden => {
            assert_eq!(rects.len(), ink.len());
            stage.store(2, Ordering::Release);
            layer.eval("clearInterval(window.paintCheck)").unwrap();
            // Exercise the same entry point as the hook without injecting global input.
            super::ink::press(text.x, text.y);
        }
        2 if !hidden => {
            stage.store(3, Ordering::Release);
            super::hide(&window);
            app.exit(0);
        }
        _ => {}
    }
}

#[test]
#[ignore = "opens a native overlay on a private test desktop"]
fn hiding_controls_keeps_only_the_text_on_screen() {
    let app = tauri::Builder::default()
        .any_thread()
        .manage(AtomicU8::new(0))
        .invoke_handler(tauri::generate_handler![
            self::caption_status,
            self::caption_layout,
            self::control_captions
        ])
        .setup(|app| {
            let window = super::shell::create_captions(app)?;
            let monitor = window.primary_monitor()?.unwrap();
            window.set_position(monitor.work_area().position)?;
            window.set_size(monitor.work_area().size)?;
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(15));
                handle.exit(13);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
}

#[test]
#[ignore = "opens the overlay window and hit-tests the screen"]
fn stopped_captions_window_never_takes_clicks() {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{GetAncestor, IsWindowVisible, WindowFromPoint, GA_ROOT},
    };
    let app = tauri::Builder::default()
        .any_thread()
        .setup(|app| {
            let window = super::shell::create_captions(app)?;
            let monitor = window.primary_monitor()?.unwrap();
            let work = monitor.work_area();
            let area = [
                work.position.x,
                work.position.y,
                work.size.width as i32,
                work.size.height as i32,
            ];
            let (w, h) = (area[2], area[3]);
            let rect = [w / 2 - 150, h - 200, w / 2 + 150, h - 120];
            place(
                &window,
                area,
                [rect[0] - 40, rect[1] - 40, rect[2] + 40, rect[3] + 40],
                &[rect],
            )
            .unwrap();
            let hwnd = window.hwnd().unwrap().0;
            let at = POINT {
                x: area[0] + w / 2,
                y: area[1] + h - 160,
            };
            let hit = || unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) == hwnd };
            assert!(
                unsafe { IsWindowVisible(hwnd) } != 0,
                "place must show the window"
            );
            assert!(hit(), "the drawn rectangle must take the click");
            place(&window, area, rect, &[]).unwrap();
            assert!(!hit(), "silence must pass clicks through");
            place(&window, area, rect, &[rect]).unwrap();
            assert!(hit(), "a new cue must restore the region");
            let layer = app.get_webview_window("caption-ink").unwrap();
            let text_hwnd = layer.hwnd().unwrap().0;
            let controls = [rect[0], rect[1] - 52, rect[2], rect[1] - 8];
            let full = [rect[0] - 20, controls[1] - 20, rect[2] + 20, rect[3] + 20];
            let ink = [super::ink::Ink {
                text: "Test".into(),
                style: ["24px", "0px #000000", "600", "#ffffff", "#000000ff"]
                    .map(str::to_owned)
                    .to_vec(),
            }];
            let under = || unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) };
            place(&window, area, full, &[]).unwrap();
            let target = tauri::WebviewWindowBuilder::new(
                app,
                "underlay",
                tauri::WebviewUrl::App("caption-ink.html".into()),
            )
            .decorations(false)
            .visible(false)
            .focused(false)
            .additional_browser_args(super::shell::WEBVIEW_ARGS)
            .build()?;
            place(&target, area, full, &[rect]).unwrap();
            let original = target.hwnd().unwrap().0;
            assert_eq!(under(), original);
            for hidden in [false, true, false] {
                let mut rectangles = vec![rect];
                if !hidden {
                    rectangles.push(controls);
                }
                super::ink::render(&window, area, full, &rectangles, &ink, hidden, 1, true).unwrap();
                assert_ne!(unsafe { IsWindowVisible(text_hwnd) }, 0);
                assert_eq!(
                    under(),
                    original,
                    "text must leave the previous window under the pointer"
                );
                let bar = POINT {
                    x: at.x,
                    y: area[1] + controls[1] + 12,
                };
                assert_eq!(
                    unsafe { GetAncestor(WindowFromPoint(bar), GA_ROOT) } == hwnd,
                    !hidden
                );
            }
            super::hide(&window);
            assert_eq!(unsafe { IsWindowVisible(text_hwnd) }, 0);
            assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0, "stop must hide the window");
            assert!(!hit(), "a hidden captions window must not take clicks");
            app.handle().exit(0);
            Ok(())
        })
        .build(tauri::generate_context!())
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
}
