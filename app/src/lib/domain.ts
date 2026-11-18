// 화면에서 쓰는 판정 규칙. 기준값은 모두 이 파일의 상수에 있다(바꿀 때 여기만 고친다).
import type { Snapshot, TallyDevice, UiView } from "./types";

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

/** 있어야 하는데 접속하지 않은 번호. */
export function missingNumbers(snapshot: Snapshot, ui: UiView | null): number[] {
  return expectedOf(ui).filter((number) => devicesFor(snapshot, number).length === 0);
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

/** ATEM 입력 수(모르면 null). */
export function inputCount(snapshot: Snapshot): number | null {
  return snapshot.atem.input_count;
}

/** 탈리 설정의 "ATEM switcher IP"에 넣을 이 PC의 주소. */
export function relayAddress(snapshot: Snapshot): string | null {
  const bind = snapshot.server.bind_ip;
  if (bind && bind !== "0.0.0.0") return bind;
  const addrs = snapshot.network.addrs.filter((addr) => !addr.link_local);
  const physical = addrs.find((addr) => /^(en|eth|wlan|Ethernet|Wi-?Fi|이더넷)/i.test(addr.name));
  return (physical ?? addrs[0])?.ip ?? null;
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
