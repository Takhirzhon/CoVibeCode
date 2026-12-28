/**
 * Now Store: what every chat is doing at this moment, across all projects.
 *
 * Fed by the event middleware (which sees the events of all runs, not only the open one) and by
 * the layout (the conversation list). Drives the overview on the start screen and the "Now"
 * block in the sidebar, so finished or blocked chats do not have to be searched for.
 */
import type { BusEvent } from "$lib/types";
import type { ConversationGroup } from "$lib/utils/sidebar-groups";
import { dbg, dbgWarn } from "$lib/utils/debug";
import { hasAttention } from "./attention-store.svelte";

const STORAGE_KEY = "ocv:now-unread";
const MAX_TEXT = 200;
/** Tool arguments stream in as JSON fragments; the label sits near the start or end. */
const MAX_INPUT = 8000;

/** Ordered by how much the chat needs the user. */
export type NowState = "approval" | "question" | "failed" | "finished" | "working" | "open";
const ORDER: NowState[] = ["approval", "question", "failed", "finished", "working", "open"];
/** States that need nothing from the user. */
const CALM: NowState[] = ["working", "open"];

export interface NowItem {
  conversation: ConversationGroup;
  runId: string;
  state: NowState;
  /** The current step while working, otherwise the last thing the assistant said. */
  detail: string;
  /** Sub-agents running right now. */
  agents: string[];
  /** When the current state began (ISO). */
  since: string;
}

interface Live {
  startedAt?: string;
  said?: string;
  activity?: string;
  agents: Record<string, string>;
}

interface Unread {
  at: string;
  said: string;
  failed?: boolean;
}

/** One line without markdown noise; keeps the end, where questions and conclusions are. */
export function tailLine(text: string, max = MAX_TEXT): string {
  const flat = text
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/[*_`#>|]+/g, "")
    .replace(/\s+/g, " ")
    .trim();
  return flat.length > max ? `…${flat.slice(-max).replace(/^\S*\s/, "")}` : flat;
}

/** Pull a readable label out of possibly incomplete tool-argument JSON. */
export function describeTool(tool: string, partialJson: string): string | null {
  for (const field of ["description", "file_path", "pattern", "query", "url"]) {
    const m = partialJson.match(new RegExp(`"${field}"\\s*:\\s*"((?:[^"\\\\]|\\\\.)*)"`));
    if (!m) continue;
    let value = m[1];
    try {
      value = JSON.parse(`"${m[1]}"`);
    } catch {
      /* keep the raw text */
    }
    if (field === "description") return value;
    if (field === "file_path") value = value.split(/[\\/]/).pop() ?? value;
    return `${tool}: ${value.slice(0, 100)}`;
  }
  return null;
}

const isAgentTool = (name: string) => name === "Agent" || name === "Task";

export class NowStore {
  private _live = $state<Record<string, Live>>({});
  private _unread = $state<Record<string, Unread>>({});
  private _conversations = $state.raw<ConversationGroup[]>([]);
  /** Tool-argument fragments of running tools. Not reactive: changes far too often. */
  private _inputs = new Map<string, { runId: string; tool: string; json: string }>();
  /** The chat on screen in a focused window; it can not become unread. */
  private _viewing = "";

  constructor() {
    this._load();
  }

  items: NowItem[] = $derived.by(() => {
    const items: NowItem[] = [];
    for (const conversation of this._conversations) {
      const item = this._classify(conversation);
      if (item) items.push(item);
    }
    return items.sort(
      (a, b) =>
        ORDER.indexOf(a.state) - ORDER.indexOf(b.state) ||
        // Longest waiting first, so nothing is forgotten; otherwise the newest first.
        (CALM.includes(a.state) ? b.since.localeCompare(a.since) : a.since.localeCompare(b.since)),
    );
  });

  /** Chats that need the user. */
  waiting: NowItem[] = $derived(this.items.filter((i) => !CALM.includes(i.state)));

  setConversations(conversations: ConversationGroup[]): void {
    this._conversations = conversations;
  }

  /** Report the chat the user is looking at ("" = none, or the window is not focused). */
  setViewing(runId: string): void {
    this._viewing = runId;
    if (runId) this.dismiss(runId);
  }

  dismiss(runId: string): void {
    if (!this._unread[runId]) return;
    delete this._unread[runId];
    this._save();
  }

  dismissConversation(conversation: ConversationGroup): void {
    for (const run of conversation.runs) this.dismiss(run.id);
  }

  /** The chat to jump to next: the first waiting one after `currentRunId`, wrapping around. */
  nextWaiting(currentRunId: string): NowItem | undefined {
    const at = this.waiting.findIndex((i) => i.runId === currentRunId);
    const next = this.waiting[(at + 1) % this.waiting.length];
    return next?.runId === currentRunId ? undefined : next;
  }

  handleEvent(ev: BusEvent): void {
    const top = !("parent_tool_use_id" in ev && ev.parent_tool_use_id);
    switch (ev.type) {
      case "user_message":
        this._begin(ev.run_id);
        break;
      case "message_complete":
        if (top && ev.text.trim()) this._get(ev.run_id).said = tailLine(ev.text);
        break;
      case "tool_start": {
        if (!top) break;
        const live = this._get(ev.run_id);
        live.activity = describeTool(ev.tool_name, JSON.stringify(ev.input ?? {})) ?? ev.tool_name;
        if (isAgentTool(ev.tool_name)) live.agents[ev.tool_use_id] = live.activity;
        this._inputs.set(ev.tool_use_id, { runId: ev.run_id, tool: ev.tool_name, json: "" });
        break;
      }
      case "tool_input_delta": {
        const input = this._inputs.get(ev.tool_use_id);
        if (!input || input.json.length > MAX_INPUT) break;
        input.json += ev.partial_json;
        // Only a closing quote can complete a value.
        if (!ev.partial_json.includes('"')) break;
        const label = describeTool(input.tool, input.json);
        if (!label) break;
        const live = this._get(input.runId);
        if (live.activity !== label) live.activity = label;
        if (ev.tool_use_id in live.agents) live.agents[ev.tool_use_id] = label;
        break;
      }
      case "tool_end": {
        this._inputs.delete(ev.tool_use_id);
        // A background agent keeps running after its launch call returns.
        const result = ev.tool_use_result;
        const launched = result?.isAsync === true || result?.status === "async_launched";
        if (!launched) this._endAgent(ev.run_id, ev.tool_use_id);
        break;
      }
      case "task_notification": {
        const data = ev.data as Record<string, unknown> | undefined;
        const id = (data?.tool_use_id ?? data?.toolUseId) as string | undefined;
        if (id && ["completed", "failed", "stopped"].includes(ev.status)) {
          this._endAgent(ev.run_id, id);
        }
        break;
      }
      case "run_state":
        if (ev.state === "running") {
          if (!this._live[ev.run_id]?.startedAt) this._begin(ev.run_id);
        } else if (ev.state === "idle" || ev.state === "failed") {
          this._finish(ev.run_id, ev.state === "failed" || !!ev.error);
        } else if (ev.state === "stopped" || ev.state === "completed") {
          this._drop(ev.run_id);
        }
        break;
    }
  }

  private _get(runId: string): Live {
    this._live[runId] ??= { agents: {} };
    return this._live[runId];
  }

  private _begin(runId: string): void {
    const live = this._get(runId);
    live.startedAt = new Date().toISOString();
    live.said = undefined;
    live.activity = undefined;
    this.dismiss(runId);
  }

  private _finish(runId: string, failed: boolean): void {
    const live = this._live[runId];
    // Resuming a chat also reports "idle"; only a turn that ran is news.
    if (!live?.startedAt) return;
    live.startedAt = undefined;
    live.activity = undefined;
    if (this._viewing === runId) return;
    this._unread[runId] = {
      at: new Date().toISOString(),
      said: live.said ?? "",
      ...(failed ? { failed } : {}),
    };
    dbg("now", "unread", { runId, failed });
    this._save();
  }

  private _drop(runId: string): void {
    delete this._live[runId];
    for (const [id, input] of this._inputs) if (input.runId === runId) this._inputs.delete(id);
  }

  private _endAgent(runId: string, toolUseId: string): void {
    const agents = this._live[runId]?.agents;
    if (agents && toolUseId in agents) delete agents[toolUseId];
  }

  private _classify(conversation: ConversationGroup): NowItem | null {
    // A resumed chat may be running in an older run than the latest one.
    const pick = (statuses: string[]) => conversation.runs.find((r) => statuses.includes(r.status));
    const run =
      conversation.runs.find((r) => hasAttention(r.id)) ??
      pick(["running", "pending"]) ??
      pick(["idle"]) ??
      conversation.latestRun;
    const live = this._live[run.id];
    const agents = Object.values(live?.agents ?? {});
    const base = { conversation, runId: run.id, agents };
    const lastActivity = run.last_activity_at ?? run.started_at;

    if (hasAttention(run.id)) {
      const detail = live?.activity ?? live?.said ?? "";
      return { ...base, state: "approval", detail, since: lastActivity };
    }
    if (run.status === "running" || run.status === "pending") {
      const detail = live?.activity ?? live?.said ?? "";
      return { ...base, state: "working", detail, since: live?.startedAt ?? lastActivity };
    }
    const unreadRun = conversation.runs.find((r) => this._unread[r.id]);
    if (unreadRun) {
      const unread = this._unread[unreadRun.id];
      const detail = unread.said || tailLine(run.last_message_preview ?? "");
      const state = unread.failed ? "failed" : detail.endsWith("?") ? "question" : "finished";
      return { ...base, state, detail, since: unread.at };
    }
    // The turn is over, but agents it started in the background are not.
    if (run.status === "idle" && agents.length > 0) {
      return { ...base, state: "working", detail: live?.said ?? "", since: lastActivity };
    }
    // Alive, and the user is up to date with it.
    if (run.status === "idle") {
      const detail = live?.said ?? tailLine(run.last_message_preview ?? "");
      return { ...base, state: "open", detail, since: lastActivity };
    }
    return null;
  }

  private _load(): void {
    if (typeof localStorage === "undefined") return;
    try {
      const saved = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}");
      for (const [id, u] of Object.entries(saved as Record<string, Unread>)) {
        if (typeof u?.at === "string" && typeof u?.said === "string") this._unread[id] = u;
      }
    } catch (e) {
      dbgWarn("now", "could not read saved state", e);
    }
  }

  private _save(): void {
    if (typeof localStorage === "undefined") return;
    // Deleted chats must not pile up: keep only the newest entries.
    const newest = Object.entries(this._unread)
      .sort((a, b) => b[1].at.localeCompare(a[1].at))
      .slice(0, 100);
    localStorage.setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(newest)));
  }
}

export const nowStore = new NowStore();
