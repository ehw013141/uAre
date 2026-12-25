import { listen } from "@tauri-apps/api/event";

let context: AudioContext | null = null;

function audioContext(): AudioContext | null {
  try {
    const Ctor =
      window.AudioContext ??
      (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!Ctor) return null;
    if (!context || context.state === "closed") context = new Ctor();
    return context;
  } catch {
    return null;
  }
}

export function armNotifySound(): void {
  try {
    const audio = audioContext();
    if (!audio) return;
    if (audio.state === "suspended") {
      void audio.resume().catch(() => {});
    }
    const buffer = audio.createBuffer(1, 1, 22050);
    const source = audio.createBufferSource();
    source.buffer = buffer;
    source.connect(audio.destination);
    source.start(0);
  } catch {
    return;
  }
}

function playDrop(): void {
  try {
    const audio = audioContext();
    if (!audio) return;
    if (audio.state === "suspended") {
      void audio
        .resume()
        .then(() => scheduleDrop(audio))
        .catch(() => {});
      return;
    }
    scheduleDrop(audio);
  } catch {
    return;
  }
}

function scheduleDrop(audio: AudioContext): void {
  try {
    const now = audio.currentTime;
    const oscillator = audio.createOscillator();
    const gain = audio.createGain();
    const harmonic = audio.createOscillator();
    const harmonicGain = audio.createGain();
    oscillator.type = "sine";
    oscillator.frequency.setValueAtTime(920, now);
    oscillator.frequency.exponentialRampToValueAtTime(1320, now + 0.04);
    oscillator.frequency.exponentialRampToValueAtTime(680, now + 0.16);
    gain.gain.setValueAtTime(0.0001, now);
    gain.gain.linearRampToValueAtTime(0.35, now + 0.008);
    gain.gain.exponentialRampToValueAtTime(0.0001, now + 0.19);
    harmonic.type = "sine";
    harmonic.frequency.setValueAtTime(1840, now);
    harmonic.frequency.exponentialRampToValueAtTime(2640, now + 0.04);
    harmonic.frequency.exponentialRampToValueAtTime(1360, now + 0.16);
    harmonicGain.gain.setValueAtTime(0.0001, now);
    harmonicGain.gain.linearRampToValueAtTime(0.09, now + 0.008);
    harmonicGain.gain.exponentialRampToValueAtTime(0.0001, now + 0.13);
    oscillator.connect(gain);
    gain.connect(audio.destination);
    harmonic.connect(harmonicGain);
    harmonicGain.connect(audio.destination);
    oscillator.start(now);
    harmonic.start(now);
    oscillator.stop(now + 0.2);
    harmonic.stop(now + 0.14);
    oscillator.onended = () => {
      oscillator.disconnect();
      gain.disconnect();
      harmonic.disconnect();
      harmonicGain.disconnect();
    };
  } catch {
    return;
  }
}

export async function listenNotifySound(): Promise<() => void> {
  try {
    return await listen("uare://notify_sound", () => playDrop());
  } catch {
    return () => {};
  }
}
