<!-- 밝기 바꾸기(한 대·여러 대)와 번호 바꾸기 창. '탈리 설정'과 '이름·번호 매핑'이 함께 연다(app.deviceDialog).
     '미리보기'를 누르면 탈리 설정을 다시 읽어 미리보기 작업을 만들고 '탈리 설정' 화면으로 간다. 아직 아무것도 바꾸지 않는다. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { camFull } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import {
    batteryEstimate,
    brightnessText,
    editBlock,
    numberHolders,
    readOf,
    renumberProblem,
    valueOfPercent,
  } from "../lib/tallyEdit";
  import type { ApprovedHolder, DeviceEditInput, TallyDevice } from "../lib/types";
  import Banner from "./Banner.svelte";

  const snap = $derived(app.snapshot!);
  const dialog = $derived(app.deviceDialog);
  const deviceOf = (ip: string): TallyDevice | undefined => snap.server.devices.find((d) => d.ip === ip);
  const nameOf = (d: TallyDevice | undefined) => (d?.tally_no ? camFull(app.ui, d.tally_no) : "번호 모름");

  let opening = $state(false);

  // ── 밝기 ──
  const targets = $derived(dialog?.kind === "brightness" ? dialog.ips.map((ip) => deviceOf(ip)).filter((d) => !!d) : []);
  const firstRead = $derived(targets.length === 1 ? readOf(app.tallyReads, targets[0]!) : null);
  let percent = $state(50);
  let lastKey = "";
  $effect(() => {
    // 창을 새로 열 때만 시작 값을 정한다(한 대면 지금 값).
    const key = dialog ? JSON.stringify(dialog) : "";
    if (key === lastKey) return;
    lastKey = key;
    if (dialog?.kind === "brightness") percent = firstRead?.percent && firstRead.percent > 0 ? firstRead.percent : 50;
    if (dialog?.kind === "renumber") newNumber = null;
    choice = null;
  });
  const percentValid = $derived(Number.isInteger(percent) && percent >= 1 && percent <= 100);
  const newValue = $derived(percentValid ? valueOfPercent(app.brightnessScale, percent) : null);

  // ── 번호 ──
  const subject = $derived(dialog?.kind === "renumber" ? deviceOf(dialog.ip) : undefined);
  let newNumber = $state<number | null>(null);
  let choice = $state<"swap" | "dual" | null>(null);
  const current = $derived(subject?.tally_no ?? 0);
  const problem = $derived(subject ? renumberProblem(current, newNumber) : null);
  const holders = $derived(subject && newNumber !== null && !problem ? numberHolders(snap, subject.ip, newNumber) : []);
  // 고른 맞바꾸기·두 대 쓰기는 그때의 새 번호와 상대에만 적용된다: 번호나 상대가 바뀌면 다시 고르게 한다.
  let choiceKey = "";
  $effect(() => {
    const key = `${newNumber}|${holders.map((h) => h.ip).join(",")}`;
    if (key !== choiceKey) {
      choiceKey = key;
      choice = null;
    }
  });
  const swapBlock = $derived(
    holders.length !== 1
      ? "그 번호의 탈리가 여러 대라 맞바꿀 수 없습니다"
      : editBlock(snap, holders[0]!),
  );

  function close() {
    app.deviceDialog = null;
  }

  /** `approved`: '같은 번호로 두 대 쓰기'를 고른 때 창에 보인 그 번호의 다른 탈리(그 밖의 탈리가 생기면 백엔드가 거절). */
  async function preview(edits: DeviceEditInput[], allowDuplicate: boolean, approved: ApprovedHolder[] = []) {
    opening = true;
    const job = await app.run(() => api.startDeviceEdit(edits, allowDuplicate, approved));
    opening = false;
    if (job) app.openDeviceJob(job);
  }

  function previewBrightness() {
    if (!percentValid) return;
    void preview(
      targets.map((d) => ({ address: d.ip, brightness_percent: percent })),
      false,
    );
  }

  function previewNumber() {
    if (!subject || newNumber === null || problem) return;
    if (holders.length > 0 && choice === "swap" && !swapBlock) {
      void preview(
        [
          { address: subject.ip, tally_no: newNumber },
          { address: holders[0]!.ip, tally_no: current },
        ],
        false,
      );
      return;
    }
    if (holders.length > 0 && choice !== "dual") return;
    // 승인한 것은 창에 보인 (주소, 번호) 쌍이다(창이 열린 동안 바뀌면 선택이 풀려 다시 고르게 된다).
    void preview([{ address: subject.ip, tally_no: newNumber }], holders.length > 0, holders.map((h) => ({ ip: h.ip, tally_no: newNumber! })));
  }

  const busyJob = $derived(app.job ? `진행 중인 작업(${app.job.label})이 있어 지금은 바꿀 수 없습니다. 그 작업을 끝내고 닫은 뒤 하세요.` : null);
</script>

{#if dialog?.kind === "brightness"}
  <div class="overlay" role="dialog" aria-modal="true" aria-label="밝기 바꾸기">
    <div class="dialog wide" data-dialog="brightness">
      <h3>{targets.length === 1 ? `${nameOf(targets[0])} 밝기 바꾸기` : `고른 탈리 ${targets.length}대에 밝기 적용`}</h3>
      {#if targets.length === 1}
        <p class="sub" style="margin-bottom:14px">
          지금 탈리에 저장된 값: 막대 <b class="strong">{brightnessText(firstRead?.brightness, firstRead?.percent)}</b>
        </p>
      {:else}
        <p>고른 탈리에 같은 막대 밝기를 넣습니다. 한 대씩 차례로 저장합니다.</p>
        <table style="margin-bottom:14px">
          <thead><tr><th>고른 탈리</th><th>지금 막대 밝기</th><th>지금 배터리 예상(추정)</th></tr></thead>
          <tbody>
            {#each targets as d (d.ip)}
              {@const r = readOf(app.tallyReads, d)}
              <tr>
                <td class="num">{nameOf(d)}</td>
                <td>{brightnessText(r?.brightness, r?.percent)}</td>
                <td class="sub">{r?.brightness !== null && r?.brightness !== undefined ? batteryEstimate(r.brightness).text : "—"}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
      <div class="field">
        <label for="bright-number">새 막대 밝기{targets.length > 1 ? ` (${targets.length}대 모두)` : ""}</label>
        <div class="row" style="flex-wrap:nowrap">
          <input type="range" min="1" max="100" bind:value={percent} style="flex:1" aria-label="새 막대 밝기 슬라이더" />
          <input id="bright-number" type="number" min="1" max="100" bind:value={percent} style="width:84px" aria-label="새 막대 밝기(%)" />
          <span style="white-space:nowrap">%{percent === 100 ? " (최대)" : ""}</span>
        </div>
        <div class="chips" style="margin-top:10px">
          {#each [25, 50, 75, 100] as quick (quick)}
            <button class="chip" class:on={percent === quick} style="padding:7px 12px" onclick={() => (percent = quick)}>{quick}%</button>
          {/each}
        </div>
        <div class="hint">1~100%. LED 막대 전체(탈리 불과 상태 칸)의 밝기입니다. 100%가 최대입니다.</div>
        {#if !percentValid}<div class="small" style="color:var(--red-text);margin-top:4px">1~100 사이의 정수로 정하세요(0%는 불이 전혀 켜지지 않아 받지 않습니다).</div>{/if}
      </div>
      {#if newValue !== null}
        <div class="notice" style="margin-bottom:14px">
          <b>배터리 예상(추정)</b>
          {#if targets.length === 1 && firstRead?.brightness !== null && firstRead?.brightness !== undefined}
            <div>지금 {batteryEstimate(firstRead.brightness).text} → 바꾼 뒤 <b data-battery-after>{batteryEstimate(newValue).text}</b></div>
          {:else}
            <div>바꾼 뒤{targets.length > 1 ? ` ${targets.length}대 모두` : ""} <b data-battery-after>{batteryEstimate(newValue).text}</b></div>
          {/if}
          <div class="sub small">불이 계속 켜져 있을 때를 기준으로 계산한 값입니다. 실제와 다를 수 있습니다.</div>
        </div>
      {/if}
      {#if busyJob}<p class="small" style="color:var(--red-text)">{busyJob}</p>{/if}
      <p class="sub small" style="margin:12px 0 0">
        {targets.length > 1 ? "송출 중인 탈리는 고를 수 없습니다. " : ""}'미리보기'를 누르면 탈리 설정을 다시 읽어 바뀌는 칸을 보여 줍니다. 아직 아무것도 바뀌지 않습니다.
      </p>
      <div class="actions">
        <button class="btn" onclick={close} disabled={opening}>취소</button>
        <button class="btn primary" onclick={previewBrightness} disabled={!percentValid || opening || !!busyJob || targets.length === 0}>
          {opening ? "읽는 중…" : "미리보기"}
        </button>
      </div>
    </div>
  </div>
{:else if dialog?.kind === "renumber" && subject}
  <div class="overlay" role="dialog" aria-modal="true" aria-label="탈리 번호 바꾸기">
    <div class="dialog wide" data-dialog="renumber">
      <h3>탈리 번호 바꾸기</h3>
      <p>
        탈리 본체에 저장된 번호를 바꿉니다. 카메라를 다른 ATEM 입력에 꽂은 것뿐이라면 번호는 그대로 두고
        <button class="link" disabled={opening} onclick={() => { close(); app.go("mapping"); }}>'이름·번호 매핑'</button>에서 '따라갈 ATEM 입력'만 바꾸세요(재시작 없이 바로 적용).
      </p>
      <div class="two" style="margin-top:16px">
        <div class="field">
          <span class="sub small">지금 번호</span>
          <div class="result-line" style="margin:4px 0 0">{current}번</div>
          <div class="hint">{nameOf(subject)} · {subject.ip}</div>
        </div>
        <div class="field">
          <label for="new-number">새 번호</label>
          <input id="new-number" type="number" min="1" max="40" bind:value={newNumber} style={problem && newNumber !== null ? "border-color:var(--red)" : ""} />
          <div class="hint">1~40. 본체 이름표에 적힌 번호를 넣으세요.</div>
        </div>
      </div>
      {#if newNumber !== null && problem}
        <p class="small" style="color:var(--red-text)" data-renumber-problem>{problem}</p>
      {:else if newNumber !== null && holders.length > 0}
        <div data-renumber-duplicate>
          <Banner kind="red" title="{newNumber}번은 {holders.map((h) => nameOf(h)).join(', ')} 탈리가 이미 쓰고 있습니다">
            {holders.map((h) => h.ip).join(", ")} 탈리가 {newNumber}번입니다. 그대로 바꾸면 같은 번호의 탈리가 두 대가 되어 불이 함께 켜집니다. 아래에서 하나를 고르세요.
          </Banner>
        </div>
        <label class="choice" class:on={choice === "swap"}>
          <input type="radio" name="dup" value="swap" bind:group={choice} disabled={!!swapBlock} />
          <span>
            <b>{holders.length === 1 ? `${nameOf(holders[0])}와 맞바꾸기` : "맞바꾸기"}</b>
            <span class="sub small">{swapBlock ? swapBlock : `이 탈리는 ${newNumber}번, 그 탈리는 ${current}번이 됩니다. 두 대를 한 대씩 차례로 저장하고, 두 대 모두 재시작합니다.`}</span>
          </span>
        </label>
        <label class="choice" class:on={choice === "dual"}>
          <input type="radio" name="dup" value="dual" bind:group={choice} />
          <span><b>같은 번호로 두 대 쓰기</b><span class="sub small">같은 카메라에 탈리를 2대 달 때만 고르세요. 두 대가 항상 함께 켜지고, 탈리 목록에 '번호 중복' 표시가 남습니다.</span></span>
        </label>
        <p class="sub small" style="margin:12px 0 0">다른 번호를 쓰려면 위의 '새 번호'를 고치세요.</p>
      {:else if newNumber !== null}
        <div style="margin-bottom:14px"><span class="tag ok">{newNumber}번은 지금 쓰는 탈리가 없습니다</span></div>
      {/if}
      {#if newNumber !== null && !problem}
        <div class="notice" style="margin-top:12px">
          이름·'따라갈 ATEM 입력'·'있어야 하는 탈리'는 <b>번호</b>에 붙어 있습니다. 바꾼 뒤 이 탈리는 <b>{camFull(app.ui, newNumber)}</b>로 보이고{holders.length === 0 ? `, ${camFull(app.ui, current)} 자리는 비게 됩니다` : ""}.
        </div>
      {/if}
      {#if busyJob}<p class="small" style="color:var(--red-text)">{busyJob}</p>{/if}
      <p class="sub small" style="margin:12px 0 0">'미리보기'를 누르면 탈리 설정을 다시 읽어 바뀌는 칸을 보여 줍니다. 아직 아무것도 바뀌지 않습니다.</p>
      <div class="actions">
        <button class="btn" onclick={close} disabled={opening}>취소</button>
        <button
          class="btn primary"
          onclick={previewNumber}
          disabled={opening || !!busyJob || newNumber === null || !!problem || (holders.length > 0 && (choice === null || (choice === "swap" && !!swapBlock)))}
        >
          {opening ? "읽는 중…" : "미리보기"}
        </button>
      </div>
    </div>
  </div>
{/if}
