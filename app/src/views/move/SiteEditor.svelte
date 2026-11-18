<!-- 장소 프로필 추가·편집. 저장할 때 러스트가 값을 검사하고, 비밀번호는 OS 자격증명 저장소에 넣는다. -->
<script lang="ts">
  import { untrack } from "svelte";
  import { api } from "../../lib/api";
  import { app } from "../../lib/state.svelte";
  import type { AddressingInput, PasswordInput, SiteView } from "../../lib/types";

  let { site, onclose }: { site: SiteView | null; onclose: () => void } = $props();

  type Mode = "sequential" | "table" | "dhcp";
  // 편집 창은 열릴 때의 프로필 값을 한 번 복사해 입력칸을 채운다(그 뒤 목록이 바뀌어도 입력 중인 값은 그대로).
  const start = untrack(() => {
    const a = site?.addressing;
    const base = {
      name: site?.name ?? "",
      ssid: site?.wifi_ssid ?? "",
      open: site?.open_network ?? false,
      relay: site?.relay_ip ?? "",
      count: site?.tally_count ?? 8,
      hasPassword: site?.has_password ?? false,
    };
    if (!a || a.mode === "dhcp") {
      return { ...base, mode: (a ? "dhcp" : "sequential") as Mode, mask: "255.255.255.0", gateway: "", first: "", rows: [] as { tally_no: number; ip: string }[] };
    }
    if (a.tally_ips.rule === "sequential") {
      return { ...base, mode: "sequential" as Mode, mask: a.subnet_mask, gateway: a.gateway, first: a.tally_ips.first_ip, rows: [] };
    }
    return { ...base, mode: "table" as Mode, mask: a.subnet_mask, gateway: a.gateway, first: "", rows: a.tally_ips.entries.map((e) => ({ ...e })) };
  });

  let name = $state(start.name);
  let ssid = $state(start.ssid);
  let password = $state("");
  let clearPassword = $state(false);
  let openNetwork = $state(start.open);
  let mode = $state<Mode>(start.mode);
  let mask = $state(start.mask);
  let gateway = $state(start.gateway);
  let first = $state(start.first);
  let count = $state(start.count);
  let rows = $state(start.rows.length ? start.rows : [{ tally_no: 1, ip: "" }]);
  let relay = $state(start.relay);
  let saving = $state(false);
  let error = $state<string | null>(null);

  async function save() {
    saving = true;
    error = null;
    const addressing: AddressingInput =
      mode === "dhcp"
        ? { mode: "dhcp" }
        : mode === "sequential"
          ? { mode: "sequential", subnet_mask: mask, gateway, first_ip: first }
          : { mode: "table", subnet_mask: mask, gateway, entries: rows.filter((r) => r.ip.trim()).map((r) => ({ tally_no: Number(r.tally_no), ip: r.ip.trim() })) };
    const pw: PasswordInput = password ? { action: "set", value: password } : clearPassword ? { action: "clear" } : { action: "keep" };
    try {
      const saved = await api.saveSite({
        id: site?.id ?? null,
        name,
        wifi_ssid: ssid,
        open_network: openNetwork,
        password: pw,
        relay_ip: relay,
        addressing,
        tally_count: Number(count),
      });
      await app.refreshSites();
      const errors = saved.violations.filter((v) => v.error);
      app.showToast(errors.length ? `저장했지만 오류가 ${errors.length}개 있어 이 프로필로는 옮길 수 없습니다` : `'${saved.name}' 프로필을 저장했습니다`);
      onclose();
    } catch (e) {
      error = typeof e === "string" ? e : "저장하지 못했습니다.";
    } finally {
      saving = false;
    }
  }

  const problems = $derived(site?.violations ?? []);
</script>

<div class="overlay" role="dialog" aria-modal="true" aria-label="장소 프로필">
  <div class="dialog wide">
    <h3>{site ? `'${site.name}' 편집` : "장소 추가"}</h3>
    {#if error}<div class="banner red"><div><div class="t">저장하지 못했습니다</div><div>{error}</div></div></div>{/if}
    {#if problems.length > 0}
      <div class="notice small" style="margin-bottom:12px">
        <b>지금 저장된 값의 문제</b>
        <ul style="margin:4px 0 0;padding-left:18px">
          {#each problems as v, i (i)}<li><span class="tag {v.error ? 'err' : 'warn'}">{v.error ? "오류" : "경고"}</span> {v.message}</li>{/each}
        </ul>
      </div>
    {/if}
    <div class="two">
      <div class="field"><label for="s-name">장소 이름</label><input id="s-name" type="text" bind:value={name} placeholder="예: 비전홀" /></div>
      <div class="field"><label for="s-ssid">와이파이 이름(SSID)</label><input id="s-ssid" type="text" bind:value={ssid} /></div>
    </div>
    <div class="field">
      <label for="s-pw">와이파이 비밀번호</label>
      <input id="s-pw" type="password" bind:value={password} disabled={openNetwork} placeholder={site?.has_password ? "저장된 비밀번호 유지(바꿀 때만 입력)" : "8자 이상"} autocomplete="off" />
      <div class="hint">
        {app.info?.secret_store}에 저장합니다. 탈리는 2.4GHz 와이파이에만 붙습니다.
        <label style="margin-left:12px"><input type="checkbox" bind:checked={openNetwork} /> 비밀번호 없는 열린 네트워크</label>
        {#if site?.has_password}<label style="margin-left:12px"><input type="checkbox" bind:checked={clearPassword} /> 저장된 비밀번호 지우기</label>{/if}
      </div>
    </div>
    <div class="field">
      <label for="s-mode">탈리 주소 방식</label>
      <select id="s-mode" bind:value={mode}>
        <option value="sequential">고정 IP — 1번부터 번호순으로 정해 주기 (권장)</option>
        <option value="table">고정 IP — 번호마다 주소를 직접 적기</option>
        <option value="dhcp">자동(DHCP) — 공유기가 정해 줌</option>
      </select>
    </div>
    {#if mode === "sequential"}
      <div class="two">
        <div class="field"><label for="s-first">1번 탈리의 주소</label><input id="s-first" type="text" bind:value={first} placeholder="예: 192.168.50.51" /><div class="hint">2번은 끝자리 +1, 3번은 +2 … 로 이어집니다.</div></div>
        <div class="field"><label for="s-count">이 장소의 탈리 수</label><input id="s-count" type="number" min="1" max="40" bind:value={count} /><div class="hint">주소 점검에서 확인할 범위입니다.</div></div>
      </div>
    {:else if mode === "table"}
      <div class="field">
        <span class="field-label">번호별 주소</span>
        {#each rows as row, i (i)}
          <div class="row" style="margin-bottom:6px">
            <input type="number" min="1" max="40" bind:value={row.tally_no} style="width:90px" aria-label="탈리 번호" />
            <input type="text" bind:value={row.ip} placeholder="192.168.50.61" style="width:220px" aria-label="주소" />
            <button class="btn slim" onclick={() => (rows = rows.filter((_, j) => j !== i))}>빼기</button>
          </div>
        {/each}
        <button class="btn slim" onclick={() => (rows = [...rows, { tally_no: rows.length + 1, ip: "" }])}>줄 더하기</button>
      </div>
    {/if}
    <div class="two">
      <div class="field"><label for="s-relay">중계 PC(맥미니) 주소</label><input id="s-relay" type="text" bind:value={relay} /><div class="hint">탈리의 ATEM switcher IP에 들어갑니다.</div></div>
      {#if mode !== "dhcp"}
        <div class="field"><label for="s-gw">게이트웨이(공유기 주소)</label><input id="s-gw" type="text" bind:value={gateway} /></div>
        <div class="field"><label for="s-mask">서브넷 마스크</label><input id="s-mask" type="text" bind:value={mask} /></div>
      {/if}
    </div>
    {#if mode !== "dhcp"}
      <div class="banner yellow" style="margin:0 0 12px">
        <div>
          <div class="t">탈리 주소는 공유기의 자동 할당(DHCP) 범위 밖으로 정하세요</div>
          <div class="small">공유기가 다른 기기에 같은 주소를 나눠 주면 탈리와 부딪힙니다. 예: 공유기가 .100~.200을 나눠 준다면 탈리는 .51~.90처럼 그 밖의 주소를 씁니다. '이 장소에서 주소 점검'은 지금 켜져 있고 응답하는 기기만 찾습니다(꺼진 기기·응답을 막은 기기는 못 찾음).</div>
        </div>
      </div>
    {:else}
      <div class="notice small" style="margin-bottom:12px">DHCP로 옮긴 탈리는 새 주소를 미리 알 수 없어, 되돌릴 때 탈리의 지금 주소를 알아야 합니다.</div>
    {/if}
    <div class="notice small">저장할 때 주소가 서로 맞는지 검사합니다. 오류가 있는 프로필은 저장은 되지만 그 프로필로는 이동할 수 없습니다. 주소를 바꾸면 예전 주소 점검 결과는 지워집니다.</div>
    <div class="actions">
      <button class="btn" onclick={onclose} disabled={saving}>취소</button>
      <button class="btn primary" onclick={save} disabled={saving || !name.trim()}>{saving ? "저장하는 중…" : "저장"}</button>
    </div>
  </div>
</div>

<style>
  .field-label {
    display: block;
    font-weight: 600;
    margin-bottom: 4px;
  }
</style>
