// AI (neural) stems: the download panel in Settings → Smart, and the progress
// strip for tracklists being prepared in the background.
import { listen } from "@tauri-apps/api/event";
import { neural, openFolder, toast } from "./api";
import { addSettingsContent, onSettingChange, settings } from "./settings";
import { confirmBox, el } from "./widgets";

const mb = (b: number) => (b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : `${Math.round(b / 1e6)} MB`);

let dlBytes: [number, number] | null = null;
let rerender: (() => void) | null = null;

async function panel(): Promise<HTMLElement> {
  const box = el("div", "set-row neural-box");
  const render = async () => {
    const s = await neural.status().catch(() => null);
    if (!s) return;
    const text = el("div", "set-text");
    const btns = el("div", "neural-btns");
    const btn = (label: string, fn: () => void, danger = false) => {
      const b = el("button", danger ? "small danger" : "small", label);
      b.addEventListener("click", (e) => {
        e.preventDefault();
        fn();
      });
      btns.append(b);
    };
    text.append(el("div", "set-label", "AI stem model"));
    if (s.downloading || dlBytes) {
      const [done, total] = dlBytes ?? [0, s.download_bytes];
      text.append(el("div", "hint", `Downloading… ${mb(done)} of ${mb(total)}`));
      const bar = el("progress");
      bar.max = total;
      bar.value = done;
      text.append(bar);
      btn("Cancel", () => neural.cancelDownload());
    } else if (s.installed) {
      text.append(el("div", "hint", `Installed. Saved stems: ${s.cache_tracks} track${s.cache_tracks === 1 ? "" : "s"}, ${mb(s.cache_bytes)}.${s.queue_left ? ` ${s.queue_left} waiting.` : ""}`));
      btn("Open folder", () => openFolder(s.folder));
      btn("Delete…", async () => {
        if (!(await confirmBox("Delete the AI stem model? Saved stems are kept unless you choose to delete them too.", "Delete model"))) return;
        const cacheToo = s.cache_bytes > 0 && (await confirmBox(`Also delete the ${mb(s.cache_bytes)} of saved stems?`, "Delete stems"));
        await neural.remove(cacheToo).catch((e) => toast(String(e)));
        render();
      }, true);
    } else {
      text.append(el("div", "hint",
        `HT-Demucs by Meta (MIT licence) and Microsoft ONNX Runtime: a one-time ${mb(s.download_bytes)} download, checked against fixed checksums. ` +
        "Needs the Microsoft Visual C++ Redistributable (most PCs have it)."));
      btn("Download", async () => {
        dlBytes = [0, s.download_bytes];
        render();
        try {
          await neural.download();
          toast("AI stems installed.");
          if (settings.stemEngine !== "neural") toast("Choose “AI” under Stem quality to use them.", 5000);
        } catch (e) {
          toast(`AI stems: ${e}`, 6000);
        } finally {
          dlBytes = null;
          render();
        }
      });
    }
    box.replaceChildren(text, btns);
  };
  rerender = () => box.isConnected && render();
  await render();
  return box;
}

/** Bottom strip while a tracklist is being prepared. */
let strip: HTMLElement | null = null;
function showQueue(done: number, total: number, name: string, p: number) {
  if (!name || done >= total) {
    strip?.remove();
    strip = null;
    if (total > 0 && !name) toast(`AI stems ready for ${total} track${total === 1 ? "" : "s"}.`);
    return;
  }
  if (!strip) {
    strip = el("div", "neural-strip");
    document.body.append(strip);
  }
  const stop = el("button", "small", "Stop");
  stop.addEventListener("click", () => neural.cancelQueue());
  strip.replaceChildren(el("span", "", `AI stems ${done + 1}/${total}: ${name} ${Math.round(p * 100)}%`), stop);
}

/** Queue tracks for AI stems (from the library menus). */
export async function prepareNeural(paths: string[]) {
  try {
    const n = await neural.queue(paths);
    toast(n ? `Preparing AI stems for ${n} track${n === 1 ? "" : "s"} in the background.` : "Those tracks already have AI stems.");
  } catch (e) {
    toast(String(e), 5000);
  }
}

export function initNeural() {
  addSettingsContent("Smart", panel);
  const limit = () => neural.cacheLimit(settings.neuralCacheGB).catch(() => {});
  limit();
  onSettingChange((k) => k === "neuralCacheGB" && limit());
  listen<[number, number]>("neural-download", (e) => {
    dlBytes = e.payload;
    rerender?.();
  });
  listen<[number, number, string, number]>("neural-queue", (e) => showQueue(...e.payload));
  listen<string>("neural-error", (e) => toast(`AI stems: ${e.payload}`, 6000));
}
