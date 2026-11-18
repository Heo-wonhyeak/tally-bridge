<!-- 이름·번호 매핑: 카메라 이름(별칭)과, 탈리 번호가 따라갈 ATEM 입력. -->
<script lang="ts">
  import { api } from "../lib/api";
  import { aliasOf } from "../lib/domain";
  import { app } from "../lib/state.svelte";
  import Banner from "../components/Banner.svelte";
  import WarnStrip from "../components/WarnStrip.svelte";

  const snap = $derived(app.snapshot!);
  const connected = $derived(snap.mapping.profile_key !== null);
  const inputs = $derived(snap.atem.input_count ?? 8);
  const slots = $derived(Array.from({ length: Math.min(Math.max(inputs, 1), 40) }, (_, i) => i + 1));

  async function setInput(slot: number, value: string) {
    await app.run(() => api.setMappingEntry(slot, Number(value)));
  }

  async function setAlias(slot: number, value: string) {
    if (value.trim() === aliasOf(app.ui, slot)) return;
    const ui = await app.run(() => api.setAlias(slot, value));
    if (ui) app.ui = ui;
  }

  function reset() {
    app.confirm = {
      title: "번호 매핑을 1:1로 되돌릴까요?",
      lines: ["1번 탈리 = 입력 1, 2번 탈리 = 입력 2 … 로 바뀝니다. 바로 적용됩니다.", "카메라 이름은 그대로 둡니다."],
      confirm: "번호를 1:1로 되돌리기",
      run: async () => {
        const ok = await app.run(() => api.resetMapping());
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

{#if !connected}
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
              <select style="width:240px" value={String(value)} data-map={n} onchange={(e) => setInput(n, e.currentTarget.value)}>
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
