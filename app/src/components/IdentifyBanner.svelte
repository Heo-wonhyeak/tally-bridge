<!-- 불 켜 보기 진행 띠(한 대 / 차례로 모두). 탈리 목록·탈리 설정·이름·번호 매핑이 함께 쓴다. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { camFull } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import Banner from "./Banner.svelte";

  const identify = $derived(app.snapshot?.identify ?? null);
  const active = $derived(identify?.active ?? null);
  const sweep = $derived(identify?.sweep?.running ? identify.sweep : null);
  const skipped = $derived(
    sweep
      ? sweep.items
          .filter((item) => item.reason === "on_program" || item.reason === "on_preview")
          .map((item) => `${camFull(app.ui, item.tally_no)}(${item.reason === "on_program" ? "송출 중" : "프리뷰 중"})`)
      : [],
  );
</script>

{#if sweep}
  <div data-identify-banner>
    <Banner
      kind="info"
      title="차례로 켜 보는 중: {active ? camFull(app.ui, active.tally_no) : '다음 차례 준비 중'} · 번호 {sweep.total}개 중 {Math.min(sweep.done + 1, sweep.total)}번째"
    >
      번호 순서로 한 대씩 초록 불을 깜빡입니다.{skipped.length ? ` ${skipped.join("·")}은 건너뜁니다.` : ""}
      {#if active && active.same_number > 1}<div>이 번호의 탈리 {active.same_number}대가 함께 깜빡입니다.</div>{/if}
      {#snippet actions()}<button class="btn slim" onclick={() => app.run(() => api.identifyStop())}>중지</button>{/snippet}
    </Banner>
  </div>
{:else if active}
  <div data-identify-banner>
    <Banner kind="info" title="{camFull(app.ui, active.tally_no)}에 초록 불을 깜빡이는 중입니다 · {Math.ceil(active.remaining_ms / 1000)}초 남음">
      {active.same_number > 1 ? `이 번호의 탈리 ${active.same_number}대에 함께 보냅니다.` : "이 탈리 한 대에만 보냅니다."} 다른 탈리와 ATEM에는 아무 변화가 없습니다. 깜빡이는 동안 이 탈리가 실제로 송출·프리뷰가 되면 바로 그만둡니다.
      {#snippet actions()}<button class="btn slim" onclick={() => app.run(() => api.identifyStop())}>중지</button>{/snippet}
    </Banner>
  </div>
{/if}
