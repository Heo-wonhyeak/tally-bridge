<!-- 이름·번호 매핑: 카메라 이름(별칭)과, 탈리 번호가 따라갈 ATEM 입력. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { showValue } from "../lib/controls";
  import { aliasOf, sourceDataPending, tableOf } from "../lib/domain";
  import { receiversLine } from "../lib/linkActions";
  import { app } from "../lib/state.svelte";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";

  const snap = $derived(app.snapshot!);
  const source = $derived(snap.link.source);
  const connected = $derived(snap.mapping.profile_key !== null);
  const inputs = $derived(snap.atem.input_count ?? 8);
  const slots = $derived(Array.from({ length: Math.min(Math.max(inputs, 1), 40) }, (_, i) => i + 1));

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
    {:else}
    <table>
      <thead><tr><th>탈리 번호</th><th>이름</th><th>따라가는 ATEM 입력</th></tr></thead>
      <tbody>
        {#each Array.from({ length: Math.min(Math.max(source.input_count ?? 8, 1), 40) }, (_, i) => i + 1) as n (n)}
          {@const value = source.table[n - 1] ?? n}
          <tr>
            <td class="num" style="width:120px">CAM {n}</td>
            <td style="width:240px">{aliasOf(app.ui, n) || "—"}</td>
            <td>{value === 0 ? "꺼짐(불을 켜지 않음)" : `ATEM 입력 ${value}`}{#if value !== n} <span class="tag warn">기본값과 다름</span>{/if}</td>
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
      <thead><tr><th>탈리 번호</th><th>이름(비우면 'CAM n')</th><th>따라갈 ATEM 입력</th></tr></thead>
      <tbody>
        {#each slots as n (n)}
          {@const value = snap.mapping.table[n - 1] ?? 0}
          <tr>
            <td class="num" style="width:120px">CAM {n}</td>
            <td style="width:240px">
              <input
                type="text"
                maxlength="16"
                placeholder="CAM {n}"
                value={aliasOf(app.ui, n)}
                style="width:200px"
                data-alias={n}
                onchange={(e) => setAlias(n, e.currentTarget.value)}
              />
            </td>
            <td>
              <select style="width:240px" value={String(value)} data-map={n} onchange={(e) => setInput(e.currentTarget, n)}>
                <option value="0">꺼짐(불을 켜지 않음)</option>
                {#each Array.from({ length: inputs }, (_, i) => i + 1) as input (input)}
                  <option value={String(input)}>ATEM 입력 {input}</option>
                {/each}
                {#if value > inputs}<option value={String(value)}>입력 {value}(장비 범위 밖)</option>{/if}
              </select>
              {#if value !== n}<span class="tag warn">기본값과 다름</span>{/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <p class="sub small" style="margin-top:12px">
    {snap.mapping.identity ? "번호는 기본값입니다(1번 탈리 = 입력 1, 2번 탈리 = 입력 2 …)." : "기본값과 다른 칸이 있습니다."}
    이름은 화면 표시에만 쓰이고 탈리나 ATEM에는 보내지 않습니다.
  </p>
{/if}
