<!-- 이름·번호 매핑: 카메라 이름(별칭)과, 탈리 번호가 따라갈 ATEM 입력. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { showValue } from "../lib/controls";
  import { onMount } from "svelte";
  import { activeDevices, aliasOf, devicesFor, duplicateNumbers, sourceDataPending, tableOf } from "../lib/domain";
  import { brightnessText, editBlock, readOf, stateBadge } from "../lib/tallyEdit";
  import { receiversLine } from "../lib/linkActions";
  import { app } from "../lib/state.svelte";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";
  import IdentifyBanner from "../components/IdentifyBanner.svelte";
  import IdentifyButton from "../components/IdentifyButton.svelte";

  // 밝기는 '탈리 설정' 화면에서 마지막으로 읽은 값을 보여 준다(이 화면은 탈리에 요청하지 않는다).
  onMount(() => {
    void api.tallySettings().then((reads) => (app.tallyReads = reads)).catch(() => undefined);
  });

  const snap = $derived(app.snapshot!);
  const source = $derived(snap.link.source);
  const connected = $derived(snap.mapping.profile_key !== null);
  const inputs = $derived(snap.atem.input_count ?? 8);
  /** 이 PC에 접속한 탈리의 번호(1~40). 입력 수보다 큰 번호의 탈리도 실물 칸과 버튼을 쓸 수 있게 줄을 보인다. */
  const localNumbers = $derived(
    [...new Set(activeDevices(snap).flatMap((d) => (d.tally_no && d.tally_no <= 40 ? [d.tally_no] : [])))].sort((a, b) => a - b),
  );
  const rowsFor = (count: number) =>
    [...new Set([...Array.from({ length: Math.min(Math.max(count, 1), 40) }, (_, i) => i + 1), ...localNumbers])].sort((a, b) => a - b);
  const slots = $derived(rowsFor(inputs));

  async function setInput(element: HTMLSelectElement, slot: number) {
    const device = snap.mapping.profile_key ?? "";
    const ok = await app.run(() => api.setMappingEntry(slot, Number(element.value), device));
    // 실패하면 표시를 실제 값으로 되돌린다(같은 스냅샷이면 Svelte가 다시 쓰지 않는다).
    if (ok === undefined) showValue(element, String(tableOf(app.snapshot!)[slot - 1] ?? slot));
  }

  async function setAlias(slot: number, value: string) {
    if (value.trim() === aliasOf(app.ui, slot)) return;
    const own = app.uiForCurrentDevice;
    if (!own?.device_key) return;
    const ui = await app.run(() => api.setAlias(slot, value, own.device_key!));
    app.acceptUi(ui);
  }

  function reset() {
    // 확인창을 연 때의 장비(그 사이 다른 장비가 활성화됐으면 엔진이 거부해 그 장비의 매핑을 바꾸지 않는다).
    const device = snap.mapping.profile_key ?? "";
    app.confirm = {
      title: "번호 매핑을 1:1로 되돌릴까요?",
      lines: [
        "1번 탈리 = 입력 1, 2번 탈리 = 입력 2 … 로 바뀝니다. 바로 적용됩니다.",
        ...receiversLine(snap, "탈리도 이 매핑을 따라 바로 바뀝니다(번호 매핑은 보내는 PC에서만 적용)."),
        "카메라 이름은 그대로 둡니다.",
      ],
      confirm: "번호를 1:1로 되돌리기",
      run: async () => {
        const ok = await app.run(() => api.resetMapping(device));
        if (ok !== undefined) app.showToast("번호 매핑을 1:1로 되돌렸습니다");
      },
    };
  }
</script>

<h1>이름·번호 매핑</h1>
<p class="lead">카메라 이름을 붙이고, 탈리 번호가 어느 ATEM 입력을 따라갈지 정합니다. 바꾸면 바로 적용되고 이 장비용으로 기억합니다.</p>
<WarnStrip skip={["profile", "profile-ambiguous"]} />
<IdentifyBanner />

{#snippet physical(n: number)}
  <!-- 탈리마다 한 줄: 주소·상태·밝기와 그 탈리의 버튼을 같은 줄에 둔다(같은 번호가 여럿이어도 대상이 섞이지 않게). -->
  {@const list = devicesFor(snap, n)}
  {@const dup = duplicateNumbers(snap).includes(n)}
  {#each list as d (d.ip)}
    {@const r = readOf(app.tallyReads, d)}
    {@const badge = stateBadge(snap, n)}
    {@const block = editBlock(snap, d)}
    <div class="physical" data-physical={d.ip}>
      <div>
        <span class="state ok">접속</span> <span class="small">{d.ip}</span>
        {#if dup}<span class="tag warn">번호 중복</span>{/if}
        <div class="sub small">밝기 {r?.brightness !== null && r?.brightness !== undefined ? brightnessText(r.brightness, r.percent) : "모름('탈리 설정'에서 읽음)"}</div>
        {#if badge.cls !== "idle"}<div class="small" style="color:var(--{badge.cls === 'bad' ? 'red' : 'green'}-text)">{badge.text}</div>{/if}
      </div>
      <div class="physical-actions">
        <IdentifyButton device={d} quiet={block === "송출 중에는 할 수 없습니다"} />
        <button class="btn slim" disabled={!!block || !!app.job} onclick={() => (app.deviceDialog = { kind: "renumber", ip: d.ip })} data-renumber-open={d.ip}>번호 바꾸기…</button>
        {#if block === "송출 중에는 할 수 없습니다"}<div class="sub small">송출 중에는 할 수 없습니다</div>{/if}
      </div>
    </div>
  {:else}
    <span class="sub">접속한 탈리 없음</span>
  {/each}
{/snippet}

<div class="notice" style="margin-bottom:16px" data-two-numbers>
  <b>번호는 두 가지입니다. 평소에는 ②만 바꾸면 됩니다.</b>
  <div style="margin-top:6px">① <b>탈리 번호</b> — 탈리 본체 안에 저장된 번호입니다. 본체 이름표와 같게 한 번 맞춰 두고 그대로 둡니다. 본체 번호가 틀렸을 때만 '번호 바꾸기…'를 쓰세요(그 탈리가 10~20초 재시작).</div>
  <div style="margin-top:4px">② <b>따라갈 ATEM 입력</b> — 이 PC에 저장됩니다. 카메라를 다른 입력에 꽂았으면 이것만 바꾸세요(바로 적용, 탈리는 그대로).</div>
  <div class="sub small" style="margin-top:6px">예: 3번 탈리를 단 카메라를 ATEM 입력 4에 꽂았다면 → 3번 줄의 '따라갈 ATEM 입력'을 'ATEM 입력 4'로.</div>
</div>

{#if snap.mapping.profile_match === "product_name"}
  <Banner kind="yellow" title="예전에 저장한 번호 매핑을 적용했습니다">
    지금 ATEM({snap.atem.product_name}, {snap.atem.target?.ip})은 처음 보는 주소입니다. 제품명이 같은 장비
    <b>{snap.mapping.matched_profile_key}</b>의 매핑을 가져와 적용했습니다. 같은 장비가 아니거나 맞지 않으면 '번호를 1:1로 되돌리기'를 누르세요.
  </Banner>
{:else if snap.mapping.profile_match === "ambiguous"}
  <Banner kind="yellow" title="저장된 매핑 중 어느 것인지 알 수 없어 1:1로 시작했습니다">
    제품명이 같은 장비의 매핑이 여러 개 있습니다. 아래에서 다시 맞추세요.
  </Banner>
{/if}

{#if source}
  <div data-mapping-locked>
    <Banner kind="info" title="다른 TallyBridge에서 받는 중이라 이 PC에서는 번호 매핑을 바꿀 수 없습니다">
      번호 매핑과 카메라 이름은 보내는 PC({source.peer?.name ?? source.target.ip})에서 한 번만 적용합니다. 이 PC는 받은 탈리 번호별 불을
      그대로 탈리에 보냅니다. 여기서 한 번 더 적용하면 번호가 두 번 바뀌어 엉뚱한 탈리에 불이 들어옵니다. 바꾸려면 보내는 PC의 '이름·번호 매핑' 화면에서 바꿉니다.
    </Banner>
  </div>
  <div class="panel">
    <div class="sub" style="margin-bottom:8px">
      보내는 PC가 쓰는 값(읽기만): <b class="strong">{source.product_name ?? "장비 모름"}</b> · 입력 {source.input_count ?? "확인 중"}{source.input_count !== null ? "개" : ""}
    </div>
    {#if sourceDataPending(snap)}
      <p class="sub" style="margin:0" data-mapping-pending>보내는 PC의 입력 수와 번호 매핑을 아직 받지 못했습니다(연결 확인 중이거나 끊김). 받으면 여기에 보입니다.</p>
      {#if localNumbers.length > 0}
        <table style="margin-top:12px">
          <thead><tr><th>① 탈리 번호</th><th>이 번호의 실물 탈리(이 PC에 접속)</th></tr></thead>
          <tbody>
            {#each localNumbers as n (n)}
              <tr><td class="num" style="width:74px">{n}번</td><td>{@render physical(n)}</td></tr>
            {/each}
          </tbody>
        </table>
      {/if}
    {:else}
    <table>
      <thead><tr><th>① 탈리 번호</th><th>이름</th><th>② 따라가는 ATEM 입력</th><th>이 번호의 실물 탈리</th></tr></thead>
      <tbody>
        {#each rowsFor(source.input_count ?? 8) as n (n)}
          {@const value = source.table[n - 1] ?? n}
          <tr>
            <td class="num" style="width:74px">{n}번</td>
            <td style="width:170px">{aliasOf(app.ui, n) || "—"}</td>
            <td style="width:200px">{value === 0 ? "꺼짐(불을 켜지 않음)" : `ATEM 입력 ${value}`}{#if value !== n} <span class="tag warn">기본값과 다름</span>{/if}</td>
            <td>{@render physical(n)}</td>
          </tr>
        {/each}
      </tbody>
    </table>
    {/if}
  </div>
{:else if !connected}
  <div class="panel"><p class="sub" style="margin:0">ATEM에 연결하면 그 장비의 이름과 번호 매핑을 바꿀 수 있습니다.</p></div>
{:else}
  <div class="panel" data-help="mapping-table">
    <div class="spread" style="margin-bottom:8px">
      <div class="sub">장비: <b class="strong">{snap.atem.product_name}</b> · 입력 {snap.atem.input_count ?? "?"}개(장비에서 받은 값)</div>
      <button class="btn" onclick={reset} disabled={snap.mapping.identity} data-help="mapping-reset">번호를 1:1로 되돌리기</button>
    </div>
    <table>
      <thead><tr><th>① 탈리 번호</th><th>이름(비우면 'CAM n')</th><th>② 따라갈 ATEM 입력</th><th>이 번호의 실물 탈리</th></tr></thead>
      <tbody>
        {#each slots as n (n)}
          {@const value = snap.mapping.table[n - 1] ?? 0}
          <tr>
            <td class="num" style="width:74px" data-slot-label={n}>{n}번</td>
            <td style="width:170px">
              <input
                type="text"
                maxlength="16"
                placeholder="CAM {n}"
                value={aliasOf(app.ui, n)}
                style="width:146px"
                data-alias={n}
                onchange={(e) => setAlias(n, e.currentTarget.value)}
              />
            </td>
            <td>
              <select style="width:166px" value={String(value)} data-map={n} onchange={(e) => setInput(e.currentTarget, n)}>
                <option value="0">꺼짐(불을 켜지 않음)</option>
                {#each Array.from({ length: inputs }, (_, i) => i + 1) as input (input)}
                  <option value={String(input)}>ATEM 입력 {input}</option>
                {/each}
                {#if value > inputs}<option value={String(value)}>입력 {value}(장비 범위 밖)</option>{/if}
              </select>
              {#if value !== n}<div style="margin-top:4px"><span class="tag warn">기본값과 다름</span></div>{/if}
            </td>
            <td>{@render physical(n)}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <p class="sub small" style="margin-top:12px">
    {snap.mapping.identity ? "번호는 기본값입니다(1번 탈리 = 입력 1, 2번 탈리 = 입력 2 …)." : "기본값과 다른 칸이 있습니다."}
    이름은 화면 표시에만 쓰이고 탈리나 ATEM에는 보내지 않습니다.
    '이 번호의 실물 탈리'는 지금 그 번호로 이 PC에 접속한 탈리입니다. 밝기는 '탈리 설정' 화면에서 마지막으로 읽은 값입니다.
  </p>
{/if}

<style>
  .physical {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    gap: 12px;
  }

  .physical + .physical {
    margin-top: 8px;
    padding-top: 8px;
    border-top: 1px solid var(--line);
  }

  .physical-actions {
    text-align: right;
    white-space: nowrap;
  }
</style>
