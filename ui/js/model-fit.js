// Whether a local model suits this computer: its video memory, RAM and processor threads.

const WHISPER = new Set(["base", "small", "medium", "large-v3", "large-v3-turbo"]);

/**
 * null: it runs well. "slow": it works, but slowly. "memory": the computer has too little for it.
 * Measured on one laptop (bench/README.md): a 1.2 GB editor takes 1.4 GB of video memory and up to 2.1 GB
 * of RAM, Parakeet twice its file in RAM. The limits between are estimates from the file size.
 */
export function strain(model, hardware) {
  if (!hardware?.ram_mb) return null;
  const { ram_mb: ram, threads } = hardware, mb = model.size_bytes / 2 ** 20;
  const whisper = WHISPER.has(model.id), llama = /^(edit|translategemma)-/.test(model.id);
  // A Mac shares its memory with the graphics processor and reports no video memory.
  const video = hardware.whisper_gpu ? hardware.vram_mb || (/apple/i.test(hardware.gpu ?? "") ? ram * 0.6 : 0) : 0;
  // 900 MB stay for the desktop and other programs.
  const onCard = (whisper || llama) && video >= mb * 1.15 + 900;
  if ((onCard ? mb + 1024 : mb * 2 + 512) > ram * 0.6) return "memory";
  if (onCard) return null;
  if (threads < 4) return mb > 200 ? "slow" : null;
  // Whisper Turbo needed 62 s for 8 s of speech on a processor. A 2B editor stays under half a second.
  if (whisper) return mb > 500 ? "slow" : null;
  if (llama) return mb > 1500 || (mb > 900 && threads < 8) ? "slow" : null;
  return null;
}
