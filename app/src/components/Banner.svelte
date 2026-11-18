<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    kind = "info",
    title,
    huge = false,
    children,
    actions,
  }: {
    kind?: "red" | "yellow" | "info";
    title: string;
    huge?: boolean;
    children?: Snippet;
    actions?: Snippet;
  } = $props();
</script>

<div class="banner {kind}" class:huge role={kind === "red" ? "alert" : "status"}>
  <div>
    <div class="t">{title}</div>
    {#if children}<div>{@render children()}</div>{/if}
  </div>
  {#if actions}<div class="actions-side">{@render actions()}</div>{/if}
</div>
