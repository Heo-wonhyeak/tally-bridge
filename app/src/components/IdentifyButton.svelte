<!-- '불 켜 보기' 버튼 하나(탈리 목록·탈리 설정·이름·번호 매핑이 함께 쓴다): 누를 수 없으면 이유를 적고, ATEM에
     연결돼 있으면 한 번 확인받는다. 깜빡이는 중인 탈리에는 남은 시간과 '중지'를 보인다. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { pressIdentify } from "../lib/identifyActions";
  import { app } from "../lib/state.svelte";
  import { identifyBlock, identifyRunning, identifyingNumber, readOf } from "../lib/tallyEdit";
  import type { TallyDevice } from "../lib/types";

  // quiet: 누를 수 없는 이유를 이 버튼 아래에 적지 않는다(그 줄에 같은 뜻의 이유가 이미 있을 때).
  let { device, inline = false, quiet = false }: { device: TallyDevice; inline?: boolean; quiet?: boolean } = $props();

  const snap = $derived(app.snapshot!);
  const block = $derived(identifyBlock(snap, device, readOf(app.tallyReads, device)));
  const mine = $derived(device.tally_no !== null && identifyingNumber(snap) === device.tally_no);
  const busy = $derived(identifyRunning(snap));
  const active = $derived(snap.identify?.active ?? null);
</script>

{#if mine && active}
  <span class="state ok" data-identify-running={device.ip}>초록 깜빡이는 중 · {Math.ceil(active.remaining_ms / 1000)}초 남음</span>
  <button class="btn slim" style="margin-left:8px" onclick={() => app.run(() => api.identifyStop())}>중지</button>
{:else}
  <button class="btn slim" disabled={!!block || busy} onclick={() => pressIdentify(device)} data-identify={device.ip}>불 켜 보기</button>
  {#if block && device.active_sessions > 0 && !quiet}
    {#if inline}<span class="sub small"> {block}</span>{:else}<div class="sub small">{block}</div>{/if}
  {/if}
{/if}
