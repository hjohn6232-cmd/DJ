// JSON stores saved in the app data folder (library, soundboard, settings).
import { invoke } from "@tauri-apps/api/core";

export async function readStore<T extends object>(name: string, fallback: T): Promise<T> {
  try {
    const s = await invoke<string | null>("store_read", { name });
    return s ? { ...fallback, ...JSON.parse(s) } : fallback;
  } catch (e) {
    console.error("store_read", name, e);
    return fallback;
  }
}

const pending = new Map<string, { data: unknown; timer: number }>();

const write = (name: string, data: unknown) =>
  invoke("store_write", { name, data: JSON.stringify(data) }).catch((e) => console.error("store_write", name, e));

/** Save soon; repeated calls within the delay are merged into one write. */
export function writeStore(name: string, data: unknown, delay = 400) {
  const p = pending.get(name);
  if (p) clearTimeout(p.timer);
  const timer = window.setTimeout(() => {
    pending.delete(name);
    write(name, data);
  }, delay);
  pending.set(name, { data, timer });
}

/** Write everything still waiting (call before the app closes). */
export async function flushStores() {
  const all = [...pending.entries()];
  pending.clear();
  await Promise.all(all.map(([name, p]) => (clearTimeout(p.timer), write(name, p.data))));
}
