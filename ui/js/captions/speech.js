// The native side keeps the text and approves each segment at most once.
export function captionSpeech(request, play, failed, now = Date.now) {
  let session, last = 0, pending = [], current, epoch = 0, busy = false;

  function stop() {
    epoch++;
    busy = false;
    pending = [];
    current?.stop();
    current = null;
  }

  async function drain() {
    if (busy) return;
    busy = true;
    const generation = epoch;
    try {
      while (generation === epoch && pending.length) {
        const { segment, at } = pending.shift();
        try {
          if (now() - at > 8000) continue;
          const bytes = await request({ session, segment });
          if (generation !== epoch || now() - at > 8000) continue;
          current = play(bytes);
          await current.done;
        } catch (error) {
          if (generation === epoch && error?.code !== "cancelled") {
            stop();
            failed(error);
          }
        } finally {
          // A stopped request can settle after a new session has started playing.
          if (generation === epoch) {
            current?.stop();
            current = null;
          }
        }
      }
    } finally {
      if (generation === epoch) busy = false;
    }
  }

  return {
    stop,
    enqueue(id, segment) {
      if (session !== id) {
        stop();
        session = id;
        last = 0;
      }
      if (segment <= last) return;
      last = segment;
      pending.push({ segment, at: now() });
      // Drop older waiting phrases when the speaker falls behind.
      if (pending.length > 2) pending.shift();
      drain();
    },
  };
}

export function playAudio(url) {
  const audio = new Audio();
  let end;
  const done = new Promise((resolve, reject) => {
    end = resolve;
    audio.onended = resolve;
    audio.onerror = reject;
    audio.src = url;
    audio.play().catch(reject);
  });
  return { done, stop() {
    audio.onended = audio.onerror = null;
    audio.pause();
    audio.removeAttribute("src");
    URL.revokeObjectURL(url);
    end();
  }};
}
