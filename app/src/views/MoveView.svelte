<!-- 탈리 장소 이동: 한 번에 한 화면(홈 / 마법사 / 되돌리기 / 복구 / 주소 점검 / 탈리 찾기). -->
<script lang="ts">
  import { app } from "../lib/state.svelte";
  import MoveHome from "./move/MoveHome.svelte";
  import Wizard from "./move/Wizard.svelte";
  import RevertList from "./move/RevertList.svelte";
  import Recovery from "./move/Recovery.svelte";
  import SiteCheck from "./move/SiteCheck.svelte";
  import Finder from "./move/Finder.svelte";

  // 열린 작업이 있으면 그 작업 화면을 우선한다(앱을 다시 열었을 때도 이어서 하게).
  const view = $derived.by(() => {
    if (app.moveView === "check") return "check";
    if (app.moveView === "home") return "home";
    if (app.moveView === "finder") return "finder";
    if (app.job?.kind === "recovery") return "recovery";
    // 밝기·번호 작업은 '탈리 설정' 화면에서 진행한다(여기서는 홈의 '이어서 하기'로 안내).
    if (app.job?.device_edit) return "home";
    if (app.job) return "wizard";
    return app.moveView;
  });
</script>

{#if view === "check"}<SiteCheck />
{:else if view === "finder"}<Finder />
{:else if view === "wizard"}<Wizard />
{:else if view === "revert"}<RevertList />
{:else if view === "recovery"}<Recovery />
{:else}<MoveHome />{/if}
