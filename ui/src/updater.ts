import { invoke } from "@tauri-apps/api/core";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { relaunch } from "@tauri-apps/plugin-process";
import { check } from "@tauri-apps/plugin-updater";

let busy = false;

/** Checks GitHub Releases for a newer Forge. `manual` surfaces "up to date" and errors. */
export async function checkForUpdates(manual: boolean): Promise<void> {
  if (busy) return;
  busy = true;
  try {
    const update = await check();
    if (!update) {
      if (manual) await message("Forge is up to date.", { title: "Check for Updates" });
      return;
    }
    const yes = await ask(`Forge ${update.version} is available. Install and restart?`, { title: "Update available" });
    if (!yes) return;
    await update.downloadAndInstall();
    await invoke("save_window_state");
    await relaunch();
  } catch (e) {
    if (manual) await message(`Update check failed: ${e instanceof Error ? e.message : String(e)}`, { title: "Check for Updates", kind: "error" });
  } finally {
    busy = false;
  }
}
