<!-- 장소 이동·되돌리기·이 PC로 연결 마법사: 대상 → 미리보기 → 1대 시험 → 도착 확인 → 나머지 → 결과.
     이 PC로 연결은 같은 장소라 도착을 이 PC의 접속 목록으로 저절로 확인한다. -->
<script lang="ts">
  import { onDestroy } from "svelte";
  import { api } from "../../lib/api";
  import { activeDevices, camFull, dateText } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import type { EntryView, JobView, StateView } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";

  const MOVE_STEPS = ["대상 고르기", "미리보기", "1대 시험 이동", "도착 확인", "나머지 이동", "결과"];
  const RELINK_STEPS = ["탈리 찾기", "미리보기", "1대 시험 연결", "도착 확인(자동)", "나머지 연결", "결과"];

  const snap = $derived(app.snapshot!);
  const job = $derived(app.job);
  const byNumber = (list: ReturnType<typeof activeDevices>) =>
    list.filter((d) => d.tally_no !== null).sort((a, b) => (a.tally_no ?? 0) - (b.tally_no ?? 0));
  const candidates = $derived(byNumber(activeDevices(snap)));

  let siteId = $state(app.sites.find((s) => !s.violations.some((v) => v.error))?.id ?? app.sites[0]?.id ?? "");
  let picked = $state<string[]>(byNumber(activeDevices(app.snapshot!)).map((d) => d.ip));
  let reading = $state(false);
  let trialPick = $state<number | null>(null);
  let arrival = $state(false);
  let notSeen = $state(false);

  const name = (no: number | null) => (no ? camFull(app.ui, no) : "번호 모름");
  const site = $derived(
    job ? (job.site_name ? app.sites.find((s) => s.name === job.site_name) ?? null : null) : app.sites.find((s) => s.id === siteId) ?? null,
  );
  const revert = $derived(job?.kind === "revert");
  const relink = $derived(job?.kind === "relink");
  const STEPS = $derived(relink ? RELINK_STEPS : MOVE_STEPS);
  /** 보낼 동작 이름(버튼·확인창). */
  const verb = $derived(relink ? "연결" : "이동");
  /** 이 PC로 연결의 새 ATEM switcher IP. */
  const relayIp = $derived(job?.entries.find((e) => e.new)?.new?.relay_ip ?? "");

  // 이 PC로 연결: 시험 1대가 수락되면 1초마다 이 PC 접속 목록을 본다(시간 제한은 러스트 쪽 값).
  // 결과 단계에서도 같은 명령으로 탈리별 접속(그 탈리의 주소로 접속했는지)을 받는다.
  let joined = $state<number[]>([]);
  let waitedMs = $state(0);
  let limitMs = $state(90_000);
  let timedOut = $state(false);
  let arrivalTimer: ReturnType<typeof setInterval> | null = null;

  async function pollArrival(restart = false) {
    const view = await api.checkArrival(restart).catch((error: unknown) => {
      app.showToast(String(error));
      return null;
    });
    if (!view) return;
    joined = view.joined;
    waitedMs = view.waited_ms;
    limitMs = view.limit_ms;
    timedOut = view.timed_out;
    if (view.arrived) {
      const tally = view.job.states.find((s) => s.index === view.job.trial_index);
      app.showToast(`${name(tally?.tally_no ?? null)}이(가) 이 PC에 접속했습니다(${view.arrived})`);
    }
    app.setJob(view.job);
  }

  function stopArrival() {
    if (arrivalTimer) {
      clearInterval(arrivalTimer);
      arrivalTimer = null;
    }
  }

  $effect(() => {
    const waiting = relink && ((step === 4 && !timedOut) || (step === 6 && !job?.busy));
    if (waiting && !arrivalTimer) {
      void pollArrival();
      arrivalTimer = setInterval(() => void pollArrival(), 1000);
    } else if (!waiting) {
      stopArrival();
    }
  });

  onDestroy(stopArrival);

  async function waitAgain() {
    timedOut = false;
    await pollArrival(true);
  }

  /** 결과 단계: 수락된 탈리가 지금 그 탈리의 주소로 이 PC에 접속해 있는지(번호로는 보지 않는다). */
  function joinedHere(s: StateView): boolean {
    return joined.includes(s.index);
  }

  function stateOf(j: JobView, index: number): StateView | undefined {
    return j.states.find((s) => s.index === index);
  }

  const step = $derived.by(() => {
    if (!job) return 1;
    if (job.trial_index === null) return 2;
    const trial = stateOf(job, job.trial_index);
    if (!job.trial_confirmed) {
      if (trial?.state === "accepted") return relink || arrival ? 4 : 3;
      if (trial?.state === "sending" || job.busy) return 3;
      return 2;
    }
    const restPending = job.states.some((s) => s.index !== job.trial_index && (s.state === "pending" || s.state === "sending"));
    return restPending || job.busy ? 5 : 6;
  });

  const readyEntries = $derived(job ? job.entries.filter((e) => e.readiness === "ready") : []);
  const blocked = $derived(job ? job.entries.some((e) => e.readiness !== "ready") : false);
  const trialIndex = $derived(trialPick ?? job?.trial_index ?? readyEntries[0]?.index ?? null);
  const trialEntry = $derived(job && trialIndex !== null ? job.entries[trialIndex] : undefined);
  const lastTrial = $derived(job && job.trial_index !== null ? stateOf(job, job.trial_index) : undefined);
  const rest = $derived(job ? job.states.filter((s) => s.index !== job.trial_index && s.state !== "rejected") : []);

  async function read() {
    if (!siteId || picked.length === 0) return;
    reading = true;
    const opened = await app.run(() => api.startMove(siteId, picked));
    reading = false;
    if (opened) {
      app.setJob(opened);
      trialPick = null;
    }
  }

  function trial() {
    if (!job || trialIndex === null || !trialEntry) return;
    if (relink) {
      app.confirm = {
        title: `${name(trialEntry.tally_no)} 1대를 시험으로 이 PC에 연결할까요?`,
        lines: [
          `${name(trialEntry.tally_no)}의 ATEM switcher IP만 ${relayIp}(으)로 바꿉니다. 와이파이·탈리 주소·번호·이름은 그대로입니다.`,
          "탈리가 재시작해 10~20초 꺼졌다가 이 PC에 접속합니다. 보내기 전에 원래 설정을 백업합니다.",
          "방송 중이 아닌지 확인하세요.",
        ],
        confirm: "1대 시험 연결",
        run: async () => {
          timedOut = false;
          const index = trialIndex;
          app.setJob({ ...job, busy: true, trial_index: index });
          const updated = await app.run(() => api.sendTrial(index));
          app.setJob(updated ?? (await api.job().catch(() => null)));
        },
      };
      return;
    }
    const target = revert ? "원래 장소" : `'${job.site_name}'`;
    app.confirm = {
      title: `${name(trialEntry.tally_no)} 1대를 시험으로 ${revert ? "되돌릴까요" : "이동할까요"}?`,
      lines: [
        `${name(trialEntry.tally_no)}의 와이파이·주소 설정을 ${target}용으로 바꿉니다.`,
        "탈리가 재시작하고, 이 장소에서는 꺼집니다. 보내기 전에 원래 설정을 백업합니다.",
        "방송 중이 아닌지 확인하세요.",
      ],
      confirm: "1대 시험 이동",
      run: async () => {
        arrival = false;
        notSeen = false;
        const index = trialIndex;
        app.setJob({ ...job, busy: true, trial_index: index });
        const updated = await app.run(() => api.sendTrial(index));
        app.setJob(updated ?? (await api.job().catch(() => null)));
      },
    };
  }

  async function arrived() {
    const updated = await app.run(() => api.confirmTrial());
    if (updated) app.setJob(updated);
  }

  let restRun = 0;

  function sendRest() {
    if (!job) return;
    const count = rest.filter((s) => s.state === "pending").length;
    app.confirm = {
      title: `나머지 ${count}대를 ${revert ? "되돌릴까요" : relink ? "이 PC에 연결할까요" : "이동할까요"}?`,
      lines: [
        relink ? `ATEM switcher IP만 ${relayIp}(으)로 바꿉니다. 한 대씩 차례로 보냅니다. 보내는 동안 탈리 전원을 끄지 마세요.` : "한 대씩 차례로 보냅니다. 보내는 동안 탈리 전원을 끄지 마세요.",
        "중간에 '멈추기'를 누르면 보내던 탈리까지만 끝내고 멈춥니다.",
      ],
      confirm: `나머지 ${count}대 ${verb}`,
      run: async () => {
        // 이 실행의 번호. 멈추기는 이 번호로 보낸다(끝난 실행의 늦은 멈춤이 다음 실행을 멈추지 않게).
        restRun = Date.now();
        const run = restRun;
        app.setJob({ ...job, busy: true, rest_run: run });
        const updated = await app.run(() => api.sendRest(run));
        app.setJob(updated ?? (await api.job().catch(() => null)));
      },
    };
  }

  async function retry(index: number) {
    if (!job) return;
    app.setJob({ ...job, busy: true });
    const updated = await app.run(() => api.sendOne(index));
    app.setJob(updated ?? (await api.job().catch(() => null)));
  }

  function close() {
    const sent = job?.states.some((s) => s.request_sent) ?? false;
    const doClose = async () => {
      const ok = await app.run(() => api.closeJob());
      if (ok !== undefined) {
        app.setJob(null);
        app.moveView = "home";
      }
    };
    if (!sent || step === 6) {
      void doClose();
      return;
    }
    app.confirm = {
      title: "이 작업을 닫을까요?",
      lines: ["이미 보낸 탈리는 설정이 바뀐 상태로 남습니다.", "백업은 지워지지 않으므로 '이전 이동 되돌리기'에서 돌릴 수 있습니다."],
      confirm: "작업 닫기",
      run: doClose,
    };
  }

  function check(e: EntryView): { tag: string; cls: string; lines: string[] } {
    if (e.readiness === "read_failed") return { tag: "읽기 실패 — 보낼 수 없음", cls: "err", lines: [e.read_error ?? "현재 설정을 읽지 못했습니다."] };
    const errors = e.violations.filter((v) => v.error).map((v) => v.message);
    const warnings = e.violations.filter((v) => !v.error).map((v) => v.message);
    if (errors.length) return { tag: "오류 — 보낼 수 없음", cls: "err", lines: [...errors, ...warnings] };
    if (warnings.length) return { tag: "경고", cls: "warn", lines: warnings };
    return { tag: "문제 없음", cls: "ok", lines: [] };
  }

  function stateTone(s: StateView): string {
    return s.state === "accepted" ? "ok" : s.state === "failed" || s.state === "rejected" ? "bad" : s.state === "sending" ? "warn" : "idle";
  }

  const stateLabel: Record<string, string> = { pending: "대기", sending: "보내는 중", accepted: "수락됨", failed: "실패", rejected: "검사에서 막힘" };
</script>

<div class="spread">
  <h1>{job ? job.label : "탈리 장소 이동"}</h1>
  <div class="row" style="gap:8px">
    <button class="btn" onclick={() => (app.moveView = "home")}>목록으로</button>
    {#if job}<button class="btn" onclick={close} disabled={job.busy}>작업 닫기</button>{/if}
  </div>
</div>
<p class="lead">{step}단계 / 6단계</p>
<ol class="steps">
  {#each STEPS as label, i (i)}
    <li class:now={i + 1 === step} class:done={i + 1 < step}>{i + 1}. {label}</li>
  {/each}
</ol>

{#if step === 1}
  {#if app.sites.length === 0}
    <Banner kind="yellow" title="장소 프로필이 없습니다">먼저 '장소 추가'로 옮겨 갈 장소를 만드세요.</Banner>
  {:else}
    <h2 style="margin-top:0">옮길 장소</h2>
    <select bind:value={siteId} style="width:360px" aria-label="옮길 장소">
      {#each app.sites as s (s.id)}<option value={s.id}>{s.name} (와이파이 {s.wifi_ssid})</option>{/each}
    </select>
    {#if site && site.violations.some((v) => v.error)}
      <p class="small" style="color:var(--red-text);margin-top:6px">이 프로필에는 설정 오류가 있어 미리보기에서 모두 막힙니다. 먼저 프로필을 고치세요.</p>
    {/if}
    <h2>옮길 탈리 — 지금 접속한 {candidates.length}대 중 {picked.length}대 선택</h2>
    {#if candidates.length === 0}
      <p class="sub">번호를 아는 접속한 탈리가 없습니다. 탈리가 이 PC에 접속해야 옮길 수 있습니다(탈리 목록 화면).</p>
    {:else}
      <div class="grid4">
        {#each candidates as d (d.ip)}
          <label class="choice" class:on={picked.includes(d.ip)} style="margin:0">
            <input type="checkbox" value={d.ip} bind:group={picked} />
            <span><b>{name(d.tally_no)}</b><span class="sub small">{d.ip}</span></span>
          </label>
        {/each}
      </div>
    {/if}
    {#if reading}<div class="notice" style="margin-top:20px"><b>탈리 {picked.length}대의 현재 설정을 읽는 중입니다…</b> 한 대씩 차례로 읽습니다.</div>{/if}
    <div class="actions">
      <button class="btn primary big" onclick={read} disabled={reading || picked.length === 0 || !siteId}>현재 설정 읽기</button>
      <span class="sub">읽기만 합니다. 아직 아무것도 바뀌지 않습니다.</span>
    </div>
  {/if}
{:else if job && step === 2}
  {#if lastTrial && (lastTrial.state === "failed" || lastTrial.state === "rejected")}
    <Banner kind="red" title="{name(lastTrial.tally_no)} 시험 이동: {stateLabel[lastTrial.state]}">
      {lastTrial.message}
      {lastTrial.request_sent ? " 요청이 탈리로 나갔을 수 있으니 탈리 상태를 확인하세요." : " 탈리의 설정은 바뀌지 않았습니다."}
    </Banner>
  {/if}
  {#if relink}
    <p>탈리에서 읽은 지금 설정과 바꿀 설정입니다. <b>바꾸는 것은 ATEM switcher IP 하나뿐</b>입니다. 와이파이·탈리 주소·번호·이름·LED 설정은 읽은 값 그대로 다시 보냅니다. 맨 앞 동그라미로 <b>먼저 시험할 1대</b>를 고르세요.</p>
  {:else}
    <p>탈리에서 읽은 지금 설정과 바꿀 설정입니다. 탈리 이름·번호·LED 설정은 바꾸지 않습니다. 맨 앞 동그라미로 <b>먼저 시험할 1대</b>를 고르세요.</p>
  {/if}
  {#if !revert && !relink && site && site.addressing.mode !== "dhcp"}
    {#if !site.address_check && site.address_check_stale}
      <Banner kind="yellow" title="도착 장소({site.name}) 주소 점검: 다시 해야 함">
        점검한 뒤 장소의 와이파이 이름·중계 PC·주소 규칙이 바뀌어 예전 점검 결과를 쓰지 않습니다. 그대로 보낼 수는 있지만, 그 장소의 PC에서 '이 장소에서 주소 점검'을 다시 하고 프로필을 다시 가져오기를 권합니다.
      </Banner>
    {:else if !site.address_check}
      <Banner kind="yellow" title="도착 장소({site.name}) 주소 점검: 한 적 없음">
        새 주소를 그 장소의 다른 기기가 이미 쓰고 있는지 확인되지 않았습니다. 그대로 보낼 수는 있지만, 그 장소의 PC에서 '이 장소에서 주소 점검'을 하고 프로필을 다시 가져오기를 권합니다.
      </Banner>
    {:else if site.address_check.in_use.length > 0}
      <Banner kind="red" title="도착 장소({site.name}) 주소 점검: {dateText(site.address_check.checked_unix_ms)} · 사용 중인 주소 {site.address_check.in_use.length}개">
        사용 중으로 나온 주소로는 탈리를 보낼 수 없습니다. 그 장소에서 해결하고 다시 점검한 프로필을 가져오세요.
      </Banner>
    {:else}
      <div class="notice small" style="margin-bottom:12px">
        <b>도착 장소({site.name}) 주소 점검</b>: {dateText(site.address_check.checked_unix_ms)} · 겹치는 주소 없음. 그 뒤에 새 기기가 생겼을 수 있으니 오래됐으면 다시 점검하세요.
      </div>
    {/if}
  {/if}
  <div class="panel table">
    <table>
      <thead><tr><th style="width:150px">먼저 시험할 1대</th><th style="width:240px">지금</th><th style="width:240px">바꾼 뒤</th><th>보내기 전 검사</th></tr></thead>
      <tbody>
        {#each job.entries as e (e.index)}
          {@const c = check(e)}
          <tr data-entry={e.index}>
            <td class="num">
              <label><input type="radio" name="trial" value={e.index} checked={trialIndex === e.index} disabled={e.readiness !== "ready"} onchange={() => (trialPick = e.index)} /> {name(e.tally_no ?? e.expected_tally_no)}</label>
              <div class="sub small" style="font-weight:400">{e.address}</div>
            </td>
            {#if relink}
              <td>
                {#if e.current}ATEM switcher IP <b>{e.current.relay_ip}</b><div class="sub small">와이파이 {e.current.wifi_ssid} · 주소 {e.current.static_ip ? e.current.tally_ip : "자동(DHCP)"}</div>{:else}—{/if}
              </td>
              <td>
                {#if e.new}ATEM switcher IP <b>{e.new.relay_ip}</b><div class="small">나머지 그대로({e.changes.length === 1 && e.changes[0]?.field === "aIP" ? "바뀌는 값 1개" : `바뀌는 값 ${e.changes.length}개`})</div>{:else}—{/if}
              </td>
            {:else}
            <td>
              {#if e.current}{e.current.wifi_ssid}<div class="sub small">주소 {e.current.static_ip ? e.current.tally_ip : "자동(DHCP)"} · 중계 PC {e.current.relay_ip}</div>{:else}—{/if}
            </td>
            <td>
              {#if e.new}<b>{e.new.wifi_ssid}</b><div class="small">주소 {e.new.static_ip ? e.new.tally_ip : "자동(DHCP)"} · 중계 PC {e.new.relay_ip}</div>{:else}—{/if}
            </td>
            {/if}
            <td>
              <span class="tag {c.cls}">{c.tag}</span>
              {#each c.lines as line, i (i)}<div class="small">{line}</div>{/each}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if blocked}
    <div style="margin-top:16px">
      <Banner kind="red" title="검사에서 오류가 나와 한 대도 보낼 수 없습니다">
        <b>오류</b>는 보내기 전 검사에서 걸렸다는 뜻입니다. 아직 아무것도 보내지 않았고 탈리는 그대로입니다(시험 이동이 실패한 것과는 다릅니다). 하나라도 오류가 있으면 전체를 막습니다. 오류를 해결하거나 그 탈리를 대상에서 빼고 다시 읽으세요.
      </Banner>
    </div>
  {/if}
  <div class="actions">
    <button class="btn primary big" onclick={trial} disabled={blocked || trialIndex === null || job.busy}>1대 시험 {verb}{trialEntry ? ` (${name(trialEntry.tally_no)})` : ""}</button>
    {#if blocked}<button class="btn" onclick={close}>작업 닫고 대상 다시 고르기</button>{/if}
  </div>
{:else if job && step === 3}
  {#if !lastTrial || lastTrial.state !== "accepted"}
    <div class="panel">
      <div class="result-line">{name(trialEntry?.tally_no ?? null)}에 새 설정을 보내는 중입니다…</div>
      <p style="margin:0"><b>탈리 전원을 끄지 마세요.</b> 보내기 전에 원래 설정을 백업했습니다.</p>
    </div>
  {:else}
    <div class="panel">
      <div class="result-line"><span class="state ok">{name(lastTrial.tally_no)}: 수락됨</span></div>
      <p>{lastTrial.message} 이제 탈리가 재시작합니다.</p>
      <Banner kind="yellow" title="'수락'은 '도착'이 아닙니다">
        수락은 탈리가 새 설정을 <b>받았다</b>는 뜻입니다. {revert ? "원래 장소" : "새 장소"}의 와이파이에 붙었는지는 아직 모릅니다. 다음 단계에서 직접 확인합니다.
      </Banner>
    </div>
    <div class="actions"><button class="btn primary big" onclick={() => (arrival = true)}>도착 확인하기</button></div>
  {/if}
{:else if job && step === 4 && lastTrial && relink}
  <div class="panel" data-arrival>
    <div class="result-line"><span class="state ok">{name(lastTrial.tally_no)}: 수락됨</span></div>
    {#if !timedOut}
      <div class="question">{name(lastTrial.tally_no)}이(가) 이 PC에 접속하기를 기다리는 중입니다… {Math.floor(waitedMs / 1000)}초</div>
      <p>탈리가 재시작해 와이파이에 다시 붙는 데 15~25초 걸립니다. 이 PC의 접속 목록에 나타나면 저절로 다음 단계로 넘어갑니다(최대 {Math.round(limitMs / 1000)}초 기다림). 탈리 상태 칸 LED가 <b>분홍 → 어두운 주황</b>으로 바뀌면 접속한 것입니다.</p>
      <Banner kind="yellow" title="'수락'은 '도착'이 아닙니다">
        수락은 탈리가 새 설정을 <b>받았다</b>는 뜻입니다. 이 PC에 접속했는지는 지금 확인하는 중입니다. 확인되기 전에는 나머지를 보내지 않습니다.
      </Banner>
    {:else}
      <div class="question">{Math.round(limitMs / 1000)}초 동안 {name(lastTrial.tally_no)}이(가) 이 PC에 접속하지 않았습니다</div>
      <b>탈리 상태 칸 LED를 보세요</b>
      <ol style="margin:8px 0 12px;padding-left:22px">
        <li><b>분홍</b>: 와이파이에는 붙었지만 이 PC를 못 찾습니다. 이 PC 주소({relayIp})가 맞는지, '네트워크' 화면에 '탈리 접속을 받는 중'이 보이는지, 맥이면 로컬 네트워크 허용·윈도우면 방화벽 허용을 확인합니다.</li>
        <li><b>흰색</b>: 와이파이에 붙지 못했습니다(이번 작업은 와이파이를 바꾸지 않았으므로 공유기·전원 문제일 가능성이 큽니다). 공유기를 확인하고, 계속 흰색이면 '탈리 장소 이동'의 복구 모드로 한 대씩 설정합니다.</li>
        <li><b>파랑</b>: 아직 와이파이에 붙는 중입니다. 조금 더 기다립니다.</li>
      </ol>
      <p class="sub small">나머지 {rest.length}대는 아직 그대로입니다. 확인되기 전에는 보내지 않습니다. 잘못 바꿨다면 '이전 이동 되돌리기'에서 원래 주소로 돌릴 수 있습니다.</p>
      <div class="actions" style="margin-top:0">
        <button class="btn primary" onclick={waitAgain}>다시 기다리기</button>
        <button class="btn" onclick={close}>여기서 멈추고 닫기</button>
      </div>
    {/if}
  </div>
{:else if job && step === 4 && lastTrial}
  <div class="panel">
    {#if job.reverts_relink}
      <div class="question">{name(lastTrial.tally_no)}이(가) 예전 중계기 주소로 돌아갔나요?</div>
      <p>이 탈리는 다시 예전 중계기 주소를 보게 되어 이 PC의 탈리 목록에서 사라집니다. 재시작에 15~25초 걸립니다. 예전 중계기가 켜져 있으면 탈리 상태 칸 LED가 <b>어두운 주황</b>(연결됨·정상), 꺼져 있으면 <b>분홍</b>(중계기를 찾는 중)이 됩니다.</p>
    {:else}
    <div class="question">{revert ? "원래 장소의 맥미니" : `반대쪽(${job.site_name}) 맥미니`} 화면에서 {name(lastTrial.tally_no)} 도착을 확인했나요?</div>
    <p>탈리가 재시작해 새 와이파이에 붙는 데 15~25초 걸립니다. 그쪽 TallyBridge의 <b>탈리 목록</b>에 이 탈리가 <b>접속</b>으로 보이면 도착한 것입니다. (탈리 상태 칸 LED: 어두운 주황(연결됨·정상)·분홍 = 와이파이에 붙음, 흰색 = 못 붙음)</p>
    {/if}
    <div class="actions" style="margin-top:8px">
      <button class="btn primary big" onclick={arrived}>확인했습니다</button>
      <button class="btn big" onclick={() => (notSeen = true)}>아직 안 보입니다</button>
    </div>
  </div>
  {#if notSeen}
    <div class="panel">
      <b>아직 안 보일 때</b>
      <ol style="margin:8px 0 12px;padding-left:22px">
        <li>30초쯤 더 기다립니다.</li>
        <li>탈리 LED가 <b>흰색</b>이면 새 와이파이에 붙지 못한 것입니다(이름·비밀번호가 틀렸거나 2.4GHz가 아님). 복구 모드로 한 대씩 다시 설정합니다.</li>
        <li>LED가 <b>분홍색</b>이면 와이파이에는 붙었지만 중계 PC를 못 찾는 것입니다. 프로필의 '중계 PC 주소'가 그쪽 맥미니의 주소와 같은지 확인합니다.</li>
      </ol>
      <p class="sub small">나머지 {rest.length}대는 아직 그대로입니다. 확인되기 전에는 보내지 않습니다.</p>
      <div class="actions" style="margin-top:0"><button class="btn" onclick={close}>여기서 멈추고 닫기</button></div>
    </div>
  {/if}
{:else if job && step === 5}
  <p>시험한 {name(lastTrial?.tally_no ?? null)}은(는) {relink ? "이 PC 접속을 확인했습니다" : "도착을 확인했습니다"}. 나머지를 한 대씩 차례로 보냅니다.</p>
  <div class="panel table">
    <table>
      <thead><tr><th>탈리</th><th>상태</th></tr></thead>
      <tbody>
        {#each rest as s (s.index)}
          <tr><td class="num">{name(s.tally_no)}</td><td><span class="state {stateTone(s)}">{stateLabel[s.state]}</span></td></tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if job.busy}<div class="notice" style="margin-top:16px"><b>보내는 중입니다. 탈리 전원을 끄지 마세요.</b></div>{/if}
  <div class="actions">
    {#if job.busy}
      <button class="btn" onclick={() => app.run(() => api.stopRest(job?.rest_run ?? restRun)).then(() => app.showToast("보내던 탈리까지만 끝내고 멈춥니다"))}>멈추기</button>
    {:else}
      <button class="btn primary big" onclick={sendRest}>나머지 {rest.filter((s) => s.state === "pending").length}대 {verb}</button>
    {/if}
  </div>
{:else if job && step === 6}
  {@const accepted = job.states.filter((s) => s.state === "accepted").length}
  {@const failed = job.states.filter((s) => s.state === "failed").length}
  {@const rejected = job.states.filter((s) => s.state === "rejected").length}
  <div class="panel">
    <div class="result-line">수락 {accepted}대 · 실패 {failed}대 · 검사에서 막힘 {rejected}대</div>
    {#if relink}
      {@const joinedCount = job.states.filter((s) => s.state === "accepted" && joinedHere(s)).length}
      <Banner kind={joinedCount === accepted ? "info" : "yellow"} title="이 PC 접속: 수락 {accepted}대 중 {joinedCount}대 확인">
        {joinedCount === accepted
          ? "수락된 탈리가 모두 이 PC에 접속했습니다."
          : "'수락'은 '도착'이 아닙니다. 아직 접속하지 않은 탈리는 15~25초 더 기다려 보고, 그래도 안 보이면 탈리 상태 칸 LED 색을 확인하세요. 이 표는 접속하는 대로 바뀝니다."}
      </Banner>
    {:else}
    <Banner kind="yellow" title="'수락'은 '도착'이 아닙니다">
      {revert ? "원래 장소" : `${job.site_name} 쪽`} 맥미니의 탈리 목록에서 {accepted}대가 모두 <b>접속</b>인지 확인하세요.
    </Banner>
    {/if}
  </div>
  <div class="panel table">
    <table>
      <thead><tr><th>탈리</th><th>결과</th><th>설명</th><th></th></tr></thead>
      <tbody>
        {#each job.states as s (s.index)}
          <tr data-result={s.index}>
            <td class="num">{name(s.tally_no)}</td>
            <td><span class="state {stateTone(s)}">{stateLabel[s.state]}</span></td>
            <td>
              {s.message}
              {#if s.state === "failed"}<b>{s.request_sent ? " 요청이 나갔을 수 있어 설정이 바뀌었을 수 있습니다." : " 이 탈리의 설정은 바뀌지 않았습니다."}</b>{/if}
              {#if s.index === job.trial_index} (도착 확인함){/if}
              {#if relink && s.state === "accepted"}
                <div>{#if joinedHere(s)}<span class="state ok">이 PC에 접속함</span>{:else}<span class="state warn">접속 기다리는 중</span>{/if}</div>
              {/if}
            </td>
            <td style="text-align:right">
              {#if s.state === "failed"}<button class="btn slim" onclick={() => retry(s.index)} disabled={job.busy}>{name(s.tally_no)} 다시 보내기</button>{/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <p class="sub small" style="margin-top:12px">원래 설정은 백업해 두었습니다({job.backup_id}). 잘못 옮겼다면 '이전 이동 되돌리기'에서 돌릴 수 있습니다.</p>
  <div class="actions"><button class="btn primary big" onclick={close}>작업 닫기</button></div>
{/if}

<style>
  .grid4 {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 10px;
  }

  .question {
    font-size: 22px;
    font-weight: 700;
    margin-bottom: 10px;
  }
</style>
