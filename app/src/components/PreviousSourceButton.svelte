<script lang="ts">
  // '이전 출처로 다시 연결'. 링크·ATEM의 모든 실패 화면이 이 컴포넌트 하나를 쓴다(복구 동작이 화면마다 달라지지 않게).
  // 보일지는 domain.recoveryOffer 하나로 정한다: 엔진이 알려 준 마지막으로 실제 연결됐던 출처가 있고 지금 연결이
  // 실패·대기 중일 때(역할·탭과 무관). 누를 때만 연결한다.
  import { recoveryOffer } from "../lib/domain";
  import { reconnectPrevious } from "../lib/linkActions";
  import { app } from "../lib/state.svelte";

  const previous = $derived(app.snapshot ? recoveryOffer(app.snapshot) : null);
</script>

{#if previous}
  <button class="btn slim" data-reconnect-previous onclick={() => reconnectPrevious(previous)}>이전 출처로 다시 연결: {previous.label}</button>
{/if}
