<!-- 복구 모드: 탈리의 설정용 와이파이(Tally Light setup)로 한 대씩 다시 설정한다. -->
<script lang="ts">
  import { api } from "../../lib/api";
  import { camFull } from "../../lib/domain";
  import { MAX_TALLY_NO, tallyNumberInput } from "../../lib/input";
  import { app } from "../../lib/state.svelte";
  import Banner from "../../components/Banner.svelte";

  const job = $derived(app.job);
  const recovery = $derived(job?.recovery ?? null);
  const preview = $derived(job?.entries[0]);
  const result = $derived(job?.states[0]);
  // type="number" 입력란: Svelte가 숫자(입력함) 또는 null(비움)을 넣는다.
  let expected = $state<number | null>(null);

  const name = (no: number | null | undefined) => (no ? camFull(app.ui, no) : "번호 모름");

  async function read() {
    if (!job) return;
    const n = tallyNumberInput(expected);
    if (n === undefined) {
      app.showToast(`탈리 번호는 1~${MAX_TALLY_NO} 사이의 정수로 넣거나 비워 두세요.`);
      return;
    }
    app.setJob({ ...job, busy: true });
    const updated = await app.run(() => api.recoveryRead(n));
    app.setJob(updated ?? (await api.job().catch(() => null)));
  }

  function send() {
    if (!job || !preview) return;
    app.confirm = {
      title: `${name(preview.tally_no)}에 새 설정을 보낼까요?`,
      lines: [
        `'${job.site_name}' 설정(와이파이 ${preview.new?.wifi_ssid ?? "?"}, 주소 ${preview.new?.static_ip ? preview.new.tally_ip : "자동(DHCP)"})을 보냅니다.`,
        "탈리가 재시작합니다. 보내는 동안 탈리 전원을 끄지 마세요.",
      ],
      confirm: "새 설정 보내기",
      run: async () => {
        app.setJob({ ...job, busy: true });
        const updated = await app.run(() => api.recoverySend());
        app.setJob(updated ?? (await api.job().catch(() => null)));
      },
    };
  }

  async function forget(no: number | null) {
    if (no === null) return;
    const updated = await app.run(() => api.recoveryForget(no));
    if (updated) app.setJob(updated);
  }

  async function close() {
    const ok = await app.run(() => api.closeJob());
    if (ok !== undefined) {
      app.setJob(null);
      app.moveView = "home";
    }
  }

  const errors = $derived(preview ? preview.violations.filter((v) => v.error) : []);
</script>

<div class="spread">
  <h1>{job?.label ?? "복구 모드"}</h1>
  <div class="row" style="gap:8px">
    <button class="btn" onclick={() => (app.moveView = "home")}>목록으로</button>
    {#if job}<button class="btn" onclick={close} disabled={job.busy}>복구 모드 닫기</button>{/if}
  </div>
</div>
<p class="lead">탈리가 와이파이를 못 찾을 때(LED 흰색), 탈리가 켜는 설정용 와이파이 'Tally Light setup'으로 <b>한 대씩</b> 다시 설정합니다.</p>

{#if !job || !recovery}
  <Banner kind="info" title="복구 모드가 열려 있지 않습니다">탈리 장소 이동 화면에서 적용할 장소를 고르고 '복구 모드 열기'를 누르세요.</Banner>
{:else}
  <div class="panel">
    <ol class="guide">
      {#each recovery.guide as step, i (step.id)}
        <li>
          <span class="no" aria-hidden="true">{i + 1}</span>
          <b>{step.title} <span class="tag">{step.actor === "user" ? "사람" : "프로그램"}</span></b>
          <div>{step.detail}</div>
          {#if step.id === "read_and_preview"}
            <div class="row" style="margin-top:8px">
              <input type="number" min="1" max="40" placeholder="번호(선택)" bind:value={expected} style="width:120px" aria-label="이 탈리의 번호(알면)" />
              <button class="btn" onclick={read} disabled={job.busy}>{job.busy ? "읽는 중…" : "탈리 설정 읽기"}</button>
              <span class="sub small">번호를 넣으면 읽은 번호와 다를 때 보내지 않습니다.</span>
            </div>
            {#if preview && !result}
              <div style="margin-top:8px">
                {#if preview.readiness === "read_failed"}
                  <span class="state bad">읽지 못했습니다</span> <span class="small">{preview.read_error}</span>
                {:else}
                  <span class="state {errors.length ? 'bad' : 'ok'}">{name(preview.tally_no)} ({preview.tally_name}) 을 읽었습니다 → 새 주소 {preview.new?.static_ip ? preview.new.tally_ip : "자동(DHCP)"}</span>
                  {#each [...preview.violations].sort((a, b) => Number(b.error) - Number(a.error)) as v, j (j)}<div class="small"><span class="tag {v.error ? 'err' : 'warn'}">{v.error ? "오류" : "경고"}</span> {v.message}</div>{/each}
                {/if}
              </div>
            {/if}
          {:else if step.id === "send"}
            <div class="row" style="margin-top:8px">
              <button class="btn primary" onclick={send} disabled={!recovery.has_preview || errors.length > 0 || preview?.readiness !== "ready" || job.busy}>
                {preview && recovery.has_preview ? `${name(preview.tally_no)}에 새 설정 보내기` : "새 설정 보내기(먼저 위에서 읽으세요)"}
              </button>
              {#if result}
                <span class="state {result.state === 'accepted' ? 'ok' : 'bad'}">{result.state === "accepted" ? "수락됨" : result.state === "rejected" ? "검사에서 막힘" : "실패"}</span>
                <span class="small">{result.message}</span>
              {/if}
            </div>
          {/if}
          {#if i === 4 && result?.state === "accepted"}
            <div class="small" style="margin-top:6px">'수락'은 '도착'이 아닙니다. 탈리 LED와 탈리 목록에서 확인하세요.</div>
          {/if}
        </li>
      {/each}
    </ol>
  </div>
  {#if recovery.done.length > 0 || recovery.uncertain.length > 0}
    <h2>이번 복구에서 보낸 탈리</h2>
    <div class="panel table">
      <table>
        <thead><tr><th>탈리</th><th>새 주소</th><th>결과</th><th></th></tr></thead>
        <tbody>
          {#each recovery.done as t, i (i)}
            <tr><td class="num">{name(t.tally_no)}</td><td>{t.new_ip ?? "자동(DHCP)"}</td><td><span class="state ok">수락됨</span></td><td></td></tr>
          {/each}
          {#each recovery.uncertain as t, i (i)}
            <tr>
              <td class="num">{name(t.tally_no)}</td>
              <td>{t.new_ip ?? "자동(DHCP)"}</td>
              <td><span class="state warn">결과 모름</span><div class="sub small">요청이 나갔지만 답을 받지 못했습니다. 이 주소는 다른 탈리에 주지 않습니다.</div></td>
              <td style="text-align:right"><button class="btn slim" onclick={() => forget(t.tally_no)}>적용 안 됨을 확인함</button></td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
{/if}

<style>
  ol.guide {
    margin: 0;
    padding-left: 0;
    list-style: none;
  }

  ol.guide li {
    padding: 12px 0 12px 44px;
    position: relative;
    border-bottom: 1px solid var(--line);
  }

  ol.guide li:last-child {
    border-bottom: 0;
  }

  ol.guide .no {
    position: absolute;
    left: 0;
    top: 12px;
    width: 28px;
    height: 28px;
    border-radius: 50%;
    background: var(--gray-bg);
    font-weight: 700;
    text-align: center;
    line-height: 28px;
  }

  ol.guide b {
    display: block;
  }
</style>
