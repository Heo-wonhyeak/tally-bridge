// 개발용 화면 자동 확인(UI2): 탈리 찾기 → 이 PC로 연결 → 되돌리기, 도움말·따라하기, 첫 실행 안내.
// `qa` 기능 빌드 + TALLYBRIDGE_QA_OUT + TALLYBRIDGE_QA_FLOW=ui2 일 때만 불린다.
//
// 전제(tallysim): fake-atem 127.0.0.1:19910, fake-site --numbers 3,4 --waiting 3,4 (예전 중계기 주소를 보는 탈리 2대),
// --decoys <앞자리>.1 (탈리가 아닌 웹 기기), --silent <앞자리>.9 (응답 없음). 실제 네트워크로는 아무것도 보내지 않는다.
import { api } from "./lib/api";
import { currentSource } from "./lib/domain";
import { tallyReceivableAddrs } from "./lib/domain";
import { HELP_TOPICS } from "./lib/help";
import { app } from "./lib/state.svelte";
import {
  addFailure,
  button,
  check,
  click,
  confirmDialog,
  el,
  failureCount,
  go,
  log,
  setInput,
  shot,
  shotOf,
  sleep,
  text,
  waitFor,
} from "./qa";

const ATEM = "127.0.0.1:19910";

export async function run() {
  await log("QA(UI2) 시작");
  try {
    await flow();
  } catch (error) {
    addFailure();
    await log(`FAIL 예외: ${String(error)}`);
  }
  await log(`QA(UI2) 끝 — 실패 ${failureCount()}건`);
}

const joinedCount = () => app.snapshot!.server.devices.filter((d) => d.active_sessions > 0 && d.tally_no).length;

async function flow() {
  const snap = () => app.snapshot!;
  await waitFor("화면 준비", () => app.ready);
  await check("시뮬레이터 모드 표시", !!app.info?.sim_note, app.info?.sim_note ?? "");

  // ── 첫 실행 안내 ──
  await go("main");
  await check("첫 실행 안내 보임", !!el("[data-onboarding]") && text().includes("처음 시작하기"));
  await api.connect(ATEM, currentSource(await api.snapshot()));
  await waitFor("ATEM 연결", () => snap().atem.state === "connected", 20000);
  await shot("01-main-onboarding", "첫 실행: '처음 시작하기' 도움말을 권하는 안내(처음 시작하기 / 다시 보지 않기), 사이드바 아래 '도움말' 버튼");

  // ── 탈리 목록: 접속한 탈리 없음 → 탈리 찾기 ──
  await go("tallies");
  await check("예전 중계기를 보는 탈리는 목록에 없음", joinedCount() === 0, `접속 ${joinedCount()}대`);
  await shot("02-tallies-find-entry", "탈리 목록: 접속한 탈리 없음 + '탈리 찾기' 버튼과 '목록에 없는 탈리가 있나요?' 안내");
  await click("탈리 찾기");
  await waitFor("탈리 찾기 화면", () => app.screen === "move" && app.moveView === "finder");
  await check("탈리 찾기 화면 열림 + 읽기만 안내", text().includes("같은 네트워크의 기기들에 웹 요청(읽기만)을 보냅니다"));

  // 찾을 연결: 가짜 탈리가 있는 유선/와이파이 연결(en*)을 고른다.
  const iface = snap().network.addrs.find((a) => a.name.startsWith("en") && a.prefix_len >= 24) ?? snap().network.addrs[0]!;
  setInput(el<HTMLSelectElement>("#scan-iface"), iface.ip);
  await sleep(200);
  await shot("03-finder-before", `탈리 찾기: 찾을 연결(${iface.name} ${iface.ip}/${iface.prefix_len}), 자동 범위, 읽기만 안내, 주소 직접 확인`);

  await click("탈리 찾기");
  // R3: 찾는 도중 다른 화면에 갔다가 돌아와도 진행 표시가 이어지고 끝나면 결과가 들어온다
  // (응답 없는 주소가 시간 제한(3초)까지 걸려 찾기가 몇 초 걸린다).
  await sleep(300);
  await go("tallies");
  await sleep(300);
  await click("탈리 찾기");
  await waitFor("탈리 찾기 화면(다시)", () => app.moveView === "finder");
  await sleep(300);
  const resumed = text().includes("찾는 중입니다") || text().includes("찾는 중…");
  await check("R3 찾는 도중 다시 들어오면 진행 표시를 이어 받음", resumed);
  if (resumed) await shot("03b-finder-resumed-progress", "R3: 찾는 도중 탈리 목록에 다녀와도 '찾는 중… n/m' 진행 표시를 이어 받음");
  const found = await waitFor("찾기 결과", () => text().includes("찾은 탈리 2대"), 30000);
  await check("R3 다시 들어온 화면에 완료 결과가 들어옴", found);
  await check("탈리 2대 찾음", found);
  const report = (await api.getScan()).report;
  await check("탈리가 아닌 웹 기기 1대 판별", (report?.other_devices.length ?? 0) === 1, report?.other_devices.join(",") ?? "");
  await check("응답 없는 주소 판별", (report?.silent ?? 0) >= 1, String(report?.silent));
  await check("시뮬레이터: 가짜 경로만 확인", (report?.sim_note ?? "").includes("가짜 탈리 주소"), report?.sim_note ?? "");
  const rows = report?.rows ?? [];
  const oldRelay = rows[0]?.relay_ip ?? "";
  await check(
    "결과 표: 번호·이름·예전 ATEM switcher IP·접속 안 함·신호",
    rows.length === 2 && rows.every((r) => r.tally_no && r.tally_name && !r.points_here && !r.connected_here && r.signal_dbm !== null),
    rows.map((r) => `${r.address} ${r.tally_no} ${r.relay_ip}`).join(" / "),
  );
  await shot("04-finder-results", `탈리 찾기 결과: 탈리 2대(지금 보는 ATEM switcher IP ${oldRelay} = '다른 주소', 이 앱 접속 안 함, 신호 세기), 탈리 아닌 기기 1·응답 없음 집계, 이 PC로 연결`);

  // 주소 직접 확인(탈리가 아닌 기기).
  const decoy = report?.other_devices[0] ?? "";
  setInput(el<HTMLInputElement>("#scan-direct"), decoy);
  await sleep(150);
  await click("이 주소 확인");
  await waitFor("직접 확인 알림", () => (app.toast ?? "").includes(decoy), 10000);
  await check("주소 직접 확인: 탈리가 아닌 기기", (app.toast ?? "").includes("탈리가 아닌 기기"), app.toast ?? "");

  // ── 서브넷이 다른 이 PC 주소로는 막힌다 ──
  // '이 PC로 연결' 후보는 탈리 접속을 받는 랜 주소만이다(Tailscale 100.x 등은 후보가 아니다). 같은 판정으로 고른다.
  const other = tallyReceivableAddrs(snap()).find((a) => a.ip !== iface.ip);
  if (other) {
    setInput(el<HTMLSelectElement>("#relink-ip"), other.ip);
    await sleep(200);
    await click("고른 2대 현재 설정 읽기");
    await waitFor("미리보기(다른 네트워크)", () => app.job?.kind === "relink" && app.job.entries.length === 2, 30000);
    await sleep(400);
    const blockedAll = (app.job?.entries ?? []).every((e) => e.readiness === "rejected" && e.violations.some((v) => v.error && v.code === "N5"));
    await check(
      "다른 네트워크의 이 PC 주소 → 미리보기 오류(N5), 전체 금지",
      blockedAll && text().includes("한 대도 보낼 수 없습니다"),
      (app.job?.entries ?? []).map((e) => e.violations.map((v) => `${v.code}:${v.message}`).join("|")).join(" / "),
    );
    // 작업이 열려 있으면 다른 작업과 프로필 편집이 막힌다.
    const second = await api.startMove("none", ["127.0.0.1"]).then(() => "열림", (e: unknown) => String(e));
    await check("한 번에 한 작업(이 PC로 연결이 열려 있으면 장소 이동 막힘)", second.includes("이미 열려 있는 작업"), second);
    const edit = await api
      .saveSite({ id: null, name: "x", wifi_ssid: "x", open_network: true, password: { action: "clear" }, relay_ip: iface.ip, addressing: { mode: "dhcp" }, tally_count: 1 })
      .then(() => "저장됨", (e: unknown) => String(e));
    await check("작업 중 장소 프로필 편집 막힘", edit.includes("바꿀 수 없습니다"), edit);
    await shot("05-relink-preview-subnet-error", `이 PC로 연결 미리보기: 이 PC 주소를 다른 네트워크(${other.ip})로 고르면 '같은 서브넷에 있지 않습니다'(N5) 오류 → 전체 금지`);
    await click("작업 닫고 대상 다시 고르기");
    await waitFor("작업 닫힘", () => !app.job);
  } else {
    await check("다른 네트워크 주소 확인용 두 번째 주소", false);
  }

  // ── 이 PC로 연결: 미리보기 → 1대 시험 → 자동 도착 → 나머지 → 결과 ──
  app.moveView = "finder";
  await sleep(500);
  setInput(el<HTMLSelectElement>("#relink-ip"), iface.ip);
  await sleep(200);
  await click("고른 2대 현재 설정 읽기");
  await waitFor("미리보기", () => app.job?.kind === "relink" && app.job.entries.length === 2, 30000);
  await sleep(400);
  const entries = app.job?.entries ?? [];
  await check("미리보기: 2대 모두 보낼 수 있음", entries.every((e) => e.readiness === "ready"), entries.map((e) => e.readiness).join(","));
  await check(
    "미리보기: 바뀌는 값은 ATEM switcher IP(aIP)뿐",
    entries.every((e) => e.changes.length === 1 && e.changes[0]!.field === "aIP" && e.changes[0]!.after === iface.ip),
    entries.map((e) => e.changes.map((c) => `${c.field}:${c.before}→${c.after}`).join(";")).join(" / "),
  );
  await check(
    "미리보기: 와이파이·주소는 그대로",
    entries.every((e) => e.current && e.new && e.current.wifi_ssid === e.new.wifi_ssid && e.current.tally_ip === e.new.tally_ip && e.current.static_ip === e.new.static_ip),
  );
  await shot("06-relink-preview", `이 PC로 연결 미리보기: ATEM switcher IP ${oldRelay} → ${iface.ip}만 바뀜, 나머지 그대로`);

  await click("1대 시험 연결");
  await shot("07-relink-trial-confirm", "1대 시험 연결 확인창(바뀌는 것, 재시작, 백업, 방송 중 아님)");
  await confirmDialog("1대 시험 연결");
  const waiting = await waitFor("도착 기다리는 중", () => text().includes("접속하기를 기다리는 중"), 30000);
  await check("시험 1대 수락 → 자동 도착 확인 대기", waiting);
  await shot("08-relink-waiting-arrival", "도착 확인(자동): 이 PC 접속 목록을 1초마다 확인, '수락은 도착이 아님'");
  const arrived = await waitFor("자동 도착 확인", () => !!app.job?.trial_confirmed, 60000);
  await check("엔진 접속 목록으로 도착 자동 확인", arrived, app.toast ?? "");
  await check(
    "수동 확인 버튼 없음(자동 확인)",
    ![...document.querySelectorAll<HTMLButtonElement>("button")].some((b) => b.innerText.trim() === "확인했습니다"),
  );
  await shot("09-relink-rest", "자동 확인 뒤 5단계: '이 PC 접속을 확인했습니다' + '나머지 1대 연결'");
  // ── R12-01: 확인창 → 진행 화면 → 멈추기를 실제로 누른다(시뮬레이터 일괄 지연 TALLYBRIDGE_SIM_REST_DELAY_MS 동안) ──
  await click("나머지 ");
  await confirmDialog("나머지 ");
  await check("일괄 전송을 승인하면 확인창이 바로 닫힘", !el(".dialog"));
  const stopVisible = await waitFor("진행 화면의 멈추기", () => !!button("멈추기") && !!app.job?.busy, 3000);
  await check("진행 중 '멈추기'를 누를 수 있음(화면을 덮는 확인창 없음)", stopVisible && !el(".overlay"));
  await shot("09b-relink-rest-stop-button", "R12-01: '나머지 1대 연결' 승인 직후 확인창이 닫히고 진행 화면의 '멈추기'를 누를 수 있음");
  await click("멈추기");
  await waitFor("일괄 전송 멈춤", () => !!app.job && !app.job.busy, 30000);
  const pendingAfterStop = app.job?.states.filter((s) => s.state === "pending").length ?? -1;
  await check("멈추기를 누르면 남은 탈리는 보내지 않고 대기", pendingAfterStop === 1, `대기 ${pendingAfterStop}대`);
  await shot("09c-relink-rest-stopped", "R12-01: 멈추기 → 남은 1대는 보내지 않고 대기, '나머지 1대 연결'로 다시 시작 가능");
  // 멈춘 뒤 다시 보내기: 끝난 실행의 멈춤이 새 실행을 멈추지 않는다(R11-02·R12-02).
  await click("나머지 ");
  await confirmDialog("나머지 ");
  await waitFor("결과", () => text().includes("수락 2대"), 40000);
  const joined = await waitFor("결과: 2대 이 PC 접속", () => text().includes("수락 2대 중 2대 확인"), 40000);
  await check("결과: 수락 2대, 이 PC 접속 2대", joined);
  await shot("10-relink-results", "결과: 수락 2대 · 이 PC 접속 2대 확인(탈리별 '이 PC에 접속함'), 백업 안내");
  await click("작업 닫기");
  await waitFor("작업 닫힘", () => !app.job);

  await go("tallies");
  await waitFor("탈리 2대 접속", () => joinedCount() === 2, 20000);
  await check("탈리 목록에 2대 접속", joinedCount() === 2);
  await shot("11-tallies-after-relink", "이 PC로 연결 뒤 탈리 목록: 2대 접속");

  await click("탈리 찾기");
  await waitFor("탈리 찾기 화면", () => app.moveView === "finder");
  setInput(el<HTMLSelectElement>("#scan-iface"), iface.ip);
  await sleep(200);
  const before = (await api.getScan()).report?.finished_unix_ms ?? 0;
  await click("탈리 찾기");
  // 화면에는 지난 결과가 남아 있으므로 새 결과(끝난 시각이 바뀐 것)를 기다린다.
  let fresh = (await api.getScan()).report;
  for (let i = 0; i < 100 && (fresh?.finished_unix_ms ?? 0) === before; i += 1) {
    await sleep(200);
    fresh = (await api.getScan()).report;
  }
  await check("다시 찾기 새 결과", (fresh?.finished_unix_ms ?? 0) !== before);
  await sleep(600);
  const after = (await api.getScan()).report?.rows ?? [];
  await check("다시 찾기: 2대 모두 이 PC를 보고 접속함", after.length === 2 && after.every((r) => r.points_here && r.connected_here));
  await shotOf("12-finder-after-relink", "다시 찾기 결과: ATEM switcher IP '이 PC', 이 앱 '접속함'(선택 칸은 꺼짐)", el('[data-help="scan-results"]'));

  // ── 되돌리기(백업) ──
  app.moveView = "home";
  await sleep(300);
  await shot("13-move-home-finder-entry", "탈리 장소 이동 홈: 맨 위 '탈리 찾기 → 이 PC로 연결' 진입");
  await click("백업 목록 보기");
  await waitFor("백업 목록", () => text().includes("이 PC로 연결"), 10000);
  await shot("14-revert-list-relink", "백업 목록: '이 PC로 연결' 백업(2대 중 2대 바뀜)");
  await click("이 이동 되돌리기");
  await waitFor("되돌리기 미리보기", () => app.job?.kind === "revert" && app.job.entries.length === 2, 30000);
  await sleep(400);
  const back = app.job?.entries ?? [];
  await check(
    "되돌리기: 프로필 없이 aIP만 원래 주소로",
    back.every((e) => e.readiness === "ready" && e.changes.length === 1 && e.changes[0]!.after === oldRelay),
    back.map((e) => `${e.readiness} ${e.changes.map((c) => `${c.field}:${c.after}`).join(";")} ${e.violations.map((v) => v.message).join("|")}`).join(" / "),
  );
  await check("되돌리기 작업 표시", !!app.job?.reverts_relink);
  await shot("15-revert-relink-preview", `되돌리기 미리보기: ATEM switcher IP ${iface.ip} → ${oldRelay}(탈리에서 읽은 비밀번호 사용)`);
  await click("1대 시험 이동");
  await confirmDialog("1대 시험 이동");
  await waitFor("되돌리기 시험 수락", () => text().includes("도착 확인하기"), 30000);
  await click("도착 확인하기");
  await check("되돌리기 확인 문구(예전 중계기로 돌아감)", text().includes("예전 중계기 주소로 돌아갔나요"));
  await shot("16-revert-relink-arrival", "되돌리기 도착 확인: 예전 중계기 주소로 돌아갔는지(LED 어두운 주황/분홍) 확인");
  await click("확인했습니다");
  await waitFor("되돌리기 5단계", () => !!app.job?.trial_confirmed);
  await click("나머지 ");
  await confirmDialog("나머지 ");
  await waitFor("되돌리기 결과", () => text().includes("수락 2대"), 40000);
  await check("되돌리기 2대 수락", text().includes("수락 2대"));
  await click("작업 닫기");
  await waitFor("작업 닫힘", () => !app.job);
  const left = await waitFor("되돌린 탈리 접속 끊김", () => joinedCount() === 0, 30000);
  await check("되돌린 뒤 탈리는 예전 중계기를 보며 이 PC에서 끊김", left, `접속 ${joinedCount()}대`);

  // ── 도움말 ──
  await go("help");
  await check("도움말 화면", text().includes("주제를 고르면 단계별로 안내합니다"));
  for (const [i, topic] of HELP_TOPICS.entries()) {
    el<HTMLButtonElement>(`[data-topic="${topic.id}"]`)?.click();
    await sleep(250);
    await check(`도움말 주제 ${i + 1} '${topic.title}' 열림`, text().includes(`${i + 1}. ${topic.title}`) && text().includes(`단계 1 / ${topic.steps.length}`));
    await shot(`17-help-${String(i + 1).padStart(2, "0")}-${topic.id}`, `도움말 ${i + 1}. ${topic.title}: 단계 1/${topic.steps.length}(무엇을·왜·어디를, 이전/다음, 진행 표시)`);
  }
  // R5: 우회 방법 2단계는 비밀번호가 빈 탈리에 실행 가능한 방법을 안내한다.
  el<HTMLButtonElement>('[data-topic="workaround"]')?.click();
  await sleep(200);
  await click("다음");
  await check(
    "R5 비밀번호 칸이 비면 직접 넣고 저장(이 PC로 연결로는 안 됨)",
    text().includes("직접 넣은 뒤 저장") && text().includes("'탈리 찾기 → 이 PC로 연결'로도 바꿀 수 없습니다"),
  );
  await shot("17b-help-workaround-password", "R5: 우회 방법 2단계 — 비밀번호 칸이 비어 보이면 와이파이 비밀번호를 직접 넣고 저장(이 PC로 연결로는 막힘)");
  // 다음/이전.
  el<HTMLButtonElement>('[data-topic="first-connect"]')?.click();
  await sleep(200);
  await click("다음");
  await check("다음 → 단계 2", text().includes("단계 2 / 5") && text().includes("펌웨어가 없을 때"));
  await click("이전");
  await check("이전 → 단계 1", text().includes("단계 1 / 5"));

  // 주제마다 '이 화면으로 가기'(첫 번째로 화면이 있는 단계) → 실제 화면 + 강조 + 따라하기 카드.
  for (const [i, topic] of HELP_TOPICS.entries()) {
    const stepIndex = topic.steps.findIndex((s) => s.go);
    if (stepIndex < 0) continue;
    const step = topic.steps[stepIndex]!;
    await go("help");
    el<HTMLButtonElement>(`[data-topic="${topic.id}"]`)?.click();
    await sleep(200);
    for (let k = 0; k < stepIndex; k += 1) await click("다음");
    await click("이 화면으로 가기");
    await sleep(300);
    if (step.target && document.querySelector(step.target)) await waitFor(`강조 표시(${topic.id})`, () => !!document.querySelector(".ring"), 3000);
    const onScreen = app.screen === step.go!.screen && (step.go!.screen !== "move" || app.moveView === (step.go!.move ?? "home"));
    const ring = !!document.querySelector(".ring");
    const target = step.target ? !!document.querySelector(step.target) : false;
    const card = el("[data-guide-card]")?.innerText ?? "";
    await check(`R4 따라하기 카드에 무엇을·어디를·왜 (${topic.id})`, card.includes("무엇을 하나요") && card.includes(step.what.slice(0, 12)) && card.includes("왜:"));
    await check(
      `'이 화면으로 가기' ${topic.title} → ${step.go!.screen}${step.go!.move ? `/${step.go!.move}` : ""}`,
      onScreen && !!el("[data-guide-card]") && (!target || ring),
      `화면 ${app.screen}/${app.moveView}, 강조 ${ring ? "있음" : target ? "없음(요소 있음)" : "요소 없음"}`,
    );
    await shot(`18-guide-${String(i + 1).padStart(2, "0")}-${topic.id}`, `따라하기: ${topic.title} 단계 ${stepIndex + 1} '${step.title}' — 실제 화면에서 ${step.target ? "누를 곳 파란 테두리 강조" : "카드 안내"} + 아래 오른쪽 단계 카드`, true);
    if (i === 1) {
      // 따라하기 카드의 '다음'은 다음 단계의 화면으로 옮긴다(탈리 처음 연결하기: 3단계 → 탈리 장소 이동 홈).
      await click("다음");
      await sleep(600);
      await check("따라하기 '다음' → 다음 단계 화면", app.screen === "move" && app.moveView === "home" && !!document.querySelector(".ring"));
      await shot("18b-guide-next-step", "따라하기 카드 '다음': 탈리 처음 연결하기 3단계 → 탈리 장소 이동 홈의 '복구 모드' 강조", true);
    }
    await click("도움말로 돌아가기");
    await sleep(200);
  }
  app.guide = null;

  // ── 첫 실행 안내 닫기(다시 안 뜸) ──
  await go("main");
  await click("다시 보지 않기");
  await waitFor("안내 닫힘", () => !el("[data-onboarding]"));
  const ui = await api.ui();
  await check("첫 실행 안내 닫힘이 저장됨(ui.json)", ui.settings.onboarding_dismissed === true);
  await shot("19-main-onboarding-dismissed", "메인: '다시 보지 않기' 뒤 첫 실행 안내가 사라짐(설정에 저장)");
}
