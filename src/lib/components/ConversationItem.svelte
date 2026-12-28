<script lang="ts">
  import type { ConversationGroup } from "$lib/utils/sidebar-groups";
  import { TERMINAL_PHASES, canResumeNow } from "$lib/stores";
  import { getNoSessionPersistence } from "$lib/stores/agent-settings-cache.svelte";
  import StatusBadge from "./StatusBadge.svelte";
  import { relativeTime } from "$lib/utils/format";
  import { PLATFORM_PRESETS } from "$lib/utils/platform-presets";
  import { t } from "$lib/i18n/index.svelte";
  import { dbg, dbgWarn } from "$lib/utils/debug";
  import { hasAttention } from "$lib/stores/attention-store.svelte";
  import { hasBackendTitles } from "$lib/utils/auto-name";
  import { maskSecrets } from "$lib/utils/mask-secrets";

  function platformLabel(id: string): string {
    return PLATFORM_PRESETS.find((p) => p.id === id)?.name ?? id;
  }

  let {
    conversation,
    selected = false,
    onclick,
    onresume,
    ondelete,
    onarchive,
    onstop,
  }: {
    conversation: ConversationGroup;
    selected?: boolean;
    onclick?: () => void;
    onresume?: (runId: string, mode: "resume") => void;
    ondelete?: (conversation: ConversationGroup) => void;
    onarchive?: (conversation: ConversationGroup, archived: boolean) => void;
    onstop?: (conversation: ConversationGroup) => void;
  } = $props();

  const run = $derived(conversation.latestRun);
  // Let CSS handle truncation (the title <span> has `truncate`). A hard JS char cap
  // here truncated titles at 28 chars regardless of available width, so they were
  // often cut off well before the rail ran out of room. (#132)
  const label = $derived(maskSecrets(conversation.title));
  // Hovering shows how the chat started, which the short title no longer does.
  const tooltip = $derived.by(() => {
    const prompt = maskSecrets(conversation.runs[conversation.runs.length - 1].prompt.trim());
    if (!prompt || prompt === label) return label;
    return `${label}\n\n${prompt.length > 300 ? prompt.slice(0, 300) + "…" : prompt}`;
  });
  const time = $derived(relativeTime(run.last_activity_at ?? run.started_at));
  const canResume = $derived(
    canResumeNow(run, run.status as any, getNoSessionPersistence(run.agent)),
  );
  const canDelete = $derived(
    conversation.runs.every((r) => TERMINAL_PHASES.includes(r.status as any)),
  );
  // A conversation can't be deleted while any run is still alive (e.g. "idle"/"done").
  // Offer an explicit stop so the user can wind it down to a terminal state first.
  const canStop = $derived(
    conversation.runs.some((r) => !TERMINAL_PHASES.includes(r.status as any)),
  );
  const runCount = $derived(conversation.runs.length);
  const needsAttention = $derived(hasAttention(run.id));
  // Codex completed + resumable → display as "idle"
  const displayStatus = $derived(
    run.status === "completed" && run.conversation_ref?.kind === "codex_thread"
      ? ("idle" as const)
      : run.status,
  );

  // ── Inline rename (self-contained, mirrors RunListItem) ──

  let editing = $state(false);
  let editValue = $state("");
  let editInputEl: HTMLInputElement | undefined = $state();

  function startRename() {
    editValue = conversation.title;
    editing = true;
    requestAnimationFrame(() => {
      editInputEl?.select();
    });
  }

  async function commitRename() {
    editing = false;
    const trimmed = editValue.trim();
    if (trimmed && trimmed !== conversation.title) {
      try {
        const { renameRun } = await import("$lib/api");
        await renameRun(conversation.latestRun.id, trimmed);
        dbg("conv-item", "renamed", {
          runId: conversation.latestRun.id,
          name: trimmed,
        });
        window.dispatchEvent(new Event("ocv:runs-changed"));
      } catch (e) {
        dbgWarn("conv-item", "rename failed", e);
        // runs will refresh on next poll
      }
    }
  }

  let retitling = $state(false);

  async function retitle() {
    if (retitling) return;
    retitling = true;
    try {
      const { regenerateRunTitle } = await import("$lib/api");
      // The new title arrives through the backend's ocv:run-renamed event.
      await regenerateRunTitle(run.id);
    } catch (e) {
      dbgWarn("conv-item", "retitle failed", e);
    } finally {
      retitling = false;
    }
  }

  function cancelRename() {
    editing = false;
  }

  function handleKeydown(e: KeyboardEvent) {
    // Keys pressed on an inner button belong to that button, not to the row.
    if (editing || e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onclick?.();
    }
  }

  function handleClick() {
    if (editing) return;
    onclick?.();
  }
</script>

<div
  class="group relative w-full text-left px-3 py-2 rounded-md transition-colors text-xs cursor-pointer
    {selected
    ? 'bg-sidebar-accent text-sidebar-accent-foreground'
    : 'hover:bg-sidebar-accent/50 text-sidebar-foreground'}"
  role="button"
  tabindex="0"
  onclick={handleClick}
  onkeydown={handleKeydown}
>
  <div class="flex items-center gap-2">
    <div class="flex items-center gap-1.5 min-w-0 flex-1">
      <StatusBadge
        status={displayStatus}
        attention={needsAttention}
        variant="dot"
        class="shrink-0"
      />
      {#if conversation.isFavorite}
        <svg
          class="h-3 w-3 shrink-0 text-yellow-500"
          viewBox="0 0 24 24"
          fill="currentColor"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
        >
          <polygon
            points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"
          />
        </svg>
      {/if}
      {#if editing}
        <input
          bind:this={editInputEl}
          bind:value={editValue}
          class="min-w-0 flex-1 bg-transparent text-xs outline-none border-b border-primary"
          onblur={commitRename}
          onkeydown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              commitRename();
            }
            if (e.key === "Escape") {
              e.preventDefault();
              cancelRename();
            }
            e.stopPropagation();
          }}
          onclick={(e) => e.stopPropagation()}
        />
      {:else}
        <span
          class="truncate"
          title={tooltip}
          ondblclick={(e) => {
            e.stopPropagation();
            startRename();
          }}>{label}</span
        >
      {/if}
    </div>
    {#if runCount > 1}
      <span
        class="inline-flex h-3.5 min-w-[14px] shrink-0 items-center justify-center rounded-full bg-muted px-1 text-[10px] font-medium text-muted-foreground"
        title={t("sidebar_conversations", { count: String(runCount) })}>{runCount}</span
      >
    {/if}
  </div>
  {#if !editing}
    <!-- Actions float over the row on hover/focus, so the title keeps the full width at rest -->
    <div
      class="absolute right-2 top-1 flex items-center gap-0.5 rounded-md border border-border bg-popover px-0.5 text-popover-foreground shadow-sm transition-opacity
        {retitling
        ? ''
        : 'pointer-events-none opacity-0 group-hover:pointer-events-auto group-hover:opacity-100 group-has-[:focus-visible]:pointer-events-auto group-has-[:focus-visible]:opacity-100'}"
    >
      {#if hasBackendTitles(run)}
        <button
          class="p-1 rounded hover:bg-accent text-muted-foreground hover:text-foreground"
          disabled={retitling}
          onclick={(e) => {
            e.stopPropagation();
            void retitle();
          }}
          title={t("sidebar_retitle")}
          aria-label={t("sidebar_retitle")}
        >
          <!-- Sparkle -->
          <svg
            class="h-3.5 w-3.5 {retitling ? 'animate-pulse' : ''}"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            ><path
              d="M12 3l1.9 5.1a3 3 0 0 0 1.8 1.8L21 12l-5.3 2.1a3 3 0 0 0-1.8 1.8L12 21l-1.9-5.1a3 3 0 0 0-1.8-1.8L3 12l5.3-2.1a3 3 0 0 0 1.8-1.8z"
            /></svg
          >
        </button>
      {/if}
      {#if canResume && onresume}
        <button
          class="p-1 rounded hover:bg-accent"
          onclick={(e) => {
            e.stopPropagation();
            onresume(run.id, "resume");
          }}
          title={t("runItem_resumeTitle")}
        >
          <svg
            class="h-3.5 w-3.5"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            ><path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8" /><path
              d="M21 3v5h-5"
            /></svg
          >
        </button>
      {/if}
      {#if canStop && onstop}
        <button
          class="p-1 rounded hover:bg-accent text-muted-foreground hover:text-foreground"
          onclick={(e) => {
            e.stopPropagation();
            onstop(conversation);
          }}
          title={t("sidebar_stop")}
        >
          <!-- Stop (square) -->
          <svg
            class="h-3.5 w-3.5"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="1" /></svg
          >
        </button>
      {/if}
      {#if onarchive}
        <button
          class="p-1 rounded hover:bg-accent text-muted-foreground hover:text-foreground"
          onclick={(e) => {
            e.stopPropagation();
            onarchive(conversation, !conversation.isArchived);
          }}
          title={conversation.isArchived ? t("sidebar_unarchive") : t("sidebar_archive")}
        >
          {#if conversation.isArchived}
            <!-- Unarchive (restore) -->
            <svg
              class="h-3.5 w-3.5"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
              ><polyline points="3 8 3 21 21 21 21 8" /><rect
                x="1"
                y="3"
                width="22"
                height="5"
              /><line x1="12" y1="17" x2="12" y2="11" /><polyline points="9 14 12 11 15 14" /></svg
            >
          {:else}
            <!-- Archive -->
            <svg
              class="h-3.5 w-3.5"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
              ><polyline points="21 8 21 21 3 21 3 8" /><rect
                x="1"
                y="3"
                width="22"
                height="5"
              /><line x1="10" y1="12" x2="14" y2="12" /></svg
            >
          {/if}
        </button>
      {/if}
      {#if canDelete && ondelete}
        <button
          class="p-1 rounded hover:bg-destructive/20 text-muted-foreground hover:text-destructive"
          onclick={(e) => {
            e.stopPropagation();
            ondelete(conversation);
          }}
          title={t("sidebar_deleteConfirm")}
        >
          <svg
            class="h-3.5 w-3.5"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"
            stroke-linecap="round"
            stroke-linejoin="round"
            ><path d="M3 6h18" /><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" /><path
              d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"
            /></svg
          >
        </button>
      {/if}
    </div>
  {/if}
  <div class="mt-0.5 flex items-center gap-2 text-xs text-muted-foreground">
    <div class="flex items-center gap-1.5 min-w-0">
      <StatusBadge
        status={displayStatus}
        attention={needsAttention}
        variant="text"
        class="shrink-0"
      />
      {#if run.agent !== "claude"}
        <span class="shrink-0">&middot; {run.agent}</span>
      {/if}
      {#if run.remote_host_name}
        <svg
          class="h-3 w-3 shrink-0 text-blue-400"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
          ><title>{t("statusbar_sshTitle", { name: run.remote_host_name })}</title><circle
            cx="12"
            cy="12"
            r="10"
          /><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" /><path d="M2 12h20" /></svg
        >
      {/if}
      {#if run.agent !== "codex" && run.platform_id && run.platform_id !== "anthropic"}
        <span class="shrink-0">&middot;</span>
        <span class="truncate">{platformLabel(run.platform_id)}</span>
      {/if}
    </div>
    <span class="ml-auto shrink-0">{time}</span>
  </div>
</div>
