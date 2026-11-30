<!-- 탈리 목록: 접속한 탈리, 빠진 탈리, 있어야 하는 탈리 정하기. -->
<script lang="ts">
  import { api } from "../lib/api";
  import {
    ago,
    camFull,
    duplicateNumbers,
    expectedOf,
    inputCount,
    expectedSummary,
    missingNumbers,
    productOf,
    signalOf,
    UNSTABLE_SILENCE_MS,
    WEAK_SIGNAL_DBM,
  } from "../lib/domain";
  import { receiverNumbersText, receiverTallyText, talliesHint } from "../lib/link";
  import { app } from "../lib/state.svelte";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";
  import IdentifyBanner from "../components/IdentifyBanner.svelte";
  import IdentifyButton from "../components/IdentifyButton.svelte";
  import { identifyRunning, isRestarting } from "../lib/tallyEdit";
  import { pressIdentifyAll } from "../lib/identifyActions";

  const snap = $derived(app.snapshot!);
  const expected = $derived(expectedOf(app.ui));
  const missing = $derived(missingNumbers(snap, app.ui));
  const duplicates = $derived(duplicateNumbers(snap));
  const hint = $derived(talliesHint(snap));
  const summary = $derived(expectedSummary(snap, app.ui));
  const deviceName = $derived(productOf(snap));
  const choices = $derived(
    Array.from({ length: Math.min(inputCount(snap) ?? Math.max(8, ...expected), 40) }, (_, i) => i + 1),
  );

  const rows = $derived.by(() => {
    const list = [...snap.server.devices].sort(
      (a, b) => (a.tally_no ?? 99) - (b.tally_no ?? 99) || a.ip.localeCompare(b.ip),
    );
    return list;
  });

  async function toggle(n: number) {
    // 지금 장비의 화면 설정을 바탕으로만 고친다(장비가 바뀐 직후 예전 장비의 목록으로 새 장비 설정을 덮지 않게).
    const own = app.uiForCurrentDevice;
    if (!own?.device_key) {
      app.showToast("장비 설정을 불러오는 중입니다. 잠시 뒤 다시 누르세요.");
      return;
    }
    const current = own.device.ui.expected ?? [];
    const next = current.includes(n) ? current.filter((x) => x !== n) : [...current, n];
    const ui = await app.run(() => api.setExpected(next, own.device_key!));
    app.acceptUi(ui);
  }
</script>

<h1>탈리 목록</h1>
<p class="lead">접속한 탈리와 빠진 탈리를 확인합니다.</p>
<WarnStrip skip={["missing", ...duplicates.map((n) => `dup-${n}`)]} />
<IdentifyBanner />

{#if missing.length > 0}
  <Banner kind="red" huge title="{missing.map((n) => camFull(app.ui, n)).join(', ')} 미접속">
    이 탈리가 접속하지 않았습니다. 탈리 전원이 켜져 있는지, LED가 흰색(와이파이를 못 찾음)이나 분홍색(이 PC를 못 찾음)은 아닌지 확인하세요.
  </Banner>
{/if}
{#each duplicates as n (n)}
  <Banner kind="yellow" title="{camFull(app.ui, n)} 번호의 탈리가 2대 이상 접속해 있습니다">
    {rows.filter((d) => d.tally_no === n && d.active_sessions > 0).map((d) => d.ip).join(", ")} 이(가) 같은 번호입니다. 같은 카메라의 불을 함께 켭니다. 의도한 것이 아니면 '탈리 설정'에서 한 대의 탈리 번호를 바꾸세요.
  </Banner>
{/each}
{#if summary.allConfirmed && duplicates.length === 0}
  <Banner kind="info" title="있어야 하는 탈리가 모두 접속해 있습니다">{expected.length}대 중 {expected.length}대 접속</Banner>
{:else if summary.pending.length > 0 && missing.length === 0}
  <Banner kind="info" title="있어야 하는 탈리를 확인하는 중입니다">
    {expected.length}대 중 {summary.confirmed.length}대 확인 · {summary.pending.map((n) => camFull(app.ui, n)).join(", ")}는 아직 확인 중입니다(탈리 번호를 읽는 중이거나 받는 PC가 알려 오는 중).
  </Banner>
{/if}

{#if snap.link.receivers.length > 0}
  <Banner kind="info" title="두 대 연결로 보내는 중: 탈리는 받는 PC에 붙어 있습니다">
    {#each snap.link.receivers as r (`${r.ip}:${r.port}`)}
      <div>{r.name}({r.ip}) — 탈리 {receiverTallyText(r)}{r.reported ? " 접속" : ""}{receiverNumbersText(r) ? ` (${receiverNumbersText(r)})` : ""}</div>
    {/each}
    <div class="small">'있어야 하는 탈리' 판정은 받는 PC가 알려 준 접속 정보로 합니다. 아래 표는 이 PC에 직접 붙은 탈리입니다.</div>
  </Banner>
{/if}

<div class="spread" style="margin-top:28px;margin-bottom:12px">
  <h2 style="margin:0">탈리</h2>
  <div class="row" style="gap:8px">
    <button class="btn" onclick={pressIdentifyAll} disabled={identifyRunning(snap) || !!snap.diag?.running || !rows.some((d) => d.active_sessions > 0 && d.tally_no !== null)} data-identify-all>차례로 모두 켜 보기</button>
    <button class="btn" onclick={() => { app.moveView = "finder"; app.go("move"); }} data-help="find-tallies">탈리 찾기</button>
  </div>
</div>
<div class="panel table" data-help="tally-table">
  <table>
    <thead>
      <tr><th>탈리 번호</th><th>IP 주소</th><th>상태</th><th>신호 세기</th><th>마지막 수신</th><th>끊김 횟수</th><th>실물 확인</th></tr>
    </thead>
    <tbody>
      {#each missing as n (n)}
        <tr><td class="num">{camFull(app.ui, n)}</td><td>—</td><td><span class="state bad">미접속</span></td><td>—</td><td>—</td><td>—</td><td></td></tr>
      {/each}
      {#each rows as device (device.ip)}
        {@const online = device.active_sessions > 0}
        {@const signal = online ? signalOf(device, snap, app.history) : null}
        <tr data-tally-ip={device.ip}>
          <td class="num">
            {#if device.tally_no}{camFull(app.ui, device.tally_no)}{:else}<span data-number-pending>번호 확인 중</span>{/if}
            {#if device.tally_no && duplicates.includes(device.tally_no) && online}<span class="tag warn">번호 중복</span>{/if}
          </td>
          <td>{device.ip}</td>
          <td>
            {#if !online && isRestarting(snap, device)}
              <span class="state warn">재시작 중(설정 저장)</span>
            {:else if !online}
              <span class="state idle">접속 끊김</span>
            {:else if signal && signal.kind === "good"}
              <span class="state ok">접속 · 좋음</span>
            {:else if signal}
              <span class="state {signal.tone}">접속 · {signal.text}</span>
              <div class="sub small">{signal.why}</div>
            {/if}
          </td>
          <td>{online && device.signal_dbm !== null ? `${device.signal_dbm} dBm` : "모름"}</td>
          <td>{ago(device.last_recv_age_ms)}</td>
          <td>{device.disconnect_count}회</td>
          <td>{#if online}<IdentifyButton {device} />{/if}</td>
        </tr>
      {:else}
        {#if missing.length === 0}
          <tr><td colspan="7" class="sub" data-tallies-empty>{hint.empty}</td></tr>
        {/if}
      {/each}
    </tbody>
  </table>
</div>
<p class="sub small" style="margin-top:10px">{hint.footer}</p>
<p class="sub small" style="margin-top:6px">
  <b>불 켜 보기</b> = 그 번호의 탈리(번호가 같은 탈리가 여러 대면 그 탈리들 모두)에 초록 불을 약 4초 동안 깜빡여, 화면의 이 줄이 어느 실물인지 확인합니다. 빨강(송출)은 켜지 않고 ATEM에는 아무것도 보내지 않습니다. 송출·프리뷰 중인 탈리는 켜 볼 수 없습니다.
  <b>번호 확인 중</b> = 탈리가 다시 접속해 번호를 다시 읽는 중입니다(송출 중이면 송출이 끝난 뒤 읽습니다). 이 동안에는 '미접속'으로 경고하지 않습니다.
</p>
<p class="sub small" style="margin-top:6px">
  <b>신호 약함</b> = 와이파이 세기가 {WEAK_SIGNAL_DBM} dBm보다 약함(탈리를 공유기 가까이로).
  <b>불안정</b> = {UNSTABLE_SILENCE_MS / 1000}초 넘게 응답이 없거나, 다시 보낸 횟수가 많거나, 최근에 끊김(세기는 괜찮아도 생길 수 있음).
  신호 세기는 {snap.signal_poll_secs === 0 ? "확인하지 않도록 꺼 두었습니다(설정)" : `${snap.signal_poll_secs}초마다 탈리에서 읽습니다. 송출 중인 탈리는 건너뜁니다`}.
</p>

<h2>있어야 하는 탈리</h2>
<div class="panel" data-help="expected">
  {#if deviceName}
    <p>이 장비(<b>{deviceName}</b>)에서 쓰는 탈리 번호를 눌러 고르세요. 고른 번호의 탈리가 접속하지 않으면 경고하고, 메인 화면의 '사용하는 탈리만'에도 이 번호가 나옵니다. 장비마다 따로 기억합니다.</p>
    <div class="chips">
      {#each choices as n (n)}
        <button class="chip" class:on={expected.includes(n)} onclick={() => toggle(n)} data-expect={n}>{n}</button>
      {/each}
    </div>
    <p class="sub small" style="margin:12px 0 0">지금 고른 번호: {expected.length ? expected.join(", ") : "없음(경고하지 않음)"}</p>
  {:else}
    <p class="sub" style="margin:0">ATEM에 연결하면 그 장비에서 쓰는 탈리 번호를 정할 수 있습니다.</p>
  {/if}
</div>
