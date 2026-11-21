// 개발용 화면 자동 확인. `qa` 기능으로 빌드하고 TALLYBRIDGE_QA_OUT 을 줘서 실행했을 때만 불린다.
//
// 실제 앱 창 안에서 버튼을 눌러 핵심 흐름을 지나가며, 웹뷰가 그린 화면을 PNG로 떠서 저장한다.
// tallysim(fake-atem + fake-site)과 시뮬레이터 모드 환경 변수로 실행하는 것을 전제로 한다.
// 단계마다 확인한 내용을 qa-log.txt 에 PASS/FAIL 로 남긴다.
import { domToPng } from "modern-screenshot";
import { api } from "./lib/api";
import { app } from "./lib/state.svelte";

export const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
let failures = 0;

/** 지금까지의 실패 수(다른 확인 흐름이 끝에 적는다). */
export function failureCount(): number {
  return failures;
}

/** 실패를 하나 더한다(예외로 끝난 흐름). */
export function addFailure() {
  failures += 1;
}

export async function log(line: string) {
  const stamp = new Date().toISOString().slice(11, 19);
  await api.qaLog(`${stamp} ${line}`).catch(() => {});
}

export async function check(label: string, ok: boolean, detail = "") {
  if (!ok) failures += 1;
  await log(`${ok ? "PASS" : "FAIL"} ${label}${detail ? ` — ${detail}` : ""}`);
}

export async function waitFor(label: string, predicate: () => boolean, timeoutMs = 15000): Promise<boolean> {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    if (predicate()) return true;
    await sleep(150);
  }
  await log(`TIMEOUT ${label}`);
  return false;
}

export const text = () => document.body.innerText;

export function el<T extends Element = HTMLElement>(selector: string): T | null {
  return document.querySelector<T>(selector);
}

export function button(label: string, within: ParentNode = document): HTMLButtonElement | null {
  const all = [...within.querySelectorAll<HTMLButtonElement>("button")];
  return all.find((b) => b.innerText.trim() === label) ?? all.find((b) => b.innerText.trim().startsWith(label)) ?? null;
}

/** 확인창 안의 버튼을 누른다(뒤에 같은 이름의 버튼이 있어도 확인창 것을 누른다). */
export async function confirmDialog(label: string) {
  const dialog = el(".dialog");
  const target = dialog ? button(label, dialog) : null;
  if (!target) {
    await check(`확인창 버튼 '${label}' 찾기`, false);
    return false;
  }
  target.click();
  await sleep(250);
  return true;
}

export async function click(label: string) {
  const target = button(label);
  if (!target) {
    await check(`버튼 '${label}' 찾기`, false);
    return false;
  }
  if (target.disabled) {
    await check(`버튼 '${label}' 누를 수 있음`, false, "비활성");
    return false;
  }
  target.click();
  await sleep(250);
  return true;
}

export function setInput(input: HTMLInputElement | HTMLSelectElement | null, value: string) {
  if (!input) return false;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
  return true;
}

/** 화면 복제본에 지금 상태가 남도록 입력칸의 현재 값(체크·선택·글자)을 속성으로 옮겨 적는다. */
function syncFormAttributes() {
  for (const input of document.querySelectorAll<HTMLInputElement>("input")) {
    if (input.type === "checkbox" || input.type === "radio") input.toggleAttribute("checked", input.checked);
    else input.setAttribute("value", input.value);
  }
  for (const select of document.querySelectorAll<HTMLSelectElement>("select")) {
    for (const option of select.options) option.toggleAttribute("selected", option.selected);
  }
}

export async function shot(name: string, what: string, keepScroll = false) {
  await sleep(400);
  const main = el(".main");
  if (main && !keepScroll) main.scrollTop = 0;
  syncFormAttributes();
  await sleep(100);
  // 복제본은 안쪽 스크롤 위치를 잃는다. 스크롤을 유지해 찍을 때는 복제본의 내용만 그만큼 위로 옮긴다.
  const offset = keepScroll ? (main?.scrollTop ?? 0) : 0;
  try {
    const url = await domToPng(document.body, {
      width: window.innerWidth,
      height: window.innerHeight,
      scale: 2,
      backgroundColor: getComputedStyle(document.body).backgroundColor,
      onCloneNode: (cloned) => {
        if (offset <= 0 || !(cloned instanceof Element)) return;
        const copy = cloned.querySelector<HTMLElement>(".main");
        if (!copy) return;
        copy.style.overflow = "hidden";
        for (const child of copy.children) (child as HTMLElement).style.transform = `translateY(-${offset}px)`;
      },
    });
    const path = await api.qaSave(name, url);
    await log(`SHOT ${name}.png — ${what} (${path})`);
  } catch (error) {
    failures += 1;
    await log(`FAIL 캡처 ${name}: ${String(error)}`);
  }
}

/** 화면 일부(요소 하나)만 뜬다. 스크롤 아래에 있는 표를 보여 줄 때 쓴다. */
export async function shotOf(name: string, what: string, target: HTMLElement | null) {
  await sleep(400);
  syncFormAttributes();
  if (!target) {
    failures += 1;
    await log(`FAIL 캡처 ${name}: 대상 요소 없음`);
    return;
  }
  try {
    const url = await domToPng(target, {
      scale: 2,
      backgroundColor: getComputedStyle(document.body).backgroundColor,
    });
    const path = await api.qaSave(name, url);
    await log(`SHOT ${name}.png — ${what} (${path})`);
  } catch (error) {
    failures += 1;
    await log(`FAIL 캡처 ${name}: ${String(error)}`);
  }
}

export async function go(nav: string) {
  el<HTMLButtonElement>(`[data-nav="${nav}"]`)?.click();
  await sleep(300);
}

const ATEM = "127.0.0.1:19910";

export async function run() {
  await log("QA 시작");
  try {
    await flow();
  } catch (error) {
    failures += 1;
    await log(`FAIL 예외: ${String(error)}`);
  }
  await log(`QA 끝 — 실패 ${failures}건`);
}

async function flow() {
  const snap = () => app.snapshot!;
  await waitFor("화면 준비", () => app.ready);
  await check("시뮬레이터 모드 표시", !!app.info?.sim_note, app.info?.sim_note ?? "");
  await waitFor("가짜 탈리 2대 접속", () => snap().server.devices.filter((d) => d.active_sessions > 0 && d.tally_no).length >= 2, 30000);

  // ── ATEM 연결 전 ──
  await go("main");
  await shot("01-main-not-connected", "ATEM 연결 전: 찾는 중 + 직접 연결 입력");

  // ── 수동 IP로 ATEM 연결 ──
  setInput(el<HTMLInputElement>("#manual-ip"), ATEM);
  await sleep(100);
  el<HTMLFormElement>("form")?.requestSubmit();
  const connected = await waitFor("ATEM 연결", () => snap().atem.state === "connected", 20000);
  await check("ATEM 수동 연결 → 연결됨", connected, snap().atem.product_name ?? "");

  // ── 있어야 하는 탈리 1,2,3 (3번은 없음) ──
  await go("tallies");
  for (const n of [1, 2, 3]) {
    if (!app.ui?.device.ui.expected.includes(n)) {
      el<HTMLButtonElement>(`[data-expect="${n}"]`)?.click();
      await sleep(400);
    }
  }
  await waitFor("있어야 하는 탈리 저장", () => (app.ui?.device.ui.expected ?? []).join(",") === "1,2,3");
  await waitFor("신호 세기 읽기", () => snap().server.devices.some((d) => d.signal_dbm !== null), 20000);
  await check("CAM 3 미접속 큰 경고", text().includes("CAM 3 미접속"));
  await check("2번 탈리 신호 약함 표시", text().includes("신호 약함"));
  await shot("02-tallies-cam3-missing", "탈리 목록: CAM 3 미접속 큰 경고, 2번 탈리 '신호 약함'(−79 dBm), 있어야 하는 탈리 1·2·3");

  // ── 메인: 카드 PGM/PVW 변화 ──
  await go("main");
  const pgmBefore = snap().tally.findIndex((f) => (f & 1) !== 0) + 1;
  await shot("03-main-cards-before", `메인: 카드 PGM/PVW (그때 PGM 슬롯 ${pgmBefore || "없음"}), 경고 띠 1개 + 외 n건`);
  const changed = await waitFor("PGM 변화", () => snap().tally.findIndex((f) => (f & 1) !== 0) + 1 !== pgmBefore, 15000);
  const pgmAfter = snap().tally.findIndex((f) => (f & 1) !== 0) + 1;
  await check("가짜 ATEM 컷 → 카드 PGM 바뀜", changed, `${pgmBefore} → ${pgmAfter}`);
  await shot("04-main-cards-after", `메인: 컷 뒤 PGM 슬롯 ${pgmAfter}`);

  // ── 이름·번호 매핑 ──
  await go("mapping");
  setInput(el<HTMLInputElement>('[data-alias="1"]'), "중앙");
  await sleep(500);
  await check("CAM 1 별칭 저장", app.ui?.device.ui.aliases["1"] === "중앙");
  // 탈리 하나가 지금 송출 중인 입력을 따라가게 바꾼다 → 그 카드가 송출(빨강)이 돼야 한다.
  // 송출 입력이 마침 2면 2←2는 바뀐 것이 없으므로 3번 탈리로 한다.
  const programInput = snap().atem.tlin.findIndex((f) => (f & 1) !== 0) + 1;
  const slot = programInput === 2 ? 3 : 2;
  setInput(el<HTMLSelectElement>(`[data-map="${slot}"]`), String(programInput));
  await waitFor("매핑 반영", () => snap().mapping.table[slot - 1] === programInput);
  await check("매핑 변경이 엔진에 반영", snap().mapping.table[slot - 1] === programInput, `${slot}번 탈리 ← 입력 ${programInput}`);
  await check(`${slot}번 탈리 불이 송출로 바뀜`, ((snap().tally[slot - 1] ?? 0) & 1) === 1);
  await shot("06-mapping-changed", `이름·번호 매핑: CAM 1 이름 '중앙', CAM ${slot} ← 입력 ${programInput}(기본값과 다름)`);
  await go("main");
  await shot("07-main-mapping-reflected", `메인: 매핑 변경 반영(CAM ${slot} 카드가 그 입력을 따라감, CAM 1은 '중앙'으로 표시)`);
  await go("mapping");
  await click("번호를 1:1로 되돌리기");
  await shot("08-mapping-reset-confirm", "매핑 1:1 되돌리기 확인창");
  await confirmDialog("번호를 1:1로 되돌리기");
  await waitFor("매핑 1:1", () => snap().mapping.identity);
  await check("매핑 1:1로 되돌림", snap().mapping.identity);

  // ── 네트워크 ──
  await go("network");
  const relay = el("[data-relay]")?.innerText ?? "";
  await check("ATEM switcher IP 값 표시", /^\d+\.\d+\.\d+\.\d+$/.test(relay), relay);
  await click("주소 복사");
  await check("복사 알림", (app.toast ?? "").includes("복사했습니다"), app.toast ?? "");
  await shot("09-network", "네트워크: 탈리에 넣을 값(크게) + 복사 알림, PC 주소 목록, 접속 상태, 받을 네트워크, 권한 안내");
  await click("고정 IP 안내 보기");
  await shot("10-network-static-ip-guide", "고정 IP 안내 창(맥 단계, 왜 필요한지)");
  await click("닫기");

  // 9910 바인드 실패: 이 PC에 없는 주소에 바인드하게 해서 실패 상태를 만든다(TEST-NET 주소, 밖으로 나가는 것 없음).
  await api.setBind("192.0.2.1", (await api.snapshot()).server.requested_bind_ip ?? (await api.snapshot()).server.bind_ip);
  const failed = await waitFor("바인드 실패", () => snap().server.socket.state === "bind_failed");
  await check("바인드 실패 안내", failed && text().includes("탈리 접속을 받을 수 없습니다"));
  await shot("11-network-bind-failed", "탈리 포트를 열 수 없을 때 원인과 조치(이 PC에 없는 주소로 바인드)");
  await go("main");
  await check("경고 여러 개면 1개만 보이고 접힘", text().includes("외 ") && text().includes("건 보기"));
  await shot("12-main-bind-failed-warning", "메인: 가장 급한 경고(탈리가 접속할 수 없음) 1개 + '외 n건 보기'");
  if (await click("외 ")) {
    await shot("05-main-warnings-open", "메인: 경고 띠를 펼친 상태(급한 순서)");
    await click("접기");
  }
  await api.setBind("0.0.0.0", (await api.snapshot()).server.requested_bind_ip ?? (await api.snapshot()).server.bind_ip);
  await waitFor("바인드 복구", () => snap().server.socket.state === "listening");
  await waitFor("탈리 재접속", () => snap().server.devices.filter((d) => d.active_sessions > 0 && d.tally_no).length >= 2, 20000);

  // ── 설정: 어둡게 ──
  await go("settings");
  await click("어둡게");
  await waitFor("어두운 화면", () => document.documentElement.dataset.theme === "dark");
  await shot("13-settings-dark", "설정(어두운 화면): 화면 밝기, 송출 기준, 신호 세기 주기, 자동 시작, 로그·버전");
  await go("main");
  await shot("14-main-dark", "메인(어두운 화면)");
  await go("settings");
  await click("밝게");

  // ── 장소 프로필 ──
  const pc = relay;
  const home = pc.split(".").slice(0, 3).join(".");
  await go("move");
  await click("장소 추가");
  setInput(el<HTMLInputElement>("#s-name"), "비전홀");
  setInput(el<HTMLInputElement>("#s-ssid"), "VisionHall-AP");
  setInput(el<HTMLInputElement>("#s-pw"), "vision-pass-1234");
  setInput(el<HTMLInputElement>("#s-first"), `${home}.51`);
  setInput(el<HTMLInputElement>("#s-count"), "8");
  setInput(el<HTMLInputElement>("#s-relay"), pc);
  setInput(el<HTMLInputElement>("#s-gw"), `${home}.1`);
  await sleep(200);
  await shot("15-site-editor", "장소 추가 창: 주소 방식, DHCP 범위 밖 안내, 비밀번호 저장 위치");
  await click("저장");
  await waitFor("비전홀 저장", () => app.sites.some((s) => s.name === "비전홀"));
  await api.saveSite({
    id: null,
    name: "이동식 렉케이스",
    wifi_ssid: "RackCase-AP",
    open_network: false,
    password: { action: "set", value: "rack-pass-5678" },
    relay_ip: "192.168.50.10",
    addressing: { mode: "sequential", subnet_mask: "255.255.255.0", gateway: "192.168.50.1", first_ip: "192.168.50.51" },
    tally_count: 8,
  });
  await app.refreshSites();
  await check("장소 프로필 2개", app.sites.length === 2);

  // 주소 감시 경고(가짜로 .53을 다른 기기가 쓰게 해 둠)
  await waitFor("주소 감시 경고", () => snap().address_watch.conflicts.length > 0, 20000);
  await check("주소 감시: 다른 기기 사용 경고", text().includes("다른 기기가 쓰고 있어요") || snap().address_watch.conflicts.length > 0);
  await shot("16-move-home", "탈리 장소 이동: 할 일 3가지, 장소 프로필(이 PC가 있는 장소, 점검 상태), 주소 감시 경고");

  // 이 장소에서 주소 점검
  await click("이 장소에서 주소 점검");
  await waitFor("점검 결과", () => text().includes("사용 중인 주소가") || text().includes("겹치는 주소가 없습니다"), 30000);
  await check("주소 점검: .53 사용 중", text().includes("다른 기기가 사용 중"));
  await shot("17-site-check", "이 장소에서 주소 점검: 접속한 탈리 자리, 비어 있음, 다른 기기가 사용 중(.53)");
  await click("목록으로");

  // ── rev4 R3: 자리 번호와 다른 번호의 탈리가 그 주소를 쓰면 충돌 ──
  const joined = snap().server.devices.filter((d) => d.active_sessions > 0 && d.tally_no);
  const t1 = joined.find((d) => d.tally_no === 1);
  const t2 = joined.find((d) => d.tally_no === 2);
  if (t1 && t2) {
    // 1번 자리에 2번 탈리의 주소, 2번 자리에 1번 탈리의 주소를 적은 장소(같은 와이파이 이름, 다른 비밀번호).
    const swapped = await api.saveSite({
      id: null,
      name: "번호 확인",
      wifi_ssid: "VisionHall-AP",
      open_network: false,
      password: { action: "set", value: "other-pass-0000" },
      relay_ip: pc,
      addressing: {
        mode: "table",
        subnet_mask: "255.255.255.0",
        gateway: `${home}.1`,
        entries: [
          { tally_no: 1, ip: t2.ip },
          { tally_no: 2, ip: t1.ip },
          { tally_no: 3, ip: `${home}.53` },
        ],
      },
      tally_count: 3,
    });
    await app.refreshSites();
    app.checkSiteId = swapped.id;
    app.moveView = "check";
    await waitFor("번호 확인 점검 결과", () => text().includes("사용 중인 주소가"), 30000);
    await check("R3 다른 번호 탈리 = 충돌", text().includes("다른 번호의 탈리가 사용 중"));
    await check("R3 사용 중 3개(탈리 2 + 기기 1)", text().includes("사용 중인 주소가 3개"));
    await shot("17b-site-check-other-number-rev4", "rev4 R3: 1번 자리 주소를 2번 탈리가, 2번 자리 주소를 1번 탈리가 쓰면 '다른 번호의 탈리가 사용 중'(충돌)");
    app.moveView = "home";
    await sleep(300);
  } else {
    await check("R3 확인용 탈리 1·2 접속", false);
  }

  // ── rev4 R7: 점검 뒤 와이파이 이름을 바꾸면 예전 점검을 쓰지 않는다 ──
  const vision = app.sites.find((s) => s.name === "비전홀")!;
  await check("R7 점검 직후 비전홀 '사용 중인 주소 1개'", !!vision.address_check && vision.address_check.in_use.length === 1);
  const visionInput = (ssid: string) => ({
    id: vision.id,
    name: "비전홀",
    wifi_ssid: ssid,
    open_network: false,
    password: { action: "keep" as const },
    relay_ip: pc,
    addressing: { mode: "sequential" as const, subnet_mask: "255.255.255.0", gateway: `${home}.1`, first_ip: `${home}.51` },
    tally_count: 8,
  });
  await api.saveSite(visionInput("VisionHall-5G"));
  await app.refreshSites();
  await sleep(300);
  const renamed = app.sites.find((s) => s.id === vision.id)!;
  await check("R7 와이파이 이름 바꾸면 점검 결과 무효", renamed.address_check === null);
  await check("R7 화면: 비전홀 '주소 점검 안 함'", (el('[data-site="비전홀"]')?.innerText ?? "").includes("주소 점검 안 함"));
  await shotOf(
    "16b-move-home-after-ssid-change-rev4",
    "rev4 R7: 장소 프로필 표 — 비전홀의 와이파이 이름을 VisionHall-5G로 바꾼 뒤 예전 점검 결과(사용 중인 주소 1개)를 버리고 '주소 점검 안 함'",
    el('[data-site="비전홀"]')?.closest<HTMLElement>(".panel") ?? null,
  );
  await api.saveSite(visionInput("VisionHall-AP"));
  await app.refreshSites();

  // ── 이동 마법사 ──
  await click("장소 이동 시작");
  setInput(el<HTMLSelectElement>('select[aria-label="옮길 장소"]'), app.sites.find((s) => s.name === "이동식 렉케이스")!.id);
  await sleep(200);
  await shot("18-wizard-1-targets", "마법사 1단계: 옮길 장소와 대상 탈리(접속한 탈리 중 선택)");
  await click("현재 설정 읽기");
  await waitFor("미리보기", () => !!app.job && app.job.entries.length > 0, 30000);
  await sleep(300);
  await check("미리보기 만들어짐", (app.job?.entries.length ?? 0) >= 2);
  await check("도착 장소 점검 미실시 경고", text().includes("주소 점검: 한 적 없음"));
  await shot("19-wizard-2-preview", "마법사 2단계: 변경 전/후 표, 보내기 전 검사(경고: 도착 장소 주소 점검 안 함)");
  await click("1대 시험 이동");
  await shot("20-wizard-trial-confirm", "1대 시험 이동 확인창");
  await confirmDialog("1대 시험 이동");
  await waitFor("시험 수락", () => text().includes("수락됨"), 30000);
  await check("시험 1대 수락", text().includes("'수락'은 '도착'이 아닙니다"));
  await shot("21-wizard-3-trial-accepted", "마법사 3단계: 시험 1대 수락 + '수락은 도착이 아님'");
  await click("도착 확인하기");
  await click("아직 안 보입니다");
  await shot("22-wizard-4-arrival", "마법사 4단계: '반대쪽 맥미니 화면에서 CAM n 도착을 확인했나요?' + 안 보일 때 안내");
  await click("확인했습니다");
  await waitFor("5단계", () => !!app.job?.trial_confirmed);
  await shot("23-wizard-5-rest", "마법사 5단계: 나머지 탈리 목록과 '나머지 N대 이동'");
  await click("나머지 ");
  await confirmDialog("나머지 ");
  await waitFor("결과", () => text().includes("검사에서 막힘") && text().includes("수락 "), 40000);
  await check("일괄 이동 결과", text().includes("수락 2대"));
  await shot("24-wizard-6-results", "마법사 6단계: 탈리별 결과(수락/실패/검사에서 막힘)와 백업 안내");
  await click("작업 닫기");
  await waitFor("작업 닫힘", () => !app.job);

  // ── 되돌리기 ──
  await click("백업 목록 보기");
  await waitFor("백업 목록", () => text().includes("이 이동 되돌리기"));
  await shot("25-revert-list", "이전 이동 되돌리기: 백업 목록");
  // rev4 R1: 원래 와이파이(VisionHall-AP) 이름의 프로필이 둘이고 비밀번호가 다르면 시작하지 않는다.
  await click("이 이동 되돌리기");
  await waitFor("모호한 비밀번호 안내", () => (app.toast ?? "").includes("정할 수 없습니다"), 10000);
  const ambiguous = app.toast ?? "";
  await check("R1 비밀번호 모호하면 되돌리기 시작 안 함", ambiguous.includes("비전홀") && ambiguous.includes("번호 확인") && !app.job, ambiguous);
  await shot("25b-revert-ambiguous-password-rev4", "rev4 R1: 같은 와이파이 이름의 프로필(비전홀·번호 확인)이 비밀번호가 달라 되돌리기를 시작하지 않음(아무것도 보내지 않음)");
  const checkSite = app.sites.find((s) => s.name === "번호 확인");
  if (checkSite) await api.deleteSite(checkSite.id);
  await app.refreshSites();
  await sleep(2600);
  await click("이 이동 되돌리기");
  await waitFor("되돌리기 미리보기", () => app.job?.kind === "revert" && app.job.entries.length > 0, 30000);
  await sleep(300);
  await shot("26-revert-preview", "되돌리기 미리보기: 렉케이스 → 비전홀 설정");
  await click("1대 시험 이동");
  await confirmDialog("1대 시험 이동");
  await waitFor("되돌리기 시험 수락", () => text().includes("도착 확인하기"), 30000);
  await click("도착 확인하기");
  await click("확인했습니다");
  await waitFor("되돌리기 5단계", () => !!app.job?.trial_confirmed);
  await click("나머지 ");
  await confirmDialog("나머지 ");
  await waitFor("되돌리기 결과", () => text().includes("수락 2대"), 40000);
  await check("되돌리기 완료", text().includes("수락 2대"));
  await shot("27-revert-results", "되돌리기 결과: 2대 수락");
  await click("작업 닫기");
  await waitFor("작업 닫힘", () => !app.job);

  // ── rev4 R6: DHCP로 옮긴 탈리 되돌리기 — 접속 목록에서 지금 주소를 찾아 제안, 사용자가 확인 ──
  const dhcp = await api.saveSite({
    id: null,
    name: "임시 DHCP 장소",
    wifi_ssid: "RackCase-AP",
    open_network: false,
    password: { action: "set", value: "rack-pass-5678" },
    relay_ip: "192.168.50.10",
    addressing: { mode: "dhcp" },
    tally_count: 2,
  });
  await app.refreshSites();
  const movers = snap().server.devices.filter((d) => d.active_sessions > 0 && d.tally_no).map((d) => d.ip);
  let dhcpJob = await api.startMove(dhcp.id, movers);
  dhcpJob = await api.sendTrial(0);
  dhcpJob = await api.confirmTrial();
  dhcpJob = await api.sendRest(Date.now());
  await check("R6 준비: DHCP 장소로 2대 이동 수락", dhcpJob.states.filter((s) => s.state === "accepted").length === 2, JSON.stringify(dhcpJob.states.map((s) => s.state)));
  await api.closeJob();
  app.setJob(null);
  await waitFor("탈리 재접속", () => snap().server.devices.filter((d) => d.active_sessions > 0 && d.tally_no).length >= 2, 20000);
  app.moveView = "home";
  await sleep(200);
  app.moveView = "revert";
  await waitFor("백업 목록", () => text().includes("이 이동 되돌리기"));
  const newest = (await api.backups()).sort((a, b) => b.created_unix_ms - a.created_unix_ms)[0]!;
  el<HTMLButtonElement>(`[data-backup="${newest.id}"] button`)?.click();
  await waitFor("지금 주소 확인", () => text().includes("지금 주소 확인"), 10000);
  const suggested = [...document.querySelectorAll<HTMLInputElement>("[data-revert-target] input")].map((input) => input.value);
  await check("R6 지금 주소 제안(접속 목록의 같은 번호)", suggested.length === 2 && suggested.every((v) => movers.includes(v)), suggested.join(", "));
  await shot("25c-revert-dhcp-address-confirm-rev4", "rev4 R6: DHCP로 옮긴 탈리 — 접속한 같은 번호 탈리의 주소를 제안, 원래 와이파이·비밀번호 출처 표시");
  await click("이 주소로 되돌리기 미리보기");
  await waitFor("DHCP 되돌리기 미리보기", () => app.job?.kind === "revert" && app.job.entries.length === 2, 30000);
  await sleep(300);
  await check("R6 확인한 주소로 되돌리기 미리보기", (app.job?.entries ?? []).filter((e) => e.violations.every((v) => !v.error)).length === 2);
  await shot("26b-revert-dhcp-preview-rev4", "rev4 R6: 확인한 지금 주소로 만든 되돌리기 미리보기(DHCP → 원래 고정 IP)");
  await click("1대 시험 이동");
  await confirmDialog("1대 시험 이동");
  await waitFor("DHCP 되돌리기 시험 수락", () => text().includes("도착 확인하기"), 30000);
  await click("도착 확인하기");
  await click("확인했습니다");
  await waitFor("DHCP 되돌리기 5단계", () => !!app.job?.trial_confirmed);
  await click("나머지 ");
  await confirmDialog("나머지 ");
  await waitFor("DHCP 되돌리기 결과", () => text().includes("수락 2대"), 40000);
  await check("R6 DHCP 되돌리기 2대 수락", text().includes("수락 2대"));
  await click("작업 닫기");
  await waitFor("작업 닫힘", () => !app.job);
  await api.deleteSite(dhcp.id);
  await app.refreshSites();
  app.moveView = "home";
  await sleep(300);

  // ── 복구 모드(새 주소를 다른 기기가 쓰는 경우) ──
  setInput(el<HTMLSelectElement>('select[aria-label="복구할 장소"]'), app.sites.find((s) => s.name === "이동식 렉케이스")!.id);
  await sleep(200);
  await click("복구 모드 열기");
  await waitFor("복구 모드", () => app.job?.kind === "recovery");
  // rev4 R5: 번호 입력칸(type=number)에 번호를 넣고 읽어도 예외 없이 읽는다.
  setInput(el<HTMLInputElement>('input[aria-label="이 탈리의 번호(알면)"]'), "1");
  await sleep(200);
  await click("탈리 설정 읽기");
  await waitFor("복구 미리보기", () => (app.job?.entries.length ?? 0) > 0, 20000);
  await sleep(300);
  await check("R5 번호 입력 후 읽기 성공", (app.job?.entries.length ?? 0) > 0 && !(app.toast ?? "").includes("trim"), app.toast ?? "");
  await check("복구: 보내기 직전 주소 확인에서 막힘", text().includes("이 탈리가 아닌 기기"));
  await shot("28-recovery-blocked", "복구 모드: 번호 1 입력 후 읽기(rev4 R5) → 읽은 탈리의 새 주소에서 다른 기기가 응답 → 오류, 보내기 버튼 비활성");
  await click("복구 모드 닫기");
  await waitFor("작업 닫힘", () => !app.job);

  // ── 한 번에 한 작업 ──
  await api.startRecovery(app.sites[0]!.id).then((job) => app.setJob(job));
  const second = await api.startMove(app.sites[0]!.id, [snap().server.devices[0]!.ip]).then(
    () => "열림",
    (error: unknown) => String(error),
  );
  await check("두 번째 작업은 막힘", second.includes("이미 열려 있는 작업"), second);
  await go("move");
  app.moveView = "home";
  await sleep(300);
  await shot("29-move-one-job-only", "작업이 열려 있으면 새 작업 버튼이 막히고 '이어서 하기'만 보임");

  // ── rev5 R2: 작업이 열려 있는 동안 장소 프로필 편집 차단 ──
  const lockedSite = app.sites[0]!;
  const blocked = await api
    .saveSite({
      id: lockedSite.id,
      name: lockedSite.name,
      wifi_ssid: "Changed-While-Open",
      open_network: lockedSite.open_network,
      password: { action: "keep" },
      relay_ip: lockedSite.relay_ip,
      addressing: { mode: "dhcp" },
      tally_count: lockedSite.tally_count,
    })
    .then(
      () => "저장됨",
      (error: unknown) => String(error),
    );
  await check("R2 작업 중 프로필 저장 거부", blocked.includes("바꿀 수 없습니다"), blocked);
  const deleteBlocked = await api.deleteSite(lockedSite.id).then(
    () => "삭제됨",
    (error: unknown) => String(error),
  );
  await check("R2 작업 중 프로필 삭제 거부", deleteBlocked.includes("바꿀 수 없습니다"), deleteBlocked);
  await app.refreshSites();
  await check("R2 프로필 그대로", app.sites.find((s) => s.id === lockedSite.id)?.wifi_ssid === lockedSite.wifi_ssid);
  const editButtons = [...document.querySelectorAll<HTMLButtonElement>("[data-site] button")].filter((b) =>
    ["편집", "삭제", "이 장소에서 주소 점검"].includes(b.innerText.trim()),
  );
  await check(
    "R2 편집·삭제·점검 버튼 비활성 + 이유 문구",
    editButtons.length > 0 && editButtons.every((b) => b.disabled) && !!el("[data-edit-locked]") && (button("장소 추가")?.disabled ?? false),
  );
  await check("R2 작업에 프로필 개정 번호 기록", typeof app.job?.site_revision === "number", String(app.job?.site_revision));
  await shotOf(
    "29b-move-edit-locked-rev5",
    "rev5 R2: 작업(복구 모드)이 열려 있는 동안 장소 프로필 추가·편집·삭제·가져오기·주소 점검 비활성 + 이유 문구",
    el("[data-edit-locked]")?.parentElement ?? null,
  );
  await shotOf(
    "29c-move-edit-locked-table-rev5",
    "rev5 R2: 같은 상태의 장소 프로필 표 — 주소 점검·편집·삭제 버튼 비활성(내보내기만 가능)",
    el("[data-site]")?.closest<HTMLElement>(".panel") ?? null,
  );
  await api.closeJob();
  app.setJob(null);

  await go("settings");
  await shot("30-settings-light", "설정(밝은 화면)");
}
