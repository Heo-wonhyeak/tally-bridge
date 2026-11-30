<!-- 위험한 동작의 확인 단계. 무엇이 바뀌는지 문장으로 보여 주고, 버튼 이름은 동작 그대로 쓴다. -->
<script lang="ts">
  import { app } from "../lib/state.svelte";

  // 승인하면 확인창을 바로 닫는다. 긴 작업(일괄 전송 등)은 뒤의 진행 화면에서 계속되고, 그 화면의 '멈추기' 같은
  // 조작을 바로 누를 수 있다(확인창이 작업이 끝날 때까지 화면을 덮지 않는다). 작업마다 시작 전에 진행 중 표시(busy)를
  // 켜므로 같은 버튼을 다시 누를 수 없고, 서버도 한 번에 한 작업만 받는다.
  function cancel() {
    const request = app.confirm;
    app.confirm = null;
    request?.cancel?.();
  }

  function confirm() {
    const request = app.confirm;
    if (!request) return;
    app.confirm = null;
    void Promise.resolve()
      .then(() => request.run())
      .catch((error: unknown) => app.showToast(String(error)));
  }
</script>

{#if app.confirm}
  <div class="overlay" role="dialog" aria-modal="true" aria-label={app.confirm.title}>
    <div class="dialog">
      <h3>{app.confirm.title}</h3>
      {#each app.confirm.lines as line, i (i)}
        {#if typeof line === "string"}<p>{line}</p>{:else}<p><b>{line.bold}</b></p>{/if}
      {/each}
      <div class="actions">
        <button class="btn" onclick={cancel}>취소</button>
        <button class="btn {app.confirm.danger ? 'danger' : 'primary'}" onclick={confirm}>{app.confirm.confirm}</button>
      </div>
    </div>
  </div>
{/if}
