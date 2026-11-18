<!-- 메인: ATEM 연결과 카메라별 탈리 불 상태. 방송 중에 가장 오래 보는 화면이다. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { activeDevices, aliasOf, atemStateText, camName, devicesFor, expectedOf, signalOf } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import type { CardFilter } from "../lib/types";
  import WarnStrip from "../components/WarnStrip.svelte";
  import Banner from "../components/Banner.svelte";
  import { dismissOnboarding } from "../lib/guide";

  async function openStart() {
    await dismissOnboarding();
    app.helpTopic = "start";
    app.helpStep = 0;
    app.go("help");
  }

  let manualIp = $state("");
  let chooser = $state(false);

  const snap = $derived(app.snapshot!);
  const atem = $derived(snap.atem);
  const expected = $derived(expectedOf(app.ui));
  const filter = $derived<CardFilter>(app.ui?.device.ui.card_filter ?? (expected.length > 0 ? "used" : "all"));

  const numbers = $derived.by(() => {
    const used = new Set<number>(expected);
    for (const device of activeDevices(snap)) if (device.tally_no) used.add(device.tally_no);
    const inputs = atem.input_count ?? Math.max(8, ...used);
    const all = Array.from({ length: Math.min(inputs, 40) }, (_, i) => i + 1);
    if (filter === "used" && used.size > 0) return [...used].filter((n) => n <= 40).sort((a, b) => a - b);
    return all;
  });
  const cols = $derived(numbers.length <= 8 ? "c4" : numbers.length <= 20 ? "c5" : "c8");

  function card(n: number) {
    const flags = snap.tally[n - 1] ?? 0;
    const state = flags & 1 ? "pgm" : flags & 2 ? "pvw" : "idle";
    const input = snap.mapping.table[n - 1] ?? 0;
    const devices = devicesFor(snap, n);
    let tally: { tone: string; text: string; why: string };
    if (devices.length === 0) {
      tally = expected.includes(n)
        ? { tone: "bad", text: "탈리 미접속", why: "있어야 하는 탈리가 접속하지 않았습니다" }
        : { tone: "idle", text: "탈리 없음", why: "" };
    } else {
      const signal = signalOf(devices[0]!, snap, app.history);
      const many = devices.length > 1 ? ` · ${devices.length}대` : "";
      tally = { tone: signal.tone, text: `탈리 접속 · ${signal.text}${many}`, why: signal.why };
    }
    return {
      state,
      label: state === "pgm" ? "송출 중 (PGM)" : state === "pvw" ? "프리뷰 (PVW)" : "대기",
      sub: (aliasOf(app.ui, n) ? `CAM ${n} · ` : "") + (input ? `ATEM 입력 ${input}` : "입력 없음(꺼짐)"),
      tally,
    };
  }

  async function connect(address: string) {
    const ok = await app.run(() => api.connect(address));
    if (ok !== undefined) {
      chooser = false;
      manualIp = "";
      app.showToast(`${address} 에 연결합니다`);
    }
  }

  function disconnect() {
    app.confirm = {
      title: "ATEM 연결을 끊을까요?",
      lines: ["연결을 끊으면 모든 탈리가 꺼집니다.", "다시 연결하기 전까지 자동으로 연결하지 않습니다."],
      confirm: "연결 끊기",
      danger: true,
      run: () => app.run(() => api.disconnect()),
    };
  }

  async function setFilter(value: CardFilter) {
    const ui = await app.run(() => api.setCardFilter(value));
    if (ui) app.ui = ui;
  }
</script>

<h1 style="margin-bottom:14px">메인</h1>
{#if app.ui && !app.ui.settings.onboarding_dismissed}
  <div data-onboarding>
    <Banner kind="info" title="처음이신가요? '처음 시작하기' 도움말을 따라 해 보세요">
      맥 로컬 네트워크 허용 → 맥미니 IP 고정 → ATEM 연결 → 탈리 접속 확인 순서로, 실제 화면에서 누를 곳을 짚어 가며 안내합니다. 도움말은 왼쪽 아래 '도움말'에서 언제든 다시 볼 수 있습니다.
      {#snippet actions()}
        <button class="btn primary slim" onclick={openStart}>처음 시작하기</button>
        <button class="btn slim" onclick={dismissOnboarding}>다시 보지 않기</button>
      {/snippet}
    </Banner>
  </div>
{/if}
<WarnStrip />

{#if atem.state === "connected" && !chooser}
  <div class="panel atem" data-help="atem">
    <div class="spread">
      <div>
        <div class="row" style="gap:12px">
          <span class="state ok">{atemStateText.connected}</span>
          <b class="name">{atem.product_name ?? "이름 모름"}</b>
        </div>
        <div class="sub small">
          {atem.target?.ip} · {atem.origin === "auto" ? "자동으로 찾음" : "직접 연결"} · 입력 {atem.input_count ?? "?"}개 ·
          송출 기준 <b class="strong">{snap.mode === "tlin" ? "전체 탈리" : "M/E 1만"}</b>
        </div>
      </div>
      <div class="row" style="gap:8px;flex:none">
        <button class="btn slim" onclick={() => (chooser = true)}>다른 ATEM에 연결</button>
        <button class="btn slim" onclick={disconnect}>연결 끊기</button>
      </div>
    </div>
  </div>
{:else}
  <div class="panel" data-help="atem">
    {#if atem.state === "connected"}
      <div class="spread">
        <span class="state ok">연결됨 — {atem.product_name}</span>
        <button class="btn slim" onclick={() => (chooser = false)}>닫기</button>
      </div>
      <p class="sub" style="margin-top:6px">다른 ATEM에 연결하려면 아래에서 고르세요. 바꾸는 동안 탈리는 꺼집니다.</p>
    {:else if atem.target}
      <div class="state {atem.state === 'syncing' ? 'warn' : 'bad'}">{atemStateText[atem.state]} — {atem.target.ip}</div>
      <p class="sub" style="margin-top:6px">
        {atem.state === "syncing"
          ? "ATEM에서 처음 상태를 받는 중입니다. 곧 탈리에 불이 들어옵니다."
          : "연결될 때까지 모든 탈리가 꺼져 있습니다. ATEM 전원과 네트워크 선을 확인하세요."}
        {#if atem.last_error}<br />{atem.last_error}{/if}
      </p>
      <div class="row"><button class="btn slim" onclick={disconnect}>연결 끊기</button></div>
    {:else if snap.discovery.candidates.length > 1}
      <div class="state warn">ATEM이 {snap.discovery.candidates.length}대 검색됐습니다</div>
      <p class="sub" style="margin-top:6px">연결할 ATEM을 고르세요. 고른 ATEM은 기억해 두고 다음에도 여기에 연결합니다.</p>
    {:else}
      <div class="state warn">ATEM을 찾는 중</div>
      <p class="sub" style="margin-top:6px">
        같은 네트워크에서 ATEM을 찾고 있습니다. 찾지 못하면 아래에 IP 주소를 직접 입력하세요.
        {#if !snap.discovery.available && snap.discovery.note}<br />자동 검색을 쓸 수 없습니다: {snap.discovery.note}{/if}
      </p>
    {/if}
    {#if snap.discovery.candidates.length > 0}
      <table style="margin:8px 0 18px">
        <thead><tr><th>검색된 ATEM</th><th>IP 주소</th><th></th></tr></thead>
        <tbody>
          {#each snap.discovery.candidates as candidate (candidate.ip)}
            <tr>
              <td><b>{candidate.name}</b></td>
              <td>{candidate.ip}</td>
              <td style="text-align:right">
                <button class="btn primary slim" onclick={() => connect(candidate.ip)}>이 ATEM에 연결</button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
    <div class="field" style="margin:12px 0 0">
      <label for="manual-ip">IP 주소로 직접 연결</label>
      <form class="row" onsubmit={(e) => { e.preventDefault(); if (manualIp.trim()) connect(manualIp.trim()); }}>
        <input id="manual-ip" type="text" placeholder="예: 192.168.10.240" style="width:240px" bind:value={manualIp} />
        <button class="btn" type="submit" disabled={!manualIp.trim()}>연결</button>
      </form>
      <div class="hint">검색에 나오지 않는 ATEM은 ATEM Setup에서 IP 주소를 확인해 입력하세요.</div>
    </div>
  </div>
{/if}

<div class="spread" style="margin:16px 0 10px">
  <div class="row" style="gap:16px">
    <h2 style="margin:0">카메라 {numbers.length}대</h2>
    <div class="seg" role="group" aria-label="카드 표시">
      <button class:on={filter === "used"} onclick={() => setFilter("used")}>사용하는 탈리만</button>
      <button class:on={filter === "all"} onclick={() => setFilter("all")}>ATEM 입력 전체</button>
    </div>
  </div>
  <div class="legend"><span class="l-pgm">빨강 = 송출 중</span><span class="l-pvw">초록 = 프리뷰</span><span class="l-idle">회색 = 대기</span></div>
</div>

<div class="cams {cols}" data-help="cards">
  {#each numbers as n (n)}
    {@const c = card(n)}
    <div class="cam {c.state}" data-cam={n}>
      <div class="cam-head">
        <div class="cam-no">{camName(app.ui, n)}</div>
        <div class="cam-in">{c.sub}</div>
      </div>
      <div class="cam-state">{c.label}</div>
      <div class="cam-tally" title={c.tally.why}><span class="state {c.tally.tone}">{c.tally.text}</span></div>
    </div>
  {/each}
</div>
{#if filter === "used" && expected.length === 0}
  <p class="sub small" style="margin-top:12px">
    '있어야 하는 탈리'를 정하지 않아 접속한 탈리만 보입니다. 탈리 목록 화면에서 정할 수 있습니다.
  </p>
{/if}

<style>
  .atem {
    padding: 12px 20px;
  }

  .name {
    font-size: 17px;
  }

  .legend {
    display: flex;
    gap: 20px;
    font-size: 13px;
    color: var(--sub);
  }

  .legend span::before {
    content: "";
    display: inline-block;
    width: 12px;
    height: 12px;
    border-radius: 2px;
    margin-right: 6px;
    vertical-align: -1px;
  }

  .legend .l-pgm::before {
    background: var(--red);
  }

  .legend .l-pvw::before {
    background: var(--green);
  }

  .legend .l-idle::before {
    background: var(--gray-bg);
    border: 1px solid var(--line-strong);
  }

  .cams {
    display: grid;
    gap: 12px;
  }

  .cams.c4 {
    grid-template-columns: repeat(4, minmax(0, 1fr));
  }

  .cams.c5 {
    grid-template-columns: repeat(5, minmax(0, 1fr));
    gap: 10px;
  }

  .cams.c8 {
    grid-template-columns: repeat(8, minmax(0, 1fr));
    gap: 8px;
  }

  .cam {
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 8px;
    overflow: hidden;
    min-width: 0;
  }

  .cam-head {
    padding: 12px 14px 8px;
  }

  .cam-no {
    font-size: 24px;
    font-weight: 700;
    line-height: 1.15;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .cam-in {
    color: var(--sub);
    font-size: 13px;
    margin-top: 2px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .cam-state {
    padding: 9px 14px;
    font-size: 17px;
    font-weight: 700;
    background: var(--gray-bg);
    color: var(--idle-text);
    white-space: nowrap;
  }

  .cam.pgm .cam-state {
    background: var(--red);
    color: #fff;
  }

  .cam.pvw .cam-state {
    background: var(--green);
    color: #fff;
  }

  .cam.pgm {
    border-color: var(--red);
  }

  .cam.pvw {
    border-color: var(--green);
  }

  .cam-tally {
    padding: 8px 14px 10px;
    font-size: 13px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .c5 .cam-head {
    padding: 7px 10px 4px;
  }

  .c5 .cam-no {
    font-size: 18px;
  }

  .c5 .cam-in {
    font-size: 12px;
    margin-top: 0;
  }

  .c5 .cam-state {
    padding: 4px 10px;
    font-size: 14px;
  }

  .c5 .cam-tally {
    padding: 4px 10px 5px;
    font-size: 12px;
  }

  .c8 .cam-head {
    padding: 6px 8px 3px;
  }

  .c8 .cam-no {
    font-size: 14px;
  }

  .c8 .cam-in {
    font-size: 11px;
  }

  .c8 .cam-state {
    padding: 4px 8px;
    font-size: 12px;
  }

  .c8 .cam-tally {
    padding: 4px 8px 5px;
    font-size: 11px;
  }
</style>
