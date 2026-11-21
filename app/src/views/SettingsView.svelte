<!-- 설정: 화면 밝기, 송출 기준, 신호 세기 확인 주기, 자동 시작, 끄는 방법, 로그, 버전. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { showRadio, showValue } from "../lib/controls";
  import { currentMode } from "../lib/domain";
  import { receiversLine } from "../lib/linkActions";
  import { app } from "../lib/state.svelte";
  import type { Mode, Theme } from "../lib/types";
  import WarnStrip from "../components/WarnStrip.svelte";

  const snap = $derived(app.snapshot!);
  const theme = $derived(app.ui?.settings.theme ?? "system");
  const pollChoices: [number, string][] = [
    [0, "끄기"],
    [30, "30초마다"],
    [60, "60초마다 (기본)"],
    [120, "2분마다"],
    [300, "5분마다"],
  ];

  async function setTheme(value: Theme) {
    const ui = await app.run(() => api.setTheme(value));
    app.acceptUi(ui);
  }

  // 받는 중에는 보내는 PC의 기준이 지금 탈리에 쓰이고, 이 PC 설정은 ATEM에 직접 연결할 때 쓰인다.
  const current = $derived(currentMode(snap));

  function setMode(mode: Mode) {
    // 확인창이 설명한 역할(받는 중/직접 운용). 확인 시점에 역할이 바뀌었으면 엔진이 거부하고 바뀐 안내로 다시 확인받는다.
    const receiving = !!snap.link.source;
    // 화면 사본으로 '같은 값'이라 버리지 않는다(직전 선택이 아직 반영되지 않았을 수 있다). 라디오는 바뀔 때만 부르고,
    // 엔진은 같은 값이면 같은 결과다.
    app.confirm = {
      title: mode === "me1" ? "송출 기준을 'M/E 1만'으로 바꿀까요?" : "송출 기준을 '전체 탈리'로 바꿀까요?",
      lines: [
        mode === "me1"
          ? "M/E 1의 Program·Preview에 직접 걸린 카메라만 탈리가 켜집니다. 키어·DSK·SuperSource로 나가는 카메라는 켜지지 않습니다."
          : "ATEM이 계산한 최종 송출 기준으로 탈리가 켜집니다. 키어·DSK·SuperSource로 화면에 나가는 카메라도 켜집니다.",
        current.remote
          ? "지금은 다른 TallyBridge에서 받는 중이라 탈리는 보내는 PC의 기준을 따릅니다. 이 설정은 이 PC가 ATEM에 직접 연결할 때(예: 20ch로 돌아갈 때) 적용됩니다."
          : "바로 적용됩니다.",
        ...(current.remote ? [] : receiversLine(snap, "탈리도 이 기준을 따라 바로 바뀝니다.")),
      ],
      confirm: "송출 기준 바꾸기",
      // 취소·실패하면 표시를 실제 값으로 되돌린다(누른 순간 라디오 표시가 이미 바뀌었다).
      cancel: () => showRadio("mode", app.snapshot?.mode ?? "tlin"),
      run: async () => {
        const ok = await app.run(() => api.setMode(mode, receiving));
        if (ok === undefined) showRadio("mode", app.snapshot?.mode ?? "tlin");
      },
    };
  }

  async function setPoll(element: HTMLSelectElement) {
    const applied = await app.run(() => api.setSignalPoll(Number(element.value)));
    // 실패했거나 엔진이 다른 값으로 맞췄으면 표시를 실제 값으로 되돌린다.
    showValue(element, String(applied ?? app.snapshot?.signal_poll_secs ?? element.value));
    if (applied !== undefined) app.showToast(applied === 0 ? "신호 세기 확인을 껐습니다" : `${applied}초마다 신호 세기를 읽습니다`);
  }

  async function setAutostart(element: HTMLInputElement) {
    const result = await app.run(() => api.setAutostart(element.checked));
    if (result !== undefined) app.autostart = result;
    // 실패하면 표시를 실제 값으로 되돌린다.
    showValue(element, app.autostart === true);
  }
</script>

<h1>설정</h1>
<p class="lead">프로그램 전체에 적용되는 설정입니다. 바꾸면 바로 적용됩니다.</p>
<WarnStrip />

<h2 style="margin-top:0">화면 밝기</h2>
<div class="panel">
  <div class="spread">
    <div>
      <b>밝게 / 어둡게</b>
      <div class="sub small">어두운 방송실에서는 '어둡게'가 눈이 편합니다.</div>
    </div>
    <div class="seg" role="group" aria-label="화면 밝기">
      <button class:on={theme === "system"} onclick={() => setTheme("system")}>시스템 설정 따름</button>
      <button class:on={theme === "light"} onclick={() => setTheme("light")}>밝게</button>
      <button class:on={theme === "dark"} onclick={() => setTheme("dark")}>어둡게</button>
    </div>
  </div>
</div>

<h2>송출 기준</h2>
{#if current.remote}
  <div class="panel" data-mode-remote>
    <b>지금 송출 기준: {current.text}</b> <span class="sub">— 보내는 PC({snap.link.source?.peer?.name ?? snap.link.source?.target.ip})의 기준</span>
    <div class="sub small">다른 TallyBridge에서 받는 동안 탈리는 보내는 PC의 기준을 그대로 따릅니다. 지금 기준을 바꾸려면 보내는 PC의 '설정'에서 바꿉니다.{current.pending ? " 보내는 PC의 기준을 받는 중입니다." : ""}</div>
  </div>
  <p class="sub" style="margin:10px 0 6px">아래는 이 PC가 ATEM에 직접 연결할 때(예: 20ch로 돌아갈 때) 쓸 기준입니다.</p>
{/if}
<label class="choice" class:on={snap.mode === "tlin"}>
  <input type="radio" name="mode" value="tlin" checked={snap.mode === "tlin"} onchange={() => setMode("tlin")} />
  <span><b>전체 탈리 (권장)</b><span class="sub small">ATEM이 계산한 최종 송출 기준입니다. 키어·DSK·SuperSource로 화면에 나가는 카메라도 빨갛게 켜집니다.</span></span>
</label>
<label class="choice" class:on={snap.mode === "me1"}>
  <input type="radio" name="mode" value="me1" checked={snap.mode === "me1"} onchange={() => setMode("me1")} />
  <span><b>M/E 1만</b><span class="sub small">M/E 1의 Program·Preview에 직접 걸린 카메라만 켜집니다. 다른 경로로 화면에 나가는 카메라는 켜지지 않습니다.</span></span>
</label>

<h2>탈리 신호 세기 확인</h2>
<div class="panel">
  <div class="spread">
    <div>
      <b>확인 주기</b>
      <div class="sub small">탈리의 설정 페이지에서 와이파이 세기(dBm)를 읽어 옵니다. 한 번에 한 대씩, 송출 중이 아닌 탈리만 읽습니다. 끄면 '세기 모름'으로 나옵니다.</div>
    </div>
    <select style="width:170px" value={String(snap.signal_poll_secs)} onchange={(e) => setPoll(e.currentTarget)}>
      {#each pollChoices as [value, label] (value)}<option value={String(value)}>{label}</option>{/each}
      {#if !pollChoices.some(([v]) => v === snap.signal_poll_secs)}
        <option value={String(snap.signal_poll_secs)}>{snap.signal_poll_secs}초마다</option>
      {/if}
    </select>
  </div>
</div>

<h2>자동 시작</h2>
<div class="panel">
  <label class="row" style="cursor:pointer">
    <input type="checkbox" checked={app.autostart === true} onchange={(e) => setAutostart(e.currentTarget)} />
    <b>컴퓨터에 로그인하면 TallyBridge 자동 실행</b>
  </label>
  <p class="sub small" style="margin:8px 0 0">
    지금: {app.autostart === null ? "알 수 없음" : app.autostart ? "켜짐 — 로그인하면 창 없이 트레이에서 시작하고 바로 중계합니다." : "꺼짐"}
  </p>
</div>

<h2>프로그램 끄기</h2>
<div class="panel">
  <p style="margin:0">
    창을 닫아도 프로그램은 꺼지지 않고 탈리 중계는 계속됩니다. 끄려면 {app.info?.platform === "windows" ? "화면 오른쪽 아래" : "화면 위쪽 메뉴 막대"} 트레이 아이콘의 <b>종료…</b>를 누르세요. 종료하면 모든 탈리가 꺼집니다.
  </p>
</div>

<h2>로그와 버전</h2>
<div class="panel">
  <dl class="kv">
    <dt>로그 폴더</dt>
    <dd>
      <div class="spread">
        <span class="small">{app.info?.log_dir}</span>
        <button class="btn slim" onclick={() => app.run(() => api.openLogs())}>로그 폴더 열기</button>
      </div>
    </dd>
    <dt>앱 버전</dt>
    <dd>TallyBridge {app.info?.version}</dd>
    <dt>비밀번호 저장</dt>
    <dd>{app.info?.secret_store}</dd>
    {#if app.info?.sim_note}
      <dt>시뮬레이터 모드</dt>
      <dd class="small">{app.info.sim_note}</dd>
    {/if}
  </dl>
</div>
{#if app.info && app.info.warnings.length > 0}
  <h2>시작할 때 생긴 경고</h2>
  <div class="panel">
    <ul style="margin:0;padding-left:20px">{#each app.info.warnings as warning, i (i)}<li>{warning}</li>{/each}</ul>
  </div>
{/if}

<style>
  .kv {
    display: grid;
    grid-template-columns: 150px 1fr;
    gap: 8px 16px;
    margin: 0;
  }

  .kv dt {
    color: var(--sub);
  }

  .kv dd {
    margin: 0;
  }
</style>
