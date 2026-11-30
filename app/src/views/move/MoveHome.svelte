<script lang="ts">
  import { api } from "../../lib/api";
  import { dateText, isLocalAddress } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import type { SiteView } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";
  import WarnStrip from "../../components/WarnStrip.svelte";
  import SiteEditor from "./SiteEditor.svelte";

  let editing = $state<SiteView | "new" | null>(null);
  let exporting = $state<SiteView | null>(null);
  let includePassword = $state(false);
  let recoverySite = $state<string>("");

  const snap = $derived(app.snapshot!);
  const job = $derived(app.job);

  function addressText(site: SiteView): string {
    if (site.addressing.mode === "dhcp") return "주소는 공유기가 정함(DHCP)";
    const rule = site.addressing.tally_ips;
    return rule.rule === "sequential"
      ? `고정 IP ${rule.first_ip}부터 ${site.tally_count}대`
      : `고정 IP 표 ${rule.entries.length}줄`;
  }

  function remove(site: SiteView) {
    app.confirm = {
      title: `'${site.name}' 프로필을 삭제할까요?`,
      lines: ["저장된 와이파이 비밀번호와 주소 점검 결과도 함께 지웁니다.", "탈리의 설정은 바뀌지 않습니다."],
      confirm: "삭제",
      danger: true,
      run: async () => {
        const ok = await app.run(() => api.deleteSite(site.id));
        if (ok !== undefined) {
          app.showToast(`'${site.name}' 프로필을 삭제했습니다`);
          await app.refreshSites();
        }
      },
    };
  }

  async function doExport() {
    const site = exporting;
    if (!site) return;
    const path = await app.run(() => api.exportSite(site.id, includePassword));
    exporting = null;
    if (path) app.showToast(`내보냈습니다: ${path}`);
  }

  async function doImport() {
    const imported = await app.run(() => api.importSite());
    if (imported) {
      app.showToast(`'${imported.site.name}' 프로필을 가져왔습니다${imported.note ? `. ${imported.note}` : ""}`);
      await app.refreshSites();
    }
  }

  async function startRecovery() {
    if (!recoverySite) return;
    const opened = await app.run(() => api.startRecovery(recoverySite));
    if (opened) {
      app.setJob(opened);
      app.moveView = "recovery";
    }
  }

  function check(site: SiteView) {
    app.checkSiteId = site.id;
    app.moveView = "check";
  }
</script>

<h1>탈리 장소 이동</h1>
<p class="lead">탈리 한 세트를 다른 장소(다른 와이파이)로 옮깁니다. 탈리가 재시작하므로 방송 중에는 하지 마세요.</p>
<WarnStrip />

{#if job}
  <Banner kind="info" title="진행 중인 작업이 있습니다: {job.label}">
    한 번에 한 작업만 할 수 있습니다. 이 작업을 끝내고 닫아야 새 작업을 시작할 수 있습니다.
    {#snippet actions()}
      <button
        class="btn primary slim"
        onclick={() => (job.device_edit ? app.go("tally-settings") : (app.moveView = job.kind === "recovery" ? "recovery" : "wizard"))}
      >이어서 하기</button>
    {/snippet}
  </Banner>
{/if}

<h2 style="margin-top:0">무엇을 할까요?</h2>
<div class="panel" data-help="finder-entry">
  <div class="spread">
    <div><b>탈리 찾기 → 이 PC로 연결</b><div class="sub small">와이파이에는 붙어 있지만 예전 중계기 주소를 보고 있어 목록에 안 나오는 탈리를 찾아, ATEM switcher IP만 이 PC로 바꿉니다. 장소는 그대로입니다.</div></div>
    <button class="btn primary" onclick={() => (app.moveView = "finder")} data-open-finder>탈리 찾기</button>
  </div>
</div>
<div class="panel" data-help="move-start">
  <div class="spread">
    <div><b>탈리를 다른 장소로 옮기기</b><div class="sub small">지금 접속한 탈리의 와이파이·주소 설정을 다른 장소용으로 바꿉니다. 먼저 1대만 시험합니다.</div></div>
    <button class="btn primary" disabled={!!job || app.sites.length === 0} onclick={() => (app.moveView = "wizard")}>장소 이동 시작</button>
  </div>
</div>
<div class="panel" data-help="revert">
  <div class="spread">
    <div><b>이전 이동 되돌리기</b><div class="sub small">이동하기 전에 저장해 둔 백업으로 탈리 설정을 원래대로 돌립니다.</div></div>
    <button class="btn" disabled={!!job} onclick={() => (app.moveView = "revert")}>백업 목록 보기</button>
  </div>
</div>
<div class="panel" data-help="recovery">
  <div class="spread">
    <div><b>복구 모드</b><div class="sub small">탈리가 와이파이를 못 찾아 LED가 흰색일 때, 탈리의 설정용 와이파이로 한 대씩 다시 설정합니다.</div></div>
    <div class="row" style="gap:8px;flex:none">
      <select bind:value={recoverySite} disabled={!!job} aria-label="복구할 장소">
        <option value="">적용할 장소 고르기</option>
        {#each app.sites as site (site.id)}<option value={site.id}>{site.name}</option>{/each}
      </select>
      <button class="btn" disabled={!!job || !recoverySite} onclick={startRecovery}>복구 모드 열기</button>
    </div>
  </div>
</div>

<h2>장소 프로필</h2>
{#if job}
  <p class="sub small" data-edit-locked>
    작업({job.label})이 열려 있는 동안에는 장소 프로필을 추가·편집·삭제·가져오기·주소 점검할 수 없습니다. 보내는 설정이 도중에 바뀌지 않게 하려는 것입니다. 작업을 끝내고 닫으면 다시 할 수 있습니다(내보내기는 됩니다).
  </p>
{/if}
<div class="panel table" data-help="sites">
  <table>
    <thead><tr><th>장소</th><th>와이파이 비밀번호</th><th></th></tr></thead>
    <tbody>
      {#each app.sites as site (site.id)}
        {@const here = isLocalAddress(snap, site.relay_ip)}
        {@const errors = site.violations.filter((v) => v.error)}
        <tr data-site={site.name}>
          <td>
            <b>{site.name}</b>
            {#if here}<span class="tag">이 PC가 있는 장소</span>{/if}
            <div class="sub small">와이파이 {site.wifi_ssid} · {addressText(site)} · 중계 PC {site.relay_ip}</div>
            <div style="margin-top:4px">
              {#if site.addressing.mode === "dhcp"}
                <span class="tag">주소 점검 해당 없음</span>
              {:else if !site.address_check && site.address_check_stale}
                <span class="tag warn">다시 점검 필요 — 점검 뒤 와이파이 이름·중계 PC·주소가 바뀜</span>
              {:else if !site.address_check}
                <span class="tag warn">주소 점검 안 함</span>
              {:else if site.address_check.in_use.length > 0}
                <span class="tag err">사용 중인 주소 {site.address_check.in_use.length}개</span>
                <span class="sub small">{dateText(site.address_check.checked_unix_ms)}</span>
              {:else}
                <span class="tag ok">겹치는 주소 없음</span>
                <span class="sub small">{dateText(site.address_check.checked_unix_ms)}</span>
              {/if}
              {#if site.address_check && site.address_check.checked.length < site.addresses.length}
                <span class="tag warn">확인 못 한 주소 {site.addresses.length - site.address_check.checked.length}개</span>
              {/if}
              {#if errors.length > 0}<span class="tag err">설정 오류 {errors.length}개 — 이 프로필로는 옮길 수 없음</span>{/if}
            </div>
          </td>
          <td>
            {#if site.open_network}<span class="tag">열린 네트워크</span>
            {:else if site.has_password}<span class="tag ok">저장됨</span>
            {:else}<span class="tag err">없음 — 다시 입력 필요</span>{/if}
          </td>
          <td style="text-align:right;white-space:nowrap">
            {#if here && site.addressing.mode !== "dhcp"}<button class="btn slim" disabled={!!job} onclick={() => check(site)}>이 장소에서 주소 점검</button>{/if}
            <button class="btn slim" disabled={!!job} onclick={() => (editing = site)}>편집</button>
            <button class="btn slim" onclick={() => { exporting = site; includePassword = false; }}>내보내기</button>
            <button class="btn slim" disabled={!!job} onclick={() => remove(site)}>삭제</button>
          </td>
        </tr>
      {:else}
        <tr><td colspan="3" class="sub">장소 프로필이 없습니다. '장소 추가'로 비전홀·렉케이스 같은 장소를 만드세요.</td></tr>
      {/each}
    </tbody>
  </table>
</div>
<div class="actions">
  <button class="btn" disabled={!!job} onclick={() => (editing = "new")}>장소 추가</button>
  <button class="btn" disabled={!!job} onclick={doImport}>파일에서 가져오기</button>
</div>
<p class="sub small" style="margin-top:12px">
  <b>주소 점검</b>은 그 장소에 있는 PC에서만 할 수 있습니다(다른 장소의 네트워크는 여기서 보이지 않습니다). 점검 결과는 프로필과 함께 저장되고 내보내기 파일에도 들어가므로, 반대쪽 PC에서 점검한 뒤 프로필을 내보내 이쪽에서 가져오면 출발 전에 결과를 볼 수 있습니다.
  와이파이 비밀번호는 프로필 파일이 아니라 {app.info?.secret_store}에 저장합니다.
</p>

{#if editing}
  <SiteEditor site={editing === "new" ? null : editing} onclose={() => (editing = null)} />
{/if}

{#if exporting}
  <div class="overlay" role="dialog" aria-modal="true" aria-label="프로필 내보내기">
    <div class="dialog">
      <h3>'{exporting.name}' 프로필 내보내기</h3>
      <p>
        다른 컴퓨터의 TallyBridge에서 가져올 수 있는 파일로 저장합니다. 주소 점검 결과({exporting.address_check ? dateText(exporting.address_check.checked_unix_ms) : "없음"})도 함께 들어갑니다.
      </p>
      <label class="choice" class:on={includePassword}>
        <input type="checkbox" bind:checked={includePassword} disabled={!exporting.has_password} />
        <span>
          <b>와이파이 비밀번호 포함</b>
          <span class="sub small">기본은 꺼짐입니다. 켜면 파일을 받은 사람은 누구나 비밀번호를 볼 수 있습니다. 끄면 가져온 컴퓨터에서 비밀번호를 다시 입력합니다.</span>
        </span>
      </label>
      <div class="actions">
        <button class="btn" onclick={() => (exporting = null)}>취소</button>
        <button class="btn primary" onclick={doExport}>파일로 내보내기</button>
      </div>
    </div>
  </div>
{/if}
