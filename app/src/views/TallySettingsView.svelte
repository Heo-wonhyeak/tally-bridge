<!-- 탈리 설정: 탈리 안에 저장된 LED 막대 밝기와 탈리 번호를 보고 바꾼다. 바꾼 기록에서 되돌린다.
     기기 설정 작업이 열려 있으면 그 작업(미리보기 → 한 대씩 → 결과) 화면을 보인다(한 화면에 한 가지 일). -->
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api";
  import { activeDevices, ago, camFull, dateText, remoteMode } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import {
    batteryEstimate,
    brightnessText,
    editBlock,
    identifyRunning,
    isRestarting,
    onPreview,
    readOf,
    recordCounts,
    recordText,
    stateBadge,
  } from "../lib/tallyEdit";
  import { pressIdentifyAll } from "../lib/identifyActions";
  import type { EditRecord, RevertTarget, TallyDevice } from "../lib/types";
  import RevertAddressConfirm from "./move/RevertAddressConfirm.svelte";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";
  import IdentifyBanner from "../components/IdentifyBanner.svelte";
  import IdentifyButton from "../components/IdentifyButton.svelte";
  import DeviceEditJob from "./tallies/DeviceEditJob.svelte";

  const snap = $derived(app.snapshot!);
  const job = $derived(app.job);
  const deviceJob = $derived(job?.device_edit ? job : null);
  const otherJob = $derived(job && !job.device_edit ? job : null);
  const rows = $derived(
    activeDevices(snap).sort((a, b) => (a.tally_no ?? 99) - (b.tally_no ?? 99) || a.ip.localeCompare(b.ip)),
  );
  // 재시작 중이라 잠깐 목록에서 빠진 탈리도 줄을 남긴다(접속 끊김으로 보이지 않게).
  const restartingRows = $derived(snap.server.devices.filter((d) => d.active_sessions === 0 && isRestarting(snap, d)));

  let picked = $state<string[]>([]);
  let reading = $state(false);
  let history = $state<EditRecord[] | null>(null);
  let opening = $state<string | null>(null);

  // 고를 수 없게 된 탈리(송출 중이 됨, 끊김)는 고른 목록에서 뺀다.
  const pickable = $derived(rows.filter((d) => !editBlock(snap, d)).map((d) => d.ip));
  // 표의 순서(탈리 번호 순)대로 보낸다(고른 순서가 아니라).
  const chosen = $derived(pickable.filter((ip) => picked.includes(ip)));

  async function readAll() {
    reading = true;
    const reads = await app.run(() => api.readTallySettings(null));
    reading = false;
    if (reads) app.tallyReads = reads;
  }

  async function loadHistory() {
    history = (await app.run(() => api.tallyEditHistory())) ?? [];
  }

  onMount(() => {
    void api.tallySettings().then((reads) => (app.tallyReads = reads)).catch(() => undefined);
    // 화면을 열 때 한 번 읽는다(작업이 진행 중이면 읽지 않는다).
    if (!app.job?.busy) void readAll();
    void loadHistory();
  });

  // 작업을 닫으면 기록을 다시 읽는다.
  let hadJob = !!app.job;
  $effect(() => {
    const now = !!app.job;
    if (hadJob && !now) void loadHistory();
    hadJob = now;
  });

  const name = (d: TallyDevice) => (d.tally_no ? camFull(app.ui, d.tally_no) : "번호 확인 중");
  const stateText = (d: TallyDevice) => stateBadge(snap, d.tally_no);

  function toggleAll(on: boolean) {
    picked = on ? [...pickable] : [];
  }

  // DHCP 탈리는 주소가 바뀌었을 수 있다: 지금 주소를 확인받는다(장소 이동 되돌리기와 같은 화면 조각).
  let confirming = $state<{ record: EditRecord; targets: RevertTarget[]; addresses: Record<number, string> } | null>(null);

  async function revert(record: EditRecord) {
    opening = record.id;
    const targets = await app.run(() => api.revertTargets(record.id));
    opening = null;
    if (!targets) return;
    if (targets.some((t) => t.needs_address)) {
      const addresses: Record<number, string> = {};
      for (const t of targets) if (t.needs_address) addresses[t.index] = t.suggested_ip ?? "";
      confirming = { record, targets, addresses };
      return;
    }
    await begin(record, {});
  }

  async function begin(record: EditRecord, addresses: Record<number, string>) {
    opening = record.id;
    const opened = await app.run(() => api.startRevert(record.id, addresses));
    opening = null;
    if (opened) {
      confirming = null;
      app.deviceRevert = { id: record.id, addresses };
      app.openDeviceJob(opened);
    }
  }

  // 바꾼 기록은 최근 것부터 나눠 보인다(오래된 기록도 '더 보기'로 되돌릴 수 있다).
  const HISTORY_PAGE = 10;
  let historyShown = $state(HISTORY_PAGE);

  const busy = $derived(!!job);
</script>

{#if deviceJob}
  <DeviceEditJob job={deviceJob} />
{:else}
  <h1>탈리 설정</h1>
  <p class="lead">탈리 안에 저장된 밝기와 번호를 확인하고 바꿉니다. 저장하면 그 탈리가 재시작하므로 방송 중에는 하지 마세요.</p>
  <div data-restart-band>
    <Banner kind="yellow" title="저장하면 탈리가 10~20초 꺼졌다 켜집니다">
      밝기나 번호를 저장하면 그 탈리가 재시작해 그동안 송출·프리뷰 불이 나오지 않습니다. 송출 중인 탈리는 바꿀 수 없습니다.
    </Banner>
  </div>
  <WarnStrip />
  <IdentifyBanner />
  {#if otherJob}
    <Banner kind="info" title="진행 중인 작업이 있습니다: {otherJob.label}">
      한 번에 한 작업만 할 수 있습니다. 이 작업을 끝내고 닫아야 밝기·번호를 바꿀 수 있습니다.
      {#snippet actions()}
        <button class="btn primary slim" onclick={() => { app.moveView = otherJob.kind === "recovery" ? "recovery" : "wizard"; app.go("move"); }}>이어서 하기</button>
      {/snippet}
    </Banner>
  {/if}
  {#if remoteMode(snap) && rows.length === 0}
    <Banner kind="info" title="두 대 연결로 보내는 중: 탈리는 받는 PC에 붙어 있습니다">
      밝기·번호 바꾸기와 불 켜 보기는 탈리가 붙어 있는 받는 PC{snap.link.receivers[0] ? `(${snap.link.receivers[0].name})` : ""}의 '탈리 설정'에서 하세요.
    </Banner>
  {/if}

  <div class="spread" style="margin-bottom:12px">
    <h2 style="margin:0">접속한 탈리 {rows.length}대</h2>
    <div class="row" style="gap:8px">
      <button class="btn" onclick={pressIdentifyAll} disabled={identifyRunning(snap) || rows.length === 0 || !!snap.diag?.running} data-identify-all>차례로 모두 켜 보기</button>
      <button class="btn" onclick={readAll} disabled={reading || !!job?.busy} data-read-settings>{reading ? "읽는 중…" : "다시 읽기"}</button>
    </div>
  </div>
  <div class="panel table" data-help="tally-settings-table">
    <table>
      <thead>
        <tr>
          <th style="width:36px"><input type="checkbox" aria-label="바꿀 수 있는 탈리 모두 고르기" checked={pickable.length > 0 && chosen.length === pickable.length} disabled={pickable.length === 0 || busy} onchange={(e) => toggleAll(e.currentTarget.checked)} /></th>
          <th style="width:170px">탈리</th>
          <th>밝기(탈리에 저장된 값)</th>
          <th style="width:130px">배터리 예상(추정)</th>
          <th style="width:250px"></th>
        </tr>
      </thead>
      <tbody>
        {#each rows as d (d.ip)}
          {@const block = editBlock(snap, d)}
          {@const r = readOf(app.tallyReads, d)}
          {@const st = stateText(d)}
          <tr data-settings-ip={d.ip}>
            <td><input type="checkbox" value={d.ip} bind:group={picked} disabled={!!block || busy} aria-label="{name(d)} 고르기" /></td>
            <td class="num">
              {name(d)}
              <div style="font-weight:400;margin-top:2px"><span class="state {st.cls}">{st.text}</span></div>
              <div class="sub small" style="font-weight:400">{d.ip}</div>
            </td>
            <td>
              {#if r?.brightness !== null && r?.brightness !== undefined}
                <div><span class="sub small">막대</span> <b data-brightness={d.ip}>{brightnessText(r.brightness, r.percent)}</b></div>
                <div class="sub small">
                  {ago(r.read_unix_ms ? snap.now_unix_ms - r.read_unix_ms : null)} 읽음{r.last === "skipped_program" ? "(송출 중이라 건너뜀)" : r.last === "failed" ? "(다시 읽지 못함)" : ""}
                </div>
              {:else if reading && !r}
                <span class="sub">읽는 중…</span>
              {:else if r?.last === "failed"}
                <span class="tag err">읽을 수 없음</span><div class="small">{r.error ?? "탈리의 설정 페이지를 읽지 못했습니다."} '다시 읽기'를 눌러 보세요.</div>
              {:else if r?.last === "skipped_program"}
                <span class="sub">송출 중이라 읽지 않았습니다</span>
              {:else if r?.last === "skipped_unknown" || d.tally_no === null}
                <span class="sub">번호 확인 중이라 아직 읽지 않았습니다</span>
              {:else}
                <span class="sub">아직 읽지 않았습니다</span>
              {/if}
            </td>
            <td>
              {#if r?.brightness !== null && r?.brightness !== undefined}
                {@const est = batteryEstimate(r.brightness)}
                <b>약 {est.hours}시간</b><div class="sub small">약 {est.ma}mA</div>
              {:else}—{/if}
            </td>
            <td style="text-align:right">
              <div class="row" style="gap:6px;justify-content:flex-end;flex-wrap:nowrap">
                <button class="btn slim" disabled={!!block || busy} onclick={() => (app.deviceDialog = { kind: "brightness", ips: [d.ip] })} data-brightness-open={d.ip}>밝기 바꾸기</button>
                <button class="btn slim" disabled={!!block || busy} onclick={() => (app.deviceDialog = { kind: "renumber", ip: d.ip })} data-renumber-open={d.ip}>번호 바꾸기…</button>
              </div>
              <div style="margin-top:6px"><IdentifyButton device={d} quiet={!!block || onPreview(snap, d)} /></div>
              {#if !block && r?.green_off}
                <div class="sub small" style="margin-top:4px">이 탈리는 초록을 켜지 않는 모드(Program only·On Air)라 켜 볼 수 없습니다</div>
              {/if}
              {#if block}
                <div class="small" style="color:{block.startsWith('송출') ? 'var(--red-text)' : 'var(--sub)'};margin-top:4px" data-edit-block={d.ip}>{block}</div>
              {:else if onPreview(snap, d)}
                <div class="small" style="color:var(--yellow-text);margin-top:4px">프리뷰 중 — 저장 확인창에서 한 번 더 알립니다</div>
              {/if}
            </td>
          </tr>
        {/each}
        {#each restartingRows as d (d.ip)}
          <tr data-settings-ip={d.ip}>
            <td></td>
            <td class="num">{name(d)}<div class="sub small" style="font-weight:400">{d.ip}</div></td>
            <td colspan="3"><span class="state warn">재시작 중(설정 저장)</span> <span class="sub small">10~20초 뒤 다시 접속합니다.</span></td>
          </tr>
        {/each}
        {#if rows.length === 0 && restartingRows.length === 0}
          <tr><td colspan="5" class="sub">이 PC에 접속한 탈리가 없습니다. 탈리가 접속하면 여기에 보입니다.</td></tr>
        {/if}
      </tbody>
    </table>
  </div>
  <div class="actions" style="margin-top:14px">
    <button class="btn" class:primary={chosen.length > 0} disabled={chosen.length === 0 || busy} onclick={() => (app.deviceDialog = { kind: "brightness", ips: [...chosen] })} data-brightness-many>
      고른 탈리{chosen.length > 0 ? ` ${chosen.length}대` : ""}에 밝기 적용…
    </button>
  </div>
  <p class="sub small" style="margin-top:12px">
    밝기는 이 화면을 열 때와 '다시 읽기'를 누를 때만, 한 대씩 탈리에서 읽습니다. 송출 중인 탈리는 읽지 않고 마지막으로 읽은 값을 보여 줍니다.
    <b>막대</b> = LED 막대 전체(탈리 불과 상태 칸)의 밝기입니다. 100%(탈리 값 255)가 최대입니다. 상태 칸(연결 표시 1칸)은 막대 밝기의 약 10%로 켜지고 따로 바꿀 수 없습니다.
  </p>
  <p class="sub small" style="margin-top:6px">
    <b>배터리 예상</b>은 불이 계속 켜져 있을 때를 기준으로 계산한 추정값입니다. 실제 사용 시간은 다를 수 있습니다.
  </p>

  {#if confirming}
    <RevertAddressConfirm
      title={recordText(confirming.record, app.ui)}
      targets={confirming.targets}
      bind:addresses={confirming.addresses}
      busy={opening !== null}
      oncancel={() => (confirming = null)}
      onconfirm={() => confirming && begin(confirming.record, confirming.addresses)}
    />
  {/if}

  <h2>바꾼 기록</h2>
  <div class="panel table" data-help="tally-settings-history">
    <table>
      <thead><tr><th style="width:150px">만든 때</th><th>내용</th><th style="width:140px">탈리</th><th style="width:170px"></th></tr></thead>
      <tbody>
        {#if history === null}
          <tr><td colspan="4" class="sub">불러오는 중…</td></tr>
        {:else}
          {#each history.slice(0, historyShown) as record (record.id)}
            <tr data-history={record.id}>
              <td>{dateText(record.created_unix_ms)}</td>
              <td><b>{recordText(record, app.ui)}</b></td>
              <td>{recordCounts(record)}</td>
              <td style="text-align:right">
                {#if record.reverted}
                  <span class="sub small">되돌린 기록(다시 되돌릴 수 없음)</span>
                {:else}
                  <button class="btn primary slim" disabled={record.possibly_applied === 0 || opening !== null || busy || !!confirming} onclick={() => revert(record)}>
                    {opening === record.id ? "읽는 중…" : "이 변경 되돌리기"}
                  </button>
                {/if}
              </td>
            </tr>
          {:else}
            <tr><td colspan="4" class="sub">아직 바꾼 기록이 없습니다. 밝기나 번호를 바꾸면 여기에 생깁니다.</td></tr>
          {/each}
        {/if}
      </tbody>
    </table>
  </div>
  {#if history && history.length > historyShown}
    <div class="actions" style="margin-top:10px">
      <button class="btn" onclick={() => (historyShown += HISTORY_PAGE)} data-history-more>이전 기록 더 보기({history.length - historyShown}개 남음)</button>
    </div>
  {/if}
  <p class="sub small" style="margin-top:12px">
    '결과 모름'은 요청이 나갔지만 탈리의 답을 받지 못한 탈리입니다(바뀌었을 수 있어 되돌리기 대상에 들어갑니다).
    바꾸기 직전의 설정을 백업해 둡니다. 되돌리면 그때 바꾼 밝기·번호만 원래 값으로 돌리고, 와이파이·주소는 건드리지 않습니다. 되돌릴 때도 탈리가 재시작합니다.
  </p>
{/if}
