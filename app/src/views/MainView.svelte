<!-- 메인: ATEM 연결과 카메라별 탈리 불 상태. 방송 중에 가장 오래 보는 화면이다. -->
<script lang="ts">
  import { api } from "../lib/api";
  import {
    activeDevices,
    aliasOf,
    atemStateText,
    camName,
    currentMode,
    currentSource,
    devicesFor,
    expectedOf,
    inputCount,
    numberPresence,
    remoteNumbers,
    sourceDataPending,
    tallyCardStatus,
    signalOf,
    stateClass,
    stateLabel,
    tableOf,
  } from "../lib/domain";
  import { diagramOf, sourceStatus } from "../lib/link";
  import { connectAtem, receiversLine, startReceiving, stopReceiving } from "../lib/linkActions";
  import PreviousSourceButton from "../components/PreviousSourceButton.svelte";
  import LinkDiagram from "../components/LinkDiagram.svelte";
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
  let linkIp = $state("");
  let chooser = $state(false);

  const snap = $derived(app.snapshot!);
  const atem = $derived(snap.atem);
  const source = $derived(snap.link.source);
  const diagram = $derived(diagramOf(snap));
  const remote = $derived(remoteNumbers(snap));
  const expected = $derived(expectedOf(app.ui));
  const filter = $derived<CardFilter>(app.ui?.device.ui.card_filter ?? (expected.length > 0 ? "used" : "all"));

  const numbers = $derived.by(() => {
    const used = new Set<number>(expected);
    for (const device of activeDevices(snap)) if (device.tally_no) used.add(device.tally_no);
    for (const number of remote) used.add(number);
    const inputs = inputCount(snap) ?? Math.max(8, ...used);
    const all = Array.from({ length: Math.min(inputs, 40) }, (_, i) => i + 1);
    if (filter === "used" && used.size > 0) return [...used].filter((n) => n <= 40).sort((a, b) => a - b);
    return all;
  });
  const cols = $derived(numbers.length <= 8 ? "c4" : numbers.length <= 20 ? "c5" : "c8");
  // 받는 PC의 'ATEM 입력 전체': 카드 하나 = ATEM 입력 하나. 보내는 PC가 따로 보낸 매핑 전 입력별 상태를 쓴다
  // (탈리 불은 보내는 PC가 한 번 매핑한 그대로 나간다).
  const byInput = $derived(!!source && filter === "all");
  // 받는 중인데 보내는 PC의 입력 수·매핑이 아직 없으면 지어내지 않고 '확인 중'으로 둔다.
  const pending = $derived(sourceDataPending(snap));

  function inputCard(n: number) {
    // 보내는 PC가 입력별 상태를 아직 보내지 않았으면(ATEM 연결 없음 등) '모름'이다(대기가 아니다).
    const known = (source?.inputs.length ?? 0) >= n;
    const flags = source?.inputs[n - 1] ?? 0;
    const state = known ? stateClass(flags) : "idle";
    const table = tableOf(snap);
    const slots = table.flatMap((input, i) => (input === n ? [i + 1] : []));
    const on = slots.filter((slot) => devicesFor(snap, slot).length > 0);
    const unknown = slots.some((slot) => numberPresence(snap, slot) === "unknown");
    let tally: { tone: string; text: string; why: string };
    if (slots.length === 0) {
      tally = { tone: "idle", text: "매핑된 탈리 없음", why: "보내는 PC의 매핑에서 이 입력을 보는 탈리가 없습니다" };
    } else if (on.length === slots.length) {
      tally = { tone: "ok", text: `탈리 ${on.join("·")}번 접속`, why: "" };
    } else if (unknown) {
      tally = UNKNOWN_NUMBER;
    } else if (on.length > 0) {
      tally = { tone: "warn", text: `탈리 ${on.length}/${slots.length}대 접속`, why: `접속하지 않은 탈리: ${slots.filter((s) => !on.includes(s)).join("·")}번` };
    } else {
      const wanted = slots.some((slot) => expected.includes(slot));
      tally = wanted
        ? { tone: "bad", text: "탈리 미접속", why: `탈리 ${slots.join("·")}번이 이 PC에 접속하지 않았습니다` }
        : { tone: "idle", text: `탈리 ${slots.join("·")}번 없음`, why: "" };
    }
    return {
      state,
      title: `입력 ${n}`,
      label: known ? stateLabel(flags) : "상태 모름",
      sub: slots.length > 0 ? slots.map((slot) => camName(app.ui, slot)).join(" · ") : "탈리 출력 없음",
      tally,
    };
  }

  const UNKNOWN_NUMBER = { tone: "idle", text: "번호 확인 중", why: "접속한 탈리 중 번호를 아직 읽지 못한 탈리가 있어 이 번호의 접속 여부를 아직 알 수 없습니다" };

  function card(n: number) {
    const flags = snap.tally[n - 1] ?? 0;
    const state = stateClass(flags);
    const input = tableOf(snap)[n - 1] ?? 0;
    const devices = devicesFor(snap, n);
    let tally: { tone: string; text: string; why: string };
    // 탈리 칸은 공통 판정(tallyCardStatus) 하나로: 보내는 쪽은 받는 PC 보고로, 이 PC 장치는 따로 덧붙인다.
    const status = tallyCardStatus(snap, app.ui, n);
    if (status) {
      tally = status.local
        ? { tone: status.tone === "ok" ? "warn" : status.tone, text: `${status.text} · ${status.local}`, why: status.why }
        : status;
    } else {
      const signal = signalOf(devices[0]!, snap, app.history);
      const many = devices.length > 1 ? ` · ${devices.length}대` : "";
      tally = { tone: signal.tone, text: `탈리 접속 · ${signal.text}${many}`, why: signal.why };
    }
    return {
      state,
      label: stateLabel(flags),
      sub: (aliasOf(app.ui, n) ? `CAM ${n} · ` : "") + (pending ? "입력 확인 중" : input ? `ATEM 입력 ${input}` : "입력 없음(꺼짐)"),
      tally,
    };
  }

  function connect(address: string) {
    // 받는 중이면(출처를 ATEM으로 바꾸기) 확인을 받고, ATEM끼리는 0.1.0처럼 바로 연결한다.
    connectAtem(address, () => {
      chooser = false;
      manualIp = "";
    });
  }

  function disconnect() {
    // 확인창을 연 때의 출처. 확인하기 전에 출처가 바뀌었으면 엔진이 끊지 않는다.
    const from = currentSource(snap);
    app.confirm = {
      title: "ATEM 연결을 끊을까요?",
      lines: [
        "연결을 끊으면 모든 탈리가 꺼집니다.",
        ...receiversLine(snap, "탈리도 모두 꺼집니다(연결은 남아 있고, 다시 연결하면 돌아옵니다)."),
        "다시 연결하기 전까지 자동으로 연결하지 않습니다.",
      ],
      confirm: "연결 끊기",
      danger: true,
      run: async () => {
        await app.run(() => api.disconnect(from));
      },
    };
  }

  async function setFilter(value: CardFilter) {
    // 화면 설정이 지금 장비의 것일 때만(다른 장비의 설정을 바꾸지 않게).
    const own = app.uiForCurrentDevice;
    if (!own?.device_key) return;
    const ui = await app.run(() => api.setCardFilter(value, own.device_key!));
    app.acceptUi(ui);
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

{#if source && !chooser}
  <div class="panel atem" data-help="atem" data-link-source>
    <div class="spread">
      <div>
        <div class="row" style="gap:12px">
          <span class="state {sourceStatus(source).tone}">
            {sourceStatus(source).text}
          </span>
          <b class="name">{source.product_name ?? "출처 확인 중"} · {source.peer?.name ?? source.target.ip} 경유</b>
        </div>
        <div class="sub small">
          다른 TallyBridge에서 받는 중 · {source.target.ip} · 입력 {source.input_count ?? "?"}개 ·
          송출 기준 <b class="strong">{currentMode(snap).text}</b> · 번호 매핑과 카메라 이름은 보내는 PC 것{#if source.names_pending} · <span data-names-pending>카메라 이름 확인 중</span>{/if}
        </div>
      </div>
      <div class="row" style="gap:8px;flex:none">
        {#if source.state === "stopped" || source.state === "refused"}
          <button class="btn primary slim" onclick={() => startReceiving(`${source.target.ip}:${source.target.port}`)}>다시 받기</button>
        {/if}
        <PreviousSourceButton />
        <button class="btn slim" onclick={() => (chooser = true)}>ATEM에 직접 연결</button>
        <button class="btn slim" onclick={stopReceiving}>받기 끊기</button>
      </div>
    </div>
  </div>
{:else if atem.state === "connected" && !chooser}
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
    {#if source}
      <div class="spread">
        <span class="state {sourceStatus(source).tone}" data-chooser-source>다른 TallyBridge에서 받기: {sourceStatus(source).text} — {source.peer?.name ?? source.target.ip}</span>
        <button class="btn slim" onclick={() => (chooser = false)}>닫기</button>
      </div>
      <p class="sub" style="margin-top:6px">아래에서 ATEM에 연결하면 받기를 끊고 그 ATEM으로 바꿉니다. 바꾸는 동안 탈리는 꺼집니다.</p>
    {:else if atem.state === "connected"}
      <div class="spread">
        <span class="state ok">연결됨 — {atem.product_name}</span>
        <button class="btn slim" onclick={() => (chooser = false)}>닫기</button>
      </div>
      <p class="sub" style="margin-top:6px">다른 ATEM에 연결하려면 아래에서 고르세요. 바꾸는 동안 탈리는 꺼집니다.</p>
    {:else if atem.target}
      <div class="state {atem.state === 'syncing' ? 'warn' : 'bad'}">{atemStateText[atem.state]} — {atem.target.ip}</div>
      <p class="sub" style="margin-top:6px">
        {atem.state === "syncing"
          ? "ATEM에서 처음 상태를 받는 중입니다. 다 받으면 탈리에 불이 들어옵니다(오래 걸리면 ATEM 전원과 네트워크 선을 확인하세요)."
          : "연결될 때까지 모든 탈리가 꺼져 있습니다. ATEM 전원과 네트워크 선을 확인하세요."}
        {#if atem.last_error}<br />{atem.last_error}{/if}
      </p>
      <div class="row">
        <PreviousSourceButton />
        <button class="btn slim" onclick={disconnect}>연결 끊기</button>
      </div>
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
    <div class="field" style="margin:18px 0 0" data-help="link-receive-main">
      <label for="link-ip">다른 TallyBridge에서 받기</label>
      <form
        class="row"
        onsubmit={(e) => {
          e.preventDefault();
          if (linkIp.trim()) startReceiving(linkIp.trim(), () => ((linkIp = ""), (chooser = false)));
        }}
      >
        <input id="link-ip" type="text" placeholder="예: 100.101.102.103" style="width:240px" bind:value={linkIp} />
        <button class="btn" type="submit" disabled={!linkIp.trim()}>받기 시작</button>
      </form>
      <div class="hint">
        ATEM이 다른 건물(다른 네트워크)에 있을 때, 그 ATEM에 연결된 TallyBridge PC의 Tailscale 주소(100.x)를 넣습니다. 순서는
        <button class="link small" type="button" onclick={() => app.go("link")}>PC 두 대 연결</button> 화면에 있습니다.
      </div>
    </div>
  </div>
{/if}

{#if diagram}
  <div style="margin-top:16px"><LinkDiagram {diagram} compact /></div>
{/if}

<div class="spread" style="margin:16px 0 10px">
  <div class="row" style="gap:16px">
    <h2 style="margin:0">{byInput ? (pending ? "ATEM 입력 확인 중" : `ATEM 입력 ${numbers.length}개`) : `카메라 ${numbers.length}대`}</h2>
    <div class="seg" role="group" aria-label="카드 표시">
      <button class:on={filter === "used"} onclick={() => setFilter("used")}>사용하는 탈리만</button>
      <button class:on={filter === "all"} onclick={() => setFilter("all")}>ATEM 입력 전체</button>
    </div>
  </div>
  <div class="legend"><span class="l-pgm">빨강 = 송출 중</span><span class="l-pvw">초록 = 프리뷰</span><span class="l-idle">회색 = 대기</span></div>
</div>

{#if byInput && pending}
  <p class="sub" style="margin:-4px 0 10px" data-input-pending>
    보내는 PC의 입력 수와 번호 매핑을 아직 받지 못했습니다(연결 확인 중이거나 끊김). 받으면 입력별 상태가 여기에 보입니다.
  </p>
{:else if byInput}
  <p class="sub small" style="margin:-4px 0 10px" data-input-note>
    보내는 PC의 ATEM 입력별 상태(번호 매핑 전)입니다. 탈리 불은 보내는 PC의 번호 매핑대로 나갑니다.
  </p>
{/if}
<div class="cams {cols}" data-help="cards">
  {#each byInput && pending ? [] : numbers as n (n)}
    {#if byInput}
      {@const c = inputCard(n)}
      <div class="cam {c.state}" data-input={n}>
        <div class="cam-head">
          <div class="cam-no">{c.title}</div>
          <div class="cam-in">{c.sub}</div>
        </div>
        <div class="cam-state">{c.label}</div>
        <div class="cam-tally" title={c.tally.why}><span class="state {c.tally.tone}">{c.tally.text}</span></div>
      </div>
    {:else}
      {@const c = card(n)}
      <div class="cam {c.state}" data-cam={n}>
        <div class="cam-head">
          <div class="cam-no">{camName(app.ui, n)}</div>
          <div class="cam-in">{c.sub}</div>
        </div>
        <div class="cam-state">{c.label}</div>
        <div class="cam-tally" title={c.tally.why}><span class="state {c.tally.tone}">{c.tally.text}</span></div>
      </div>
    {/if}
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
