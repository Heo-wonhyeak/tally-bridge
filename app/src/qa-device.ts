// 개발용 화면 자동 확인: 탈리 설정(밝기·번호 바꾸기·되돌리기)·불 켜 보기·이름·번호 매핑의 실물 칸.
// `TALLYBRIDGE_QA_FLOW=device`. tallysim fake-atem(--auto-ms 0: 송출 1·프리뷰 2) + fake-site(탈리 3·4번,
// --waiting 3,4 --old-relay <첫 주소>: 저장하면 재시작했다가 다시 접속)을 전제로 한다. 실제 장비로는 아무것도
// 보내지 않는다(시뮬레이터 모드). 기존 qa.ts의 도우미를 그대로 쓴다.
import { api } from "./lib/api";
import { app } from "./lib/state.svelte";
import type { Snapshot, TallyDevice } from "./lib/types";
import { addFailure, check, click as qaClick, confirmDialog, el, failureCount, go, log, setInput, shot, shotOf, sleep, text, waitFor } from "./qa";

const ATEM = "127.0.0.1:19911";
const snap = (): Snapshot => app.snapshot!;
const active = () => snap().server.devices.filter((d) => d.active_sessions > 0);
const byNumber = (n: number): TallyDevice | undefined => active().find((d) => d.tally_no === n);
/** 경고 띠(배너)에 '미접속'이 있는지(설명 문단의 낱말은 보지 않는다). */
const missingBanner = () => [...document.querySelectorAll<HTMLElement>(".banner")].some((b) => b.innerText.includes("미접속"));

/** 필수 대기: 시간 안에 되지 않으면 실패로 센다(TIMEOUT 한 줄로 끝나지 않게). */
async function need(label: string, predicate: () => boolean, timeoutMs = 15000): Promise<boolean> {
  const ok = await waitFor(label, predicate, timeoutMs);
  await check(label, ok);
  return ok;
}

const isLoopback = (address: string) => address.startsWith("127.");

/** 탈리 서버의 기본 포트. 시험은 다른 포트(TALLYBRIDGE_SIM_TALLY_PORT)로만 한다. */
const DEFAULT_TALLY_PORT = 9910;

/** 지금 시험 환경이 격리됐는지의 문제(없으면 빈 목록): 시뮬레이터 모드, 탈리 서버가 시험 전용 포트, 이 PC에 접속한
 * 모든 탈리 세션이 이 PC 주소(가짜 탈리)나 루프백에서 옴, ATEM·받기 출처가 루프백. 실제 탈리가 섞이면 매핑·불 켜
 * 보기 신호가 그 탈리에도 가므로 하나라도 아니면 시험하지 않는다. */
function isolationProblems(): string[] {
  const snapshot = app.snapshot;
  if (!snapshot) return ["스냅샷 없음"];
  const reasons: string[] = [];
  if (!app.info?.sim_note) reasons.push("시뮬레이터 모드가 아님(TALLYBRIDGE_SIM_* 없음)");
  if (snapshot.server.port === DEFAULT_TALLY_PORT) reasons.push(`탈리 서버가 기본 포트(UDP ${DEFAULT_TALLY_PORT})를 씀(시험 전용 포트가 아님)`);
  const local = new Set(snapshot.network.addrs.map((a) => a.ip));
  const foreign = snapshot.server.devices.filter((d) => d.active_sessions > 0 && !isLoopback(d.ip) && !local.has(d.ip));
  if (foreign.length) reasons.push(`이 PC 밖 주소의 탈리 세션(${foreign.map((d) => d.ip).join(", ")})`);
  if (!isLoopback(ATEM.split(":")[0]!)) reasons.push(`가짜 ATEM 주소가 루프백이 아님(${ATEM})`);
  const target = snapshot.atem.target;
  if (target && !isLoopback(target.ip)) reasons.push(`루프백이 아닌 ATEM(${target.ip})`);
  if (snapshot.link.source && !isLoopback(snapshot.link.source.target.ip)) reasons.push("다른 PC에서 받는 중");
  // 보내는 쪽 링크: 매핑한 탈리 신호는 받는 PC로도 간다. 이 PC 밖의 받는 PC가 있으면 시험하지 않는다.
  const outside = snapshot.link.receivers.filter((r) => !isLoopback(r.ip) && !local.has(r.ip));
  if (snapshot.link.send_enabled && outside.length) reasons.push(`이 PC 밖의 받는 PC(${outside.map((r) => r.ip).join(", ")})로 보내는 중`);
  return reasons;
}

async function isolated(): Promise<boolean> {
  if (!(await waitFor("화면 준비", () => app.ready && !!app.snapshot, 20_000))) {
    addFailure();
    await log("FAIL 화면 준비 대기 실패 — 아무것도 누르지 않고 끝냅니다.");
    return false;
  }
  const reasons = isolationProblems();
  if (reasons.length === 0) return true;
  addFailure();
  await log(`FAIL 시험 환경 격리 확인 실패 — ${reasons.join(", ")}. 아무것도 누르지 않고 끝냅니다.`);
  return false;
}

/** 탈리에 신호·설정이 나가는 조작 바로 앞에서 다시 본다(도중에 실제 탈리가 붙으면 즉시 멈춘다). */
function ensureIsolated(what: string) {
  const reasons = isolationProblems();
  if (reasons.length) throw new Error(`시험 환경 격리가 깨져 '${what}' 전에 멈춤 — ${reasons.join(", ")}`);
}

/** 버튼을 누르는 유일한 길: 누르기 바로 앞에서 격리를 다시 확인한다(누르면 탈리·받는 PC로 읽기·쓰기·재개가
 * 나갈 수 있다). `target`이 `[`로 시작하면 CSS 선택자, 아니면 버튼 글자다. */
async function press(target: string) {
  ensureIsolated(`누르기 ${target}`);
  if (target.startsWith("[")) el<HTMLButtonElement>(target)?.click();
  else await qaClick(target);
}

/** 메뉴 이동. '탈리 설정' 화면은 열릴 때 탈리 설정 읽기를 시작하므로(탈리로 요청이 나간다) 그 메뉴로 갈 때는
 * 이동 바로 앞에서 격리를 다시 확인한다. 화면 전환 대기는 qa.ts의 `go`가 그대로 한다. */
async function goSafe(nav: string) {
  if (nav === "tally-settings") ensureIsolated(`메뉴 이동 ${nav}`);
  await go(nav);
}

/** 확인창 승인(저장·불 켜 보기 등) 전에 격리를 다시 확인한다. */
async function confirmSafe(label: string) {
  ensureIsolated(label);
  return confirmDialog(label);
}

export async function run() {
  await log("QA(device) 시작");
  try {
    if (await isolated()) await flow();
  } catch (error) {
    addFailure();
    await log(`FAIL 예외: ${String(error)}`);
  }
  await log(`QA 끝 — 실패 ${failureCount()}건`);
}

async function mapSlot(slot: number, input: number) {
  ensureIsolated(`매핑 ${slot}←${input}`);
  await api.setMappingEntry(slot, input, snap().mapping.profile_key ?? "");
  await need(`매핑 ${slot}←${input}`, () => snap().mapping.table[slot - 1] === input);
}

async function resetMapping() {
  ensureIsolated("매핑 초기화");
  if (snap().mapping.identity) return;
  await api.resetMapping(snap().mapping.profile_key ?? "");
  await need("매핑 1:1", () => snap().mapping.identity);
}

/** 작업이 결과 단계(멈춤 없이 끝)에 올 때까지. */
async function waitResult(label: string, timeoutMs = 90_000) {
  return need(label, () => !!app.job && !app.job.busy && !!app.job.device_edit?.started && !app.job.device_edit.halt && text().includes("작업 닫기") && !!el("[data-result]"), timeoutMs);
}

async function closeJob() {
  await press("작업 닫기");
  if (el(".dialog")) await confirmDialog("작업 닫기");
  await need("작업 닫힘", () => !app.job);
  await sleep(300);
}

async function flow() {
  await check("시뮬레이터 모드(격리 확인 통과)", !!app.info?.sim_note, app.info?.sim_note ?? "");
  if (!(await need("가짜 탈리 3·4번 접속", () => !!byNumber(3) && !!byNumber(4), 40_000))) return;
  ensureIsolated("ATEM 연결");
  await api.connect(ATEM, { kind: "none" });
  if (!(await need("가짜 ATEM 연결(송출 1·프리뷰 2)", () => snap().atem.state === "connected", 20_000))) return;
  const own = app.uiForCurrentDevice ?? (await need("장비 설정", () => !!app.uiForCurrentDevice) && app.uiForCurrentDevice);
  ensureIsolated("있어야 하는 탈리 설정");
  if (own && own.device_key) app.acceptUi(await api.setExpected([3, 4], own.device_key));
  const ip3 = byNumber(3)!.ip;
  const ip4 = byNumber(4)!.ip;
  await log(`STEP setup 3번=${ip3} 4번=${ip4}`);

  // ── 1. 탈리 설정 기본 화면 ──
  await goSafe("tally-settings");
  await need("밝기 읽기", () => app.tallyReads.filter((r) => r.brightness !== null).length >= 2, 20_000);
  await check("사이드바 '탈리 설정'이 '탈리 목록' 바로 아래", (el('[data-nav="tallies"]')?.nextElementSibling as HTMLElement | null)?.dataset.nav === "tally-settings");
  await check("맨 위 노란 재시작 띠", text().includes("저장하면 탈리가 10~20초 꺼졌다 켜집니다"));
  await check("밝기 % 표시(90 → 35%)", (el(`[data-brightness="${ip3}"]`)?.innerText ?? "") === "35%", el(`[data-brightness="${ip3}"]`)?.innerText ?? "");
  await check("보드 LED(낱개 LED) 밝기는 보이지 않음", !text().includes("낱개 LED"));
  await shot("01-tally-settings", "탈리 설정 기본 화면: 맨 위 재시작 노란 띠, 탈리별 막대 밝기 %·배터리 예상(추정), 밝기 바꾸기·번호 바꾸기…·불 켜 보기, 바꾼 기록");

  // ── 2. 송출 중 잠김·프리뷰 경고 ──
  await mapSlot(3, 1);
  await mapSlot(4, 2);
  await sleep(500);
  const row3 = el(`[data-settings-ip="${ip3}"]`);
  await check("송출 중: 체크·밝기·번호 버튼 비활성", !!row3 && [...row3.querySelectorAll<HTMLInputElement | HTMLButtonElement>("input,button")].filter((b) => /밝기|번호|^$/.test(b.innerText ?? "") || b.tagName === "INPUT").every((b) => b.disabled));
  await check("송출 중 이유 표시", (el(`[data-edit-block="${ip3}"]`)?.innerText ?? "").includes("송출 중에는 할 수 없습니다"));
  await check("프리뷰 중 안내", text().includes("프리뷰 중 — 저장 확인창에서 한 번 더 알립니다"));
  ensureIsolated("송출 중 미리보기 거절 확인");
  const refused = await api.startDeviceEdit([{ address: ip3, brightness_percent: 30 }], false).then(
    () => "열림",
    (e: unknown) => String(e),
  );
  await check("백엔드도 송출 중 탈리를 받지 않음", refused.includes("송출 중이라 바꿀 수 없습니다"), refused);
  await shot("02-program-locked", "송출 중(3번 ← 입력 1)인 탈리는 고르기·밝기·번호·불 켜 보기가 꺼지고 '송출 중에는 할 수 없습니다', 프리뷰 중(4번)은 안내만");
  await resetMapping();
  await sleep(500);

  // ── 3. 밝기 한 대 ──
  await press(`[data-brightness-open="${ip3}"]`);
  await need("밝기 창", () => !!el('[data-dialog="brightness"]'));
  await press("25%");
  await sleep(200);
  await check("배터리 예상 갱신(25% → 64 → 약 115mA)", (el("[data-battery-after]")?.innerText ?? "").includes("115mA"), el("[data-battery-after]")?.innerText ?? "");
  await shot("03-brightness-dialog", "밝기 바꾸기 창(한 대): 1~100% 슬라이더·숫자·빠른 값, 배터리 예상(추정) 지금 → 바꾼 뒤, 보드 LED 없음");
  await press("미리보기");
  await need("밝기 미리보기", () => !!app.job?.device_edit && app.job.entries.length === 1, 20_000);
  await sleep(300);
  await check("미리보기: 바뀌는 칸 1개(35% → 25%)", text().includes("막대 밝기 35%") && text().includes("25%"));
  await shot("04-brightness-preview", "저장 전 미리보기: 1/3단계, 재시작 노란 띠, 지금 → 바꾼 뒤(바뀌는 칸만), 보내기 전 검사");
  await press("[data-device-save]");
  await sleep(300);
  await check("저장 확인창에 굵은 재시작 경고", !!el(".dialog b") && (el(".dialog b")?.innerText ?? "").includes("10~20초"));
  await shot("05-brightness-confirm", "저장 확인창: 바뀌는 값, 굵은 재시작 경고, ATEM 연결 중 '방송 중이면 하지 마세요'");
  await confirmSafe("1대에 새 밝기 저장");
  await need("다시 접속 기다리는 중", () => app.job?.device_edit?.rows.some((r) => r.phase === "rejoining") ?? false, 20_000);
  await need("재시작으로 접속 끊김", () => !byNumber(3), 10_000);
  await sleep(300);
  await check("재시작 중 3번은 미접속 경고 없음", !missingBanner());
  await shot("06-brightness-sending", "한 대씩 보내는 중: '다시 접속 기다리는 중 n초', 전원 끄지 마세요, 멈추기");
  await go("tallies");
  await sleep(200);
  await check("탈리 목록: 재시작 중 표시, 미접속 경고 없음", text().includes("재시작 중(설정 저장)") && !missingBanner());
  await shot("07-tallies-restarting", "저장으로 재시작 중인 3번: 탈리 목록에 '재시작 중(설정 저장)', 빨간 '미접속' 경고 없음");
  await goSafe("tally-settings");
  await waitResult("밝기 결과");
  await check("밝기 한 대 바뀜 확인", (el("[data-result-counts]")?.innerText ?? "").includes("바뀜 확인 1대"));
  await shot("08-brightness-result", "결과: 바뀜 확인(다시 접속 n초 · 다시 읽은 값 25%), 백업 안내");
  await closeJob();
  await check("다시 읽은 3번 밝기 25%", (el(`[data-brightness="${ip3}"]`)?.innerText ?? "") === "25%", el(`[data-brightness="${ip3}"]`)?.innerText ?? "");

  // ── 4. 여러 대(프리뷰 탈리 섞임) + 멈추기 → 계속 ──
  // 방금 재시작한 3번은 엔진이 번호를 다시 읽기 전까지 고를 수 없다(번호 확인 중): 다시 읽을 때까지 기다린다.
  await need("3·4번 번호 확인(여러 대 시험)", () => !!byNumber(3) && !!byNumber(4), 30_000);
  await mapSlot(4, 2);
  for (const ip of [ip3, ip4]) {
    const box = el<HTMLInputElement>(`[data-settings-ip="${ip}"] input[type=checkbox]`);
    if (box && !box.checked) box.click();
  }
  await sleep(200);
  await press("[data-brightness-many]");
  await need("여러 대 밝기 창", () => !!el('[data-dialog="brightness"]'));
  setInput(el<HTMLInputElement>("#bright-number"), "75");
  await sleep(200);
  await shot("09-brightness-many-dialog", "고른 탈리 2대에 밝기 적용 창: 고른 탈리·지금 값·배터리, 2대 모두 75%");
  await press("미리보기");
  await need("여러 대 미리보기", () => !!app.job?.device_edit && app.job.entries.length === 2, 20_000);
  await sleep(300);
  await press("[data-device-save]");
  await sleep(300);
  const confirmText = el(".dialog")?.innerText ?? "";
  await check("확인은 한 번, 프리뷰 중 탈리를 확인창에 함께 표시", confirmText.includes("프리뷰 중입니다") && confirmText.includes("CAM 4"), confirmText);
  await shot("10-brightness-many-confirm", "여러 대 저장 확인창(한 번): 프리뷰 중인 CAM 4를 함께 알림, 굵은 재시작 경고");
  await confirmSafe("2대에 새 밝기 저장");
  await need("첫 탈리 다시 접속 기다림", () => app.job?.device_edit?.rows.some((r) => r.phase === "rejoining") ?? false, 20_000);
  await press("멈추기");
  await need("멈춤 패널", () => !!el("[data-device-halt]"), 90_000);
  await check("기다리기를 멈춰도 재시작 중인 탈리는 미접속 경고 없음", !missingBanner());
  await sleep(300);
  await check("멈추면 계속할지 묻는다", text().includes("다시 기다리기") && text().includes("여기서 멈추고 닫기"));
  await shot("11-run-halted-ask", "진행 중 멈추기: 보내던 탈리까지만, 남은 탈리는 그대로, '다시 기다리기·나머지 계속·여기서 멈추고 닫기'");
  await press("다시 기다리기");
  await waitResult("여러 대 결과");
  await check("여러 대 바뀜 확인 2대", (el("[data-result-counts]")?.innerText ?? "").includes("바뀜 확인 2대"));
  await shot("12-brightness-many-result", "여러 대 결과: 2대 바뀜 확인(한 대씩, 다시 접속 확인 뒤 다음)");
  await closeJob();
  await resetMapping();

  // ── 5. 번호: 41·중복 오류 → 맞바꾸기 ──
  await need("3·4번 접속", () => !!byNumber(3) && !!byNumber(4), 30_000);
  await press(`[data-renumber-open="${ip3}"]`);
  await need("번호 창", () => !!el('[data-dialog="renumber"]'));
  setInput(el<HTMLInputElement>("#new-number"), "41");
  await sleep(200);
  await check("41번은 이유와 함께 막음", (el("[data-renumber-problem]")?.innerText ?? "").includes("41번"));
  setInput(el<HTMLInputElement>("#new-number"), "5");
  await sleep(200);
  await shot("13-renumber-dialog", "번호 바꾸기 창: 지금 3번 → 새 번호 5, '5번은 지금 쓰는 탈리가 없습니다', 번호에 붙은 이름 안내");
  setInput(el<HTMLInputElement>("#new-number"), "4");
  await sleep(200);
  await check("중복 번호 오류와 미리보기 비활성", !!el("[data-renumber-duplicate]") && !!(el<HTMLButtonElement>('[data-dialog="renumber"] .btn.primary')?.disabled));
  await shot("14-renumber-duplicate", "번호 중복 오류: '4번은 CAM 4 탈리가 이미 쓰고 있습니다', 맞바꾸기/같은 번호로 두 대 쓰기를 골라야 미리보기");
  el<HTMLInputElement>('input[name="dup"][value="swap"]')?.click();
  await sleep(200);
  await press("미리보기");
  await need("맞바꾸기 미리보기", () => !!app.job?.device_edit && app.job.entries.length === 2, 20_000);
  await sleep(300);
  await check("맞바꾸기 미리보기: 검사 통과·잠깐 같은 번호 경고", text().includes("탈리 번호 맞바꾸기: 3번 ↔ 4번") && text().includes("잠깐 두 대가 같은 번호"));
  await shot("15-swap-preview", "두 대 맞바꾸기 미리보기: 3번 ↔ 4번, 한 대씩 재시작·잠깐 같은 번호 경고, 바꾼 뒤 이름");
  await press("[data-device-save]");
  await sleep(300);
  await confirmSafe("2대 번호 맞바꾸기");
  // 재시작 뒤 다시 접속하면 엔진이 번호를 '모름'으로 두고 다시 읽는다: 그 사이 '번호 확인 중'.
  // 탈리 목록 화면에서 지켜본다: 다시 접속한 탈리의 번호를 읽기 전(접속해 있고 번호 모름)인 순간에 표시와 경고를 함께 본다.
  await go("tallies");
  const pending = await need(
    "다시 접속한 탈리 '번호 확인 중' 표시",
    () => active().some((d) => d.tally_no === null) && !!el("[data-number-pending]"),
    60_000,
  );
  if (pending) {
    await check("번호 확인 중 동안 미접속 경고 없음", !missingBanner());
    await shot("16-number-pending", "다시 접속한 탈리의 번호를 다시 읽는 동안 '번호 확인 중'(미접속 경고 없음)", false);
  }
  await goSafe("tally-settings");
  await waitResult("맞바꾸기 결과", 120_000);
  await check("맞바꾸기 2대 바뀜 확인", (el("[data-result-counts]")?.innerText ?? "").includes("바뀜 확인 2대"));
  await need("엔진이 새 번호를 읽음", () => byNumber(4)?.ip === ip3 && byNumber(3)?.ip === ip4, 20_000);
  await check("엔진 접속 목록: 3번 주소가 4번, 4번 주소가 3번", byNumber(4)?.ip === ip3 && byNumber(3)?.ip === ip4);
  await shot("17-swap-result", "맞바꾸기 결과: 두 탈리가 새 번호로 다시 접속, '이제 CAM n으로 보입니다', 불 켜 보기 버튼");
  await closeJob();

  // ── 6. 바꾼 기록에서 되돌리기 ──
  await need("바꾼 기록", () => !!el("[data-history]"), 10_000);
  await shotOf("18-history", "바꾼 기록: 밝기·번호 기록과 '이 변경 되돌리기'", el('[data-help="tally-settings-history"]'));
  const latest = (await api.tallyEditHistory())[0]!;
  await press(`[data-history="${latest.id}"] button`);
  await need("되돌리기 미리보기", () => !!app.job?.device_edit?.revert && app.job.entries.length === 2, 30_000);
  await sleep(300);
  await shot("19-revert-preview", "되돌리기 미리보기: 그때 바꾼 번호만 원래 값으로(와이파이·주소 그대로), 재시작 띠");
  await press("[data-device-save]");
  await sleep(300);
  await confirmSafe("2대 번호 되돌리기");
  await waitResult("되돌리기 결과", 120_000);
  await need("번호 원래대로", () => byNumber(3)?.ip === ip3 && byNumber(4)?.ip === ip4, 20_000);
  await check("되돌리기: 3번·4번 원래 주소로", byNumber(3)?.ip === ip3 && byNumber(4)?.ip === ip4);
  await shot("20-revert-result", "되돌리기 결과: 2대 원래 번호로");
  await closeJob();
  const history = await api.tallyEditHistory();
  const reverted = history.find((r) => r.reverted);
  await check("되돌린 기록은 다시 되돌리기 버튼 없음", !!reverted && !el(`[data-history="${reverted.id}"] button`));
  ensureIsolated("되돌린 기록 다시 되돌리기 거절 확인");
  const again = await api.startRevert(reverted?.id ?? "", {}).then(
    () => "열림",
    (e: unknown) => String(e),
  );
  await check("되돌린 기록을 다시 되돌리면 쉬운 문구로 거절", again.includes("다시 되돌릴 수 없습니다"), again);
  if (app.job) await api.closeJob().then(() => app.setJob(null));

  // ── 6b. 송출 중 재접속: 번호 읽기가 미뤄져 '번호 확인 중', 값은 '확인 못 함' → 송출이 끝난 뒤 '다시 확인하기' ──
  await goSafe("tally-settings");
  await need("3·4번 접속(송출 중 재접속 시험)", () => !!byNumber(3) && !!byNumber(4), 30_000);
  await press(`[data-brightness-open="${ip3}"]`);
  await need("밝기 창(송출 중 재접속 시험)", () => !!el('[data-dialog="brightness"]'));
  await press("50%");
  await press("미리보기");
  await need("밝기 미리보기(송출 중 재접속 시험)", () => !!app.job?.device_edit && app.job.entries.length === 1, 20_000);
  await press("[data-device-save]");
  await sleep(300);
  await confirmSafe("1대에 새 밝기 저장");
  await need("재시작으로 끊김(송출 중 재접속 시험)", () => !active().some((d) => d.ip === ip3), 20_000);
  await mapSlot(3, 1);
  await need("다시 접속했지만 번호 확인 중", () => active().some((d) => d.ip === ip3 && d.tally_no === null), 40_000);
  await go("tallies");
  await check("송출 중 재접속: '번호 확인 중', 미접속 경고 없음", !!el("[data-number-pending]") && !missingBanner());
  await shot("21a-number-pending-on-program", "송출 중(3번 ← 입력 1) 재접속: 엔진이 번호 읽기를 미뤄 '번호 확인 중', 미접속 경고 없음");
  await goSafe("tally-settings");
  await waitResult("결과(송출 중이라 값 확인 못 함)", 60_000);
  const unconfirmedText = el("[data-result-counts]")?.innerText ?? "";
  await check("결과: 확인 못 함 1대(바뀜으로 세지 않음)", unconfirmedText.includes("확인 못 함 1대") && !unconfirmedText.includes("바뀜 확인 1대"), unconfirmedText);
  await shot("21b-result-unconfirmed", "송출 중이라 값을 다시 읽지 못한 결과: '다시 접속함 · 값 확인 전', '확인 못 함 1대', '다시 확인하기'");
  await resetMapping();
  await need("송출이 끝난 뒤 번호를 읽음", () => byNumber(3)?.ip === ip3, 20_000);
  await press("다시 확인하기");
  await need("다시 확인: 바뀜 확인", () => (el("[data-result-counts]")?.innerText ?? "").includes("바뀜 확인 1대") && !app.job?.busy, 30_000);
  await shot("21c-recheck-verified", "송출이 끝난 뒤 '다시 확인하기': 설정을 다시 읽어 바뀜 확인");
  await closeJob();

  // ── 7. 불 켜 보기 ──
  await go("tallies");
  await need("3·4번 접속", () => !!byNumber(3) && !!byNumber(4), 30_000);
  await mapSlot(4, 1);
  await sleep(500);
  await check("송출 중인 4번은 불 켜 보기 비활성·이유", text().includes("송출 중이라 켜 볼 수 없습니다"));
  await shot("21-tallies-identify", "탈리 목록: '실물 확인' 칸의 불 켜 보기, 송출 중 탈리는 비활성과 이유, '차례로 모두 켜 보기'");
  await resetMapping();
  await log(`STEP identify-start ${ip3}`);
  await press(`[data-identify="${byNumber(3)!.ip}"]`);
  await sleep(300);
  await check("ATEM 연결 중 확인창(프리뷰로 오해)", (el(".dialog")?.innerText ?? "").includes("카메라맨이 프리뷰로 오해할 수 있습니다"));
  await shot("22-identify-confirm", "불 켜 보기 확인창(ATEM 연결 중): 초록만 0.4초씩 5번, 카메라맨이 프리뷰로 오해할 수 있음");
  await confirmSafe("불 켜 보기");
  await need("깜빡이는 중", () => snap().identify?.active?.tally_no === 3, 5000);
  await check("실제 탈리 플래그(스냅샷)는 그대로 0", (snap().tally[2] ?? 0) === 0);
  await shot("23-identify-running", "불 켜 보는 중: 위쪽 띠·그 줄에 남은 시간과 '중지', 다른 줄 버튼 잠김");
  await need("불 켜 보기 끝", () => !snap().identify?.active, 10_000);
  await log("STEP identify-end");
  await check("끝난 이유: 완료", snap().identify?.last?.reason === "completed", snap().identify?.last?.reason ?? "");
  await log("STEP sweep-start");
  await press("[data-identify-all]");
  await sleep(300);
  await check("차례로 모두도 ATEM 연결 중 확인창", (el(".dialog")?.innerText ?? "").includes("카메라맨이 프리뷰로 오해할 수 있습니다") && !snap().identify?.sweep?.running);
  await shot("24a-identify-sweep-confirm", "차례로 모두 켜 보기 확인창(ATEM 연결 중): 승인 전에는 시작하지 않음");
  await confirmSafe("차례로 모두 켜 보기");
  await need("차례로 모두", () => !!el("[data-identify-banner]") && text().includes("차례로 켜 보는 중"), 5000);
  await shot("24-identify-sweep", "차례로 모두 켜 보기: '차례로 켜 보는 중: CAM n · 번호 2개 중 k번째'와 중지");
  await press("중지");
  await need("차례로 모두 멈춤", () => !snap().identify?.active && !snap().identify?.sweep?.running, 5000);
  await log("STEP sweep-end");

  // ── 8. 이름·번호 매핑의 실물 칸 ──
  await go("mapping");
  await sleep(300);
  await check("매핑 첫 칸 'n번'", (el('[data-slot-label="3"]')?.innerText ?? "") === "3번");
  await check("두 겹 번호 설명", !!el("[data-two-numbers]"));
  await check("실물 탈리 칸(주소·밝기)", !!el(`[data-physical="${ip3}"]`) && (el(`[data-physical="${ip3}"]`)?.innerText ?? "").includes("밝기 50%"));
  await shot("25-mapping-physical", "이름·번호 매핑: ①탈리 번호 'n번', 두 가지 번호 설명, 이 번호의 실물 탈리(접속·IP·밝기 %), 불 켜 보기·번호 바꾸기…");
  await goSafe("tally-settings");
  await shot("26-tally-settings-after", "모든 흐름 뒤 탈리 설정: 3번 50%·4번 75%, 바꾼 기록 5줄(밝기·밝기·번호·되돌림·밝기)");
}
