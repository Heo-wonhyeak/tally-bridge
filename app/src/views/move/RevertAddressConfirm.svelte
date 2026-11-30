<!-- 되돌리기 전 지금 주소 확인(DHCP 탈리는 주소가 바뀌었을 수 있다). '이전 이동 되돌리기'와 '탈리 설정'의 바꾼 기록
     되돌리기가 함께 쓴다. 이 PC에 접속한 같은 번호 탈리가 하나뿐일 때만 그 주소를 제안하고, 아니면 비워 둔다. -->
<script lang="ts">
  import type { RevertTarget } from "../../lib/types";

  let {
    title,
    targets,
    addresses = $bindable(),
    busy = false,
    confirmLabel = "이 주소로 되돌리기 미리보기",
    oncancel,
    onconfirm,
  }: {
    title: string;
    targets: RevertTarget[];
    addresses: Record<number, string>;
    busy?: boolean;
    confirmLabel?: string;
    oncancel: () => void;
    onconfirm: () => void;
  } = $props();
</script>

<h2>지금 주소 확인: {title}</h2>
<p>공유기가 주소를 정하는 방식(DHCP)의 탈리는 주소가 바뀌었을 수 있어 지금 주소를 알아야 되돌릴 수 있습니다. 이 PC에 접속한 같은 번호 탈리가 하나뿐이면 그 주소를 미리 넣었습니다. 맞는지 확인하고, 비어 있으면 입력하세요.</p>
<div class="panel table" data-revert-address>
  <table>
    <thead><tr><th>탈리</th><th>원래 와이파이</th><th>비밀번호</th><th>지금 주소</th></tr></thead>
    <tbody>
      {#each targets as t (t.index)}
        <tr data-revert-target={t.tally_no}>
          <td class="num">{t.tally_no}번</td>
          <td>{t.original_ssid}</td>
          <td>{t.password_from_tally ? "탈리에서 읽은 값(와이파이는 그대로)" : t.password_from ? `'${t.password_from}' 프로필` : "백업에 저장된 값"}</td>
          <td>
            {#if t.needs_address}
              <input type="text" bind:value={addresses[t.index]} placeholder="예: 192.168.50.101" style="width:170px" aria-label="{t.tally_no}번 탈리의 지금 주소" />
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
  <button class="btn" onclick={oncancel} disabled={busy}>취소</button>
  <button class="btn primary" onclick={onconfirm} disabled={busy}>{busy ? "읽는 중…" : confirmLabel}</button>
</div>
