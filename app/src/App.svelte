<!-- 앱 틀: 왼쪽 메뉴 6개 + 아래 '도움말'과 상태 요약, 오른쪽에 한 화면씩. -->
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "./lib/api";
  import { activeDevices, currentMode, missingNumbers, remoteMode } from "./lib/domain";
  import { app, type Screen } from "./lib/state.svelte";
  import { warningsOf } from "./lib/warnings";
  import ConfirmDialog from "./components/ConfirmDialog.svelte";
  import TallyEditDialog from "./components/TallyEditDialog.svelte";
  import Banner from "./components/Banner.svelte";
  import TallySettingsView from "./views/TallySettingsView.svelte";
  import MainView from "./views/MainView.svelte";
  import TalliesView from "./views/TalliesView.svelte";
  import MappingView from "./views/MappingView.svelte";
  import NetworkView from "./views/NetworkView.svelte";
  import LinkView from "./views/LinkView.svelte";
  import { linkMessages, remoteTallySummary, sourceStatus } from "./lib/link";
  import MoveView from "./views/MoveView.svelte";
  import SettingsView from "./views/SettingsView.svelte";
  import HelpView from "./views/HelpView.svelte";
  import GuideOverlay from "./components/GuideOverlay.svelte";

  const screens: [Screen, string][] = [
    ["main", "메인"],
    ["tallies", "탈리 목록"],
    ["tally-settings", "탈리 설정"],
    ["mapping", "이름·번호 매핑"],
    ["network", "네트워크"],
    ["link", "PC 두 대 연결"],
    ["move", "탈리 장소 이동"],
    ["settings", "설정"],
  ];

  onMount(() => {
    app.start().then(async () => {
      // 개발용 자동 확인(qa 기능으로 빌드한 경우에만 켜진다).
      if (await api.qaEnabled().catch(() => false)) {
        const flow = await api.qaFlow().catch(() => null);
        if (flow === "ui2") {
          const qa = await import("./qa-ui2");
          qa.run();
        } else if (flow === "device") {
          const qa = await import("./qa-device");
          qa.run();
        } else if (flow === "link-receiver" || flow === "link-sender") {
          const qa = await import("./qa-link");
          qa.run(flow);
        } else {
          const qa = await import("./qa");
          qa.run();
        }
      }
    });
  });

  // 화면 밝기: 시스템 따름이면 data-theme을 지워 OS 설정(prefers-color-scheme)을 따른다.
  $effect(() => {
    const theme = app.ui?.settings.theme ?? "system";
    if (theme === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
  });

  const badge = $derived.by(() => {
    const snap = app.snapshot;
    if (!snap) return {} as Record<string, string>;
    const out: Record<string, string> = {};
    const missing = missingNumbers(snap, app.ui).length;
    if (missing > 0) out.tallies = String(missing);
    const warnings = warningsOf(snap, app.ui, app.ackedAddrs);
    if (warnings.some((w) => w.go === "network")) out.network = "!";
    if (snap.address_watch.conflicts.length > 0) out.move = "!";
    if (warnings.some((w) => w.go === "mapping")) out.mapping = "!";
    if (linkMessages(snap).length > 0) out.link = "!";
    return out;
  });

  const atemLine = $derived.by(() => {
    const atem = app.snapshot?.atem;
    if (!atem) return { cls: "idle", text: "—" };
    const source = app.snapshot?.link.source;
    if (source) {
      const status = sourceStatus(source);
      return { cls: status.tone, text: status.short };
    }
    if (atem.state === "connected") return { cls: "ok", text: "연결됨" };
    if (atem.state === "idle") return { cls: "idle", text: "연결 안 됨" };
    return { cls: "bad", text: "연결 중" };
  });
</script>

{#if app.loadError}
  <main class="fatal">
    <h1>TallyBridge</h1>
    <p>화면을 준비하지 못했습니다: {app.loadError}</p>
    <p class="sub">탈리 중계는 화면과 따로 돌고 있을 수 있습니다. 프로그램을 다시 열어 보세요.</p>
  </main>
{:else if !app.ready || !app.snapshot}
  <main class="fatal"><p class="sub">불러오는 중…</p></main>
{:else}
  <div class="shell">
    <aside class="side">
      <nav>
        {#each screens as [key, label] (key)}
          <button class:on={app.screen === key} onclick={() => app.go(key)} data-nav={key}>
            {label}
            {#if badge[key]}<span class="count">{badge[key]}</span>{/if}
          </button>
        {/each}
      </nav>
      <div class="help-nav">
        <button class:on={app.screen === "help"} onclick={() => app.go("help")} data-nav="help">도움말</button>
      </div>
      <div class="status">
        <div><span>{app.snapshot.link.source ? "출처" : "ATEM"}</span><b class="tone-{atemLine.cls}">{atemLine.text}</b></div>
        <div><span>{remoteMode(app.snapshot) ? "이 PC 탈리" : "탈리"}</span><b>{activeDevices(app.snapshot).length}대 접속</b></div>
        {#if remoteMode(app.snapshot)}
          <div><span>받는 PC</span><b>{app.snapshot.link.receivers.length}대{app.snapshot.link.departed.length > 0 ? ` (끊김 ${app.snapshot.link.departed.length})` : ""} · 탈리 {remoteTallySummary(app.snapshot).text}</b></div>
        {/if}
        <div><span>송출 기준</span><b data-mode-current>{currentMode(app.snapshot).text}{currentMode(app.snapshot).remote ? " (보내는 PC)" : ""}</b></div>
        {#if app.info?.sim_note}<div class="sim">시뮬레이터 모드</div>{/if}
      </div>
    </aside>
    <section class="main">
      {#if app.snapshot.diag?.running}
        {@const diag = app.snapshot.diag.running}
        <div data-diag-band>
          <Banner kind="yellow" title="시험 중: 색 진단({diag.tally_no}번 탈리)">
            {diag.tally_no}번 탈리에 초록 → 빨강 → 꺼짐을 {diag.interval_ms / 1000}초 간격으로 보내는 중입니다({diag.step}/{diag.count}). 시험 중에는 탈리 불이 실제 송출·프리뷰를 나타내지 않습니다. ATEM이나 보내는 PC에 연결하면 바로 끝납니다.
          </Banner>
        </div>
      {/if}
      {#if app.screen === "main"}<MainView />
      {:else if app.screen === "tallies"}<TalliesView />
      {:else if app.screen === "tally-settings"}<TallySettingsView />
      {:else if app.screen === "mapping"}<MappingView />
      {:else if app.screen === "network"}<NetworkView />
      {:else if app.screen === "link"}<LinkView />
      {:else if app.screen === "move"}<MoveView />
      {:else if app.screen === "help"}<HelpView />
      {:else}<SettingsView />{/if}
    </section>
  </div>
  {#if app.guide && app.screen !== "help"}<GuideOverlay />{/if}
  <TallyEditDialog />
  <ConfirmDialog />
  {#if app.toast}<div class="toast" role="status">{app.toast}</div>{/if}
{/if}

<style>
  .fatal {
    max-width: 560px;
    margin: 0 auto;
    padding: 96px 32px;
  }

  .shell {
    display: flex;
    height: 100%;
  }

  .side {
    width: 208px;
    flex: none;
    background: var(--side);
    border-right: 1px solid var(--line);
    display: flex;
    flex-direction: column;
  }

  nav {
    padding: 16px 12px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  nav button {
    text-align: left;
    background: none;
    border: 0;
    padding: 10px 12px;
    border-radius: 6px;
    cursor: pointer;
    font-size: 15px;
  }

  nav button:hover {
    background: var(--hover);
  }

  nav button.on {
    background: var(--strong-bg);
    color: var(--strong-fg);
    font-weight: 600;
  }

  .count {
    float: right;
    font-size: 12px;
    font-weight: 700;
    padding: 1px 7px;
    border-radius: 9px;
    background: var(--red);
    color: #fff;
  }

  .help-nav {
    margin-top: auto;
    padding: 0 12px 10px;
  }

  .help-nav button {
    width: 100%;
    text-align: left;
    background: none;
    border: 1px solid var(--line-strong);
    padding: 9px 12px;
    border-radius: 6px;
    cursor: pointer;
    font-size: 15px;
  }

  .help-nav button:hover {
    background: var(--hover);
  }

  .help-nav button.on {
    background: var(--strong-bg);
    border-color: var(--strong-bg);
    color: var(--strong-fg);
    font-weight: 600;
  }

  .status {
    padding: 14px 16px 18px;
    border-top: 1px solid var(--line);
    font-size: 13px;
    color: var(--sub);
  }

  .status div {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    padding: 2px 0;
  }

  .status b {
    color: var(--text);
  }

  .status .tone-ok {
    color: var(--green-text);
  }

  .status .tone-bad {
    color: var(--red-text);
  }

  .status .tone-warn {
    color: var(--yellow-text);
  }

  .status .sim {
    margin-top: 6px;
    color: var(--yellow-text);
    font-weight: 700;
  }

  .main {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: 24px 36px 36px;
  }
</style>
