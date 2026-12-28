import { beforeEach, describe, expect, it } from "vitest";
import type { BusEvent, TaskRun } from "$lib/types";
import type { ConversationGroup } from "$lib/utils/sidebar-groups";
import { _resetForTest, markAttention } from "./attention-store.svelte";
import { NowStore, describeTool, tailLine } from "./now-store.svelte";

const saved = new Map<string, string>();
globalThis.localStorage = {
  getItem: (k: string) => saved.get(k) ?? null,
  setItem: (k: string, v: string) => void saved.set(k, v),
} as Storage;

function chat(id: string, status = "idle", extra: Partial<TaskRun> = {}): ConversationGroup {
  const run = { id, status, cwd: "/p", started_at: "2026-01-01T00:00:00Z", ...extra } as TaskRun;
  return { groupKey: id, runs: [run], title: id, latestRun: run } as ConversationGroup;
}
const ev = (type: string, run_id: string, rest = {}) =>
  ({ type, run_id, ...rest }) as unknown as BusEvent;

function turn(store: NowStore, id: string, said: string, state = "idle") {
  store.handleEvent(ev("user_message", id, { text: "do it" }));
  store.handleEvent(ev("run_state", id, { state: "running" }));
  store.handleEvent(ev("message_complete", id, { text: said }));
  store.handleEvent(ev("run_state", id, { state }));
}
const states = (store: NowStore) => store.items.map((i) => `${i.runId}:${i.state}`);

describe("NowStore", () => {
  let store: NowStore;
  beforeEach(() => {
    saved.clear();
    _resetForTest();
    store = new NowStore();
  });

  it("orders chats by how much they need the user", () => {
    store.setConversations([
      chat("w", "running"),
      chat("f"),
      chat("q"),
      chat("a", "running"),
      chat("seen"),
    ]);
    turn(store, "f", "All done.");
    turn(store, "q", "Deploy it?");
    markAttention("a", "permission");
    expect(states(store)).toEqual([
      "a:approval",
      "q:question",
      "f:finished",
      "w:working",
      "seen:open",
    ]);
    expect(store.waiting).toHaveLength(3);
  });

  it("does not report the chat on screen, and clears one when it is opened", () => {
    store.setConversations([chat("a"), chat("b")]);
    store.setViewing("a");
    turn(store, "a", "Done.");
    turn(store, "b", "Done.");
    expect(states(store)).toEqual(["b:finished", "a:open"]);
    store.setViewing("b");
    expect(store.waiting).toEqual([]);
  });

  it("reports a chat that finishes while the window is not focused", () => {
    store.setConversations([chat("a")]);
    store.setViewing("a");
    store.setViewing("");
    turn(store, "a", "Done.");
    expect(states(store)).toEqual(["a:finished"]);
  });

  it("lists a chat that was only resumed as open, and drops it once stopped", () => {
    store.setConversations([chat("a")]);
    store.handleEvent(ev("run_state", "a", { state: "idle" }));
    expect(states(store)).toEqual(["a:open"]);
    store.setConversations([chat("a", "stopped")]);
    expect(store.items).toEqual([]);
  });

  it("follows the live run of a chat, not just the latest one", () => {
    const both = chat("new", "stopped");
    both.runs.push(chat("old", "running").latestRun);
    store.setConversations([both]);
    expect(states(store)).toEqual(["old:working"]);
  });

  it("remembers unseen chats after a restart, even stopped ones", () => {
    turn(store, "a", "Which option?");
    const restarted = new NowStore();
    restarted.setConversations([chat("a", "stopped")]);
    expect(states(restarted)).toEqual(["a:question"]);
    expect(restarted.items[0].detail).toBe("Which option?");
  });

  it("marks failed turns", () => {
    store.setConversations([chat("a", "failed"), chat("b")]);
    turn(store, "a", "", "failed");
    store.handleEvent(ev("user_message", "b", { text: "x" }));
    store.handleEvent(ev("run_state", "b", { state: "idle", error: "API error" }));
    expect(states(store)).toEqual(["a:failed", "b:failed"]);
  });

  it("shows the current step from streamed tool arguments", () => {
    store.setConversations([chat("a", "running")]);
    store.handleEvent(ev("tool_start", "a", { tool_use_id: "t", tool_name: "Bash", input: null }));
    expect(store.items[0].detail).toBe("Bash");
    for (const part of ['{"command":"npm t', 'est","descri', 'ption":"Run tests"}']) {
      store.handleEvent(ev("tool_input_delta", "a", { tool_use_id: "t", partial_json: part }));
    }
    expect(store.items[0].detail).toBe("Run tests");
  });

  it("tracks sub-agents, including background ones that outlive the turn", () => {
    store.setConversations([chat("a")]);
    store.setViewing("a");
    store.handleEvent(ev("user_message", "a", { text: "x" }));
    for (const id of ["fg", "bg"]) {
      const input = { description: id };
      store.handleEvent(ev("tool_start", "a", { tool_use_id: id, tool_name: "Agent", input }));
    }
    const end = { tool_name: "Agent", status: "success" };
    store.handleEvent(ev("tool_end", "a", { ...end, tool_use_id: "fg" }));
    store.handleEvent(
      ev("tool_end", "a", { ...end, tool_use_id: "bg", tool_use_result: { isAsync: true } }),
    );
    store.handleEvent(ev("run_state", "a", { state: "idle" }));
    expect(store.items[0]).toMatchObject({ state: "working", agents: ["bg"] });
    store.handleEvent(
      ev("task_notification", "a", { status: "completed", data: { tool_use_id: "bg" } }),
    );
    expect(states(store)).toEqual(["a:open"]);
  });

  it("cycles through waiting chats", () => {
    store.setConversations([chat("a"), chat("b")]);
    expect(store.nextWaiting("")).toBeUndefined();
    turn(store, "a", "Done.");
    expect(store.nextWaiting("a")).toBeUndefined();
    turn(store, "b", "Done.");
    const first = store.nextWaiting("")!.runId;
    const second = store.nextWaiting(first)!.runId;
    expect(new Set([first, second])).toEqual(new Set(["a", "b"]));
    expect(store.nextWaiting(second)!.runId).toBe(first);
  });
});

describe("text helpers", () => {
  it("tailLine flattens markdown and keeps the end", () => {
    expect(tailLine("**Done.**\n\nSee [docs](http://x).")).toBe("Done. See docs.");
    const long = tailLine(`${"word ".repeat(100)}Ship it?`);
    expect(long.startsWith("…") && long.endsWith("Ship it?")).toBe(true);
  });

  it("describeTool prefers the description, then the target", () => {
    expect(describeTool("Bash", '{"command":"ls","description":"List \\"x\\""}')).toBe('List "x"');
    expect(describeTool("Edit", '{"file_path":"C:\\\\a\\\\b.ts","old')).toBe("Edit: b.ts");
    expect(describeTool("Bash", '{"command":"ls","descrip')).toBeNull();
  });
});
