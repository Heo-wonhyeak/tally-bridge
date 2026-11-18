<!-- 탈리 목록: 접속한 탈리, 빠진 탈리, 있어야 하는 탈리 정하기. -->
<script lang="ts">
  import { api } from "../lib/api";
  import {
    ago,
    camFull,
    duplicateNumbers,
    expectedOf,
    missingNumbers,
    signalOf,
    UNSTABLE_SILENCE_MS,
    WEAK_SIGNAL_DBM,
  } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";

  const snap = $derived(app.snapshot!);
  const expected = $derived(expectedOf(app.ui));
  const missing = $derived(missingNumbers(snap, app.ui));
  const duplicates = $derived(duplicateNumbers(snap));
  const deviceName = $derived(snap.atem.product_name);
  const choices = $derived(
    Array.from({ length: Math.min(snap.atem.input_count ?? Math.max(8, ...expected), 40) }, (_, i) => i + 1),
  );

  const rows = $derived.by(() => {
    const list = [...snap.server.devices].sort(
      (a, b) => (a.tally_no ?? 99) - (b.tally_no ?? 99) || a.ip.localeCompare(b.ip),
    );
    return list;
  });

  async function toggle(n: number) {
    const next = expected.includes(n) ? expected.filter((x) => x !== n) : [...expected, n];
    const ui = await app.run(() => api.setExpected(next));
    if (ui) app.ui = ui;
  }
</script>

<h1>탈리 목록</h1>
<p class="lead">접속한 탈리와 빠진 탈리를 확인합니다.</p>
<WarnStrip skip={["missing", ...duplicates.map((n) => `dup-${n}`)]} />

{#if missing.length > 0}
  <Banner kind="red" huge title="{missing.map((n) => camFull(app.ui, n)).join(', ')} 미접속">
    이 탈리가 접속하지 않았습니다. 탈리 전원이 켜져 있는지, LED가 흰색(와이파이를 못 찾음)이나 분홍색(이 PC를 못 찾음)은 아닌지 확인하세요.
  </Banner>
{/if}
{#each duplicates as n (n)}
  <Banner kind="yellow" title="{camFull(app.ui, n)} 번호의 탈리가 2대 이상 접속해 있습니다">
    {rows.filter((d) => d.tally_no === n && d.active_sessions > 0).map((d) => d.ip).join(", ")} 이(가) 같은 번호입니다. 같은 카메라의 불을 함께 켭니다. 의도한 것이 아니면 한 대의 탈리 번호를 바꾸세요.
  </Banner>
{/each}
{#if missing.length === 0 && duplicates.length === 0 && expected.length > 0}
  <Banner kind="info" title="있어야 하는 탈리가 모두 접속해 있습니다">{expected.length}대 중 {expected.length}대 접속</Banner>
{/if}

<div class="spread" style="margin-top:28px;margin-bottom:12px">
  <h2 style="margin:0">탈리</h2>
  <button class="btn" onclick={() => { app.moveView = "finder"; app.go("move"); }} data-help="find-tallies">탈리 찾기</button>
</div>
<div class="panel table" data-help="tally-table">
  <table>
    <thead>
      <tr><th>탈리 번호</th><th>IP 주소</th><th>상태</th><th>신호 세기</th><th>마지막 수신</th><th>끊김 횟수</th></tr>
    </thead>
    <tbody>
      {#each missing as n (n)}
        <tr><td class="num">{camFull(app.ui, n)}</td><td>—</td><td><span class="state bad">미접속</span></td><td>—</td><td>—</td><td>—</td></tr>
      {/each}
      {#each rows as device (device.ip)}
        {@const online = device.active_sessions > 0}
        {@const signal = online ? signalOf(device, snap, app.history) : null}
        <tr data-tally-ip={device.ip}>
          <td class="num">
            {device.tally_no ? camFull(app.ui, device.tally_no) : "번호 모름"}
            {#if device.tally_no && duplicates.includes(device.tally_no) && online}<span class="tag warn">번호 중복</span>{/if}
          </td>
          <td>{device.ip}</td>
          <td>
            {#if !online}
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
        </tr>
      {:else}
        {#if missing.length === 0}
          <tr><td colspan="6" class="sub">아직 접속한 탈리가 없습니다. 탈리 설정의 'ATEM switcher IP'에 이 PC의 주소가 들어 있는지 확인하세요(네트워크 화면).</td></tr>
        {/if}
      {/each}
    </tbody>
  </table>
</div>
<p class="sub small" style="margin-top:10px">
  목록에 없는 탈리가 있나요? 와이파이에는 붙어 있지만 예전 중계기 주소를 보고 있는 탈리는 여기 나오지 않습니다. '탈리 찾기'로 같은 네트워크에서 찾아 이 PC로 연결할 수 있습니다.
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
