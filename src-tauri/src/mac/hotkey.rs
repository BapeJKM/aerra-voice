// Shared KeyState handles shortcut edges, locking, capture and cancellation.
pub struct Hook {
    state: Arc<std::sync::Mutex<HookState>>,
    lock_available: Arc<AtomicU8>,
}
extern "C" {
    fn av_run_keys(
        context: *mut std::ffi::c_void,
        key: extern "C" fn(*mut std::ffi::c_void, u32, bool) -> bool,
    );
}
extern "C" fn mac_key(context: *mut std::ffi::c_void, vk: u32, down: bool) -> bool {
    // The listener thread retains an Arc until the native run loop exits.
    let state = unsafe { &*context.cast::<std::sync::Mutex<HookState>>() };
    let Ok(mut state) = state.lock() else {
        return false;
    };
    if vk == 0 {
        state.control(Control::CancelCapture);
        state.keys.down.clear();
        state.keys.suppressed.clear();
        state.captured_down.clear();
        state.keys.blocked_until_release = false;
        for (_, keys) in &mut state.translate {
            keys.down.clear();
            keys.suppressed.clear();
            keys.blocked_until_release = false;
        }
        let _ = state.actions.send(Action::Cancel);
        return false;
    }
    state.event(vk, down).suppress
}
impl Hook {
    pub fn spawn(config: Hotkey, actions: mpsc::Sender<Action>) -> io::Result<Self> {
        let lock_available = Arc::new(AtomicU8::new(0));
        let state = Arc::new(std::sync::Mutex::new(HookState {
            lock_available: lock_available.clone(),
            keys: KeyState::new(&config),
            actions,
            latest: 0,
            capture: None,
            captured_down: BTreeSet::new(),
            translate: Vec::new(),
        }));
        let listener = state.clone();
        thread::Builder::new()
            .name("mac-shortcut".into())
            .spawn(move || unsafe {
                av_run_keys(Arc::as_ptr(&listener).cast_mut().cast(), mac_key)
            })?;
        Ok(Self {
            state,
            lock_available,
        })
    }
    fn control(&self, command: Control) -> Result<(), &'static str> {
        self.state
            .lock()
            .map_err(|_| "hotkey_unavailable")?
            .control(command);
        Ok(())
    }
    // Generated Quartz events explicitly clear physical modifier flags.
    pub fn begin_typing(&self) {}
    pub fn set_lock_available(&self, available: bool, locked: bool) {
        self.lock_available.store(
            if !available {
                0
            } else if locked {
                2
            } else {
                1
            },
            Ordering::Release,
        );
    }

    pub fn configure(&self, hotkey: Hotkey) -> Result<(), &'static str> {
        self.control(Control::Configure(hotkey))
    }

    pub fn configure_translate(
        &self,
        translate: &crate::settings::Translate,
    ) -> Result<(), &'static str> {
        self.control(Control::ConfigureTranslate(translate.clone()))
    }

    pub fn capture(&self, ticket: u64) -> Result<mpsc::Receiver<Captured>, &'static str> {
        let (reply, result) = mpsc::channel();
        self.control(Control::Capture(ticket, reply))?;
        Ok(result)
    }

    pub fn capture_key(&self, ticket: u64, id: &str, down: bool) -> Result<(), &'static str> {
        let code = key_code(id).ok_or("invalid_setting")?;
        self.control(Control::Input(ticket, code, down))
    }

    pub fn cancel_capture(&self, ticket: u64) -> Result<(), &'static str> {
        self.control(Control::Cancel(ticket))
    }
}
