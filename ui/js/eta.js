// Long-transcription countdown (docs/ipc-contract.md, "Transcription time estimate").
// Every action that takes about a second or more shows what is being done and the time left. Past the estimate it
// says so and counts up, so a slow network never looks like a frozen program.

import { t } from "./i18n.js";

const WORTH_ETA_MS = 1200;
const LONG_AUDIO_MS = 30000;

/** True when the wait is worth a name, a time and a bar. A named action always is. */
export function isLong({ eta_ms, audio_ms, activity }) {
  return Boolean(activity) || (typeof eta_ms === "number" && eta_ms >= WORTH_ETA_MS) ||
    (typeof audio_ms === "number" && audio_ms >= LONG_AUDIO_MS);
}

/** A long recording gets a line on Home too. Actions with a text have their name on the indicator only. */
export const isLongRecording = ({ eta_ms, audio_ms, activity }) => !activity && (eta_ms >= 3000 || audio_ms >= LONG_AUDIO_MS);

/**
 * Countdown for one transcription. onTick gets { text, short, progress } about 4 times a second,
 * progress is 0..1 or null when there is no estimate; `late` is true well past the estimate. Returns stop().
 */
export function startCountdown({ eta_ms }, onTick) {
  const start = performance.now();
  const total = typeof eta_ms === "number" ? eta_ms : null;
  const tick = () => {
    const passed = performance.now() - start;
    if (total === null) {
      // Nothing is known about this model yet: the time that passed is still a sign of life.
      onTick({ text: t("eta_unknown"), short: passed >= 1000 ? t("eta_sec", { s: Math.floor(passed / 1000) }) : "", progress: null, late: false });
      return;
    }
    const left = total - passed;
    if (-left > Math.max(1500, total * .35)) {
      onTick({ text: t("long_wait"), short: t("eta_sec", { s: Math.floor(passed / 1000) }), progress: null, late: true });
      return;
    }
    // Past the estimate the bar holds near the end instead of claiming it is done.
    const progress = Math.min(0.96, 1 - Math.max(0, left) / total);
    onTick({
      text: left > 1000 ? t("eta_left", { time: formatLeft(left) }) : t("eta_almost"),
      short: left > 1000 ? formatShort(left) : t("eta_almost_short"),
      progress,
      late: false,
    });
  };
  tick();
  const timer = setInterval(tick, 250);
  return () => clearInterval(timer);
}

/** Compact time for the small indicator: "≈12 с", "≈1:20". */
function formatShort(ms) {
  const s = Math.max(1, Math.round(ms / 1000));
  return "≈" + (s < 60 ? t("eta_sec", { s }) : `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`);
}

function formatLeft(ms) {
  const s = Math.max(1, Math.round(ms / 1000));
  if (s < 60) return t("eta_sec", { s });
  return t("eta_min", { m: Math.floor(s / 60), s: s % 60 });
}
