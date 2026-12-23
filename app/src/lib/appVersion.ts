import { getVersion } from "@tauri-apps/api/app";

/** "Helix <version>" for the Settings dialog, or null when the version cannot be read. */
export async function versionLabel(): Promise<string | null> {
  try {
    return `Helix ${await getVersion()}`;
  } catch {
    return null;
  }
}
