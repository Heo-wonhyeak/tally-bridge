// 화면에서 쓰는 판정 규칙. 기준값은 모두 이 파일의 상수에 있다(바꿀 때 여기만 고친다).
import type { LocalAddr, PreviousSource, Snapshot, SourceRef, TallyDevice, UiView } from "./types";

/** 이보다 약한 와이파이 세기(dBm)는 "신호 약함"이다. */
export const WEAK_SIGNAL_DBM = -75;
/** 마지막 수신이 이보다 오래되면 "불안정"이다(정상이면 1초마다 받는다). */
export const UNSTABLE_SILENCE_MS = 2500;
/** 최근 1분 동안 다시 보낸 횟수가 이 이상이면 "불안정"이다. */
export const UNSTABLE_RESENDS_PER_MIN = 10;
/** 최근 5분 동안 한 번이라도 끊겼으면 "불안정"이다. */
export const UNSTABLE_DISCONNECT_WINDOW_MS = 5 * 60 * 1000;

export type SignalKind = "good" | "weak" | "unstable" | "unknown";

export interface SignalView {
  kind: SignalKind;
  /** 상태 점 색(css 클래스). */
  tone: "ok" | "warn" | "idle";
  /** 짧은 말. */
  text: string;
  /** 왜 그렇게 봤는지(긴 말). */
  why: string;
}

/** 와이파이 세기와 연결 안정성을 따로 보고 하나의 표시로 합친다. 둘 다 문제면 "불안정"을 앞세운다. */
export function signalOf(
  device: TallyDevice,
  snapshot: Snapshot,
  history: Map<string, { at: number; resends: number; disconnects: number }[]>,
): SignalView {
  const reasons: string[] = [];
  const silence = device.last_recv_age_ms ?? 0;
  if (silence > UNSTABLE_SILENCE_MS) reasons.push(`${Math.round(silence / 1000)}초째 응답이 없습니다`);
  const list = history.get(device.ip) ?? [];
  const now = Date.now();
  const minuteAgo = list.find((row) => now - row.at <= 60_000);
  const latest = list[list.length - 1];
  if (minuteAgo && latest && latest.resends - minuteAgo.resends >= UNSTABLE_RESENDS_PER_MIN) {
    reasons.push(`최근 1분 동안 ${latest.resends - minuteAgo.resends}번 다시 보냈습니다`);
  }
  const oldest = list.find((row) => now - row.at <= UNSTABLE_DISCONNECT_WINDOW_MS);
  if (oldest && latest && latest.disconnects > oldest.disconnects) {
    reasons.push("최근 5분 안에 끊긴 적이 있습니다");
  }
  if (reasons.length > 0) {
    return { kind: "unstable", tone: "warn", text: "불안정", why: reasons.join(", ") };
  }
  if (device.signal_dbm === null) {
    const why =
      snapshot.signal_poll_secs === 0
        ? "신호 세기 확인을 꺼 두었습니다(설정)"
        : "탈리에서 신호 세기를 아직 읽지 못했습니다";
    return { kind: "unknown", tone: "idle", text: "세기 모름", why };
  }
  // 읽기가 계속 실패했거나 송출 중이라 건너뛴 동안 남은 옛 값을 지금 값처럼 보여 주지 않는다.
  const staleAfterMs = Math.max(3 * snapshot.signal_poll_secs, 180) * 1000;
  if (device.signal_age_ms !== null && device.signal_age_ms > staleAfterMs) {
    const minutes = Math.round(device.signal_age_ms / 60_000);
    return {
      kind: "unknown",
      tone: "idle",
      text: "세기 모름",
      why: `마지막으로 읽은 세기(${device.signal_dbm} dBm)는 ${minutes}분 전 값입니다. 송출 중이라 건너뛰었거나 읽지 못했습니다`,
    };
  }
  if (device.signal_dbm < WEAK_SIGNAL_DBM) {
    return {
      kind: "weak",
      tone: "warn",
      text: "신호 약함",
      why: `와이파이 세기가 ${device.signal_dbm} dBm으로 약합니다(${WEAK_SIGNAL_DBM} dBm보다 약함). 탈리를 공유기 가까이로 옮기세요`,
    };
  }
  return { kind: "good", tone: "ok", text: "신호 좋음", why: `와이파이 세기 ${device.signal_dbm} dBm` };
}

/** 지금 접속한(세션이 살아 있는) 탈리. */
export function activeDevices(snapshot: Snapshot): TallyDevice[] {
  return snapshot.server.devices.filter((device) => device.active_sessions > 0);
}

/** 이 번호로 접속한 탈리들. */
export function devicesFor(snapshot: Snapshot, number: number): TallyDevice[] {
  return activeDevices(snapshot).filter((device) => device.tally_no === number);
}

/** 두 대 이상 접속한 번호. */
export function duplicateNumbers(snapshot: Snapshot): number[] {
  const counts = new Map<number, number>();
  for (const device of activeDevices(snapshot)) {
    if (device.tally_no !== null) counts.set(device.tally_no, (counts.get(device.tally_no) ?? 0) + 1);
  }
  return [...counts.entries()].filter(([, count]) => count > 1).map(([number]) => number).sort((a, b) => a - b);
}

export function expectedOf(ui: UiView | null): number[] {
  return ui?.device.ui.expected ?? [];
}

/** 받는 PC들이 알려 준 탈리 번호(이 PC가 보내는 쪽일 때). */
export function remoteNumbers(snapshot: Snapshot): Set<number> {
  // 최근(3초 안) 보고만 합친다. 보고가 만료된 PC의 번호는 지금 접속이라 단정하지 않는다.
  return new Set(snapshot.link.receivers.filter((r) => r.reported).flatMap((receiver) => receiver.tally_numbers));
}

/** 받는 중인데 보내는 PC의 입력 수·매핑이 아직 오지 않았다(확인 중·끊김). 이때 화면은 입력 수와 매핑을
 * 기본값(입력 8개, 1:1)으로 지어내지 않고 '확인 중'으로 보인다. */
export function sourceDataPending(snapshot: Snapshot): boolean {
  const source = snapshot.link.source;
  return !!source && (source.input_count === null || source.table.length === 0);
}

/** 번호 하나의 탈리 접속 상태. 번호를 아직 읽지 못한 탈리(또는 아직 보고하지 않은 받는 PC)가 있으면
 * 그 번호가 없다고 단정하지 않고 "unknown"으로 둔다(모름과 없음을 구분).
 * - here: 이 PC에 그 번호로 접속(받는 중·단독)
 * - remote: 두 대 연결로 보내는 중이고 받는 PC가 그 번호를 알려 옴
 * - unknown: 아직 판단할 수 없음
 * - none: 없음 */
export function numberPresence(snapshot: Snapshot, number: number): "here" | "remote" | "unknown" | "none" {
  // 이 PC가 방금 밝기·번호를 저장해 재시작 중인 탈리의 번호는 다시 붙을 때까지 '없음'으로 단정하지 않는다.
  if (!remoteMode(snapshot) && devicesFor(snapshot, number).length === 0 && restartingNumbers(snapshot).includes(number))
    return "unknown";
  if (remoteMode(snapshot)) {
    // 두 대 연결로 보내는 중: 받는 PC들이 알려 준 것만 번호별로 합친다(이 PC에 잘못 붙은 탈리는 접속으로 치지
    // 않는다). 살아 있는 PC가 확인한 번호는 확인됨, 그 밖의 번호는 아직 보고하지 않은 PC·번호를 못 읽은 탈리·
    // 끊긴 받는 PC(그 PC의 지금 보고가 없음)가 하나라도 있으면 미확인, 없으면 없음.
    if (remoteNumbers(snapshot).has(number)) return "remote";
    const receivers = snapshot.link.receivers;
    // 받는 PC가 하나도 없으면(보내기만 켬) 원격 보고가 없으니 모른다. 보고가 오래됐거나(최근 3초 없음) 번호를 못 읽은
    // 탈리·끊긴 받는 PC가 있어도 모른다.
    const unsure =
      receivers.length === 0 ||
      receivers.some((r) => !r.reported || r.tally_unknown > 0) ||
      snapshot.link.departed.length > 0;
    return unsure ? "unknown" : "none";
  }
  if (devicesFor(snapshot, number).length > 0) return "here";
  return activeDevices(snapshot).some((device) => device.tally_no === null) ? "unknown" : "none";
}

/** 있어야 하는데 접속하지 않은 번호(번호를 아직 모르는 경우는 빼고, [`pendingNumbers`]로 따로). 두 대 연결로
 * 보내는 중이면 받는 PC들이 알려 준 탈리 번호만으로 판단한다. */
export function missingNumbers(snapshot: Snapshot, ui: UiView | null): number[] {
  return expectedOf(ui).filter((number) => numberPresence(snapshot, number) === "none");
}

/** 두 대 연결로 보내는 쪽으로 탈리 접속을 판단하는지(받는 PC가 붙어 있거나 방금 끊김). 이때 탈리 접속은 받는
 * PC의 보고로만 판단하고, 이 PC에 붙은 탈리는 따로 표시한다. 단독 운용·받는 쪽에서는 거짓. */
export function remoteMode(snapshot: Snapshot): boolean {
  return linkRole(snapshot) === "sender";
}

/** 이 PC의 두 대 연결 역할(모든 화면이 이것 하나로 판단한다). 받는 중이면 receiver, '이 PC에서 보내기'를 켰거나
 * 받는 PC가 붙어 있으면 sender, 아니면 none(단독 운용). 보내기를 끄면 끊김 기록이 남아 있어도 바로 단독 운용이다. */
export function linkRole(snapshot: Snapshot): "sender" | "receiver" | "none" {
  if (snapshot.link.source) return "receiver";
  return snapshot.link.send_enabled || snapshot.link.receivers.length > 0 ? "sender" : "none";
}

/** 카드 한 장의 탈리 칸. 받는 PC 보고로 판단하는 경우(보내는 쪽)와, 이 PC 탈리가 없거나 번호를 모르는
 * 경우를 여기서 정한다. `null`이면 이 PC에 그 번호의 탈리가 붙어 있는 단독 운용이다(화면이 신호 세기로 보인다).
 * `local`은 원격 판단과 따로 보일 이 PC의 장치 정보다. */
export function tallyCardStatus(
  snapshot: Snapshot,
  ui: UiView | null,
  number: number,
): { tone: string; text: string; why: string; local: string | null } | null {
  const devices = devicesFor(snapshot, number);
  const presence = numberPresence(snapshot, number);
  const expected = expectedOf(ui).includes(number);
  if (remoteMode(snapshot)) {
    const local = devices.length > 0 ? `이 PC에도 접속 ${devices.length}대 · 받는 PC로 옮기세요` : null;
    if (presence === "remote")
      return { tone: "ok", text: "받는 PC에 접속", why: "두 대 연결: 받는 PC가 이 번호의 탈리가 접속했다고 알려 왔습니다", local };
    if (presence === "unknown")
      return {
        tone: "idle",
        text: "받는 PC 확인 중",
        why: snapshot.link.receivers.length === 0
          ? "받는 PC와 연결이 끊겨 그 PC의 탈리 접속을 지금은 알 수 없습니다"
          : "받는 PC가 아직 알려 오지 않았거나, 번호를 읽지 못한 탈리가 있거나, 끊긴 받는 PC가 있습니다",
        local,
      };
    return expected
      ? { tone: "bad", text: "받는 PC에 미접속", why: "받는 PC가 이 번호의 탈리가 접속했다고 알리지 않았습니다", local }
      : { tone: local ? "warn" : "idle", text: "탈리 없음", why: "", local };
  }
  if (devices.length > 0) return null;
  if (restartingNumbers(snapshot).includes(number))
    return { tone: "idle", text: "재시작 중(설정 저장)", why: "방금 밝기·번호를 저장해 탈리가 재시작하는 중입니다. 10~20초 뒤 다시 접속합니다", local: null };
  if (presence === "unknown")
    return { tone: "idle", text: "번호 확인 중", why: "접속한 탈리 중 번호를 아직 읽지 못한 탈리가 있어 이 번호의 접속 여부를 아직 알 수 없습니다", local: null };
  return expected
    ? { tone: "bad", text: "탈리 미접속", why: "있어야 하는 탈리가 접속하지 않았습니다", local: null }
    : { tone: "idle", text: "탈리 없음", why: "", local: null };
}

/** 방금 밝기·번호를 저장해 재시작 중인 탈리의 번호(바꾸기 전·뒤 모두). 화면이 스냅샷에 덧붙인 값이다. */
export function restartingNumbers(snapshot: Snapshot): number[] {
  return snapshot.restarting?.numbers ?? [];
}

/** 방금 밝기·번호를 저장해 재시작 중인 탈리의 주소. */
export function restartingIps(snapshot: Snapshot): string[] {
  return snapshot.restarting?.ips ?? [];
}

/** 있어야 하는 번호의 접속 요약. 화면(탈리 목록 배너·경고)은 이것 하나로 '모두 접속'을 판단한다:
 * 모든 번호가 확인됐을 때만 `allConfirmed`. */
export function expectedSummary(
  snapshot: Snapshot,
  ui: UiView | null,
): { confirmed: number[]; pending: number[]; missing: number[]; allConfirmed: boolean } {
  const expected = expectedOf(ui);
  const confirmed: number[] = [];
  const pending: number[] = [];
  const missing: number[] = [];
  for (const number of expected) {
    const presence = numberPresence(snapshot, number);
    if (presence === "here" || presence === "remote") confirmed.push(number);
    else if (presence === "unknown") pending.push(number);
    else missing.push(number);
  }
  return { confirmed, pending, missing, allConfirmed: expected.length > 0 && confirmed.length === expected.length };
}

/** 있어야 하는 번호 중 아직 접속 여부를 판단할 수 없는 번호(번호를 읽는 중인 탈리가 있음). */
export function pendingNumbers(snapshot: Snapshot, ui: UiView | null): number[] {
  return expectedOf(ui).filter((number) => numberPresence(snapshot, number) === "unknown");
}

/** 탈리 플래그의 화면 색(실제 탈리처럼 송출이 프리뷰보다 앞선다). */
export function stateClass(flags: number): "pgm" | "pvw" | "idle" {
  return flags & 1 ? "pgm" : flags & 2 ? "pvw" : "idle";
}

/** 탈리 플래그의 글자. 송출과 프리뷰가 함께 켜지면(전환 중 등) 둘 다 적는다. */
export function stateLabel(flags: number): string {
  if (flags & 1 && flags & 2) return "송출 중 (PGM) · 프리뷰 (PVW)";
  if (flags & 1) return "송출 중 (PGM)";
  if (flags & 2) return "프리뷰 (PVW)";
  return "대기";
}

export function aliasOf(ui: UiView | null, number: number): string {
  return (ui?.device.ui.aliases[String(number)] ?? "").trim();
}

/** 큰 글자로 쓸 카메라 이름. */
export function camName(ui: UiView | null, number: number): string {
  return aliasOf(ui, number) || `CAM ${number}`;
}

/** 문장 안에서 쓸 카메라 이름: "CAM 3(지미집)". */
export function camFull(ui: UiView | null, number: number): string {
  const alias = aliasOf(ui, number);
  return alias ? `CAM ${number}(${alias})` : `CAM ${number}`;
}

/** ATEM 입력 수(모르면 null). 다른 TallyBridge에서 받는 중이면 보내는 PC가 알려 준 값. */
export function inputCount(snapshot: Snapshot): number | null {
  return snapshot.link.source ? snapshot.link.source.input_count : snapshot.atem.input_count;
}

/** 탈리 번호 → 따라가는 ATEM 입력(표시용). 받는 중이면 보내는 PC의 매핑(이 PC는 다시 적용하지 않는다). */
export function tableOf(snapshot: Snapshot): number[] {
  return snapshot.link.source ? snapshot.link.source.table : snapshot.mapping.table;
}

/** 지금 장비 이름. 받는 중이면 보내는 PC의 ATEM. */
export function productOf(snapshot: Snapshot): string | null {
  return snapshot.link.source ? snapshot.link.source.product_name : snapshot.atem.product_name;
}

/** 화면 설정을 고르는 장비 키. 받는 중이면 보내는 PC의 장비 키. */
export function deviceKeyOf(snapshot: Snapshot): string | null {
  return snapshot.link.source ? snapshot.link.source.profile_key : snapshot.mapping.profile_key;
}

/** '이전 출처로 다시 연결'로 보일 출처. 이전 출처가 있고 지금 연결이 실패·대기 중(받기: 연결됨이 아님, ATEM: 대상이
 * 있고 연결됨이 아님 — 초기 동기화 중 포함)일 때만. 역할·탭과 무관하게 모든 화면이 이 판단 하나를 쓴다. */
export function recoveryOffer(snapshot: Snapshot): PreviousSource | null {
  const previous = snapshot.link.previous;
  if (!previous) return null;
  const source = snapshot.link.source;
  const failing = source ? source.state !== "connected" : snapshot.atem.target !== null && snapshot.atem.state !== "connected";
  return failing ? previous : null;
}

/** 주소가 Tailscale(100.64.0.0/10)인지. */
export function isTailscale(ip: string): boolean {
  const parts = ip.split(".").map(Number);
  return parts.length === 4 && parts[0] === 100 && parts[1]! >= 64 && parts[1]! <= 127;
}

/** 탈리 접속을 실제로 받을 수 있는 이 PC의 랜 주소들. 탈리 서버가 묶인 주소(모든 네트워크면 전부)이면서
 * Tailscale·자동 할당·루프백이 아닌 주소. '이 PC로 연결'의 후보와 [`tallyLanAddress`]가 함께 쓴다. */
export function tallyReceivableAddrs(snapshot: Snapshot): LocalAddr[] {
  // 탈리 서버(UDP 9910)가 실제로 열려 있어야 그 주소로 오는 탈리를 받는다. 바인딩을 바꾸는 중이면 지금 값은
  // 곧 버려질 옛 값이라 아무 주소도 내놓지 않는다(백엔드 보내기 직전 검사와 같은 기준).
  if (snapshot.server.bind_pending || snapshot.server.socket.state !== "listening") return [];
  const bind = snapshot.server.bind_ip;
  return snapshot.network.addrs.filter(
    (a) =>
      !a.link_local &&
      !isTailscale(a.ip) &&
      !a.ip.startsWith("127.") &&
      (!bind || bind === "0.0.0.0" || bind === a.ip),
  );
}

/** '이 PC로 연결'의 기본 주소: 탈리를 찾은 인터페이스가 받을 수 있는 주소면 그것, 아니면 공통 판정의 랜 주소,
 * 판정이 없으면 빈 값(기본값을 주지 않고 바인딩을 고치라고 안내한다). */
export function relinkSuggestion(snapshot: Snapshot, scannedInterface: string | null): string {
  const receivable = tallyReceivableAddrs(snapshot);
  if (scannedInterface && receivable.some((a) => a.ip === scannedInterface)) return scannedInterface;
  return tallyLanAddress(snapshot).ip ?? "";
}

/** 탈리 설정(ATEM switcher IP)에 넣을 이 PC의 랜 주소. 모든 화면(네트워크·PC 두 대 연결·도움말)이 이 함수
 * 하나로 판단한다. 탈리 접속을 랜에서 받을 수 없는 설정이면 `ip`는 null이고 `problem`에 바꿀 곳을 적는다.
 * Tailscale 주소(100.x)·자동 할당 주소·지금 이 PC에 없는 주소는 돌려주지 않는다. */
export function tallyLanAddress(snapshot: Snapshot): { ip: string | null; problem: string | null } {
  const socket = snapshot.server.socket;
  if (snapshot.server.bind_pending) {
    const requested = snapshot.server.requested_bind_ip;
    const target = !requested || requested === "0.0.0.0" ? "모든 네트워크" : requested;
    return { ip: null, problem: `탈리 접속을 받을 네트워크를 ${target}(으)로 바꾸는 중입니다. 잠시 뒤 다시 보세요.` };
  }
  if (socket.state !== "listening")
    return {
      ip: null,
      problem:
        socket.state === "bind_failed"
          ? `탈리 접속 포트(UDP ${snapshot.server.port})를 열지 못해 지금은 탈리가 이 PC에 붙을 수 없습니다(${socket.message}). '네트워크' 화면의 해결 방법을 따르세요.`
          : `탈리 접속 포트(UDP ${snapshot.server.port})를 여는 중입니다. 잠시 뒤 다시 보세요.`,
    };
  const bind = snapshot.server.bind_ip;
  if (bind && bind !== "0.0.0.0") {
    const addr = snapshot.network.addrs.find((a) => a.ip === bind);
    if (!addr)
      return {
        ip: null,
        problem: `탈리 접속을 받기로 고정한 주소(${bind})가 지금 이 PC에 없습니다. '네트워크' 화면의 '탈리 접속을 받을 네트워크'에서 '모든 네트워크 (권장)' 또는 지금 있는 랜 주소를 고르세요.`,
      };
    if (isTailscale(bind))
      return {
        ip: null,
        problem: `이 PC가 탈리 접속을 Tailscale 주소(${bind})로만 받게 설정돼 있어 랜의 탈리가 붙을 수 없습니다. '네트워크' 화면의 '탈리 접속을 받을 네트워크'에서 '모든 네트워크 (권장)' 또는 랜 주소를 고르세요.`,
      };
    if (addr.link_local)
      return {
        ip: null,
        problem: `이 PC가 탈리 접속을 자동 할당 주소(${bind})로만 받게 설정돼 있습니다. '네트워크' 화면에서 '모든 네트워크 (권장)' 또는 랜 주소를 고르세요.`,
      };
    return { ip: bind, problem: null };
  }
  const lan = snapshot.network.addrs.filter((a) => !a.link_local && !isTailscale(a.ip) && !a.ip.startsWith("127."));
  const physical = lan.find((a) => /^(en|eth|wlan|Ethernet|Wi-?Fi|이더넷)/i.test(a.name)) ?? lan[0];
  if (!physical)
    return { ip: null, problem: "이 PC의 랜 주소를 찾지 못했습니다. 탈리가 붙을 공유기에 랜선이나 와이파이로 연결돼 있는지 확인하세요." };
  return { ip: physical.ip, problem: null };
}

/** 탈리 설정의 "ATEM switcher IP"에 넣을 이 PC의 주소([`tallyLanAddress`]와 같은 판정). 없으면 null. */
export function relayAddress(snapshot: Snapshot): string | null {
  return tallyLanAddress(snapshot).ip;
}

export const atemStateText: Record<string, string> = {
  idle: "연결 안 됨",
  connecting: "연결하는 중",
  syncing: "상태 받는 중",
  connected: "ATEM 연결됨",
  reconnecting: "다시 연결하는 중",
  full: "ATEM 접속 자리가 가득 참",
};

/** 지난 시간을 쉬운 말로. */
export function ago(ms: number | null | undefined): string {
  if (ms === null || ms === undefined) return "—";
  if (ms < 1500) return "방금";
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds}초 전`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes}분 전`;
  return `${Math.round(minutes / 60)}시간 전`;
}

/** 유닉스 ms를 "2026-11-18 14:02"로. */
export function dateText(unixMs: number | null | undefined): string {
  if (!unixMs) return "—";
  const d = new Date(unixMs);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/** 이 PC가 이 주소의 네트워크 안에 있는지(장소 판정용). */
export function isLocalAddress(snapshot: Snapshot, ip: string): boolean {
  return snapshot.network.addrs.some((addr) => addr.ip === ip);
}

/** 지금 탈리에 적용되는 송출 기준. 받는 중이면 보내는 PC의 기준(받는 PC의 믹서는 받은 플래그를 그대로 보내므로
 * 이 PC 설정은 지금 탈리에 쓰이지 않는다), 아직 모르면 '확인 중'. 그 밖에는 이 PC 설정. 사이드바·메인·설정이 함께 쓴다. */
export function currentMode(snapshot: Snapshot): { text: string; remote: boolean; pending: boolean } {
  const source = snapshot.link.source;
  const mode = source ? source.mode : snapshot.mode;
  const text = mode === "me1" ? "M/E 1만" : mode === "tlin" ? "전체 탈리" : "확인 중";
  return { text, remote: !!source, pending: !mode };
}


/** 지금 출처(엔진의 대상 기준과 같은 꼴). 확인창을 열 때 이 값을 함께 보내고, 엔진은 확인 시점에 그대로일 때만 실행한다. */
export function currentSource(snapshot: Snapshot): SourceRef {
  const source = snapshot.link.source;
  if (source) return { kind: "link", ip: source.target.ip, port: source.target.port };
  const target = snapshot.atem.target;
  if (target) return { kind: "atem", ip: target.ip, port: target.port };
  return { kind: "none" };
}
