// 개발용 화면 자동 확인(두 대 연결). `qa` 기능 빌드 + TALLYBRIDGE_QA_OUT + TALLYBRIDGE_QA_FLOW=link-receiver|link-sender 일 때만 불린다.
//
// 전제: 상대 TallyBridge는 모두 `tallysim engine`(루프백)이고, 가짜 ATEM·가짜 탈리도 이 PC 안에서만 돈다.
// 셸이 qa-log.txt의 "STEP …" 줄을 보고 상대 프로세스를 켜거나 끈다(저장한 PID로만). 포트는 app/README.md의 시험 구성.
import { api } from "./lib/api";
import { currentSource } from "./lib/domain";
import { sourceStatus } from "./lib/link";
import { dismissOnboarding, startGuide } from "./lib/guide";
import { app } from "./lib/state.svelte";
import { addFailure, button, check, click, confirmDialog, el, failureCount, go, log, setInput, shot, sleep, text, waitFor } from "./qa";
import type { LinkProblemCode } from "./lib/types";

const ATEM = "127.0.0.1:19910";
const snap = () => app.snapshot!;
const source = () => snap().link.source;
const problem = () => source()?.problem?.code ?? null;
const warnings = (): LinkProblemCode[] => source()?.warnings.map((w) => w.code) ?? [];
const ownTallies = () => snap().server.devices.reduce((sum, d) => sum + d.active_sessions, 0);

export async function run(flow: string) {
  await log(`QA(${flow}) 시작`);
  try {
    if (flow === "link-sender") await sender();
    else await receiver();
  } catch (error) {
    addFailure();
    await log(`FAIL 예외: ${String(error)}`);
  }
  await log(`QA(${flow}) 끝 — 실패 ${failureCount()}건`);
}

/** 'PC 두 대 연결' 화면의 주소 칸에 넣고 받기 시작(확인창이 뜨면 누른다). */
async function receiveFrom(address: string) {
  await go("link");
  app.linkSide = "receiver";
  await sleep(200);
  setInput(el<HTMLInputElement>("[data-link-input]"), address);
  await sleep(100);
  el<HTMLInputElement>("[data-link-input]")?.form?.requestSubmit();
  await sleep(300);
  // 지금 출처가 있으면 '출처를 바꿀까요?'(바꾸기) 확인창이 뜬다.
  if (el(".dialog")) await confirmDialog(button("바꾸기", el(".dialog")!) ? "바꾸기" : "받기 시작");
}

/** '이전 출처로 다시 연결'을 누르고(확인창이 뜨면 바꾸기) 그 출처가 연결될 때까지 기다린다. */
async function reconnectPreviousSource(port: number) {
  el<HTMLButtonElement>("[data-reconnect-previous]")?.click();
  await sleep(300);
  if (el(".dialog")) await confirmDialog("바꾸기");
  await waitFor("이전 출처로 다시 연결됨", () => source()?.target.port === port && source()?.state === "connected", 20000);
}

/** 받기를 끝내 예전 연결이 없는 상태로 만든다(거절 장면을 되돌림 없이 보이려고). */
async function clearSource() {
  await api.disconnect(currentSource(await api.snapshot()));
  await waitFor("받기 끝", () => source() === null && snap().atem.target === null, 5000);
}

async function receiver() {
  await waitFor("화면 준비", () => app.ready);
  await dismissOnboarding();
  await check("시뮬레이터 모드 표시", !!app.info?.sim_note, app.info?.sim_note ?? "");
  const ownPort = snap().link.port;
  // 이 PC가 ATEM A에 한 번 연결해 둔다(ATEM 주소를 알아보는 근거).
  await api.connect(ATEM, currentSource(await api.snapshot()));
  await waitFor("ATEM 연결", () => snap().atem.state === "connected", 20000);

  // ── 연결 도우미: 탈리 쪽 고르기 ──
  await go("link");
  await check("쪽 고르기 보임", !!el('[data-side="sender"]') && !!el('[data-side="receiver"]'));
  await click("탈리 쪽 PC (받는 쪽)");
  await check("받는 쪽 단계 보임", text().includes("보내는 PC의 주소를 넣고 받기 시작") && text().includes("이 건물 ATEM(20ch)으로 돌아가기"));
  await shot("01-receiver-helper", "연결 도우미 — 탈리 쪽(받는 쪽) 선택: Tailscale 주소 표시, 주소 입력, 탈리를 이 PC로, 상태 그림 확인, 20ch로 돌아가기");

  // ── B7 자기 자신 ──
  await receiveFrom(`127.0.0.1:${ownPort}`);
  await sleep(150);
  await check("B7 자기 자신 주소 거부", (app.toast ?? "").includes("이 PC 자신의 주소"), app.toast ?? "");
  await check("B7 받기 시작 안 됨", source() === null && snap().atem.state === "connected");
  await shot("02-b7-self-address", "B7: 자기 자신 주소(이 PC의 연동 포트)를 넣으면 바로 거부(아래 알림), ATEM 연결은 그대로");
  await sleep(2500);

  // ── B3 ATEM 주소(이 PC가 연결했던 ATEM) ──
  await receiveFrom("127.0.0.1:19999");
  await waitFor("B3 ATEM으로 판정", () => problem() === "looks_like_atem", 15000);
  await check("B3 ATEM 주소 안내", problem() === "looks_like_atem" && text().includes("ATEM으로 보입니다") && text().includes("HD8 ISO"));
  await shot("03-b3-looks-like-atem", "B3: 넣은 주소가 이 PC가 연결했던 ATEM(HD8 ISO)의 주소이고 연동 포트는 무응답 → 'ATEM에 연결'로 붙이라는 안내(ATEM에는 아무것도 보내지 않음)");
  await go("main");
  await shot("03b-b3-main", "B3: 메인 화면 — 받기 상태 '응답 없음' + 빨강 경고 띠");

  // ── B3 다른 건물 랜 주소(시뮬레이터: 이 PC 주소를 다른 네트워크로 본다) ──
  const lan = snap().network.addrs.find((a) => !a.link_local && !a.ip.startsWith("100."))?.ip ?? "127.0.0.1";
  await receiveFrom(`${lan}:19998`);
  await waitFor("B3 다른 망 랜 주소 단서", () => problem() === "no_answer" && source()?.problem?.not_tailscale === true, 15000);
  await check("B3 다른 망 안내 + 점검 순서", text().includes("다른 건물의 랜 주소") && text().includes("주소:") && text().includes("Tailscale:") && text().includes("방화벽:") && text().includes("상대 앱:"));
  await check("무응답 해결 방법에 ATEM 직접 연결(처음 쓰는 주소여도)", text().includes("ATEM 주소를 넣었다면"));
  await shot("04-b3-other-lan-address", "B3: 무응답 + 넣은 주소가 Tailscale(100.x)도 이 PC 네트워크도 아님 → '다른 건물 랜 주소를 넣었을 수 있음' 안내와 주소 → Tailscale → 방화벽 → 상대 앱 순서 점검");

  // ── B3 일반 무응답(Tailscale 주소) ──
  const tailscale = snap().network.addrs.find((a) => a.ip.startsWith("100."))?.ip;
  if (tailscale) {
    await receiveFrom(`${tailscale}:19998`);
    await waitFor("B3 무응답", () => problem() === "no_answer" && source()?.target.ip === tailscale, 15000);
    await check("B3 무응답 + 점검 순서(다른 망 단서 없음)", !text().includes("다른 건물의 랜 주소") && text().includes("상대 앱:"));
    await shot("04b-b3-no-answer", "B3: Tailscale 주소인데 응답 없음 → 주소 → Tailscale → 방화벽 → 상대 앱 순서 점검, '포트 닫힘' 단서");
  }

  // ── B3 TallyBridge가 아님: ATEM 방식으로만 답하는 상대(가짜 ATEM B, 9910이 아닌 포트) ──
  await clearSource();
  await receiveFrom("127.0.0.1:19920");
  await waitFor("B3 TallyBridge 아님", () => problem() === "not_tally_bridge", 15000);
  await check("B3 TallyBridge 아님 안내", text().includes("TallyBridge가 아닙니다") && text().includes("IP 주소로 직접 연결"));
  await shot("04c-b3-not-tallybridge", "B3: 넣은 주소가 ATEM 방식으로 답했지만 5초 동안 TallyBridge라고 밝히지 않음 → 'TallyBridge가 아닙니다' 안내(그 상대에게는 Hello·Ack 말고 아무것도 보내지 않음)");

  // ── B2 연쇄(예전 연결 없이) ──
  await clearSource();
  await receiveFrom("127.0.0.1:29931");
  await waitFor("B2 연쇄 거절", () => problem() === "peer_receiving", 15000);
  await check("B2 받는 중인 PC는 출처 불가", problem() === "peer_receiving" && text().includes("연쇄 금지"));
  await shot("05-b2-chain", "B2: 받는 중인 TallyBridge(교육관 PC)를 출처로 넣음 → 거절, 방향 안내");

  // ── B6 버전 범위 밖 ──
  await clearSource();
  await receiveFrom("127.0.0.1:29951");
  await waitFor("B6 버전 거절", () => problem() === "version_incompatible", 15000);
  await check("B6 버전 불일치 거절", problem() === "version_incompatible" && text().includes("0.2.0"));
  await shot("06-b6-version-incompatible", "B6: 상대 연동 버전이 다름(0.2.0, 프로토콜 4) → 연결 거부");

  // ── 보내는 PC에서 보내기 꺼짐 ──
  await clearSource();
  await receiveFrom("127.0.0.1:29011");
  await waitFor("보내기 꺼짐", () => problem() === "send_disabled", 15000);
  await check("보내기 꺼짐 안내", text().includes("보내기 켜기"));
  await shot("06b-send-disabled", "역할 설정: 보내는 PC에서 '이 PC에서 보내기'가 꺼져 있음 → 받기 거절과 켜는 방법");

  // ── B1 방향 반대(보내는 쪽에 ATEM 없음) ──
  await clearSource();
  await receiveFrom("127.0.0.1:29921");
  await waitFor("B1 ATEM 없음 경고", () => warnings().includes("peer_no_atem"), 15000);
  await check("B1 방향 반대 경고", text().includes("방향이 반대일 수 있습니다"));
  await shot("07-b1-reversed", "B1: 보내는 PC에 ATEM 연결 없음 → '방향이 반대일 수 있습니다' + 고치는 법, 상태 그림 ATEM 구간 빨강");

  // ── 정상: 청년부 맥미니(ATEM 연결, 매핑·카메라 이름) ──
  await receiveFrom("127.0.0.1:29911");
  await waitFor("정상 연결", () => source()?.state === "connected" && source()?.atem_connected === true, 15000);
  await check("B4 받는 쪽 탈리 0대 안내", text().includes("이 PC에 접속한 탈리가 0대입니다"));
  await shot("08-b4-no-tallies-here", "B4: 받는 PC에 탈리 0대 — 탈리를 이 PC로 연결하라는 안내, 상태 그림 마지막 구간 빨강");
  await log("STEP start-tallies");
  await waitFor("받는 쪽 탈리 2대", () => ownTallies() >= 2, 30000);
  await waitFor("경고 없음", () => warnings().length === 0 && ownTallies() >= 2, 10000);
  await sleep(1500);
  await go("link");
  await check("상태 그림 모든 구간 정상", text().includes("모든 구간 정상"));
  await shot("09-receiving-diagram-ok", "정상: 상태 그림 ATEM(HD8 ISO) → 청년부 맥미니 → 비전홀 윈도우 PC → 탈리 2대 모두 초록");
  await go("main");
  app.acceptUi(await api.setCardFilter("used", (await api.ui()).device_key ?? ""));
  await sleep(300);
  await check("메인 출처 표시", text().includes("맥미니 경유") && text().includes("ATEM Television Studio HD8 ISO"));
  await check("탈리 번호 카드", !!el("[data-cam]") && !el("[data-input]"));
  await check("번호를 못 읽은 탈리가 있으면 '미접속'으로 단정하지 않음", ownTallies() === 0 || !text().includes("탈리 미접속"));
  await check("카메라 이름 그대로", text().includes("설교단") && text().includes("와이드"));
  await shot("10-main-receiving", "메인(받는 쪽): 출처 'HD8 ISO · 청년부 맥미니 경유', 탈리 번호별 PGM/PVW, 보내는 PC의 카메라 이름(매핑 1←2, 2←1 적용된 상태)");
  app.acceptUi(await api.setCardFilter("all", (await api.ui()).device_key ?? ""));
  await waitFor("입력별 카드", () => !!el("[data-input='1']") && (source()?.inputs.length ?? 0) > 0, 5000);
  await check("ATEM 입력 전체 = 입력별 카드(매핑 전)", text().includes("ATEM 입력 8개") && text().includes("번호 매핑 전") && !el("[data-cam]"));
  await shot("10b-main-inputs", "메인(받는 쪽) 'ATEM 입력 전체': 카드 하나 = ATEM 입력 하나. 보내는 PC가 따로 보낸 매핑 전 입력별 PGM/PVW와 그 입력을 보는 탈리·카메라 이름(탈리 불은 보내는 PC 매핑대로)");
  await go("mapping");
  await check("매핑 잠김", !!el("[data-mapping-locked]") && !el("select[data-map]"));
  await shot("11-mapping-locked", "받는 동안 이름·번호 매핑 화면: 바꿀 수 없음과 이유(두 번 적용 금지), 보내는 PC 값 읽기 전용");

  // ── R13-02: 받는 중 송출 기준 = 보내는 PC 기준, 이 PC 설정은 직접 연결 때 쓸 값 ──
  await app.run(async () => api.setMode("me1", !!(await api.snapshot()).link.source));
  await waitFor("이 PC 설정 M/E 1만", () => snap().mode === "me1", 5000);
  await go("settings");
  await sleep(300);
  await check(
    "받는 중 설정: 지금 기준은 보내는 PC의 '전체 탈리', 아래 선택은 직접 연결 때 쓸 이 PC 기준(M/E 1만)",
    (el("[data-mode-remote]")?.innerText ?? "").includes("전체 탈리") && text().includes("ATEM에 직접 연결할 때") && !!el<HTMLInputElement>("input[name=mode]:checked")?.closest<HTMLElement>(".choice")?.innerText.includes("M/E 1만"),
  );
  await check("사이드바 송출 기준도 보내는 PC 기준", (el("[data-mode-current]")?.innerText ?? "").includes("전체 탈리 (보내는 PC)"));
  await shot("11b-settings-mode-while-receiving", "R13-02: 받는 중 설정 > 송출 기준 — 지금 기준은 보내는 PC의 '전체 탈리', 아래 선택(M/E 1만)은 이 PC가 ATEM에 직접 연결할 때 쓸 기준. 사이드바도 '전체 탈리 (보내는 PC)'");
  // ── R16-04: 확인창을 여는 라디오는 취소하면 실제 값으로 되돌아간다 ──
  {
    const before = snap().mode;
    const other = before === "me1" ? "tlin" : "me1";
    el<HTMLInputElement>(`input[name=mode][value=${other}]`)?.click();
    await sleep(300);
    await click("취소");
    await sleep(300);
    await check(
      "송출 기준 라디오: 확인창 취소 → 실제 값으로 되돌아감",
      !!el<HTMLInputElement>(`input[name=mode][value=${before}]`)?.checked && !el<HTMLInputElement>(`input[name=mode][value=${other}]`)?.checked,
    );
    await shot("11c-settings-mode-cancel-reverted", "R16-04: 송출 기준 라디오를 바꾸려다 확인창에서 취소 → 라디오 표시가 실제 값으로 되돌아감(다시 누르면 다시 확인창이 열림)");
  }
  await app.run(async () => api.setMode("tlin", !!(await api.snapshot()).link.source));
  await go("main");

  // ── 받는 중에 연쇄 출처로 바꿈(확인창) → 거절: 저절로 되돌리지 않고 이유와 '이전 출처로 다시 연결'을 보인다 ──
  await receiveFrom("127.0.0.1:29931");
  await waitFor("연쇄 거절", () => source()?.target.port === 29931 && problem() === "peer_receiving", 20000);
  await go("link");
  await sleep(300);
  await check(
    "거절 뒤 저절로 되돌리지 않음 + 이유·해결 방법 + '이전 출처로 다시 연결'(마지막으로 연결됐던 출처 표시)",
    source()?.target.port === 29931 && text().includes("출처가 될 수 없습니다") && !!el("[data-reconnect-previous]") && (el("[data-reconnect-previous]")?.innerText ?? "").includes("이전 출처로 다시 연결"),
  );
  el("[data-reconnect-previous]")?.scrollIntoView({ block: "center" });
  await shot("12-refused-offers-previous", "받는 중에 받는 중인 PC(연쇄)로 출처를 바꿈 → 거절: 저절로 되돌리지 않고 이유·해결 방법과 '이전 출처로 다시 연결: 청년부 맥미니'(누를 때만 연결)를 보임", true);
  await reconnectPreviousSource(29911);
  await check("'이전 출처로 다시 연결'을 누르면 그 출처로 연결", source()?.target.port === 29911 && source()?.state === "connected");

  // ── R14-01: 정상으로 받는 중인 같은 출처를 다시 넣어도 그대로(새 세션·소등 없음) ──
  {
    const before = source()?.connected_since_unix_ms;
    app.toast = null;
    await receiveFrom("127.0.0.1:29911");
    await waitFor("같은 출처 재제출 안내", () => !!app.toast, 3000);
    await sleep(500);
    await check(
      "받는 중인 같은 출처 재제출: '이미 받는 중' 안내, 연결 유지(같은 세션)",
      (app.toast ?? "").includes("이미") && source()?.state === "connected" && source()?.connected_since_unix_ms === before,
      `${app.toast ?? ""} / ${before} → ${source()?.connected_since_unix_ms}`,
    );
    await shot("12d-same-source-connected", "R14-01: 정상으로 받는 중인 출처 주소를 다시 넣음 → 새로 붙지 않고 '이미 받는 중입니다. 그대로 유지합니다' 안내(방송 중 탈리가 꺼지지 않음)");
  }

  // ── R16-01: 확인창을 연 뒤 출처가 바뀌면 그 확인으로는 끊지 않는다 ──
  await go("link");
  app.linkSide = "receiver";
  await sleep(300);
  await click("받기 끊기");
  await sleep(300);
  await api.connectLink("127.0.0.1:29961", currentSource(await api.snapshot()));
  await waitFor("확인창 연 채 출처 바뀜", () => source()?.target.port === 29961, 10000);
  app.toast = null;
  await confirmDialog("받기 끊기");
  await waitFor("오래된 확인 거부 안내", () => !!app.toast, 5000);
  await check(
    "확인창을 연 뒤 출처가 바뀌었으면 '받기 끊기'를 실행하지 않음(지금 출처 유지)",
    (app.toast ?? "").includes("상태가 바뀌어 실행하지 않았습니다") && source()?.target.port === 29961,
    app.toast ?? "",
  );
  await shot("12f-stale-confirm-refused", "R16-01: '받기 끊기' 확인창을 연 채 출처가 바뀜 → 확인을 눌러도 지금 출처를 끊지 않고 '화면을 그린 뒤 상태가 바뀌어 실행하지 않았습니다' 안내(화면은 최신 상태로 갱신)");
  await receiveFrom("127.0.0.1:29911");
  await waitFor("정상 출처로 돌아옴(2)", () => source()?.target.port === 29911 && source()?.state === "connected", 20000);

  // ── R14-02: 받는 중인 이 PC를 다른 PC가 출처로 넣음(연쇄) → 이 PC 화면에도 거절 기록과 해결 방법 ──
  await log("STEP start-chain-requester");
  await waitFor("연쇄 요청 거절 기록", () => snap().link.refusals.some((r) => r.code === "peer_receiving"), 20000);
  await go("link");
  await sleep(300);
  await check("받는 중인 PC에도 연쇄 요청 거절 기록과 해결 방법", text().includes("받기 요청을 연결하지 않았습니다") && text().includes("ATEM에 직접 연결된 PC"));
  await shot("12e-receiving-pc-refusal", "R14-02: 받는 중인 이 PC를 다른 PC(교육관2 PC)가 출처로 넣음 → 연쇄라 거절, 이 PC 화면에도 거절 기록과 해결 방법(그 PC에는 ATEM에 직접 연결된 PC 주소)");
  await log("STEP stop-chain-requester");
  await go("main");

  // ── R13-01(화면): 확인 중인 같은 주소는 다시 내지 않는다 ──
  await receiveFrom("127.0.0.1:29099");
  await waitFor("응답 없는 새 출처 확인 중", () => source()?.target.port === 29099 && (source()?.state === "connecting" || source()?.state === "handshaking"), 5000);
  app.toast = null;
  await receiveFrom("127.0.0.1:29099");
  await waitFor("같은 주소 재제출 안내", () => !!app.toast, 3000);
  await check("확인 중인 같은 주소 재제출은 엔진이 그대로 두고 안내", (app.toast ?? "").includes("연결하는 중입니다. 그대로 유지합니다"), app.toast ?? "");
  await shot("12a-same-source-pending", "R13-01: 새 출처를 확인하는 중에 같은 주소를 다시 넣음 → 다시 보내지 않고 '이미 연결하는 중' 안내(엔진도 앞선 되돌림 정보를 유지)");
  await receiveFrom("127.0.0.1:29911");
  await waitFor("정상 출처로 돌아옴", () => source()?.target.port === 29911 && source()?.state === "connected", 20000);

  // ── 보내기 꺼진 PC로 출처를 바꿈 → 거절: 이유·해결 방법(그 PC에서 보내기 켜기) + '이전 출처로 다시 연결' ──
  await receiveFrom("127.0.0.1:29011");
  await waitFor("보내기 꺼짐 거절", () => source()?.target.port === 29011 && problem() === "send_disabled", 20000);
  await go("link");
  await sleep(300);
  await check("보내기 꺼짐: 그 PC에서 '보내기 켜기' 안내 + '이전 출처로 다시 연결'", text().includes("보내기 켜기") && !!el("[data-reconnect-previous]"));
  el("[data-reconnect-previous]")?.scrollIntoView({ block: "center" });
  await shot("12b-send-disabled-offers-previous", "보내기가 꺼진 PC로 출처를 바꿈 → 거절: 그 PC에서 '보내기 켜기'(켜면 저절로 연결) 안내와 '이전 출처로 다시 연결'", true);
  await reconnectPreviousSource(29911);

  // ── R19-03·R20-01·R20-05: 받는 중에 ATEM으로 바꿨는데 그 ATEM이 제품명만 알리고 초기 동기화를 마치지 못함 ──
  // 복구용 이전 출처는 그대로 링크(청년부 맥미니)여야 하고(R20-01), 메인과 'PC 두 대 연결'(어느 탭이든, R20-05)에 같은
  // '이전 출처로 다시 연결'이 보여야 한다.
  await go("main");
  await click("ATEM에 직접 연결");
  setInput(el<HTMLInputElement>("#manual-ip"), "127.0.0.1:19930");
  await sleep(100);
  el<HTMLInputElement>("#manual-ip")?.form?.requestSubmit();
  await sleep(300);
  if (el(".dialog")) await confirmDialog("바꾸기");
  await waitFor("ATEM으로 바뀌고 제품명만 확인됨", () => source() === null && snap().atem.target?.port === 19930 && snap().atem.product_name === "ATEM Mini Pro", 10000);
  await sleep(1500);
  await check(
    "R20-01: 제품명만 알린 ATEM(동기화 못 함)이 이전 출처를 덮지 않음 → 메인에 '이전 출처로 다시 연결: 청년부 맥미니'",
    snap().atem.state !== "connected" && snap().link.previous?.source.kind === "link" && (el("[data-reconnect-previous]")?.innerText ?? "").includes("청년부 맥미니"),
    `${snap().atem.state} ${JSON.stringify(snap().link.previous)}`,
  );
  await shot("12g-atem-failed-offers-previous", "받는 중에 ATEM(제품명만 알리고 초기 동기화를 마치지 못함)으로 바꿈 → 이전 출처는 그대로 링크: 메인 ATEM 칸에 '이전 출처로 다시 연결: 청년부 맥미니'(링크 실패 화면과 같은 공통 컴포넌트, 누를 때만 연결)");
  for (const side of ["sender", "receiver"] as const) {
    await go("link");
    app.linkSide = side;
    await sleep(300);
    await check(`R20-05: 'PC 두 대 연결'의 ${side === "sender" ? "ATEM 쪽 PC" : "탈리 쪽 PC"} 탭에서도 같은 복구 버튼`, !!el("[data-recovery] [data-reconnect-previous]"));
    if (side === "sender") await shot("12h-link-helper-sender-tab-recovery", "R20-05: 연결 도우미가 'ATEM 쪽 PC' 탭이어도 지금 연결이 실패·대기 중이면 맨 위에 같은 '이전 출처로 다시 연결'");
  }
  await go("main");
  await reconnectPreviousSource(29911);
  await check("ATEM 실패 화면의 버튼으로 이전 출처(링크)에 다시 연결", source()?.target.port === 29911 && source()?.state === "connected");

  // ── R12-05: ATEM 주소에 9910을 붙여 넣음 → 거부 + ATEM 직접 연결 안내 ──
  app.toast = null;
  await receiveFrom("127.0.0.1:9910");
  await waitFor("9910 거부 안내", () => !!app.toast, 5000);
  await check("IP:9910(아는 ATEM)은 거부하고 메인의 'IP 주소로 직접 연결'로 안내", (app.toast ?? "").includes("IP 주소로 직접 연결") && source()?.target.port === 29911, app.toast ?? "");
  await shot("12c-b3-atem-port-9910", "R12-05: 이 PC가 아는 ATEM 주소에 :9910을 붙여 넣음 → 받기 주소로는 거부하고 메인의 'IP 주소로 직접 연결' 안내(지금 받는 연결은 그대로)");

  // ── B6 앱 버전만 다름(경고) ──
  await receiveFrom("127.0.0.1:29961");
  await waitFor("B6 버전 경고", () => warnings().includes("version_mismatch"), 15000);
  await check("B6 버전 다름 경고", text().includes("버전이 다릅니다"));
  await shot("13-b6-version-mismatch", "B6: 연동 범위는 같고 앱 버전만 다름(0.1.9) → 연결하고 노랑 경고");

  // ── B4 보내는 PC에 탈리 + B5 받는 PC 여러 대 ──
  await receiveFrom("127.0.0.1:29971");
  await waitFor("B4·B5 경고", () => warnings().includes("peer_has_tallies") && warnings().includes("many_receivers"), 15000);
  await check("B4 보내는 PC 탈리 경고", text().includes("보내는 PC에도 탈리"));
  await check("B4 받는 쪽 상태 그림도 보내는 PC 구간을 문제로", text().includes("보내는 PC: 탈리") && !text().includes("모든 구간 정상"));
  await check("B5 받는 PC 여러 대 경고", text().includes("받는 PC가 2대"));
  await shot("14-b4-b5-sender-tallies-many", "B4: 보내는 PC에 탈리 1대가 붙어 있음 → 받는 PC로 연결하라는 경고 / B5: 같은 출처에 받는 PC 2대(허용, 경고)");

  // ── 보내는 PC의 ATEM 끊김 → 즉시 소등, 링크 끊김 5초 → 소등·재연결 ──
  await receiveFrom("127.0.0.1:29991");
  await waitFor("정상 연결(ATEM B)", () => source()?.state === "connected" && source()?.atem_connected === true, 15000);
  await sleep(1000);
  await log("STEP kill-atem-b");
  await waitFor("보내는 PC ATEM 끊김", () => warnings().includes("peer_atem_lost"), 20000);
  await check("탈리 소등", snap().tally.every((f) => f === 0));
  await go("main");
  await shot("15-sender-atem-lost-main", "보내는 PC가 ATEM과 끊김 → 받는 쪽 탈리 즉시 모두 꺼짐, 메인에 '출처 ATEM 끊김'과 빨강 경고");
  await go("link");
  await shot("15b-sender-atem-lost-link", "보내는 PC ATEM 끊김: 상태 그림 ATEM → 보내는 PC 구간 빨강, 문제 구간 문장");
  await log("STEP kill-s9");
  await waitFor("링크 끊김", () => source()?.state === "reconnecting" || problem() === "link_lost", 20000);
  await check("링크 끊김 표시", problem() === "link_lost" && snap().tally.every((f) => f === 0));
  await shot("16-link-lost", "링크 5초 무수신 → 탈리 모두 끔 + 저절로 다시 연결 중, 상태 그림 보내는 PC → 이 PC 구간 빨강");
  await go("main");
  await check("링크 끊김 중 입력 수·매핑을 지어내지 않음", text().includes("ATEM 입력 확인 중") || text().includes("입력 확인 중"));
  await check("같은 출처 재연결 중 진단은 링크 끊김(ATEM으로 보임 아님)", problem() === "link_lost" && !text().includes("ATEM으로 보입니다"));
  await shot("16b-link-lost-main", "링크 끊김: 메인 화면 '끊김 · 다시 연결 중'과 빨강 경고 띠");
  await go("mapping");
  await check("매핑 화면도 확인 중", !!el("[data-mapping-pending]"));
  await shot("16d-mapping-pending", "링크 끊김 중 매핑 화면: 보내는 PC의 입력 수·매핑을 받기 전이라 '확인 중'(입력 8개·1:1을 지어내지 않음)");
  await go("main");
  await click("ATEM에 직접 연결");
  await sleep(300);
  const chooser = el("[data-chooser-source]")?.textContent ?? "";
  const status = sourceStatus(source()!);
  await check("ATEM 선택 화면도 메인과 같은 받기 상태(받는 중 아님)", status.tone !== "ok" && chooser.includes(status.text) && !!el(`[data-chooser-source].${status.tone}`), `${chooser} / ${status.text}`);
  await shot("16c-chooser-link-lost", "링크 끊김 뒤 'ATEM에 직접 연결' 선택 화면: 메인 패널과 같은 받기 상태 글자·색(초록 '받는 중'이 아님)");
  await click("닫기");
  await sleep(200);

  // ── 도움말 ──
  await go("help");
  el<HTMLButtonElement>('[data-topic="link"]')?.click();
  await sleep(300);
  await check("도움말 주제 있음", text().includes("PC 두 대 연결(Tailscale)") && text().includes("Tailscale 설치와 같은 계정 로그인"));
  await shot("17-help-link-topic", "도움말 9. PC 두 대 연결(Tailscale): 단계 목록(설치·로그인, 어느 PC에 무엇을, 보내기 켜기, 주소, 받기, 탈리는 받는 PC로, 방화벽, tailscale ping, 20ch로 돌아가기)");
  startGuide("link", 5);
  await sleep(800);
  await check("따라하기 강조", !!el("[data-guide-card]"));
  await shot("18-guide-tallies-to-receiver", "도움말 따라하기: '탈리는 받는 PC로' 단계가 실제 화면의 해당 칸을 파란 테두리로 강조");
  app.guide = null;
  await go("help");
  app.helpTopic = "link";
  app.helpStep = 7;
  await sleep(300);
  await shot("19-help-tailscale-ping", "도움말: tailscale ping으로 직접(direct) 연결 확인 단계");
  app.helpStep = 8;
  await sleep(300);
  await shot("20-help-back-to-20ch", "도움말: 20ch(이 건물 ATEM)로 돌아가기 단계");

  // ── 20ch로 돌아가기 ──
  await go("main");
  await click("ATEM에 직접 연결");
  setInput(el<HTMLInputElement>("#manual-ip"), ATEM);
  await sleep(100);
  el<HTMLInputElement>("#manual-ip")?.form?.requestSubmit();
  await sleep(300);
  await check("받는 중에 ATEM 직접 연결은 출처 바꾸기 확인(바꾸는 동안 탈리가 꺼집니다)", text().includes("출처를 ATEM으로 바꿀까요?") && text().includes("바꾸는 동안 이 PC의 탈리가 꺼집니다"));
  await shot("20b-switch-to-atem-confirm", "받는 중에 'ATEM에 직접 연결' → 0.1.0의 ATEM 바꾸기처럼 확인창(바꾸는 동안 탈리가 꺼집니다) → 바꾸기를 누르면 받기를 끊고 ATEM에 연결");
  await confirmDialog("바꾸기");
  await waitFor("ATEM 직접 연결", () => snap().atem.state === "connected" && source() === null, 20000);
  await check("받기 끝, ATEM 직접 연결", source() === null && snap().atem.state === "connected");
  await shot("21-back-to-local-atem", "20ch로 돌아가기: 받기를 끝내고 이 PC가 이 건물 ATEM에 직접 연결(탈리는 그대로)");
}

async function sender() {
  await waitFor("화면 준비", () => app.ready);
  await dismissOnboarding();
  await api.connect(ATEM, currentSource(await api.snapshot()));
  await waitFor("ATEM 연결", () => snap().atem.state === "connected", 20000);
  for (const [slot, name] of [
    [1, "설교단"],
    [2, "와이드"],
    [3, "지미집"],
  ] as const) {
    const ui = await app.run(async () => api.setAlias(slot, name, (await api.ui()).device_key ?? ""));
    app.acceptUi(ui);
  }
  // 보내기는 기본 꺼짐: 받는 PC가 붙으려 해도 거절된다.
  await go("link");
  await click("ATEM 쪽 PC (보내는 쪽)");
  await waitFor("보내기 꺼짐 거절 기록", () => snap().link.refusals.some((r) => r.code === "send_disabled"), 20000);
  await check("보내기 꺼짐 표시와 거절 기록", text().includes("보내기 꺼짐") && text().includes("'보내기'가 꺼져 있음"));
  await check(
    "R13-03 보내기 꺼짐 거절 안내: 받는 PC 재시도 중/되돌아감 구분, 저절로 연결된다고 단정하지 않음",
    text().includes("다시 넣고 '받기 시작'") && !text().includes("몇 초 안에 저절로 연결됩니다"),
  );
  await shot("22-sender-send-off", "역할 설정(보내는 쪽): '이 PC에서 보내기' 기본 꺼짐 → 받기 요청을 연결하지 않음(거절 기록), 상태 그림 '연결 대기'");
  el<HTMLButtonElement>("[data-link-send]")?.click();
  // R14-03: 켠 직후에도 거절됐던 그 PC의 안내(수동 복구 방법)가 그 PC가 붙을 때까지 남는다.
  await waitFor("보내기 켜짐 반영", () => snap().link.send_enabled && (snap().link.receivers.length > 0 || text().includes("아직 붙지 않았습니다")), 3000);
  await check(
    "R14-03 보내기 켠 직후: 거절됐던 받는 PC 안내가 남고 재요청을 단정하지 않음",
    snap().link.receivers.length > 0 || (text().includes("아직 붙지 않았습니다") && text().includes("다시 넣고 '받기 시작'")),
  );
  await shot("22b-sender-send-on-pending", "R14-03: '보내기 켜기' 직후 — 거절됐던 받는 PC가 붙기 전까지 그 PC의 수동 복구 안내(그 PC에서 이 PC 주소 다시 넣기)를 남김, 붙으면 사라짐");
  await waitFor("받는 PC 1대(탈리 3대)", () => snap().link.receivers.length >= 1 && snap().link.receivers[0]!.tally_count >= 3, 30000);
  await check("받는 PC가 붙으면 그 PC의 거절 안내는 사라짐", !text().includes("아직 붙지 않았습니다"));
  await check("Tailscale 주소 표시", !!el("[data-link-address]"), el("[data-link-address]")?.textContent ?? "");
  await shot("23-sender-helper", "연결 도우미 — ATEM 쪽(보내는 쪽): 보내기 켜짐, Tailscale 주소(100.x, 복사), 랜 주소, 할 일 순서, 받는 PC 목록(이름·주소·탈리 수·끊기)");
  await go("main");
  await shot("24-sender-main", "메인(보내는 쪽): ATEM 연결 + 상태 그림(ATEM → 이 PC → 비전홀 윈도우 PC → 탈리 3대), 사이드바 '받는 PC 1대'");
  await go("tallies");
  await check("보내는 PC 탈리 목록: 받는 PC에서 확인하라는 안내", text().includes("받는 PC의 '탈리 목록'에서 확인") && !text().includes("이 PC의 주소가 들어 있는지"));
  await shot("24b-sender-tallies", "탈리 목록(보내는 쪽): 탈리가 이 PC에 붙지 않는 것이 정상 — 받는 PC의 탈리 목록에서 확인하라는 안내와 받는 PC가 알려 준 탈리 수");
  await go("network");
  await check("네트워크: 탈리에 넣을 값은 랜 주소(100.x 아님)", !(el("[data-relay]")?.textContent ?? "").startsWith("100."));
  await shot("24c-network-relay", "네트워크(보내는 쪽): '탈리에 넣을 값'은 'PC 두 대 연결' 화면과 같은 판정의 랜 주소(Tailscale 100.x는 넣지 않음)");
  app.moveView = "finder";
  await go("move");
  await sleep(500);
  // '이 PC로 연결' 칸은 찾기 결과가 있어야 보인다(시뮬레이터 찾기는 가짜 탈리 주소만 확인).
  await click("탈리 찾기");
  await waitFor("탈리 찾기 결과", () => !!el("#relink-ip"), 30000);
  await sleep(300);
  el("#relink-ip")?.scrollIntoView({ block: "center" });
  const relinkOptions = [...document.querySelectorAll<HTMLOptionElement>("#relink-ip option")].map((o) => o.value);
  await check("탈리 찾기 '이 PC로 연결' 후보는 탈리 접속을 받는 랜 주소만(100.x 없음)", relinkOptions.length > 0 && relinkOptions.every((ip) => !ip.startsWith("100.")), relinkOptions.join(","));
  await shot("24d-finder-relink-candidates", "탈리 찾기(이 PC로 연결): 후보 주소는 'PC 두 대 연결'·'네트워크'와 같은 판정의 랜 주소만(Tailscale 100.x는 넣지 않음, 받을 주소가 없으면 기본값 없이 바인딩 안내)", true);

  await log("STEP start-r2");
  await waitFor("받는 PC 2대", () => snap().link.receivers.length >= 2, 20000);
  await go("link");
  await check("B5 보내는 쪽 경고", text().includes("받는 PC 2대가 이 PC에서 받고 있습니다"));
  await shot("25-b5-sender-many", "B5(보내는 쪽): 받는 PC 2대 — 허용하되 경고, 목록에 2대");

  // 탈리가 하나도 없는 받는 PC가 붙으면 상태 그림에 그 PC 이름과 함께 문제 구간으로 그린다.
  await log("STEP start-r5");
  await waitFor("탈리 없는 받는 PC", () => snap().link.receivers.some((r) => r.name === "로비2 PC"), 20000);
  await sleep(1500);
  await go("link");
  // 다른 받는 PC의 가짜 탈리는 늦게(재시도 간격) 붙을 수 있다. 로비2 PC만 0대가 될 때까지 기다린다.
  await waitFor("로비2 PC만 탈리 0대", () => text().includes("로비2 PC(127.0.0.1)에 접속한 탈리가 0대입니다"), 10000);
  await check("받는 PC별 탈리 0대 = 문제 구간", text().includes("문제 구간") && text().includes("로비2 PC(127.0.0.1)에 접속한 탈리가 0대입니다"));
  await shot("25b-sender-zero-tallies", "상태 그림(보내는 쪽): 받는 PC 중 로비2 PC만 탈리 0대 → 문제 구간과 그 PC 이름(다른 PC에 탈리가 있어도 정상으로 보이지 않음)");
  const lobby2 = snap().link.receivers.find((r) => r.name === "로비2 PC");
  if (lobby2) await api.kickLinkReceiver(lobby2.ip, lobby2.port, lobby2.install);
  await waitFor("로비2 PC 끊음", () => !snap().link.receivers.some((r) => r.name === "로비2 PC"), 5000);

  await log("STEP start-r3");
  await waitFor("받는 PC 3대", () => snap().link.receivers.length >= 3, 20000);
  await check("B6 보내는 쪽 버전 다름 표시", text().includes("버전 다름"));
  await shot("26-b6-sender-version", "B6(보내는 쪽): 받는 PC 중 버전이 다른 PC에 '버전 다름' 표시와 노랑 경고");

  await log("STEP start-r4");
  await waitFor("거절 기록", () => snap().link.refusals.some((r) => r.code === "version_incompatible"), 20000);
  await check("B6 보내는 쪽 거절 기록", text().includes("버전이 맞지 않음"));
  await shot("27-b6-sender-refused", "B6(보내는 쪽): 연동 버전이 범위 밖인 PC의 받기 요청을 연결하지 않음(거절 기록)");

  await log("STEP stray-tally");
  await waitFor("이 PC에 탈리", () => ownTallies() > 0, 20000);
  await check("B4 보내는 쪽 탈리 경고", text().includes("탈리는 받는 PC로 연결하세요"));
  await shot("28-b4-sender-tallies", "B4(보내는 쪽): 두 대 연결 중 이 PC에 탈리가 붙음 → 받는 PC로 연결하라는 경고, 상태 그림 문제 구간");

  // R20-05: 보내는 중인 PC가 정상 ATEM에서 초기 동기화를 못 하는 ATEM으로 바꿈 → 'ATEM 쪽 PC' 탭에서도 같은 복구 버튼.
  await go("main");
  await click("다른 ATEM에 연결");
  setInput(el<HTMLInputElement>("#manual-ip"), "127.0.0.1:19930");
  await sleep(100);
  el<HTMLInputElement>("#manual-ip")?.form?.requestSubmit();
  await sleep(300);
  await check("받는 PC가 있으면 ATEM끼리 바꾸기도 확인(받는 PC들의 탈리도 꺼짐)", (el(".dialog")?.innerText ?? "").includes("ATEM을 바꿀까요?"));
  if (el(".dialog")) await confirmDialog("바꾸기");
  await waitFor("동기화 못 하는 ATEM으로 바뀜", () => snap().atem.target?.port === 19930 && snap().atem.product_name === "ATEM Mini Pro", 10000);
  await sleep(1000);
  await go("link");
  app.linkSide = "sender";
  await sleep(300);
  await check(
    "R20-05: 보내는 쪽 'ATEM 쪽 PC' 탭에 '이전 출처로 다시 연결: (정상 ATEM)'",
    snap().atem.state !== "connected" && (el("[data-recovery] [data-reconnect-previous]")?.innerText ?? "").includes("ATEM Television Studio HD8 ISO"),
  );
  await shot("29b-sender-atem-stalled-recovery", "R20-05: 보내는 중인 PC가 초기 동기화를 마치지 못하는 ATEM으로 바꿈 → 'ATEM 쪽 PC' 탭 맨 위에도 '이전 출처로 다시 연결: ATEM Television Studio HD8 ISO'");
  el<HTMLButtonElement>("[data-recovery] [data-reconnect-previous]")?.click();
  await sleep(300);
  if (el(".dialog")) await confirmDialog("바꾸기");
  await waitFor("정상 ATEM으로 돌아옴", () => snap().atem.state === "connected" && snap().atem.target?.port !== 19930, 15000);
  await waitFor("받는 PC 다시 받음", () => snap().link.receivers.length > 0, 15000);
  await check("복구 버튼으로 정상 ATEM에 다시 연결(받는 PC도 다시 받음)", snap().atem.state === "connected" && snap().link.receivers.length > 0);

  // R19-02: 보내는 중인 PC에서 받기로 바꾸려 하면 확인창이 이 PC에서 받는 PC들까지 끊긴다고 말한다(취소).
  await go("link");
  app.linkSide = "receiver";
  await sleep(200);
  setInput(el<HTMLInputElement>("[data-link-input]"), "127.0.0.1:29921");
  await sleep(100);
  el<HTMLInputElement>("[data-link-input]")?.form?.requestSubmit();
  await sleep(300);
  {
    const names = snap().link.receivers.map((r) => r.name);
    const dialog = el(".dialog")?.innerText ?? "";
    await check(
      "보내는 중에 받기로 바꾸는 확인창: 받는 PC n대(이름)가 모두 끊기고 이 PC가 받는 동안 다시 받을 수 없음",
      dialog.includes(`이 PC에서 받는 PC ${names.length}대`) && names.every((n) => dialog.includes(n)) && dialog.includes("어떤 PC도 이 PC에서 다시 받을 수 없습니다"),
      dialog,
    );
  }
  await shot("29a-sender-to-receiver-confirm", "R19-02: ATEM에 직접 붙어 보내는 중인 PC에서 '받기 시작' → 이 PC에서 받는 PC n대(이름)의 연결이 모두 끊기고, 이 PC가 받는 동안 다시 받을 수 없다는 확인창");
  if (el(".dialog")) await confirmDialog("취소");
  await check("취소하면 그대로 보내는 중", snap().atem.state === "connected" && source() === null && snap().link.receivers.length > 0);

  // B2 서로 받기: 이 PC가 보내고 있는 PC에서 받으려 하면 바로 거부.
  await receiveFrom("127.0.0.1:59911");
  await sleep(150);
  await check("B2 서로 받기 거부", (app.toast ?? "").includes("서로 받기"), app.toast ?? "");
  await check("B2 ATEM 연결 그대로", snap().atem.state === "connected" && source() === null);
  await shot("29-b2-loop-refused", "B2(순환): 이 PC가 보내고 있는 비전홀 PC에서 받으려 함 → 바로 거부(아래 알림), ATEM 연결은 그대로");
  await sleep(2600);
  app.linkSide = "sender";
  await sleep(200);

  // 끊기
  const rows = [...document.querySelectorAll<HTMLTableRowElement>("tr[data-receiver]")];
  rows.find((row) => row.innerText.includes("로비 PC"))?.querySelector("button")?.click();
  await sleep(300);
  await shot("30-kick-confirm", "받는 PC 끊기 확인: 그 PC의 탈리가 꺼지고, 그 PC에서 '다시 받기'를 누를 때까지 다시 붙지 않음");
  await confirmDialog("연결 끊기");
  await waitFor("끊김", () => !snap().link.receivers.some((r) => r.name === "로비 PC"), 5000);
  await check("끊은 PC가 목록에서 빠짐", !snap().link.receivers.some((r) => r.name === "로비 PC"));
  await waitFor("끊기 결과 알림", () => (app.toast ?? "").includes("받는 PC를 끊었습니다"), 3000);
  await check("끊기는 서버 결과가 온 뒤 실제 결과로 알림(설치 번호로 그 PC일 때만 끊음)", (app.toast ?? "").includes("받는 PC를 끊었습니다") && Object.keys(app.kicking).length === 0 && snap().link.kicks.some((k) => k.result === "kicked"), app.toast ?? "");

  // 받는 PC가 응답 없이 사라짐(교육관 PC 프로세스 종료).
  await log("STEP kill-r3");
  await waitFor("사라진 받는 PC", () => snap().link.departed.some((d) => d.name === "교육관 PC"), 20000);
  await check("사라진 받는 PC 경고", text().includes("교육관 PC과(와) 연결이 끊겼습니다"));
  await shot("31-receiver-departed", "받는 PC가 5초 동안 응답 없이 사라짐 → 보내는 쪽에 '연결이 끊겼습니다' 경고(그 PC가 다시 붙으면 사라짐)");

  // B1(보내는 쪽): ATEM 연결이 없는데 받는 PC가 붙어 있음.
  await api.disconnect(currentSource(await api.snapshot()));
  await waitFor("ATEM 끊김", () => snap().atem.target === null, 5000);
  await sleep(600);
  await check("B1 보내는 쪽 경고", text().includes("방향이 반대일 수 있습니다"));
  await check("B1 보내는 쪽 해결 방법은 보내는 쪽 안내(메인에서 ATEM 연결, 상대에서 받기 끊고 역할 바꾸기)", text().includes("메인 화면에서 ATEM에 연결합니다") && text().includes("역할 바꾸기") && !text().includes("이 PC에서 '받기 끊기'"));
  await shot("32-b1-sender-no-atem", "B1(보내는 쪽): 이 PC에 ATEM 연결이 없는데 받는 PC가 붙어 있음 → 방향 반대 가능 경고, 상태 그림 ATEM 구간 빨강");

  // 보내기 끄기(확인).
  el<HTMLButtonElement>("[data-link-send]")?.click();
  await sleep(300);
  await check("보내기 끄기 확인 문구는 지금과 확인하는 사이 붙은 PC를 포함한 모든 받는 PC를 말함", text().includes("확인하는 사이 붙은 PC를 포함해 이 PC에서 받는 모든 PC의 탈리가 꺼집니다"));
  await shot("33-send-off-confirm", "보내기 끄기 확인: 지금 붙은 받는 PC 이름과, 확인하는 사이 붙은 PC를 포함한 모든 받는 PC의 탈리가 꺼진다는 실제 영향 범위");
  await confirmDialog("보내기 끄기");
  await waitFor("받는 PC 모두 끊김", () => snap().link.receivers.length === 0, 5000);
  await check("보내기 끄면 받는 PC 모두 끊김", snap().link.receivers.length === 0 && !snap().link.send_enabled);
}
