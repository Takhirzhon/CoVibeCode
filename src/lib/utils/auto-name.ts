/**
 * Auto-name gating logic for chat sessions.
 *
 * Extracted as pure functions so the latch/guard semantics can be
 * unit-tested without DOM or Svelte runtime.
 */

/** Derive an auto-name from the first line of a prompt. Truncates at 40 chars. */
export function deriveAutoName(prompt: string): string {
  const firstLine = prompt.split("\n")[0].trim();
  if (!firstLine) return "";
  return firstLine.length > 40 ? firstLine.slice(0, 40) + "…" : firstLine;
}

/** Local Claude chats are titled by the backend (AI title after the first real turn). */
export function hasBackendTitles(run: { agent: string; remote_host_name?: string }): boolean {
  return run.agent === "claude" && !run.remote_host_name;
}

export interface AutoNameState {
  phase: string;
  runId: string | undefined;
  runName: string | undefined;
  prompt: string | undefined;
  autoNameDone: boolean;
  /** True when the backend names this chat, so the prompt must not be saved as its name. */
  backendTitles?: boolean;
}

/**
 * Determine whether auto-name should fire for the current state.
 *
 * Returns `{ fire: true, autoName }` when all conditions are met:
 * - phase is "idle"
 * - run exists with a prompt but no name yet
 * - the backend does not title this run itself
 * - auto-name has not already been attempted for this run (`autoNameDone` is false)
 */
export function shouldAutoName(state: AutoNameState): { fire: boolean; autoName?: string } {
  if (state.phase !== "idle") return { fire: false };
  if (!state.runId) return { fire: false };
  if (state.runName) return { fire: false };
  if (state.backendTitles) return { fire: false };
  if (state.autoNameDone) return { fire: false };
  if (!state.prompt) return { fire: false };

  const autoName = deriveAutoName(state.prompt);
  if (!autoName) return { fire: false };

  return { fire: true, autoName };
}
