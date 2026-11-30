<!-- 이전 이동 되돌리기: 백업 목록에서 골라 되돌리기 미리보기를 만든다. -->
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import { dateText } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import type { BackupSummary, RevertTarget } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";
  import RevertAddressConfirm from "./RevertAddressConfirm.svelte";

  let backups = $state<BackupSummary[] | null>(null);
  let opening = $state<string | null>(null);
  // DHCP로 옮긴 탈리가 있으면 지금 주소를 확인받는다(백업 항목 번호 → 주소 글자).
  let confirming = $state<{ backup: BackupSummary; targets: RevertTarget[]; addresses: Record<number, string> } | null>(null);

  onMount(async () => {
    const all = (await app.run(() => api.backups())) ?? [];
    // 밝기·번호 기록(과 그 되돌린 기록)은 '탈리 설정' 화면의 '바꾼 기록'에서 되돌린다.
    const edits = new Set(((await api.tallyEditHistory().catch(() => [])) ?? []).map((record) => record.id));
    backups = all.filter((backup) => backup.kind !== "device_edit" && !edits.has(backup.id));
  });

  const kindText: Record<string, string> = { move: "장소 이동", revert: "되돌리기", recovery: "복구 모드", relink: "이 PC로 연결" };

  async function open(backup: BackupSummary) {
    opening = backup.id;
    const targets = await app.run(() => api.revertTargets(backup.id));
    if (targets && targets.some((t) => t.needs_address)) {
      opening = null;
      const addresses: Record<number, string> = {};
      for (const t of targets) if (t.needs_address) addresses[t.index] = t.suggested_ip ?? "";
      confirming = { backup, targets, addresses };
      return;
    }
    if (targets) await begin(backup, {});
    opening = null;
  }

  async function begin(backup: BackupSummary, addresses: Record<number, string>) {
    opening = backup.id;
    const job = await app.run(() => api.startRevert(backup.id, addresses));
    opening = null;
    if (job) {
      confirming = null;
      app.setJob(job);
      app.moveView = "wizard";
    }
  }
</script>

<div class="spread">
  <h1>이전 이동 되돌리기</h1>
  <button class="btn" onclick={() => (app.moveView = "home")}>목록으로</button>
</div>
<p class="lead">이동하기 직전에 저장한 백업으로 탈리의 와이파이·주소 설정을 원래대로 돌립니다.</p>
<Banner kind="yellow" title="이 PC가 탈리와 같은 네트워크에 있어야 합니다">
  탈리는 지금 옮겨 간 장소의 와이파이에 있습니다. 그 장소의 네트워크에 연결된 PC에서 되돌려야 탈리에 닿습니다.
</Banner>

{#if confirming}
  {@const c = confirming}
  <RevertAddressConfirm
    title={c.backup.label}
    targets={c.targets}
    bind:addresses={confirming.addresses}
    busy={opening !== null}
    oncancel={() => (confirming = null)}
    onconfirm={() => begin(c.backup, c.addresses)}
  />
{/if}

<h2>백업 목록</h2>
<div class="panel table">
  <table>
    <thead><tr><th>만든 때</th><th>내용</th><th>탈리</th><th></th></tr></thead>
    <tbody>
      {#if backups === null}
        <tr><td colspan="4" class="sub">불러오는 중…</td></tr>
      {:else}
        {#each backups as backup (backup.id)}
          <tr data-backup={backup.id}>
            <td>{dateText(backup.created_unix_ms)}</td>
            <td>{#if backup.kind === "relink"}<b>{backup.label}</b>{:else}{kindText[backup.kind] ?? backup.kind}: <b>{backup.label}</b>{/if}</td>
            <td>{backup.tally_count}대 중 {backup.possibly_applied}대 바뀜</td>
            <td style="text-align:right">
              <button class="btn primary slim" disabled={backup.possibly_applied === 0 || opening !== null || !!app.job} onclick={() => open(backup)}>
                {opening === backup.id ? "읽는 중…" : "이 이동 되돌리기"}
              </button>
            </td>
          </tr>
        {:else}
          <tr><td colspan="4" class="sub">백업이 없습니다. 탈리를 한 번이라도 옮기면 여기에 생깁니다.</td></tr>
        {/each}
      {/if}
    </tbody>
  </table>
</div>
<p class="sub small" style="margin-top:12px">
  되돌리기도 이동과 같은 순서로 합니다: 현재 설정 읽기 → 미리보기 → 1대 시험 → 도착 확인 → 나머지. 원래 와이파이의 비밀번호는 탈리마다 <b>그 탈리의 원래 와이파이 이름</b>과 같은 장소 프로필에서 가져옵니다(없으면 미리보기에서 막히고, 같은 이름의 프로필이 여럿인데 비밀번호가 다르면 시작하지 않습니다). '이 PC로 연결'을 되돌릴 때는 와이파이를 바꾼 적이 없으므로 ATEM switcher IP만 원래 주소로 돌리고, 비밀번호는 탈리에서 읽은 값을 그대로 씁니다.
</p>
