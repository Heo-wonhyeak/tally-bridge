<!-- 도움말 따라하기: 실제 화면 위에 단계 카드를 띄우고, 눌러야 할 곳을 테두리로 강조한다(화면은 그대로 누를 수 있다). -->
<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import { topicById } from "../lib/help";
  import { backToHelp, moveGuide } from "../lib/guide";
  import { app } from "../lib/state.svelte";

  const topic = $derived(topicById(app.guide?.topic ?? null));
  const index = $derived(app.guide?.step ?? 0);
  const step = $derived(topic?.steps[index]);
  const where = $derived(step ? (Array.isArray(step.where) ? step.where : [step.where]) : []);

  let rect = $state<{ top: number; left: number; width: number; height: number } | null>(null);
  let scrolledFor = "";

  /** 강조할 요소를 찾아 위치를 잰다. 처음 찾았을 때는 화면 가운데로 굴린다. */
  function measure() {
    const selector = step?.target;
    if (!selector || !app.guide) {
      rect = null;
      return;
    }
    const element = document.querySelector<HTMLElement>(selector);
    if (!element) {
      rect = null;
      return;
    }
    const key = `${app.guide.topic}:${app.guide.step}:${app.screen}:${app.moveView}`;
    if (scrolledFor !== key) {
      scrolledFor = key;
      element.scrollIntoView({ block: "center" });
    }
    const box = element.getBoundingClientRect();
    rect = { top: box.top - 6, left: box.left - 6, width: box.width + 12, height: box.height + 12 };
  }

  const timer = setInterval(measure, 200);
  onDestroy(() => clearInterval(timer));

  $effect(() => {
    // 단계·화면이 바뀌면 바로 다시 잰다.
    void app.guide;
    void app.screen;
    void app.moveView;
    // 화면이 그려진 바로 뒤에 잰다(창이 뒤에 있어 애니메이션 프레임이 늦어도 기다리지 않는다).
    void tick().then(measure);
  });
</script>

{#if topic && step}
  {#if rect}
    <div class="ring" style="top:{rect.top}px;left:{rect.left}px;width:{rect.width}px;height:{rect.height}px" aria-hidden="true"></div>
  {/if}
  <div class="card" role="dialog" aria-label="도움말 따라하기" data-guide-card>
    <div class="sub small">도움말 · {topic.title} · 단계 {index + 1} / {topic.steps.length}</div>
    <div class="title">{step.title}</div>
    <div class="label">무엇을 하나요</div>
    <p>{step.what}</p>
    <div class="label">어디를 누르나요</div>
    {#if where.length === 1}
      <p>{where[0]}</p>
    {:else}
      <ul>{#each where as line, i (i)}<li>{line}</li>{/each}</ul>
    {/if}
    <p class="sub small">왜: {step.why}</p>
    {#if step.target && !rect}
      <p class="sub small">{step.missing ?? "강조할 곳이 지금 화면에 보이지 않습니다. 조건에 따라 나타납니다."}</p>
    {:else if step.target}
      <p class="sub small">파란 테두리로 표시한 곳입니다.</p>
    {/if}
    <div class="row" style="gap:8px;margin-top:10px">
      <button class="btn slim" onclick={() => moveGuide(index - 1)} disabled={index === 0}>이전</button>
      <button class="btn slim" onclick={() => moveGuide(index + 1)} disabled={index === topic.steps.length - 1}>다음</button>
      <span style="flex:1"></span>
      <button class="btn slim" onclick={backToHelp}>도움말로 돌아가기</button>
      <button class="btn slim" onclick={() => (app.guide = null)}>닫기</button>
    </div>
  </div>
{/if}

<style>
  .ring {
    position: fixed;
    border: 3px solid var(--accent);
    border-radius: 10px;
    box-shadow: 0 0 0 9999px rgba(15, 16, 18, 0.28);
    pointer-events: none;
    z-index: 15;
  }

  .card {
    position: fixed;
    right: 24px;
    bottom: 24px;
    width: 420px;
    max-width: calc(100vw - 48px);
    max-height: calc(100vh - 48px);
    overflow-y: auto;
    background: var(--panel);
    border: 2px solid var(--accent);
    border-radius: 10px;
    padding: 14px 16px;
    z-index: 18;
  }

  .label {
    font-size: 12px;
    font-weight: 700;
    color: var(--sub);
    margin-top: 6px;
  }

  .title {
    font-size: 17px;
    font-weight: 700;
    margin: 4px 0 6px;
  }

  .card p {
    margin: 0 0 6px;
  }

  .card ul {
    margin: 0 0 6px;
    padding-left: 18px;
  }
</style>
