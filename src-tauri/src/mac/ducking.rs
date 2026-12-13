// Restore only the output device we changed and respect manual volume changes.
extern "C" {
    fn av_output_device() -> u32;
    fn av_volume(device: u32, value: *mut f32, set: bool) -> bool;
}
#[derive(Default)]
pub struct Guard(Option<(u32, f32, f32)>);
impl Guard {
    pub fn spawn() -> std::io::Result<Self> {
        Ok(Self::default())
    }
    pub fn duck(&mut self, level: f32) {
        self.restore();
        unsafe {
            let device = av_output_device();
            let mut original = 0.;
            if device == 0 || !av_volume(device, &mut original, false) {
                return;
            }
            let mut next = original * level.clamp(0., 1.);
            if av_volume(device, &mut next, true) {
                self.0 = Some((device, original, next));
            }
        }
    }
    pub fn restore(&mut self) {
        if let Some((device, mut original, expected)) = self.0.take() {
            let mut actual = 0.;
            unsafe {
                if av_volume(device, &mut actual, false) && (actual - expected).abs() < 0.002 {
                    av_volume(device, &mut original, true);
                }
            }
        }
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.restore()
    }
}
