// Turns raw mic levels into a lively but honest 0..1 signal for the waveform.
// Works whether the backend sends a perceptual dB scale (contract, "Mic level") or a linear one:
// it tracks the room's noise floor and the recent speech peak and scales between the two.

const GATE = 0.02;        // distance above the floor that still counts as silence
const MIN_SPAN = 0.06;    // smallest floor-to-peak span, so room noise is never blown up to full height
const ATTACK = 0.55;      // how fast a bar rises toward a louder sample
const RELEASE = 0.18;     // how fast it falls back
const CURVE = 0.6;        // < 1 lifts quiet speech

export function createLevelShaper() {
  let floor = null;
  let peak = 0;
  let out = 0;

  return {
    reset() { floor = null; peak = 0; out = 0; },
    /** @param {number} raw level from the backend, 0..1 */
    next(raw) {
      const level = Math.max(0, Math.min(1, raw || 0));
      // Floor drops at once to a quieter sample and creeps up slowly, so speech never becomes "floor".
      floor = floor === null ? level : level < floor ? level : floor + (level - floor) * 0.004;
      // Peak jumps to a louder sample and decays over a few seconds.
      peak = Math.max(level, peak * 0.992, floor + MIN_SPAN);
      const above = level - floor;
      let target = above < GATE ? 0 : Math.min(1, (above - GATE) / (peak - floor - GATE)) ** CURVE;
      if (!Number.isFinite(target)) target = 0;
      out += (target - out) * (target > out ? ATTACK : RELEASE);
      return out;
    },
  };
}
