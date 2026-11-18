<!-- 이전 이동 되돌리기: 백업 목록에서 골라 되돌리기 미리보기를 만든다. -->
<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import { dateText } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import type { BackupSummary, RevertTarget } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";

  let backups = $state<BackupSummary[] | null>(null);
  let opening = $state<string | null>(null);
  // DHCP로 옮긴 탈리가 있으면 지금 주소를 확인받는다(백업 항목 번호 → 주소 글자).
  let confirming = $state<{ backup: BackupSummary; targets: RevertTarget[]; addresses: Record<number, string> } | null>(null);

  onMount(async () => {
    backups = (await app.run(() => api.backups())) ?? [];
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
  <h2>지금 주소 확인: {c.backup.label}</h2>
  <p>공유기가 주소를 정하는 방식(DHCP)으로 옮긴 탈리는 지금 주소를 알아야 되돌릴 수 있습니다. 이 PC에 접속한 같은 번호 탈리의 주소를 미리 넣었습니다. 맞는지 확인하고, 비어 있으면 입력하세요.</p>
  <div class="panel table">
    <table>
      <thead><tr><th>탈리</th><th>원래 와이파이</th><th>비밀번호</th><th>지금 주소</th></tr></thead>
      <tbody>
        {#each c.targets as t (t.index)}
          <tr data-revert-target={t.tally_no}>
            <td class="num">{t.tally_no}번</td>
            <td>{t.original_ssid}</td>
            <td>{t.password_from_tally ? "탈리에서 읽은 값(와이파이는 그대로)" : t.password_from ? `'${t.password_from}' 프로필` : "백업에 저장된 값"}</td>
            <td>
              {#if t.needs_address}
                <input type="text" bind:value={c.addresses[t.index]} placeholder="예: 192.168.50.101" style="width:170px" aria-label="{t.tally_no}번 탈리의 지금 주소" />
                {#if !t.suggested_ip}<div class="sub small">이 PC에 접속한 {t.tally_no}번 탈리가 없거나 둘 이상이라 제안하지 못했습니다.</div>{/if}
              {:else}
                {t.moved_ip}
              {/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
  <div class="actions">
    <button class="btn" onclick={() => (confirming = null)} disabled={opening !== null}>취소</button>
    <button class="btn primary" onclick={() => begin(c.backup, c.addresses)} disabled={opening !== null}>
      {opening ? "읽는 중…" : "이 주소로 되돌리기 미리보기"}
    </button>
  </div>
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
