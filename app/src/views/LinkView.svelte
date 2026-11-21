<!-- PC 두 대 연결: 이 PC가 ATEM 쪽(보내는 쪽)인지 탈리 쪽(받는 쪽)인지 고르고, 쪽마다 할 일을 순서대로 보여 준다. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { ago, atemStateText, recoveryOffer } from "../lib/domain";
  import {
    diagramOf,
    lanAddrs,
    linkAddressText,
    linkMessages,
    localTallyCount,
    roleOf,
    tailscaleAddrs,
    receiverNumbersText,
    receiverTallyText,
    tallyLanAddress,
    type LinkSide,
  } from "../lib/link";
  import { kickReceiver, setSending, startReceiving, stopReceiving } from "../lib/linkActions";
  import PreviousSourceButton from "../components/PreviousSourceButton.svelte";
  import { app } from "../lib/state.svelte";
  import Banner from "../components/Banner.svelte";
  import LinkDiagram from "../components/LinkDiagram.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";

  const snap = $derived(app.snapshot!);
  const recovery = $derived(recoveryOffer(snap));
  const role = $derived(roleOf(snap));
  const side = $derived<LinkSide | null>(app.linkSide ?? (role === "none" ? null : role));
  const diagram = $derived(diagramOf(snap, side));
  const messages = $derived(linkMessages(snap));
  const tailscale = $derived(tailscaleAddrs(snap));
  const lan = $derived(lanAddrs(snap));
  const source = $derived(snap.link.source);
  const receivers = $derived(snap.link.receivers);
  const ownTallies = $derived(localTallyCount(snap));
  const lanForTally = $derived(tallyLanAddress(snap));
  const socket = $derived(snap.link.socket);
  let address = $state("");

  const stateText: Record<string, string> = {
    connecting: "연결하는 중",
    handshaking: "TallyBridge인지 확인하는 중",
    connected: "받는 중",
    no_answer: "응답 없음",
    refused: "거절됨(잠시 뒤 다시 시도)",
    reconnecting: "끊김 — 다시 연결하는 중",
    stopped: "멈춤",
  };

  async function copy(value: string) {
    const ok = await app.run(() => api.copy(value));
    if (ok !== undefined) app.showToast(`${value} 을(를) 복사했습니다`);
  }

  function choose(value: LinkSide) {
    app.linkSide = value;
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const value = address.trim();
    if (value) startReceiving(value, () => (address = ""));
  }

  function openFinder() {
    app.moveView = "finder";
    app.go("move");
  }
</script>

<h1>PC 두 대 연결</h1>
<p class="lead">
  ATEM이 다른 건물(다른 네트워크)에 있을 때, ATEM 옆 PC의 TallyBridge가 탈리 불 상태를 탈리가 있는 건물 PC의 TallyBridge로 보냅니다. 두 PC는 Tailscale로 이어집니다.
</p>
<WarnStrip skip={messages.map((m) => m.id)} />

{#if diagram}
  <LinkDiagram {diagram} />
{/if}

{#if recovery}
  <!-- 지금 연결이 실패·대기 중이고 이전 출처가 있으면 역할 탭과 무관하게 여기서 복구할 수 있다(메인과 같은 컴포넌트). -->
  <div class="row recovery" data-recovery>
    <span class="state bad">
      {#if snap.link.source}다른 TallyBridge({snap.link.source.peer?.name ?? snap.link.source.target.ip}): {stateText[snap.link.source.state]}{:else if snap.atem.target}ATEM {snap.atem.target.ip}: {atemStateText[snap.atem.state]}{/if}
    </span>
    <PreviousSourceButton />
  </div>
{/if}

{#if messages.length > 0}
  <h2 style="margin-top:8px">지금 알릴 것</h2>
  {#each messages as message (message.id)}
    <div data-link-message={message.id}>
      <Banner kind={message.kind} title={message.title}>
        {message.body}
        {#if message.fix.length > 0}
          <ol class="fix">{#each message.fix as line, i (i)}<li>{line}</li>{/each}</ol>
        {/if}
      </Banner>
    </div>
  {/each}
{/if}

<h2>1. 이 PC는 어느 쪽인가요?</h2>
<div class="sides" data-help="link-side">
  <button class="choice" class:on={side === "sender"} onclick={() => choose("sender")} data-side="sender">
    <div>
      <b>ATEM 쪽 PC (보내는 쪽)</b>
      <span class="sub small">ATEM이 랜선으로 연결된 PC입니다. 예: 청년부 맥미니. 이 PC는 ATEM에 연결하고, 탈리는 붙이지 않습니다.</span>
    </div>
  </button>
  <button class="choice" class:on={side === "receiver"} onclick={() => choose("receiver")} data-side="receiver">
    <div>
      <b>탈리 쪽 PC (받는 쪽)</b>
      <span class="sub small">탈리들이 와이파이로 붙는 PC입니다. 예: 비전홀 윈도우 PC. 이 PC는 보내는 PC의 주소를 넣어 받습니다.</span>
    </div>
  </button>
</div>
{#if role !== "none" && side && side !== role}
  <p class="sub small" style="margin-top:8px">
    지금 이 PC는 {role === "receiver" ? "받는 쪽으로 받고 있습니다" : "보내는 쪽으로 보내고 있습니다"}. 다른 쪽 안내를 보고 있습니다.
  </p>
{/if}

{#if side === "sender"}
  <h2>2. ATEM 쪽 PC에서 할 일</h2>
  <ol class="todo">
    <li data-help="link-send"><span class="n" aria-hidden="true">1</span>
      <div class="step-head">
        <b>이 PC에서 보내기 켜기</b>
        {#if snap.link.send_enabled}<span class="state ok">보내기 켜짐</span>{:else}<span class="state warn">보내기 꺼짐</span>{/if}
      </div>
      <p class="sub">켜야 다른 TallyBridge(받는 PC)가 이 PC에서 탈리 불 상태·카메라 이름을 받을 수 있습니다. 끄면 붙어 있던 받는 PC의 탈리가 모두 꺼집니다. 다음 실행 때도 기억합니다.</p>
      {#if snap.link.send_enabled}
        <button class="btn slim" onclick={() => setSending(false)} data-link-send>보내기 끄기</button>
      {:else}
        <button class="btn primary slim" onclick={() => setSending(true)} data-link-send>보내기 켜기</button>
      {/if}
    </li>
    <li data-help="link-tailscale"><span class="n" aria-hidden="true">2</span>
      <div class="step-head">
        <b>Tailscale 설치·로그인</b>
        {#if tailscale.length > 0}<span class="state ok">Tailscale 주소 있음</span>{:else}<span class="state bad">Tailscale 주소 없음</span>{/if}
      </div>
      <p class="sub">두 PC 모두 Tailscale을 설치하고 <b class="strong">같은 계정</b>으로 로그인합니다.
        {#if tailscale.length === 0}이 PC에서 Tailscale 주소(100.x)를 찾지 못했습니다. Tailscale이 설치돼 있지 않거나 로그인하지 않았습니다.{/if}
      </p>
    </li>
    <li><span class="n" aria-hidden="true">3</span>
      <div class="step-head">
        <b>이 PC를 ATEM에 연결</b>
        {#if snap.atem.state === "connected"}<span class="state ok">연결됨 — {snap.atem.product_name}</span>
        {:else if snap.atem.target}<span class="state bad">ATEM에 다시 연결하는 중</span>
        {:else}<span class="state bad">ATEM 연결 안 됨</span>{/if}
      </div>
      <p class="sub">메인 화면에서 ATEM에 연결합니다. 번호 매핑과 카메라 이름은 이 PC(보내는 쪽)에서 정하고 한 번만 적용합니다.</p>
      {#if snap.atem.state !== "connected"}<button class="btn slim" onclick={() => app.go("main")}>메인에서 ATEM 연결</button>{/if}
    </li>
    <li data-help="link-address"><span class="n" aria-hidden="true">4</span>
      <div class="step-head"><b>받는 PC에 이 PC 주소 알려 주기</b>
        {#if socket.state === "listening"}<span class="state ok">받을 준비됨(UDP {snap.link.port})</span>
        {:else if socket.state === "bind_failed"}<span class="state bad">포트를 열지 못함</span>{/if}
      </div>
      {#if socket.state === "bind_failed"}<p class="sub">{socket.message}</p>{/if}
      {#if tailscale.length > 0}
        {#each tailscale as ip (ip)}
          <div class="addr-big">
            <span class="label small">Tailscale 주소(다른 건물에서 넣을 값)</span>
            <span class="value" data-link-address>{linkAddressText(ip, snap)}</span>
            <button class="btn slim" onclick={() => copy(linkAddressText(ip, snap))}>복사</button>
          </div>
        {/each}
      {:else}
        <Banner kind="yellow" title="이 PC의 Tailscale 주소가 없습니다">
          Tailscale이 설치돼 있지 않거나 로그인하지 않았습니다. Tailscale을 켜고 받는 PC와 같은 계정으로 로그인하면 여기에 100.x 주소가 나타납니다.
        </Banner>
      {/if}
      <div class="lan">
        <span class="sub small">랜 주소(같은 건물·같은 공유기일 때만):</span>
        {#each lan as addr (addr.name + addr.ip)}
          <span class="lan-item"><b>{linkAddressText(addr.ip, snap)}</b> <span class="sub small">{addr.name}</span>
            <button class="link small" onclick={() => copy(linkAddressText(addr.ip, snap))}>복사</button></span>
        {:else}<span class="sub small">없음</span>{/each}
      </div>
    </li>
    <li><span class="n" aria-hidden="true">5</span>
      <div class="step-head"><b>받는 PC에서 받기 시작</b>
        {#if receivers.length > 0}<span class="state ok">받는 PC {receivers.length}대</span>{:else}<span class="state idle">아직 없음</span>{/if}
      </div>
      <p class="sub">받는 PC의 TallyBridge에서 'PC 두 대 연결' → '탈리 쪽 PC' → 위 주소를 넣고 '받기 시작'을 누릅니다(메인의 '다른 TallyBridge에서 받기'도 같습니다).</p>
    </li>
    <li><span class="n" aria-hidden="true">6</span>
      <div class="step-head"><b>탈리는 받는 PC로</b>
        {#if ownTallies === 0}<span class="state ok">이 PC 탈리 0대(정상)</span>{:else}<span class="state warn">이 PC에 탈리 {ownTallies}대</span>{/if}
      </div>
      <p class="sub">탈리 설정의 ATEM switcher IP는 받는 PC 주소여야 합니다. 받는 PC에서 '탈리 찾기' → '이 PC로 연결'로 맞춥니다.</p>
    </li>
  </ol>

  <h2>받는 PC</h2>
  <div class="panel table" data-help="link-receivers">
    {#if receivers.length === 0}
      <p class="sub" style="margin:8px 4px">아직 이 PC에서 받는 PC가 없습니다.</p>
    {:else}
      <table>
        <thead><tr><th>이름</th><th>주소</th><th>그 PC의 탈리</th><th>버전</th><th>마지막 수신</th><th></th></tr></thead>
        <tbody>
          {#each receivers as r (`${r.ip}:${r.port}`)}
            <tr data-receiver={r.ip}>
              <td><b>{r.name}</b>{#if r.reported && r.sees_atem}<br /><span class="tag warn">그 PC 쪽에서 ATEM이 보임</span>{/if}</td>
              <td>{r.ip}</td>
              <td>{#if !r.reported}<span class="state idle">확인 중</span>{:else if r.tally_count > 0}<span class="state {r.tally_unknown > 0 ? 'warn' : 'ok'}">{receiverTallyText(r)} 접속</span>{:else}<span class="state bad">0대</span>{/if}
                {#if receiverNumbersText(r)}<br /><span class="sub small">{receiverNumbersText(r)}</span>{/if}</td>
              <td>{r.app_version}{#if r.version_mismatch} <span class="tag warn">버전 다름</span>{/if}</td>
              <td>{ago(r.last_recv_age_ms)}</td>
              <td style="text-align:right">{#if app.isKicking(r.install)}<button class="btn slim" disabled>끊는 중…</button>{:else}<button class="btn slim" onclick={() => kickReceiver(r.name, r.ip, r.port, r.install)}>끊기</button>{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  </div>
{:else if side === "receiver"}
  <h2>2. 탈리 쪽 PC에서 할 일</h2>
  <ol class="todo">
    <li data-help="link-tailscale"><span class="n" aria-hidden="true">1</span>
      <div class="step-head">
        <b>Tailscale 설치·로그인</b>
        {#if tailscale.length > 0}<span class="state ok">Tailscale 주소 {tailscale.join(", ")}</span>{:else}<span class="state bad">Tailscale 주소 없음</span>{/if}
      </div>
      <p class="sub">보내는 PC와 <b class="strong">같은 계정</b>으로 로그인합니다.
        {#if tailscale.length === 0}이 PC에서 Tailscale 주소(100.x)를 찾지 못했습니다. Tailscale이 설치돼 있지 않거나 로그인하지 않았습니다.{/if}
      </p>
    </li>
    <li data-help="link-receive"><span class="n" aria-hidden="true">2</span>
      <div class="step-head">
        <b>보내는 PC의 주소를 넣고 받기 시작</b>
        {#if source}<span class="state {source.state === 'connected' ? 'ok' : source.state === 'connecting' || source.state === 'handshaking' ? 'warn' : 'bad'}">{stateText[source.state]}</span>{/if}
      </div>
      {#if source}
        <p class="sub">
          {source.peer?.name ?? source.target.ip} ({source.target.ip}{source.target.port !== 9911 ? `:${source.target.port}` : ""})에서 {source.state === "connected" ? "받고 있습니다" : "받으려고 합니다"}.
          {#if source.product_name}출처: <b class="strong">{source.product_name}</b>.{/if}
        </p>
        <div class="row">
          {#if source.state === "stopped" || source.state === "refused"}
            <button class="btn primary slim" onclick={() => startReceiving(`${source.target.ip}:${source.target.port}`)}>다시 받기</button>
          {/if}
          <button class="btn slim" onclick={stopReceiving}>받기 끊기</button>
        </div>
      {:else}
        <p class="sub">보내는 PC의 'PC 두 대 연결' 화면에 보이는 Tailscale 주소(100.x)를 넣습니다.</p>
      {/if}
      <form class="row" style="margin-top:10px" onsubmit={submit}>
        <input type="text" placeholder="예: 100.101.102.103" style="width:260px" bind:value={address} data-link-input />
        <button class="btn primary" type="submit" disabled={!address.trim()}>{source ? "이 주소로 바꿔 받기" : "받기 시작"}</button>
      </form>
    </li>
    <li data-help="link-tallies"><span class="n" aria-hidden="true">3</span>
      <div class="step-head"><b>탈리를 이 PC로 연결</b>
        {#if ownTallies > 0}<span class="state ok">탈리 {ownTallies}대 접속</span>{:else}<span class="state bad">탈리 0대</span>{/if}
      </div>
      {#if lanForTally.ip}
        <p class="sub">탈리 설정의 ATEM switcher IP에 이 PC의 랜 주소 <b class="strong" data-link-lan>{lanForTally.ip}</b>를 넣습니다. '탈리 찾기' → '이 PC로 연결'로 한꺼번에 바꿀 수 있습니다. Tailscale 주소(100.x)는 탈리에 넣지 않습니다.</p>
      {:else}
        <p class="sub" data-link-lan-problem><span class="state bad">랜 주소 확인 필요</span> {lanForTally.problem}</p>
        <button class="btn slim" onclick={() => app.go("network")}>네트워크 화면 열기</button>
      {/if}
      <button class="btn slim" onclick={openFinder}>탈리 찾기 열기</button>
    </li>
    <li><span class="n" aria-hidden="true">4</span>
      <div class="step-head"><b>상태 그림 확인</b>
        {#if diagram?.state === "ok"}<span class="state ok">모든 구간 정상</span>{:else if diagram?.state === "problem"}<span class="state bad">문제 구간 있음</span>{:else if diagram}<span class="state warn">연결 대기</span>{:else}<span class="state idle">받기 전</span>{/if}
      </div>
      <p class="sub">위 그림의 ATEM → 보내는 PC → 이 PC → 탈리가 모두 초록이면 정상입니다. 빨간 구간이 있으면 아래 '지금 알릴 것'의 해결 방법을 따릅니다.</p>
    </li>
    <li data-help="link-back"><span class="n" aria-hidden="true">5</span>
      <div class="step-head"><b>이 건물 ATEM(20ch)으로 돌아가기</b></div>
      <p class="sub">'받기 끊기'를 누르고 메인에서 이 건물 ATEM에 연결합니다. 탈리는 이 PC에 그대로 붙어 있어 따로 바꿀 것이 없습니다. 번호 매핑은 이 PC에 저장된 그 ATEM의 매핑을 다시 씁니다.</p>
      <button class="btn slim" onclick={() => app.go("main")}>메인으로 가기</button>
    </li>
  </ol>
{:else}
  <p class="sub" style="margin-top:12px">위에서 이 PC가 어느 쪽인지 고르면 할 일을 순서대로 보여 줍니다.</p>
{/if}


<style>
  .recovery {
    margin: 12px 0 4px;
    gap: 10px;
    flex-wrap: wrap;
  }
  .sides {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }

  .sides .choice {
    text-align: left;
    margin: 0;
  }

  .sides .choice span {
    display: block;
    margin-top: 4px;
  }

  .todo {
    list-style: none;
    padding: 0;
    margin: 0;
  }

  .todo > li {
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 12px 18px 12px 52px;
    position: relative;
  }

  .todo > li + li {
    margin-top: 10px;
  }

  .todo > li > .n {
    position: absolute;
    left: 16px;
    top: 12px;
    width: 24px;
    height: 24px;
    border-radius: 50%;
    background: var(--strong-bg);
    color: var(--strong-fg);
    font-weight: 700;
    font-size: 13px;
    display: flex;
    align-items: center;
    justify-content: center;
  }

  .step-head {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    align-items: center;
    margin-bottom: 4px;
  }

  .todo p {
    margin: 0 0 8px;
  }

  .addr-big {
    display: flex;
    align-items: center;
    gap: 14px;
    flex-wrap: wrap;
    background: var(--notice);
    border-radius: 6px;
    padding: 10px 14px;
    margin: 6px 0 8px;
  }

  .addr-big .label {
    color: var(--sub);
    font-weight: 600;
  }

  .addr-big .value {
    font-size: 26px;
    font-weight: 700;
    letter-spacing: 0.5px;
  }

  .lan {
    display: flex;
    gap: 14px;
    flex-wrap: wrap;
    align-items: baseline;
  }

  .fix {
    margin: 6px 0 0;
    padding-left: 20px;
  }
</style>
