<!-- 위험한 동작의 확인 단계. 무엇이 바뀌는지 문장으로 보여 주고, 버튼 이름은 동작 그대로 쓴다. -->
<script lang="ts">
  import { app } from "../lib/state.svelte";

  let working = $state(false);

  async function confirm() {
    const request = app.confirm;
    if (!request) return;
    working = true;
    try {
      await request.run();
    } finally {
      working = false;
      app.confirm = null;
    }
  }
</script>

{#if app.confirm}
  <div class="overlay" role="dialog" aria-modal="true" aria-label={app.confirm.title}>
    <div class="dialog">
      <h3>{app.confirm.title}</h3>
      {#each app.confirm.lines as line, i (i)}
        <p>{line}</p>
      {/each}
      <div class="actions">
        <button class="btn" disabled={working} onclick={() => (app.confirm = null)}>취소</button>
        <button class="btn {app.confirm.danger ? 'danger' : 'primary'}" disabled={working} onclick={confirm}>
          {working ? "처리 중…" : app.confirm.confirm}
        </button>
      </div>
    </div>
  </div>
{/if}
