<script lang="ts">
  import { nowStore, type NowItem, type NowState } from "$lib/stores/now-store.svelte";
  import { cwdDisplayLabel, relativeTime } from "$lib/utils/format";
  import { maskSecrets } from "$lib/utils/mask-secrets";
  import { t } from "$lib/i18n/index.svelte";
  import type { MessageKey } from "$lib/i18n/types";

  let {
    variant,
    selectedRunId = "",
    onOpen,
    onOverview,
    onStop,
  }: {
    /** "board" = cards on the start screen, "list" = compact rows in the sidebar. */
    variant: "board" | "list";
    selectedRunId?: string;
    onOpen: (runId: string) => void;
    /** Sidebar only: open the board. */
    onOverview?: () => void;
    onStop?: (item: NowItem) => void;
  } = $props();

  const styles: Record<NowState, { dot: string; text: string; card: string; label: MessageKey }> = {
    approval: {
      dot: "bg-amber-500 animate-pulse",
      text: "text-amber-600 dark:text-amber-400",
      card: "border-amber-500/50",
      label: "now_approval",
    },
    question: {
      dot: "bg-amber-500",
      text: "text-amber-600 dark:text-amber-400",
      card: "border-amber-500/40",
      label: "now_question",
    },
    failed: {
      dot: "bg-red-500",
      text: "text-red-600 dark:text-red-400",
      card: "border-red-500/40",
      label: "now_failed",
    },
    finished: {
      dot: "bg-cyan-500",
      text: "text-cyan-600 dark:text-cyan-400",
      card: "border-cyan-500/40",
      label: "now_finished",
    },
    working: {
      dot: "bg-blue-500 animate-pulse",
      text: "text-blue-600 dark:text-blue-400",
      card: "border-border",
      label: "now_working",
    },
    open: {
      dot: "bg-muted-foreground/50",
      text: "text-muted-foreground",
      card: "border-border",
      label: "now_open",
    },
  };

  const waiting = $derived(nowStore.waiting);
  const working = $derived(nowStore.items.filter((i) => i.state === "working"));
  const open = $derived(nowStore.items.filter((i) => i.state === "open"));
  const dismissable = (item: NowItem) => ["question", "failed", "finished"].includes(item.state);
  const title = (item: NowItem) => maskSecrets(item.conversation.title);
  const project = (item: NowItem) => cwdDisplayLabel(item.conversation.latestRun.cwd);
</script>

{#snippet dismissButton(item: NowItem)}
  <button
    class="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
    title={t("now_dismiss")}
    aria-label={t("now_dismiss")}
    onclick={() => nowStore.dismissConversation(item.conversation)}
  >
    <svg
      class="h-3 w-3"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2"
      stroke-linecap="round"><path d="M18 6 6 18M6 6l12 12" /></svg
    >
  </button>
{/snippet}

{#snippet card(item: NowItem)}
  {@const style = styles[item.state]}
  <div
    class="relative flex min-w-0 flex-col rounded-lg border bg-card text-left transition-colors hover:bg-accent/40 {style.card}"
  >
    <button
      class="flex min-w-0 flex-1 flex-col gap-1.5 rounded-lg p-3 text-left"
      onclick={() => onOpen(item.runId)}
    >
      <span class="flex w-full items-center gap-1.5 pr-6 text-xs">
        <span class="h-2 w-2 shrink-0 rounded-full {style.dot}"></span>
        <span class="shrink-0 font-medium {style.text}">{t(style.label)}</span>
        <span class="truncate text-muted-foreground">&middot; {relativeTime(item.since)}</span>
      </span>
      <span class="line-clamp-2 text-sm font-medium text-foreground">{title(item)}</span>
      {#if item.detail}
        <span class="line-clamp-3 break-words text-xs text-muted-foreground"
          >{maskSecrets(item.detail)}</span
        >
      {/if}
      {#if item.agents.length > 0}
        <span class="flex w-full flex-col gap-0.5 border-l border-border pl-2 text-xs">
          {#each item.agents.slice(0, 4) as agent}
            <span class="truncate text-muted-foreground">↳ {agent}</span>
          {/each}
          {#if item.agents.length > 4}
            <span class="text-muted-foreground"
              >{t("now_moreAgents", { count: String(item.agents.length - 4) })}</span
            >
          {/if}
        </span>
      {/if}
      <span class="mt-auto w-full truncate pt-0.5 text-xs text-muted-foreground/70"
        >{project(item)}</span
      >
    </button>
    <div class="absolute right-2 top-2.5">
      {#if (item.state === "working" || item.state === "open") && onStop}
        <button
          class="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
          title={t("now_stop")}
          aria-label={t("now_stop")}
          onclick={() => onStop(item)}
        >
          <svg
            class="h-3 w-3"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="2"><rect x="6" y="6" width="12" height="12" rx="1" /></svg
          >
        </button>
      {:else if dismissable(item)}
        {@render dismissButton(item)}
      {/if}
    </div>
  </div>
{/snippet}

{#snippet group(label: string, items: NowItem[])}
  {#if items.length > 0}
    <section>
      <h3 class="mb-2 text-xs font-medium text-muted-foreground">
        {label} &middot; {items.length}
      </h3>
      <div class="grid grid-cols-[repeat(auto-fill,minmax(15rem,1fr))] gap-2.5">
        {#each items as item (item.runId)}{@render card(item)}{/each}
      </div>
    </section>
  {/if}
{/snippet}

{#if nowStore.items.length > 0}
  {#if variant === "board"}
    <div class="flex w-full max-w-5xl flex-col gap-5">
      {@render group(t("now_waitingForYou"), waiting)}
      {@render group(t("now_workingNow"), working)}
      {@render group(t("now_openSessions"), open)}
    </div>
  {:else}
    <div class="shrink-0 border-b border-sidebar-border px-2 pb-1.5 pt-1">
      <button
        class="flex w-full items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-sidebar-foreground hover:bg-sidebar-accent/50"
        title={t("now_openOverview")}
        onclick={onOverview}
      >
        {t("now_title")}
        {#if waiting.length > 0}
          <span
            class="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-amber-500/20 px-1 text-[10px] font-semibold text-amber-600 dark:text-amber-400"
            >{waiting.length}</span
          >
        {/if}
        <svg
          class="ml-auto h-3 w-3 text-muted-foreground"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
          ><rect x="3" y="3" width="7" height="7" rx="1" /><rect
            x="14"
            y="3"
            width="7"
            height="7"
            rx="1"
          /><rect x="3" y="14" width="7" height="7" rx="1" /><rect
            x="14"
            y="14"
            width="7"
            height="7"
            rx="1"
          /></svg
        >
      </button>
      <!-- Capped, so the project list below always stays usable -->
      <div class="max-h-[30vh] overflow-y-auto">
        {#each nowStore.items as item (item.runId)}
          {@const style = styles[item.state]}
          <div
            class="group flex items-center gap-1 rounded-md pr-1 {item.runId === selectedRunId
              ? 'bg-sidebar-accent'
              : 'hover:bg-sidebar-accent/50'}"
          >
            <button
              class="flex min-w-0 flex-1 items-center gap-1.5 px-2 py-1 text-left text-xs"
              title={`${t(style.label)}\n${title(item)}\n${maskSecrets(item.detail)}`.trim()}
              onclick={() => onOpen(item.runId)}
            >
              <span class="h-2 w-2 shrink-0 rounded-full {style.dot}"></span>
              <span class="truncate text-sidebar-foreground">{title(item)}</span>
              <span class="ml-auto max-w-[40%] shrink-0 truncate pl-1 text-muted-foreground"
                >{project(item)}</span
              >
            </button>
            {#if dismissable(item)}
              {@render dismissButton(item)}
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}
{/if}
