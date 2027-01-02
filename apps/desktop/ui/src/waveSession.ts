type WaveSession = { path: string; ids: string[] };

const key = (projectId: string) => "openhighway.waveform." + projectId;

/** The waveform that this project had open before the page was loaded again. */
export function recallWaveform(projectId: string): WaveSession | undefined {
  try {
    const saved = JSON.parse(sessionStorage.getItem(key(projectId)) ?? "null");
    if (typeof saved?.path === "string" && saved.path && Array.isArray(saved.ids))
      return { path: saved.path, ids: saved.ids.filter((id: unknown) => typeof id === "string") };
  } catch { /* Storage can be disabled or hold something else. */ }
}

export function rememberWaveform(projectId: string, session?: WaveSession) {
  try {
    if (session) sessionStorage.setItem(key(projectId), JSON.stringify(session));
    else sessionStorage.removeItem(key(projectId));
  } catch { /* The waveform stays open without being restored later. */ }
}
