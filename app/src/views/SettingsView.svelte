<!-- 설정: 화면 밝기, 송출 기준, 신호 세기 확인 주기, 자동 시작, 끄는 방법, 로그, 버전. -->
<script lang="ts">
  import { api } from "../lib/api";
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
    if (ui) app.ui = ui;
  }

  function setMode(mode: Mode) {
    if (mode === snap.mode) return;
    app.confirm = {
      title: mode === "me1" ? "송출 기준을 'M/E 1만'으로 바꿀까요?" : "송출 기준을 '전체 탈리'로 바꿀까요?",
      lines: [
        mode === "me1"
          ? "M/E 1의 Program·Preview에 직접 걸린 카메라만 탈리가 켜집니다. 키어·DSK·SuperSource로 나가는 카메라는 켜지지 않습니다."
          : "ATEM이 계산한 최종 송출 기준으로 탈리가 켜집니다. 키어·DSK·SuperSource로 화면에 나가는 카메라도 켜집니다.",
        "바로 적용됩니다.",
      ],
      confirm: "송출 기준 바꾸기",
      run: () => app.run(() => api.setMode(mode)),
    };
  }

  async function setPoll(value: string) {
    const applied = await app.run(() => api.setSignalPoll(Number(value)));
    if (applied !== undefined) app.showToast(applied === 0 ? "신호 세기 확인을 껐습니다" : `${applied}초마다 신호 세기를 읽습니다`);
  }

  async function setAutostart(enabled: boolean) {
    const result = await app.run(() => api.setAutostart(enabled));
    if (result !== undefined) app.autostart = result;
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
<label class="choice" class:on={snap.mode === "tlin"}>
  <input type="radio" name="mode" checked={snap.mode === "tlin"} onchange={() => setMode("tlin")} />
  <span><b>전체 탈리 (권장)</b><span class="sub small">ATEM이 계산한 최종 송출 기준입니다. 키어·DSK·SuperSource로 화면에 나가는 카메라도 빨갛게 켜집니다.</span></span>
</label>
<label class="choice" class:on={snap.mode === "me1"}>
  <input type="radio" name="mode" checked={snap.mode === "me1"} onchange={() => setMode("me1")} />
  <span><b>M/E 1만</b><span class="sub small">M/E 1의 Program·Preview에 직접 걸린 카메라만 켜집니다. 다른 경로로 화면에 나가는 카메라는 켜지지 않습니다.</span></span>
</label>

<h2>탈리 신호 세기 확인</h2>
<div class="panel">
  <div class="spread">
    <div>
      <b>확인 주기</b>
      <div class="sub small">탈리의 설정 페이지에서 와이파이 세기(dBm)를 읽어 옵니다. 한 번에 한 대씩, 송출 중이 아닌 탈리만 읽습니다. 끄면 '세기 모름'으로 나옵니다.</div>
    </div>
    <select style="width:170px" value={String(snap.signal_poll_secs)} onchange={(e) => setPoll(e.currentTarget.value)}>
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
    <input type="checkbox" checked={app.autostart === true} onchange={(e) => setAutostart(e.currentTarget.checked)} />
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
