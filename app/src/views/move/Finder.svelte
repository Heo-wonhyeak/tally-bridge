<!-- 탈리 찾기 → 이 PC로 연결: 같은 네트워크에서 탈리 설정 페이지를 찾고, 고른 탈리의 ATEM switcher IP만 이 PC로 바꾼다. -->
<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { api } from "../../lib/api";
  import { camFull, dateText, relinkSuggestion, tallyLanAddress, tallyReceivableAddrs, WEAK_SIGNAL_DBM } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import type { LocalAddr, ScanReport, ScanRow } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";

  const snap = $derived(app.snapshot!);
  const addrs = $derived(snap.network.addrs.filter((a) => !a.link_local));
  const job = $derived(app.job);

  let iface = $state(app.snapshot?.network.addrs.find((a) => !a.link_local && a.prefix_len >= 24 && a.prefix_len <= 30)?.ip ?? app.snapshot?.network.addrs[0]?.ip ?? "");
  let start = $state("");
  let end = $state("");
  let direct = $state("");
  let running = $state(false);
  let progress = $state<{ done: number; total: number } | null>(null);
  let report = $state<ScanReport | null>(null);
  let picked = $state<string[]>([]);
  let relay = $state("");
  let reading = $state(false);
  let timer: ReturnType<typeof setInterval> | null = null;

  const chosen = $derived<LocalAddr | undefined>(addrs.find((a) => a.ip === iface));
  const needsRange = $derived(!!chosen && chosen.prefix_len < 24);
  const autoRange = $derived.by(() => {
    if (!chosen || chosen.prefix_len < 24 || chosen.prefix_len > 30) return null;
    const ip = chosen.ip.split(".").map(Number);
    const value = ((ip[0]! << 24) >>> 0) + (ip[1]! << 16) + (ip[2]! << 8) + ip[3]!;
    const mask = (0xffffffff << (32 - chosen.prefix_len)) >>> 0;
    const network = (value & mask) >>> 0;
    const broadcast = (network | (~mask >>> 0)) >>> 0;
    const text = (n: number) => [n >>> 24, (n >>> 16) & 255, (n >>> 8) & 255, n & 255].join(".");
    return { first: text(network + 1), last: text(broadcast - 1), count: broadcast - network - 2 };
  });

  const rows = $derived(report?.rows ?? []);
  const selectable = (row: ScanRow) => row.kind === "tally" && !row.points_here;

  onMount(async () => {
    const state = await api.getScan().catch(() => null);
    // 다시 들어오면 지난 결과를 보여 주고, 아직 이 PC를 보지 않는 탈리를 다시 골라 둔다.
    if (state?.report) applyReport(state.report, true);
    // 찾는 도중 다른 화면에 다녀왔으면 진행 표시를 이어 받고, 끝나면 그 결과를 이 화면에 넣는다.
    if (state?.running) {
      running = true;
      progress = { done: state.done, total: state.total };
      follow(true);
    }
  });

  onDestroy(() => {
    if (timer) clearInterval(timer);
  });

  function applyReport(next: ScanReport, pickDefault: boolean) {
    report = next;
    if (pickDefault) picked = next.rows.filter((r) => selectable(r) && !r.connected_here).map((r) => r.address);
    else picked = picked.filter((ip) => next.rows.some((r) => r.address === ip && selectable(r)));
    if (!relay) relay = suggestRelay(next);
  }

  /** 찾은 탈리와 같은 네트워크인 이 PC 주소(찾은 연결)를 먼저 고른다. */
  // '이 PC로 연결' 후보는 탈리 접속을 실제로 받는 랜 주소만(PC 두 대 연결·네트워크 화면과 같은 판정).
  const receivable = $derived(tallyReceivableAddrs(snap));
  const lan = $derived(tallyLanAddress(snap));

  function suggestRelay(next: ScanReport): string {
    // 찾은 인터페이스가 받을 수 있는 주소면 그것, 아니면 공통 판정. 없으면 기본값을 주지 않는다.
    return relinkSuggestion(snap, next.interface_ip);
  }

  /**
   * 찾는 동안 진행 상황을 읽는다. `resumed`면 이 화면이 찾기를 시작하지 않았으므로(다른 화면에 다녀옴)
   * 끝났을 때 서버에 남은 결과를 직접 가져와 보여 준다.
   */
  function follow(resumed = false) {
    if (timer) clearInterval(timer);
    timer = setInterval(async () => {
      const state = await api.getScan().catch(() => null);
      if (!state) return;
      progress = { done: state.done, total: state.total };
      if (!state.running) {
        if (timer) {
          clearInterval(timer);
          timer = null;
        }
        if (resumed) {
          running = false;
          if (state.report) {
            applyReport(state.report, true);
            relay = suggestRelay(state.report);
          }
        }
      }
    }, 300);
  }

  async function scan() {
    if (!iface) return;
    running = true;
    progress = { done: 0, total: needsRange ? 0 : (autoRange?.count ?? 0) };
    follow();
    const next = await app.run(() => api.scanTallies(iface, needsRange ? start : null, needsRange ? end : null));
    running = false;
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
    if (next) {
      applyReport(next, true);
      relay = suggestRelay(next);
    }
  }

  async function checkOne() {
    if (!direct.trim()) return;
    running = true;
    const next = await app.run(() => api.scanAddress(direct.trim()));
    running = false;
    if (next) {
      const found = next.rows.find((r) => r.address === direct.trim());
      applyReport(next, false);
      if (found && selectable(found) && !picked.includes(found.address)) picked = [...picked, found.address];
      app.showToast(
        found
          ? found.kind === "tally"
            ? `${direct.trim()}: 탈리를 찾았습니다`
            : `${direct.trim()}: ${found.detail ?? "탈리가 아닙니다"}`
          : next.other_devices.includes(direct.trim())
            ? `${direct.trim()}: 탈리가 아닌 기기입니다`
            : `${direct.trim()}: 응답이 없습니다`,
      );
      direct = "";
    }
  }

  async function read() {
    if (picked.length === 0 || !relay) return;
    reading = true;
    const opened = await app.run(() => api.startRelink(picked, relay));
    reading = false;
    if (opened) {
      app.setJob(opened);
      app.moveView = "wizard";
    }
  }

  function signalText(row: ScanRow): { text: string; weak: boolean } {
    if (row.signal_dbm === null) return { text: "모름", weak: false };
    return { text: `${row.signal_dbm} dBm`, weak: row.signal_dbm < WEAK_SIGNAL_DBM };
  }

  const name = (no: number | null) => (no ? camFull(app.ui, no) : "번호 모름");
</script>

<div class="spread">
  <h1>탈리 찾기</h1>
  <button class="btn" onclick={() => (app.moveView = "home")}>목록으로</button>
</div>
<p class="lead">와이파이에는 붙어 있지만 이 PC를 보지 않는 탈리(예전 중계기 주소를 보고 있는 탈리)를 같은 네트워크에서 찾아, 이 PC로 연결합니다.</p>

<div class="notice" style="margin-bottom:16px" data-help="scan-notice">
  <b>같은 네트워크의 기기들에 웹 요청(읽기만)을 보냅니다.</b> 탈리 설정은 바꾸지 않습니다. '탈리 찾기'를 누를 때만 찾고, 한 번에 16곳까지만 요청합니다.
</div>
{#if app.info?.sim_note}
  <Banner kind="yellow" title="시뮬레이터 모드">실제 네트워크는 찾지 않고 가짜 탈리 주소만 확인합니다.</Banner>
{/if}

<div class="panel" data-help="scan-controls">
  <div class="row" style="gap:16px;align-items:flex-end;flex-wrap:wrap">
    <div class="field" style="margin:0">
      <label for="scan-iface">찾을 연결</label>
      <select id="scan-iface" bind:value={iface} style="width:300px" disabled={running}>
        {#each addrs as a (a.name + a.ip)}<option value={a.ip}>{a.name} — {a.ip}/{a.prefix_len}</option>{/each}
      </select>
    </div>
    {#if needsRange}
      <div class="field" style="margin:0"><label for="scan-start">시작 주소</label><input id="scan-start" type="text" bind:value={start} placeholder="예: 192.168.0.1" style="width:170px" /></div>
      <div class="field" style="margin:0"><label for="scan-end">끝 주소</label><input id="scan-end" type="text" bind:value={end} placeholder="예: 192.168.0.254" style="width:170px" /></div>
    {/if}
    <button class="btn primary" onclick={scan} disabled={running || !iface || (needsRange && (!start.trim() || !end.trim()))}>{running ? "찾는 중…" : "탈리 찾기"}</button>
  </div>
  <p class="sub small" style="margin:10px 0 0">
    {#if !chosen}
      이 PC에 IPv4 주소가 없습니다. 네트워크 연결을 확인하세요.
    {:else if needsRange}
      이 연결(/{chosen.prefix_len})은 주소가 많아 범위를 직접 정합니다. 한 번에 1024개까지 찾습니다. 공유기의 '접속 기기 목록'에서 탈리 주소 범위를 확인할 수 있습니다.
    {:else if autoRange}
      찾을 범위: {autoRange.first} ~ {autoRange.last} ({autoRange.count}개, 이 PC 주소 제외)
    {:else}
      이 연결(/{chosen.prefix_len})에는 다른 기기의 주소가 없습니다. 다른 연결을 고르세요.
    {/if}
  </p>
  {#if running && progress && progress.total > 0}
    <div class="notice" style="margin-top:12px"><b>찾는 중입니다… {progress.done} / {progress.total}</b> 응답이 없는 주소는 3초 안에 넘어갑니다.</div>
  {/if}
  <div class="row" style="gap:10px;margin-top:14px">
    <label for="scan-direct" class="sub small" style="flex:none">주소를 알면 직접 확인</label>
    <input id="scan-direct" type="text" bind:value={direct} placeholder="예: 192.168.0.53" style="width:170px" disabled={running} />
    <button class="btn" onclick={checkOne} disabled={running || !direct.trim()}>이 주소 확인</button>
  </div>
</div>

{#if report}
  <h2>찾은 탈리 {report.rows.filter((r) => r.kind === "tally").length}대</h2>
  <p class="sub small" style="margin-top:-6px">
    {report.interface} {report.range ? `· ${report.range}` : ""} · {report.scanned}곳 확인 · 탈리가 아닌 웹 기기 {report.other_devices.length}대 · 응답 없음 {report.silent}곳 · {dateText(report.finished_unix_ms)}
  </p>
  {#if report.sim_note}<p class="sub small">{report.sim_note}</p>{/if}
  {#each report.duplicates as n (n)}
    <Banner kind="yellow" title="{name(n)} 번호의 탈리가 {rows.filter((r) => r.tally_no === n).length}대입니다">
      {rows.filter((r) => r.tally_no === n).map((r) => r.address).join(", ")} 이(가) 같은 번호입니다. 같은 번호면 같은 카메라의 불을 함께 켭니다. 의도한 것이 아니면 한 대의 번호를 탈리 설정 페이지에서 바꾸세요.
    </Banner>
  {/each}
  <div class="panel table" data-help="scan-results">
    <table>
      <thead>
        <tr><th style="width:44px">선택</th><th>IP 주소</th><th>탈리 번호</th><th>이름</th><th>지금 보는 ATEM switcher IP</th><th>이 앱 접속</th><th>신호 세기</th></tr>
      </thead>
      <tbody>
        {#each rows as row (row.address)}
          <tr data-scan={row.address}>
            <td><input type="checkbox" value={row.address} bind:group={picked} disabled={!selectable(row) || !!job} aria-label="{row.address} 선택" /></td>
            <td>{row.address}</td>
            {#if row.kind === "tally"}
              <td class="num">{name(row.tally_no)}{#if row.duplicate}<span class="tag warn" style="margin-left:6px">번호 중복</span>{/if}</td>
              <td>{row.tally_name}</td>
              <td>
                {row.relay_ip}
                {#if row.points_here}<span class="tag ok" style="margin-left:6px">이 PC</span>{:else if row.points_other_local}<span class="tag warn" style="margin-left:6px" title="이 PC의 주소이지만 탈리 접속을 받지 않는 주소(Tailscale 등)입니다. '이 PC로 연결'로 랜 주소로 고칠 수 있습니다">이 PC의 받지 않는 주소</span>{:else}<span class="tag warn" style="margin-left:6px">다른 주소</span>{/if}
                {#if row.atem_status}<div class="sub small">탈리가 본 상태: {row.atem_status}</div>{/if}
              </td>
              <td>{#if row.connected_here}<span class="state ok">접속함</span>{:else}<span class="state idle">접속 안 함</span>{/if}</td>
              <td>
                {signalText(row).text}
                {#if signalText(row).weak}<span class="tag warn" style="margin-left:6px">신호 약함</span>{/if}
              </td>
            {:else}
              <td colspan="5">
                <span class="tag err">{row.kind === "old_firmware" ? "옛 펌웨어" : "읽지 못함"}</span>
                <span class="small">{row.detail}</span>
              </td>
            {/if}
          </tr>
        {:else}
          <tr><td colspan="7" class="sub">이 범위에서 탈리를 찾지 못했습니다. 탈리 전원과 와이파이(LED 색)를 확인하고, 다른 연결이나 범위로 찾아 보세요. LED가 흰색이면 복구 모드가 필요합니다.</td></tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if report.other_devices.length > 0}
    <p class="sub small" style="margin-top:8px">탈리가 아닌 웹 기기(공유기·프린터 등): {report.other_devices.join(", ")}</p>
  {/if}

  <h2>이 PC로 연결</h2>
  <div class="panel" data-help="relink">
    {#if job}
      <p style="margin-top:0">다른 작업({job.label})이 열려 있어 지금은 시작할 수 없습니다. 한 번에 한 작업만 할 수 있습니다.</p>
    {:else}
      <p style="margin-top:0">
        고른 탈리의 <b>ATEM switcher IP만</b> 이 PC 주소로 바꿉니다. 와이파이·탈리 주소·번호·이름·LED 설정은 탈리에서 읽은 값 그대로 다시 보냅니다. 먼저 1대만 시험하고, 이 PC에 접속하는 것을 확인한 뒤 나머지를 보냅니다.
      </p>
    {/if}
    <div class="row" style="gap:16px;align-items:flex-end;flex-wrap:wrap">
      <div class="field" style="margin:0">
        <label for="relink-ip">이 PC 주소(탈리에 넣을 값)</label>
        <select id="relink-ip" bind:value={relay} style="width:300px" disabled={!!job || receivable.length === 0}>
          {#each receivable as a (a.name + a.ip)}<option value={a.ip}>{a.ip} ({a.name})</option>{/each}
        </select>
      </div>
      <button class="btn primary big" onclick={read} disabled={reading || picked.length === 0 || !relay || !!job}>
        {reading ? "읽는 중…" : `고른 ${picked.length}대 현재 설정 읽기`}
      </button>
    </div>
    {#if receivable.length === 0}
      <p style="margin:10px 0 0" data-relink-blocked><span class="state bad">이 PC로 연결할 수 없음</span> {lan.problem ?? "탈리 접속을 받을 수 있는 랜 주소가 없습니다."}
        <button class="link" onclick={() => app.go("network")}>네트워크 화면 열기</button></p>
    {/if}
    <p class="sub small" style="margin:10px 0 0">
      읽기만 합니다. 아직 아무것도 바뀌지 않습니다. 탈리와 같은 네트워크의 이 PC 주소만 쓸 수 있습니다(다르면 미리보기에서 막습니다). 이미 이 PC를 보고 있는 탈리는 고를 수 없습니다.
    </p>
  </div>
{/if}
