<!-- 이 장소에서 주소 점검: 탈리 주소를 탈리가 아닌 기기가 쓰는지 확인하고 프로필에 저장한다. -->
<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorText } from "../../lib/api";
  import { camFull, dateText } from "../../lib/domain";
  import { app } from "../../lib/state.svelte";
  import type { CheckResult } from "../../lib/types";
  import Banner from "../../components/Banner.svelte";

  let running = $state(false);
  let result = $state<CheckResult | null>(null);
  let error = $state<string | null>(null);
  const site = $derived(app.sites.find((s) => s.id === app.checkSiteId) ?? null);

  async function run() {
    if (!app.checkSiteId) return;
    running = true;
    error = null;
    try {
      result = await api.checkSite(app.checkSiteId);
      await app.refreshSites();
    } catch (e) {
      error = errorText(e);
    } finally {
      running = false;
    }
  }

  onMount(run);
  const inUse = $derived(result?.report.check.in_use.length ?? 0);
  const notChecked = $derived(result?.report.rows.filter(([, , row]) => row.state === "not_checked").length ?? 0);
</script>

<div class="spread">
  <h1>'{site?.name ?? "?"}' 주소 점검</h1>
  <button class="btn" onclick={() => (app.moveView = "home")}>목록으로</button>
</div>
<p class="lead">이 장소의 탈리 주소를 탈리가 아닌 다른 기기가 쓰고 있는지 확인합니다. 각 주소에 신호(핑)를 보내 응답이 오는지 봅니다.</p>

{#if error}
  <Banner kind="red" title="점검하지 못했습니다">{error}</Banner>
{:else if running}
  <div class="notice"><b>점검하는 중입니다…</b> 주소 하나에 1초쯤 걸립니다.</div>
{:else if result}
  {#if inUse > 0}
    <Banner kind="red" title="사용 중인 주소가 {inUse}개 있습니다">
      그 기기의 주소를 바꾸거나, 프로필의 탈리 주소를 다른 범위로 옮기세요. 해결하기 전에는 그 주소로 탈리를 보낼 수 없습니다.
    </Banner>
  {:else if notChecked === 0}
    <Banner kind="info" title="겹치는 주소가 없습니다">점검 결과를 프로필에 저장했습니다({dateText(result.report.check.checked_unix_ms)}).</Banner>
  {/if}
  {#if notChecked > 0}
    <Banner kind="yellow" title="주소 {notChecked}개는 확인하지 못했습니다">
      확인하지 못한 주소는 점검한 것으로 저장하지 않았습니다. 그 주소로 탈리를 옮길 때는 '확인하지 않음' 경고가 붙습니다. 아래 이유를 해결하고 다시 점검하세요.
    </Banner>
  {/if}
  <div class="panel table">
    <table>
      <thead><tr><th>자리</th><th>주소</th><th>결과</th></tr></thead>
      <tbody>
        {#each result.report.rows as [number, ip, row] (ip)}
          <tr>
            <td class="num">{number}번 탈리 자리</td>
            <td>{ip}</td>
            <td>
              {#if row.state === "tally"}<span class="state ok">{camFull(app.ui, row.tally_no ?? number)} 탈리가 사용 중(정상)</span>
              {:else if row.state === "tally_not_joined"}<span class="state ok">{number}번 탈리가 사용 중(이 PC에는 아직 접속 안 함)</span>
              {:else if row.state === "other_tally"}<span class="state bad">다른 번호의 탈리가 사용 중</span><div class="sub small">{camFull(app.ui, row.tally_no)} 탈리가 이 주소를 쓰고 있습니다. 그대로 {number}번 탈리를 이 장소로 옮기면 두 탈리의 주소가 겹칩니다.</div>
              {:else if row.state === "not_checked"}<span class="state warn">확인하지 못함</span><div class="sub small">{row.reason}</div>
              {:else if row.state === "free"}<span class="state idle">비어 있음(응답 없음)</span>
              {:else if row.state === "recorded"}<span class="state warn">응답 없음 · 최근 기록 있음</span><div class="sub small">기기 번호 {row.mac}. 응답을 막아 둔 기기일 수 있습니다.</div>
              {:else}<span class="state bad">다른 기기가 사용 중</span><div class="sub small">탈리가 아닌 기기가 응답합니다{row.mac ? `(기기 번호 ${row.mac})` : ""}. 이 주소로는 탈리를 보낼 수 없습니다.</div>{/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{/if}
<div class="actions"><button class="btn primary" onclick={run} disabled={running}>다시 점검</button></div>
<div class="notice small" style="margin-top:16px">
  <b>이 점검으로 못 찾는 경우</b>: 꺼져 있는 기기, 신호에 응답하지 않도록 막아 둔 기기는 찾지 못합니다. 그래서 탈리 주소는 공유기가 자동으로 나눠 주는 범위(DHCP 범위) <b>밖</b>으로 정해 두는 것이 가장 확실합니다. 프로그램을 켜 두면 같은 점검을 {app.snapshot?.address_watch.interval_secs ?? 60}초마다 해서, 누가 탈리 주소를 쓰기 시작하면 경고합니다.
</div>
