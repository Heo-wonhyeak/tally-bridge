<!-- 밝기·번호 바꾸기(와 그 되돌리기) 작업: 1 미리보기 → 2 한 대씩 보내기(다시 접속·값 확인) → 3 결과.
     장소 이동 마법사와 같은 틀(단계 막대·미리보기 표·검사 태그·진행 표·결과 표·확인창)을 쓴다. 이 작업은 시험 1대 →
     도착 확인 단계가 없고, 한 대마다 다시 접속을 확인한 뒤 다음으로 넘어간다(한 대가 실패하면 멈추고 묻는다). -->
<script lang="ts">
  import { api } from "../../lib/api";
  import { camFull, dateText } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import {
    batteryEstimate,
    brightnessText,
    changeText,
    blockedOnlyByDuplicates,
    canRetry,
    deviceStep,
    entryCheck,
    isSwap,
    planBlocked,
    resultCounts,
    rowStatus,
    sendableEntries,
  } from "../../lib/tallyEdit";
  import type { ApprovedHolder, DeviceStep, EntryView, JobView } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";
  import IdentifyButton from "../../components/IdentifyButton.svelte";

  let { job }: { job: JobView } = $props();

  const snap = $derived(app.snapshot!);
  const run = $derived(job.device_edit!);
  const step = $derived(deviceStep(job));
  const revert = $derived(run.revert);
  const ready = $derived(sendableEntries(job));
  const blocked = $derived(planBlocked(job));
  const renumbering = $derived(ready.some((e) => e.device_current && e.device_new && e.device_current.tally_no !== e.device_new.tally_no));
  const dimming = $derived(ready.some((e) => e.device_current && e.device_new && e.device_current.brightness !== e.device_new.brightness));
  // 두 대 모두 번호가 실제로 바뀌고 서로의 번호로 갈 때만 맞바꾸기다(같은 번호 두 대의 밝기만 바꾸는 것과 구분).
  const swap = $derived(isSwap(ready));

  const name = (e: EntryView | undefined) => {
    const no = e?.device_current?.tally_no ?? e?.expected_tally_no ?? null;
    return no ? camFull(app.ui, no) : "번호 모름";
  };
  const what = $derived(renumbering && dimming ? "밝기·번호" : renumbering ? "번호" : "밝기");

  let restRun = 0;

  function go(stepRequest: DeviceStep) {
    restRun = Date.now();
    const runNo = restRun;
    app.setJob({ ...job, busy: true, rest_run: runNo, device_edit: { ...run, started: true, halt: null } });
    void app.run(() => api.runDeviceEdit(runNo, stepRequest)).then(async (updated) => {
      app.setJob(updated ?? (await api.job().catch(() => null)));
      void refreshReads();
    });
  }

  async function refreshReads() {
    const reads = await api.tallySettings().catch(() => null);
    if (reads) app.tallyReads = reads;
  }

  /** 지금 송출·프리뷰 중인 대상(바꾸기 전·뒤 번호와 그 주소로 엔진이 아는 번호 중 어느 칸이든). */
  function liveStates() {
    const now = app.snapshot!;
    const flagsOf = (e: EntryView) => {
      const numbers = [
        e.device_current?.tally_no,
        e.device_new?.tally_no,
        ...now.server.devices.filter((d) => d.ip === e.address && d.active_sessions > 0).map((d) => d.tally_no),
      ].filter((n): n is number => !!n);
      return numbers.reduce((all, n) => all | (now.tally[n - 1] ?? 0), 0);
    };
    return {
      program: ready.filter((e) => flagsOf(e) & 1),
      preview: ready.filter((e) => !(flagsOf(e) & 1) && flagsOf(e) & 2),
    };
  }

  const key = (list: EntryView[]) => list.map((e) => e.index).join(",");

  function save() {
    if (blocked || ready.length === 0) return;
    // 송출 중인 탈리는 저장하지 않는다(사용자 결정 3): 확인창을 열지 않고 이유를 알린다.
    const { program, preview } = liveStates();
    if (program.length) {
      app.showToast(`${program.map(name).join("·")}이(가) 지금 송출 중이라 저장할 수 없습니다. 송출이 끝난 뒤 다시 누르세요.`);
      return;
    }
    const connected = snap.atem.state === "connected" || snap.link.source?.state === "connected";
    const changes = ready.map((e) => `${name(e)}: ${changeText(e.device_current, e.device_new)}`).join(" · ");
    app.confirm = {
      title: revert
        ? `탈리 ${ready.length}대의 ${what}를 되돌릴까요?`
        : swap
          ? `${ready[0]!.device_current!.tally_no}번 ↔ ${ready[1]!.device_current!.tally_no}번 탈리 번호를 맞바꿀까요?`
          : `탈리 ${ready.length}대에 새 ${what}를 저장할까요?`,
      lines: [
        `${changes}. 다른 설정은 그대로입니다.`,
        { bold: "저장하면 그 탈리가 10~20초 동안 꺼졌다가 다시 켜집니다. 그동안 그 탈리에는 송출 표시도 나오지 않습니다." },
        ...(preview.length
          ? [`${preview.map(name).join("·")}은(는) 지금 프리뷰 중입니다. 저장하면 그 탈리의 프리뷰(초록) 불도 10~20초 꺼집니다.`]
          : []),
        "한 대씩 차례로 보내고, 보내기 직전에 송출 중이 된 탈리는 건너뜁니다. 보내기 전에 원래 설정을 백업합니다.",
        ...(connected ? ["지금 ATEM에 연결되어 있습니다. 방송 중이면 하지 마세요."] : []),
      ],
      confirm: saveLabel,
      run: () => {
        // 승인하는 순간의 상태가 확인창이 설명한 것과 같을 때만 보낸다(그 사이 송출·프리뷰가 바뀌었으면 다시 묻는다).
        const now = liveStates();
        if (now.program.length || key(now.preview) !== key(preview)) {
          app.showToast("확인창을 연 뒤 송출·프리뷰 상태가 바뀌었습니다. 바뀐 상태로 다시 확인하세요.");
          save();
          return;
        }
        go({ step: "start" });
      },
    };
  }

  /** 되돌리기가 '되돌린 번호를 다른 탈리가 씀'으로만 막혔을 때: 같은 번호로 두 대 쓰기로 다시 미리보기. */
  function revertAllowingDuplicate() {
    const source = app.deviceRevert;
    if (!source) return;
    // 사용자가 확인하는 것은 지금 그 번호를 쓰는 바로 이 (주소, 번호) 쌍들이다. 승인하는 순간 다시 보고, 그 뒤
    // 바뀐 것은 백엔드가 거절한다.
    const numbers = new Set(
      job.entries
        .filter((e) => e.violations.some((v) => v.error && v.code === "T2"))
        .flatMap((e) => (e.device_new ? [e.device_new.tally_no] : [])),
    );
    const mine = new Set(job.entries.map((e) => e.address));
    const holdersNow = (): ApprovedHolder[] =>
      app.snapshot!.server.devices
        .filter((d) => d.active_sessions > 0 && !mine.has(d.ip) && d.tally_no !== null && numbers.has(d.tally_no))
        .map((d) => ({ ip: d.ip, tally_no: d.tally_no! }));
    const pairKey = (list: ApprovedHolder[]) => list.map((h) => `${h.ip}#${h.tally_no}`).sort().join(",");
    const holders = holdersNow();
    if (holders.length === 0) {
      app.showToast("같은 번호를 쓰는 탈리가 지금 보이지 않습니다. 작업을 닫고 다시 되돌리기를 누르세요.");
      return;
    }
    app.confirm = {
      title: "같은 번호로 두 대 쓰기로 되돌릴까요?",
      lines: [
        `되돌린 번호를 지금 다른 탈리도 쓰고 있습니다: ${holders.map((d) => `${d.tally_no}번 ${d.ip}`).join(", ")}. 같은 카메라에 탈리를 2대 달 때만 고르세요. 두 대가 항상 함께 켜지고, 탈리 목록에 '번호 중복' 표시가 남습니다.`,
        "이 탈리들과만 같은 번호로 씁니다. 그 사이 같은 번호의 다른 탈리가 생기면 진행하지 않고 다시 묻습니다.",
        "이 미리보기를 닫고 탈리 설정을 다시 읽어 새 미리보기를 만듭니다. 아직 아무것도 보내지 않았습니다.",
      ],
      confirm: "같은 번호로 두 대 쓰기로 미리보기",
      run: async () => {
        if (pairKey(holdersNow()) !== pairKey(holders)) {
          app.showToast("확인창을 연 뒤 같은 번호를 쓰는 탈리가 바뀌었습니다. 아무것도 하지 않았습니다. 다시 눌러 확인하세요.");
          return;
        }
        const closed = await app.run(() => api.closeJob());
        if (closed === undefined) return;
        app.setJob(null);
        const opened = await app.run(() => api.startRevert(source.id, source.addresses, true, holders));
        if (opened) app.openDeviceJob(opened);
      },
    };
  }

  const saveLabel = $derived(
    revert ? `${ready.length}대 ${what} 되돌리기` : swap ? "2대 번호 맞바꾸기" : `${ready.length}대에 새 ${what} 저장`,
  );

  function close() {
    const doClose = async () => {
      const ok = await app.run(() => api.closeJob());
      if (ok !== undefined) {
        app.setJob(null);
        void refreshReads();
      }
    };
    const sent = job.states.some((s) => s.request_sent);
    if (!sent || step === 3) {
      void doClose();
      return;
    }
    const unknown = resultCounts(job).unconfirmed;
    app.confirm = {
      title: "이 작업을 닫을까요?",
      lines: [
        "바뀐 것을 확인한 탈리는 바뀐 상태로 남고, 아직 보내지 않은 탈리는 그대로입니다.",
        ...(unknown > 0
          ? [`결과를 모르는 탈리 ${unknown}대는 바뀌었을 수도, 그대로일 수도 있습니다. 닫은 뒤 '탈리 설정' 화면에서 다시 읽어 확인하세요.`]
          : []),
        "백업은 지워지지 않으므로 '탈리 설정' 화면 아래 '바꾼 기록'에서 되돌릴 수 있습니다.",
      ],
      confirm: "작업 닫기",
      run: doClose,
    };
  }

  const halt = $derived(run.halt);
  const haltEntry = $derived(halt?.index !== null && halt?.index !== undefined ? job.entries[halt.index] : undefined);
  const counts = $derived(resultCounts(job));
  const deviceOf = (e: EntryView) => snap.server.devices.find((d) => d.ip === e.address && d.active_sessions > 0);
</script>

<div class="spread">
  <h1>{job.label}</h1>
  <div class="row" style="gap:8px">
    <button class="btn" onclick={close} disabled={job.busy}>작업 닫기</button>
  </div>
</div>
<p class="lead">{step}단계 / 3단계</p>
<ol class="steps">
  {#each ["미리보기", "한 대씩 보내기", "결과"] as label, i (i)}
    <li class:now={i + 1 === step} class:done={i + 1 < step}>{i + 1}. {label}</li>
  {/each}
</ol>

{#if step === 1}
  <p>
    탈리에서 방금 읽은 지금 값과 {revert ? "되돌린 뒤" : "바꿀"} 값입니다. <b>바뀌는 칸만</b> 적었습니다.
    {revert ? "그때 바꾼 밝기·번호만 원래 값으로 돌리고, 와이파이·주소는 건드리지 않습니다." : "와이파이·주소 같은 나머지 설정은 읽은 값 그대로 다시 보냅니다."}
  </p>
  <Banner kind="yellow" title={swap ? "저장하면 두 탈리가 한 대씩 10~20초 꺼졌다가 다시 켜집니다" : "저장하면 탈리가 10~20초 꺼졌다가 다시 켜집니다"}>
    {#if swap}
      첫 탈리를 바꾸고 둘째를 바꾸기 전까지 잠깐 두 대가 같은 번호({ready[0]?.device_new?.tally_no}번)가 됩니다. 그동안 그 번호 불이 두 대에 함께 켜질 수 있습니다. 방송 중이면 하지 마세요.
    {:else}
      그동안 그 탈리에는 송출 표시도 나오지 않습니다. 한 대씩 차례로 보내고, 한 대가 다시 접속한 뒤 다음 탈리로 넘어갑니다. 방송 중이면 하지 마세요.
    {/if}
  </Banner>
  <div class="panel table">
    <table>
      <thead><tr><th style="width:190px">탈리{renumbering ? "(바꾸기 전)" : ""}</th><th style="width:190px">지금</th><th style="width:240px">{revert ? "되돌린 뒤" : "바꾼 뒤"}</th><th>보내기 전 검사</th></tr></thead>
      <tbody>
        {#each job.entries as e (e.index)}
          {@const c = entryCheck(e, true)}
          {@const cur = e.device_current}
          {@const next = e.readiness === "ready" ? e.device_new : null}
          <tr data-entry={e.index}>
            <td class="num">{name(e)}<div class="sub small" style="font-weight:400">{e.address}</div></td>
            <td>
              {#if cur}
                {#if !next || cur.tally_no !== next.tally_no}<div>탈리 번호 {cur.tally_no}</div>{/if}
                {#if !next || cur.brightness !== next.brightness}<div>막대 밝기 {brightnessText(cur.brightness, cur.percent)}</div><div class="sub small">배터리 {batteryEstimate(cur.brightness).text}</div>{/if}
              {:else}—{/if}
            </td>
            <td>
              {#if cur && next}
                {#if cur.tally_no !== next.tally_no}<div>탈리 번호 <b>{next.tally_no}</b></div><div class="small">바꾼 뒤 이름: {camFull(app.ui, next.tally_no)}</div>{/if}
                {#if cur.brightness !== next.brightness}<div>막대 밝기 <b>{brightnessText(next.brightness, next.percent)}</b></div><div class="small">배터리 {batteryEstimate(next.brightness).text}(추정)</div>{/if}
                <div class="small">나머지 그대로(바뀌는 값 {e.changes.length}개)</div>
              {:else}
                <span class="sub">— {c.nothing ? (revert ? "되돌릴 것 없음" : "바꿀 것 없음") : "이번에는 보내지 않음"}</span>
              {/if}
            </td>
            <td>
              <span class="tag {c.cls}">{c.nothing && revert ? "그때 바뀌지 않음" : c.tag}</span>
              {#each c.lines as line, i (i)}<div class="small">{line}</div>{/each}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if renumbering}
    <div class="notice" style="margin-top:16px">
      이름·'따라갈 ATEM 입력'·'있어야 하는 탈리'는 <b>번호</b>에 붙어 있어 그대로 남습니다. 실물 탈리의 번호가 바뀌는 것이므로 본체 이름표도 바꿔 붙이세요.
    </div>
  {/if}
  {#if blocked}
    <div style="margin-top:16px">
      <Banner kind="red" title="검사에서 오류가 나와 한 대도 보낼 수 없습니다">
        <b>오류</b>는 보내기 전 검사에서 걸렸다는 뜻입니다. 아직 아무것도 보내지 않았고 탈리는 그대로입니다. 하나라도 오류가 있으면 전체를 막습니다. 오류를 해결하거나 작업을 닫고 그 탈리를 빼고 다시 하세요.
        {#if revert && blockedOnlyByDuplicates(job) && app.deviceRevert}
          <div style="margin-top:8px">되돌린 번호를 다른 탈리가 쓰고 있어 막혔습니다. 같은 카메라에 탈리 2대를 단 것이면 '같은 번호로 두 대 쓰기'로 되돌릴 수 있습니다.</div>
        {/if}
        {#snippet actions()}
          {#if revert && blockedOnlyByDuplicates(job) && app.deviceRevert}
            <button class="btn slim" onclick={revertAllowingDuplicate} data-revert-dual>같은 번호로 두 대 쓰기…</button>
          {/if}
        {/snippet}
      </Banner>
    </div>
  {:else if ready.length === 0}
    <div style="margin-top:16px">
      <Banner kind="info" title={revert ? "되돌릴 탈리가 없습니다" : "바꿀 탈리가 없습니다"}>모두 이미 그 값입니다. 작업을 닫으세요.</Banner>
    </div>
  {/if}
  <div class="actions">
    {#if !blocked && ready.length > 0}
      <button class="btn primary big" onclick={save} disabled={job.busy} data-device-save>{saveLabel}</button>
      <span class="sub">보내기 전에 원래 설정을 백업합니다.</span>
    {:else}
      <button class="btn" onclick={close}>작업 닫기</button>
    {/if}
  </div>
{:else if step === 2}
  <p>한 대씩 차례로 보냅니다. 한 대가 다시 접속하고 새 값을 다시 읽어 확인한 뒤 다음 탈리로 넘어갑니다.</p>
  {#if halt && !job.busy}
    {@const who = haltEntry ? name(haltEntry) : null}
    <div class="panel" data-device-halt={halt.kind}>
      {#if halt.kind === "failed"}
        {@const sentBefore = halt.index !== null && (job.states.find((s) => s.index === halt.index)?.request_sent ?? false)}
        <div class="question">{sentBefore ? `${who ?? "탈리"}의 결과를 몰라 멈췄습니다(바뀌었을 수 있음)` : `${who ?? "탈리"}에 보내지 못해 멈췄습니다`}</div>
        <p>{halt.detail ?? (haltEntry ? rowStatus(job, run.rows[haltEntry.index]!).detail : "")}</p>
      {:else if halt.kind === "no_rejoin"}
        <div class="question">{Math.round(run.limit_ms / 1000)}초 동안 {who}이(가) 다시 접속하지 않았습니다</div>
        <b>탈리 상태 칸 LED를 보세요</b>
        <ol style="margin:8px 0 12px;padding-left:22px">
          <li><b>분홍</b>: 와이파이에는 붙었지만 이 PC를 못 찾습니다. '네트워크' 화면에 '탈리 접속을 받는 중'이 보이는지 확인합니다.</li>
          <li><b>흰색</b>: 와이파이에 붙지 못했습니다(이번 작업은 와이파이를 바꾸지 않았으므로 공유기·전원 문제일 가능성이 큽니다).</li>
          <li><b>파랑</b>: 아직 와이파이에 붙는 중입니다. 조금 더 기다립니다.</li>
        </ol>
      {:else if halt.kind === "unverified" || halt.kind === "mismatch"}
        <div class="question">{who}이(가) 다시 접속했지만 바뀐 값을 확인하지 못했습니다</div>
        <p>{halt.detail ?? ""}</p>
      {:else}
        <div class="question">보내기를 멈췄습니다</div>
        <p>보내던 탈리까지 끝냈습니다. 남은 탈리는 아직 그대로입니다.</p>
      {/if}
      <p class="sub small">남은 탈리는 아직 보내지 않았습니다. 같은 문제가 다음 탈리에서 되풀이되지 않게 여기서 멈췄습니다. 계속할지 고르세요.</p>
      <div class="actions" style="margin-top:0">
        {#if halt.kind === "failed" && halt.index !== null && run.rows[halt.index] && canRetry(job, run.rows[halt.index]!)}
          <button class="btn primary" onclick={() => go({ step: "retry", index: halt.index! })}>{who} 다시 보내기</button>
        {:else if (halt.kind === "no_rejoin" || halt.kind === "stopped") && halt.index !== null && run.rows[halt.index]?.phase === "no_rejoin"}
          <button class="btn primary" onclick={() => go({ step: "recheck", index: halt.index! })}>다시 기다리기</button>
        {:else if halt.kind === "unverified" || halt.kind === "mismatch"}
          <button class="btn primary" onclick={() => go({ step: "recheck", index: halt.index! })}>다시 확인하기</button>
        {/if}
        {#if counts.waiting > 0}
          <button class="btn" onclick={() => go({ step: "start" })}>{halt.kind === "stopped" && halt.index === null ? "이어서 보내기" : "이 탈리는 두고 나머지 계속"}</button>
        {/if}
        <button class="btn" onclick={close}>여기서 멈추고 닫기</button>
      </div>
    </div>
  {/if}
  <div class="panel table">
    <table>
      <thead><tr><th style="width:190px">탈리</th><th style="width:220px">상태</th><th>설명</th></tr></thead>
      <tbody>
        {#each run.rows.filter((r) => job.entries[r.index]?.readiness === "ready") as row (row.index)}
          {@const e = job.entries[row.index]!}
          {@const s = rowStatus(job, row)}
          <tr data-row={row.index}>
            <td class="num">{name(e)}<div class="sub small" style="font-weight:400">{changeText(e.device_current, e.device_new)}</div></td>
            <td><span class="state {s.tone}">{s.text}</span></td>
            <td class={s.detail ? "" : "sub"}>{s.detail || "—"}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if job.busy}
    <div class="notice" style="margin-top:16px"><b>보내는 중입니다. 탈리 전원을 끄지 마세요.</b> 재시작 중인 탈리는 그동안 불이 꺼져 있습니다(이 동안 '미접속' 경고는 띄우지 않습니다).</div>
    <div class="actions">
      <button class="btn" onclick={() => app.run(() => api.stopRest(job.rest_run ?? restRun)).then(() => app.showToast("보내던 탈리까지만 끝내고 멈춥니다"))}>멈추기</button>
      <span class="sub">보내던 탈리까지만 끝내고 멈춥니다.</span>
    </div>
  {/if}
{:else}
  <div class="panel">
    <div class="result-line" data-result-counts>
      바뀜 확인 {counts.changed}대{counts.unconfirmed ? ` · 확인 못 함 ${counts.unconfirmed}대` : ""} · 실패 {counts.failed}대 · 건너뜀 {counts.skipped}대{counts.halted ? ` · 멈춤 ${counts.halted}대` : ""}
    </div>
    {#if counts.halted > 0}
      <Banner kind="yellow" title="앞 탈리 때문에 멈춘 탈리가 {counts.halted}대 있습니다">
        번호를 바꾸는 앞 탈리를 보내지 못했거나 그 새 번호를 아직 확인하지 못해, 같은 번호가 두 대가 되지 않도록 남은 번호 변경을 보내지 않았습니다. 앞 탈리를 '다시 보내기'나 '다시 확인하기'로 끝내면 이어서 보냅니다. 다시 보낼 수 없는 탈리(검사에서 막힘)면 작업을 닫고 새로 미리보기를 만드세요.
      </Banner>
    {:else if counts.unconfirmed > 0}
      <Banner kind="yellow" title="바뀌었는지 확인하지 못한 탈리가 {counts.unconfirmed}대 있습니다">
        설정은 보냈지만 다시 접속하지 않았거나, 송출 중이라 값을 다시 읽지 못했거나, 앞선 요청의 결과를 모릅니다. 송출이 끝난 뒤 '다시 확인하기'(또는 '다시 보내기')로 확인하세요. 확인하기 전에는 바뀌었다고 보지 않습니다.
      </Banner>
    {:else if counts.failed + counts.skipped > 0}
      <Banner kind="yellow" title="아직 바뀌지 않은 탈리가 {counts.failed + counts.skipped}대 있습니다">
        송출 중이라 건너뛴 탈리는 송출이 끝난 뒤, 실패한 탈리는 원인을 확인한 뒤 '다시 보내기'를 누르세요.
      </Banner>
    {:else}
      <Banner kind="info" title={renumbering ? "탈리가 새 번호로 다시 접속했습니다" : "탈리가 모두 다시 접속했습니다"}>
        다시 접속한 뒤 탈리에서 설정을 다시 읽어 확인했습니다.{renumbering ? " '불 켜 보기'로 실물이 맞는지 확인하고 본체 이름표를 바꿔 붙이세요." : ""}
      </Banner>
    {/if}
  </div>
  <div class="panel table">
    <table>
      <thead><tr><th style="width:170px">탈리 주소</th><th style="width:130px">결과</th><th>설명</th><th></th></tr></thead>
      <tbody>
        {#each run.rows.filter((r) => job.entries[r.index]?.readiness === "ready") as row (row.index)}
          {@const e = job.entries[row.index]!}
          {@const s = rowStatus(job, row)}
          {@const live = deviceOf(e)}
          <tr data-result={row.index}>
            <td class="num">{e.address}<div class="sub small" style="font-weight:400">{name(e)}</div></td>
            <td><span class="state {s.tone}">{s.text}</span></td>
            <td>
              {changeText(e.device_current, e.device_new)}. {s.detail}
              {#if e.device_new && e.device_current && e.device_new.tally_no !== e.device_current.tally_no && row.phase === "verified"}
                <div class="small">이제 <b>{camFull(app.ui, e.device_new.tally_no)}</b>(으)로 보입니다.</div>
              {/if}
            </td>
            <td style="text-align:right;white-space:nowrap">
              {#if canRetry(job, row)}
                <button class="btn slim" onclick={() => go({ step: "retry", index: row.index })}>{name(e)} 다시 보내기</button>
              {:else if row.phase === "no_rejoin" || row.phase === "unverified" || row.phase === "mismatch" || row.phase === "rejoined_unread"}
                <button class="btn slim" onclick={() => go({ step: "recheck", index: row.index })}>다시 확인하기</button>
              {:else if row.phase === "halted" && row.blocked_by !== null}
                <span class="sub small">{name(job.entries[row.blocked_by])}부터 {row.unconfirmed ? "확인하세요" : "다시 보내세요"}</span>
              {:else if live && row.phase === "verified"}
                <IdentifyButton device={live} inline />
              {/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <p class="sub small" style="margin-top:12px">
    원래 설정은 백업해 두었습니다({dateText(Number(/-(\d{12,})-/.exec(job.backup_id ?? "")?.[1]) || null)} · {job.label}). 잘못 바꿨다면 '탈리 설정' 화면 아래 '바꾼 기록'에서 되돌릴 수 있습니다.
  </p>
  <div class="actions"><button class="btn primary big" onclick={close}>작업 닫기</button></div>
{/if}

<style>
  .question {
    font-size: 22px;
    font-weight: 700;
    margin-bottom: 10px;
  }
</style>
