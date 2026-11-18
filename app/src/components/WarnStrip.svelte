<!-- 경고 띠: 가장 급한 것 1개만 보이고 나머지는 "외 n건 보기"로 펼친다. -->
<script lang="ts">
  import { app } from "../lib/state.svelte";
  import { addrSignature, warningsOf } from "../lib/warnings";
  import Banner from "./Banner.svelte";

  let { skip = [] as string[] }: { skip?: string[] } = $props();

  const list = $derived(
    app.snapshot ? warningsOf(app.snapshot, app.ui, app.ackedAddrs).filter((w) => !skip.includes(w.id)) : [],
  );
  const shown = $derived(app.warnOpen ? list : list.slice(0, 1));

  function ackIp() {
    if (app.snapshot) app.ackedAddrs = addrSignature(app.snapshot);
  }
</script>

{#each shown as warning, index (warning.id)}
  <Banner kind={warning.kind} title={warning.title}>
    {warning.body}
    {#snippet actions()}
      {#if warning.go !== app.screen}
        <button class="btn slim" onclick={() => app.go(warning.go)}>{warning.label}</button>
      {/if}
      {#if warning.id === "ip"}
        <button class="btn slim" onclick={ackIp}>확인함</button>
      {/if}
      {#if index === 0 && list.length > 1}
        <button class="btn slim" onclick={() => (app.warnOpen = !app.warnOpen)}>
          {app.warnOpen ? "접기" : `외 ${list.length - 1}건 보기`}
        </button>
      {/if}
    {/snippet}
  </Banner>
{/each}
