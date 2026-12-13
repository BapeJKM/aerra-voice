// Long-transcription countdown (docs/ipc-contract.md, "Transcription time estimate").
// Short dictations show nothing extra; long ones show "takes longer than usual" and time left.

import { t } from "./i18n.js";

const LONG_ETA_MS = 3000;
const LONG_AUDIO_MS = 30000;

/** True when a `transcribing` state_changed payload describes a long dictation. */
export function isLong({ eta_ms, audio_ms }) {
  return (typeof eta_ms === "number" && eta_ms >= LONG_ETA_MS) ||
    (typeof audio_ms === "number" && audio_ms >= LONG_AUDIO_MS);
}

/**
 * Countdown for one transcription. onTick gets { text, short, progress } about 4 times a second,
 * progress is 0..1 or null when there is no estimate. Returns stop().
 */
export function startCountdown({ eta_ms }, onTick) {
  const start = performance.now();
  const total = typeof eta_ms === "number" ? eta_ms : null;
  const tick = () => {
    if (total === null) { onTick({ text: t("eta_unknown"), short: "", progress: null }); return; }
    const left = total - (performance.now() - start);
    // Past the estimate the bar holds near the end instead of claiming it is done.
    const progress = Math.min(0.96, 1 - Math.max(0, left) / total);
    onTick({
      text: left > 1000 ? t("eta_left", { time: formatLeft(left) }) : t("eta_almost"),
      short: left > 1000 ? formatShort(left) : t("eta_almost_short"),
      progress,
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
