<!-- 도움말: 주제별 단계 안내. '이 화면으로 가기'를 누르면 실제 화면에서 눌러야 할 곳을 강조해 보여 준다. -->
<script lang="ts">
  import { HELP_TOPICS, topicById } from "../lib/help";
  import { startGuide } from "../lib/guide";
  import { app } from "../lib/state.svelte";

  const topic = $derived(topicById(app.helpTopic) ?? HELP_TOPICS[0]!);
  const index = $derived(Math.min(app.helpStep, topic.steps.length - 1));
  const step = $derived(topic.steps[index]!);
  const where = $derived(Array.isArray(step.where) ? step.where : [step.where]);

  function pick(id: string) {
    app.helpTopic = id;
    app.helpStep = 0;
  }
</script>

<h1>도움말</h1>
<p class="lead">주제를 고르면 단계별로 안내합니다. '이 화면으로 가기'를 누르면 실제 화면으로 가서 눌러야 할 곳을 표시합니다.</p>

<div class="help">
  <nav class="topics" aria-label="도움말 주제">
    {#each HELP_TOPICS as t, i (t.id)}
      <button class:on={t.id === topic.id} onclick={() => pick(t.id)} data-topic={t.id}>
        <b>{i + 1}. {t.title}</b>
        <span class="sub small">{t.summary}</span>
      </button>
    {/each}
  </nav>

  <div class="detail">
    <h2 style="margin-top:0">{HELP_TOPICS.indexOf(topic) + 1}. {topic.title}</h2>
    <p class="sub" style="margin-top:-6px" data-help-progress>단계 {index + 1} / {topic.steps.length}</p>
    <ol class="steps">
      {#each topic.steps as s, i (i)}
        <li class:now={i === index} class:done={i < index}>{i + 1}. {s.title}</li>
      {/each}
    </ol>

    <div class="panel step" data-help-step={index}>
      <h3>{step.title}</h3>
      <div class="block"><div class="label">무엇을 하나요</div><p>{step.what}</p></div>
      <div class="block"><div class="label">왜 하나요</div><p>{step.why}</p></div>
      <div class="block">
        <div class="label">어디를 누르나요</div>
        {#if where.length === 1}
          <p>{where[0]}</p>
        {:else}
          <ul>{#each where as line, i (i)}<li>{line}</li>{/each}</ul>
        {/if}
      </div>
      <div class="actions">
        <button class="btn" onclick={() => (app.helpStep = index - 1)} disabled={index === 0}>이전</button>
        <button class="btn" onclick={() => (app.helpStep = index + 1)} disabled={index === topic.steps.length - 1}>다음</button>
        <span class="grow"></span>
        {#if step.go}
          <button class="btn primary" onclick={() => startGuide(topic.id, index)}>이 화면으로 가기</button>
        {:else}
          <span class="sub small">이 단계는 탈리나 PC에서 직접 하는 일이라 갈 화면이 없습니다.</span>
        {/if}
      </div>
    </div>
  </div>
</div>

<style>
  .help {
    display: grid;
    grid-template-columns: 280px minmax(0, 1fr);
    gap: 24px;
    align-items: start;
  }

  .topics {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .topics button {
    text-align: left;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 10px 12px;
    cursor: pointer;
    display: flex;
    flex-direction: column;
    gap: 2px;
    color: var(--text);
  }

  .topics button:hover {
    border-color: var(--line-strong);
  }

  .topics button.on {
    background: var(--strong-bg);
    border-color: var(--strong-bg);
    color: var(--strong-fg);
  }

  .topics button.on .sub {
    color: var(--strong-fg);
    opacity: 0.8;
  }

  .step h3 {
    margin: 0 0 14px;
    font-size: 20px;
  }

  .block + .block {
    margin-top: 14px;
  }

  .label {
    font-size: 13px;
    font-weight: 700;
    color: var(--sub);
    margin-bottom: 4px;
  }

  .block p {
    margin: 0;
  }

  .block ul {
    margin: 0;
    padding-left: 20px;
  }

  .block li + li {
    margin-top: 4px;
  }

  .grow {
    flex: 1;
  }
</style>
