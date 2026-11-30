// '탈리 설정'(밝기·번호 바꾸기)과 '불 켜 보기'의 화면 판정. 확장자를 붙여 node 시험에서도 그대로 읽힌다.
// 밝기 %와 탈리 값(0~255) 사이의 변환은 여기서 하지 않는다: 읽은 값의 %는 러스트가 주고, %로 정한 값은 러스트가
// 준 표(`api.brightnessScale`, tally-config의 brightness_from_percent)로만 찾는다.
import { camFull, restartingIps, stateClass, stateLabel } from "./domain.ts";
import type {
  DeviceRow,
  DeviceValues,
  EditRecord,
  EntryView,
  JobView,
  Snapshot,
  TallyDevice,
  TallyRead,
  UiView,
} from "./types";

/** 밝기 글자: "50%", 값이 255면 "100% (최대)". */
export function brightnessText(value: number | null | undefined, percent: number | null | undefined): string {
  if (value === null || value === undefined || percent === null || percent === undefined) return "모름";
  return value >= 255 ? `${percent}% (최대)` : `${percent}%`;
}

/** 배터리 예상(추정, 불이 계속 켜져 있을 때): 전류 ≈ 80 + 140 × 값 ÷ 255 mA, 시간 ≈ 1600 ÷ 전류(설계서 E-2·목업과 같은 식). */
export function batteryEstimate(value: number): { ma: number; hours: number; text: string } {
  const ma = 80 + (140 * Math.max(0, Math.min(255, value))) / 255;
  const hours = 1600 / ma;
  return { ma: Math.round(ma), hours: Math.round(hours), text: `약 ${Math.round(ma)}mA · 약 ${Math.round(hours)}시간` };
}

/** 밝기 %(1~100)를 러스트가 준 표로 탈리 값으로 바꾼다. 표가 없거나 범위 밖이면 null. */
export function valueOfPercent(scale: number[], percent: number): number | null {
  if (!Number.isInteger(percent) || percent < 1 || percent > 100) return null;
  return scale[percent - 1] ?? null;
}

/** 탈리 플래그(실제 값). */
function flagsOf(snapshot: Snapshot, number: number | null): number {
  return number ? (snapshot.tally[number - 1] ?? 0) : 0;
}

/** 이 탈리가 지금 송출 중인지(실제 값). */
export function onProgram(snapshot: Snapshot, device: TallyDevice): boolean {
  return (flagsOf(snapshot, device.tally_no) & 1) !== 0;
}

/** 이 탈리가 지금 프리뷰 중인지(송출이 아니고 프리뷰). */
export function onPreview(snapshot: Snapshot, device: TallyDevice): boolean {
  const flags = flagsOf(snapshot, device.tally_no);
  return (flags & 1) === 0 && (flags & 2) !== 0;
}

/** 밝기·번호를 바꿀 수 없는 이유(바꿀 수 있으면 null). */
export function editBlock(snapshot: Snapshot, device: TallyDevice): string | null {
  if (device.active_sessions === 0) return "접속이 끊겨 바꿀 수 없습니다";
  if (device.tally_no === null) return "번호 확인 중이라 바꿀 수 없습니다";
  if (onProgram(snapshot, device)) return "송출 중에는 할 수 없습니다";
  return null;
}

/** 탈리 플래그의 상태 표시(색 클래스·글자). 색·글자 판정은 domain의 stateClass·stateLabel을 그대로 쓴다. */
export function stateBadge(snapshot: Snapshot, number: number | null): { cls: string; text: string } {
  const flags = flagsOf(snapshot, number);
  const cls = { pgm: "bad", pvw: "ok", idle: "idle" }[stateClass(flags)];
  return { cls, text: stateLabel(flags) };
}

/** '불 켜 보기'를 누를 수 없는 이유(누를 수 있으면 null). 엔진도 같은 것을 다시 본다. `read`는 '탈리 설정'에서
 * 읽은 그 탈리의 설정이다(LED 막대가 따르는 LED 1 모드가 초록을 켜지 않으면 막는다). */
export function identifyBlock(snapshot: Snapshot, device: TallyDevice, read: TallyRead | null = null): string | null {
  if (device.active_sessions === 0) return "접속이 끊겨 켜 볼 수 없습니다";
  if (device.tally_no === null) return "번호 확인 중이라 켜 볼 수 없습니다";
  if (device.tally_no < 1 || device.tally_no > 40) return "번호가 1~40 밖이라 켜 볼 수 없습니다";
  if (onProgram(snapshot, device)) return "송출 중이라 켜 볼 수 없습니다";
  if (onPreview(snapshot, device)) return "이미 초록으로 켜져 있습니다";
  if (snapshot.diag?.running) return "색 진단 중에는 켜 볼 수 없습니다";
  if (read?.green_off) return "이 탈리는 초록을 켜지 않는 모드(Program only·On Air)라 켜 볼 수 없습니다";
  return null;
}

/** ATEM(또는 보내는 PC)에 연결돼 있어 불 켜 보기 전에 한 번 확인받아야 하는지. */
export function identifyNeedsConfirm(snapshot: Snapshot): boolean {
  return snapshot.atem.state === "connected" || snapshot.link.source?.state === "connected";
}

/** 지금 깜빡이는 번호(차례로 모두 포함). */
export function identifyingNumber(snapshot: Snapshot): number | null {
  return snapshot.identify?.active?.tally_no ?? null;
}

/** 불 켜 보기가 진행 중인지(차례로 모두가 다음 차례를 기다리는 사이 포함). */
export function identifyRunning(snapshot: Snapshot): boolean {
  return !!snapshot.identify?.active || !!snapshot.identify?.sweep?.running;
}

/** 번호를 `to`로 바꿀 때 그 번호를 이미 쓰는 다른 접속 탈리. */
export function numberHolders(snapshot: Snapshot, ip: string, to: number): TallyDevice[] {
  return snapshot.server.devices.filter((d) => d.active_sessions > 0 && d.ip !== ip && d.tally_no === to);
}

/** 새 번호 입력의 문제(없으면 null). */
export function renumberProblem(current: number, to: number | null): string | null {
  if (to === null || !Number.isInteger(to)) return "새 번호를 넣으세요.";
  if (to === 41) return "41번은 TallyBridge가 보내는 표시(40칸) 밖이라 불이 켜지지 않습니다. 1~40으로 정하세요.";
  if (to < 1 || to > 40) return "새 번호는 1~40이어야 합니다.";
  if (to === current) return "지금 번호와 같습니다.";
  return null;
}

/** 이 탈리가 저장 뒤 재시작 중으로 볼 수 있는지: 보내는 중·다시 접속을 기다리는 중이거나, 사용자가 기다리기를
 * 멈췄지만 보낸 뒤 아직 기다리는 한도가 지나지 않았다(실물은 그대로 재시작 중이다). 한도를 넘겨 다시 접속하지 않은
 * 탈리는 다시 경고한다. */
export function rowRestarting(row: DeviceRow, limitMs: number): boolean {
  if (row.phase === "sending" || row.phase === "rejoining") return true;
  return row.phase === "no_rejoin" && row.stopped && row.sent_age_ms !== null && row.sent_age_ms < limitMs;
}

/** 저장으로 재시작 중인 탈리 한 대의 표시. 보낸 시도(주소 + 보낸 시각)마다 한 번만 만들고, 보낸 시각 + 기다리는
 * 한도까지만 유지한다. 그 주소가 다시 접속하거나(접속 횟수가 늚) 결과가 나오면 끝낸다. 끝낸 표시는 `done`으로 남겨
 * 같은 시도의 행이 다시 와도(폴링이 멈춰 같은 행이 반복돼도) 되살리지 않는다. 작업 화면을 닫아도 그대로다. */
export interface RestartMark {
  /** 보낸 시도 하나: `${주소}@${보낸 시각}`. */
  key: string;
  ip: string;
  numbers: number[];
  /** 이 시각(유닉스 ms)이 지나면 다시 '미접속'으로 경고한다(보낸 시각 + 기다리는 한도). */
  until: number;
  /** 표시를 만든 때 그 주소의 접속 횟수(늘면 다시 접속한 것이다). */
  connectCount: number | null;
  /** 끝난 표시(되살리지 않으려고 남겨 둔다). */
  done: boolean;
}

/** 끝난 표시를 기억해 두는 시간(그 뒤에는 같은 시도의 행이 와도 한도가 이미 지나 표시를 만들지 않는다). */
const DONE_KEEP_MS = 10 * 60_000;

/** 작업의 진행 상황과 지금 스냅샷으로 재시작 표시를 갱신한다(순수 함수). */
export function updateRestartMarks(marks: RestartMark[], job: JobView | null, snapshot: Snapshot, now: number): RestartMark[] {
  const byKey = new Map(marks.map((mark) => [mark.key, { ...mark }]));
  const end = (mark: RestartMark) => (mark.done = true);
  const run = job?.device_edit;
  if (job && run) {
    for (const row of run.rows) {
      const entry = job.entries[row.index];
      if (!entry || row.sent_unix_ms === null) continue;
      const key = `${entry.address}@${row.sent_unix_ms}`;
      const existing = byKey.get(key);
      if (!rowRestarting(row, run.limit_ms)) {
        // 결과가 나왔다(다시 접속함·값 확인·한도 초과·실패 등): 이 시도의 표시를 끝낸다.
        if (existing) end(existing);
        continue;
      }
      if (existing) continue;
      const device = snapshot.server.devices.find((d) => d.ip === entry.address);
      const numbers = [entry.device_current?.tally_no, entry.device_new?.tally_no].filter((n): n is number => !!n);
      byKey.set(key, {
        key,
        ip: entry.address,
        numbers: [...new Set(numbers)],
        until: row.sent_unix_ms + run.limit_ms,
        connectCount: device?.connect_count ?? null,
        done: false,
      });
    }
  }
  for (const mark of byKey.values()) {
    if (mark.done) continue;
    const device = snapshot.server.devices.find((d) => d.ip === mark.ip);
    const rejoined = !!device && device.active_sessions > 0 && mark.connectCount !== null && device.connect_count > mark.connectCount;
    if (mark.until <= now || rejoined) end(mark);
  }
  return [...byKey.values()].filter((mark) => !mark.done || mark.until + DONE_KEEP_MS > now);
}

/** 재시작 표시에서 화면이 쓰는 번호·주소(끝나지 않은 표시만). */
export function restartingFromMarks(marks: RestartMark[]): { numbers: number[]; ips: string[] } {
  const live = marks.filter((mark) => !mark.done);
  const numbers = new Set(live.flatMap((mark) => mark.numbers));
  return { numbers: [...numbers].sort((a, b) => a - b), ips: [...new Set(live.map((mark) => mark.ip))] };
}

/** 이 탈리 줄이 재시작 중으로 보이는지(그 주소로만 본다: 번호가 같은 다른 실물을 재시작 중으로 보지 않는다). */
export function isRestarting(snapshot: Snapshot, device: TallyDevice): boolean {
  return restartingIps(snapshot).includes(device.ip);
}

/** 미리보기 한 줄의 검사 결과(장소 이동 마법사와 탈리 설정 작업이 함께 쓴다). `nothingOk`(기기 설정 작업)면 오류가
 * '바꿀 것이 없다'(TARGET)뿐인 탈리는 보내지 않을 뿐 전체를 막지 않는다. */
export function entryCheck(
  e: EntryView,
  nothingOk = false,
): { tag: string; cls: string; lines: string[]; blocks: boolean; nothing: boolean } {
  if (e.readiness === "read_failed")
    return { tag: "읽기 실패 — 보낼 수 없음", cls: "err", lines: [e.read_error ?? "현재 설정을 읽지 못했습니다."], blocks: true, nothing: false };
  const errors = e.violations.filter((v) => v.error);
  const warnings = e.violations.filter((v) => !v.error).map((v) => v.message);
  if (nothingOk && errors.length > 0 && errors.every((v) => v.code === "TARGET"))
    return { tag: "바꿀 것 없음", cls: "", lines: errors.map((v) => v.message), blocks: false, nothing: true };
  if (errors.length) return { tag: "오류 — 보낼 수 없음", cls: "err", lines: [...errors.map((v) => v.message), ...warnings], blocks: true, nothing: false };
  if (warnings.length) return { tag: "경고", cls: "warn", lines: warnings, blocks: false, nothing: false };
  return { tag: "문제 없음", cls: "ok", lines: [], blocks: false, nothing: false };
}

/** 이 미리보기로 보낼 수 있는지(오류가 하나라도 있으면 전체를 막는다, 백엔드와 같은 규칙). */
export function planBlocked(job: JobView): boolean {
  return job.entries.some((e) => entryCheck(e, true).blocks);
}

/** 막힌 이유가 모두 '바꾼 뒤 번호가 다른 탈리와 겹침'(T2)뿐인지(되돌리기에서 '같은 번호로 두 대 쓰기'를 물을 때). */
export function blockedOnlyByDuplicates(job: JobView): boolean {
  const blocking = job.entries.filter((e) => entryCheck(e, true).blocks);
  return blocking.length > 0 && blocking.every((e) => e.readiness === "rejected" && e.violations.filter((v) => v.error).every((v) => v.code === "T2" || v.code === "TARGET"));
}

/** 두 대의 번호를 서로 맞바꾸는 계획인지(두 대 모두 번호가 실제로 바뀌고 서로의 번호로 간다). */
export function isSwap(entries: EntryView[]): boolean {
  if (entries.length !== 2) return false;
  const [a, b] = entries as [EntryView, EntryView];
  const changes = (e: EntryView) => !!e.device_current && !!e.device_new && e.device_current.tally_no !== e.device_new.tally_no;
  return changes(a) && changes(b) && a.device_current!.tally_no === b.device_new!.tally_no && b.device_current!.tally_no === a.device_new!.tally_no;
}

/** 결과 집계: 바뀜 확인(다시 읽어 맞음) · 확인 못 함(수락·다시 접속했지만 값을 못 봄, 다시 접속 안 함, 앞선 요청이
 * 나갔을 수 있는 건너뜀) · 실패(보내지 못함·값이 다름) · 건너뜀(보내지 않음) · 멈춤 · 대기. */
export function resultCounts(job: JobView): { changed: number; unconfirmed: number; failed: number; skipped: number; halted: number; waiting: number } {
  const out = { changed: 0, unconfirmed: 0, failed: 0, skipped: 0, halted: 0, waiting: 0 };
  for (const row of job.device_edit?.rows ?? []) {
    if (job.entries[row.index]?.readiness !== "ready") continue;
    const state = job.states.find((s) => s.index === row.index)?.state;
    const sentBefore = job.states.find((s) => s.index === row.index)?.request_sent ?? false;
    if (row.phase === "verified") out.changed += 1;
    else if (row.phase === "rejoined_unread" || row.phase === "unverified" || row.phase === "no_rejoin") out.unconfirmed += 1;
    // 실패했지만 요청이 나갔을 수 있다: 바뀌었을 수 있어 '실패(안 바뀜)'로 세지 않는다.
    else if (state === "failed" && sentBefore && row.phase === "idle") out.unconfirmed += 1;
    else if (row.phase === "skipped_program") row.earlier_sent ? (out.unconfirmed += 1) : (out.skipped += 1);
    else if (row.phase === "halted") out.halted += 1;
    else if (row.phase === "mismatch" || state === "failed") out.failed += 1;
    else if (state === "pending") out.waiting += 1;
  }
  return out;
}

/** 실제로 보낼 탈리(바꿀 것이 있는 탈리). */
export function sendableEntries(job: JobView): EntryView[] {
  return job.entries.filter((e) => e.readiness === "ready");
}

/** 작업 화면의 단계: 1 미리보기, 2 한 대씩 보내기(멈춤 포함), 3 결과. */
export function deviceStep(job: JobView): 1 | 2 | 3 {
  const run = job.device_edit;
  if (!run || !run.started) return 1;
  if (job.busy || run.halt) return 2;
  if (run.rows.some((r) => r.phase === "sending" || r.phase === "rejoining")) return 2;
  return 3;
}

/** 탈리 한 대의 진행 글자와 색. 전송 상태(states)와 앱의 다시 접속·확인 단계를 합친다. */
export function rowStatus(job: JobView, row: DeviceRow): { tone: string; text: string; detail: string } {
  const state = job.states.find((s) => s.index === row.index);
  const seconds = row.waited_ms !== null ? Math.round(row.waited_ms / 1000) : null;
  const limit = Math.round((job.device_edit?.limit_ms ?? 90_000) / 1000);
  switch (row.phase) {
    case "sending":
      return { tone: "warn", text: "보내는 중", detail: "보내는 중입니다. 탈리 전원을 끄지 마세요." };
    case "rejoining":
      return {
        tone: "warn",
        text: "다시 접속 기다리는 중",
        detail: `수락됨. 탈리가 재시작하는 중입니다… ${seconds ?? 0}초 (보통 10~20초, 최대 ${limit}초 기다림)`,
      };
    case "verified":
      return { tone: "ok", text: "바뀜 확인", detail: `${seconds ?? "?"}초 만에 다시 접속했고, 다시 읽은 값이 바꾼 값과 같습니다.` };
    case "rejoined_unread":
      return {
        tone: "warn",
        text: "다시 접속함 · 값 확인 전",
        detail: `${seconds ?? "?"}초 만에 다시 접속했습니다. 송출 중이라 값은 아직 다시 읽지 않았습니다. 송출이 끝난 뒤 '다시 확인하기'를 누르세요.`,
      };
    case "unverified":
      return { tone: "warn", text: "값 확인 못 함", detail: `다시 접속했지만 설정을 다시 읽지 못했습니다. ${row.detail ?? ""}`.trim() };
    case "mismatch":
      return { tone: "bad", text: "값이 다름", detail: row.detail ?? "다시 읽은 값이 바꾼 값과 다릅니다." };
    case "no_rejoin":
      return row.stopped
        ? { tone: "warn", text: "기다리기 멈춤", detail: `수락됐지만 다시 접속을 기다리다 멈췄습니다(${seconds ?? 0}초).` }
        : { tone: "bad", text: "다시 접속 안 함", detail: `수락됐지만 ${seconds ?? limit}초 동안 다시 접속하지 않았습니다.` };
    case "skipped_program":
      return row.earlier_sent
        ? {
            tone: "warn",
            text: "결과 모름",
            detail: "보내기 직전에 송출 중이라 이번에는 보내지 않았습니다. 앞선 시도의 요청은 나갔을 수 있어 설정이 바뀌었을 수 있습니다. 송출이 끝난 뒤 '다시 보내기'로 확인하세요.",
          }
        : { tone: "idle", text: "건너뜀", detail: "보내기 직전에 송출 중이 되어 보내지 않았습니다. 이 탈리의 설정은 바뀌지 않았습니다." };
    case "halted":
      return {
        tone: "idle",
        text: "멈춤",
        detail: row.unconfirmed
          ? "앞 탈리의 새 번호를 아직 확인하지 못해 멈췄습니다. 앞 탈리가 옛 번호에 남아 있을 수 있어 이 탈리의 번호는 바꾸지 않았습니다(같은 번호가 두 대가 되지 않게). 앞 탈리를 '다시 확인하기'로 확인하거나 작업을 닫고 새로 미리보기를 만드세요."
          : "앞 탈리를 못 보내 멈췄습니다. 앞 탈리가 옛 번호에 남아 있을 수 있어 이 탈리의 번호는 바꾸지 않았습니다(같은 번호가 두 대가 되지 않게).",
      };
    default:
      break;
  }
  if (!state || state.state === "pending") return { tone: "idle", text: "대기", detail: "" };
  if (state.state === "rejected") return { tone: "idle", text: "보내지 않음", detail: state.message };
  if (state.state === "failed" && state.request_sent)
    return {
      tone: "warn",
      text: "결과 모름",
      detail: `${state.message} 요청이 나갔을 수 있어 설정이 바뀌었을 수 있습니다.${
        renumbers(job, row.index) ? " 결과를 모르는 번호 변경은 다시 보내지 않습니다. 탈리 목록에서 번호를 확인한 뒤 작업을 닫고 새로 미리보기를 만드세요." : ""
      }`,
    };
  if (state.state === "failed")
    return { tone: "bad", text: "실패", detail: `${state.message} 이 탈리의 설정은 바뀌지 않았습니다.` };
  if (state.state === "accepted") return { tone: "ok", text: "수락됨", detail: state.message };
  return { tone: "warn", text: "보내는 중", detail: state.message };
}

/** 이 항목이 탈리 번호를 바꾸는지. */
function renumbers(job: JobView, index: number): boolean {
  const e = job.entries[index];
  return !!e?.device_current && !!e.device_new && e.device_current.tally_no !== e.device_new.tally_no;
}

/** '다시 보내기'를 보일지: 보내지 못했거나 건너뛴 탈리. 결과를 모르는 번호 변경은 다시 보내지 않는다(번호를
 * 다시 읽은 뒤 새 미리보기). 백엔드의 보내기 직전 확인도 같은 규칙으로 막는다. */
export function canRetry(job: JobView, row: DeviceRow): boolean {
  const state = job.states.find((s) => s.index === row.index);
  const unknown = (state?.request_sent ?? false) || (row.phase === "skipped_program" && row.earlier_sent);
  if (unknown && renumbers(job, row.index)) return false;
  return row.phase === "skipped_program" || (row.phase === "idle" && state?.state === "failed");
}

/** 값의 변화 글자: "밝기 50% → 25%", "번호 3 → 4". */
export function changeText(before: DeviceValues | null, after: DeviceValues | null): string {
  if (!before || !after) return "—";
  const parts: string[] = [];
  if (before.tally_no !== after.tally_no) parts.push(`탈리 번호 ${before.tally_no} → ${after.tally_no}`);
  if (before.brightness !== after.brightness)
    parts.push(`밝기 ${brightnessText(before.brightness, before.percent)} → ${brightnessText(after.brightness, after.percent)}`);
  return parts.join(", ") || "바뀌는 값 없음";
}

/** 바꾼 기록 한 줄의 탈리 수 글자: "저장 응답 1대 · 결과 모름 1대 · 보내지 않음 1대". 기록에는 탈리가 저장했다고
 * 답했는지만 남는다(다시 읽어 확인한 결과는 남지 않는다). */
export function recordCounts(record: EditRecord): string {
  const count = (result: string) => record.entries.filter((e) => e.result === result).length;
  return [
    ["저장 응답", count("accepted")],
    ["결과 모름", count("uncertain")],
    ["보내지 않음", count("not_sent")],
  ]
    .filter(([, n]) => (n as number) > 0)
    .map(([label, n]) => `${label} ${n}대`)
    .join(" · ");
}

/** 바꾼 기록 한 줄의 내용 글자. 실제로 보냈을 수 있는 탈리만 적는다(보내지 않은 탈리는 바뀌지 않았다). */
export function recordText(record: EditRecord, ui: UiView | null): string {
  const applied = record.entries.filter(
    (e) => e.applied && (e.before.tally_no !== e.after.tally_no || e.before.brightness !== e.after.brightness),
  );
  if (applied.length === 0) return `${record.reverted ? "되돌림" : "보내지 않음"}: 바뀐 탈리 없음`;
  const kind = applied.every((e) => e.before.tally_no === e.after.tally_no)
    ? "밝기 바꾸기"
    : applied.every((e) => e.before.brightness === e.after.brightness)
      ? "번호 바꾸기"
      : "밝기·번호 바꾸기";
  const items = applied.map((e) => {
    const parts: string[] = [];
    if (e.before.tally_no !== e.after.tally_no) parts.push(`${e.before.tally_no}번 → ${e.after.tally_no}번`);
    if (e.before.brightness !== e.after.brightness)
      parts.push(`${brightnessText(e.before.brightness, e.before.percent)} → ${brightnessText(e.after.brightness, e.after.percent)}`);
    // 번호를 바꾼 탈리는 주소로(번호가 바뀌어 이름으로는 헷갈린다), 밝기만 바꾼 탈리는 카메라 이름으로 적는다.
    const who = e.before.tally_no !== e.after.tally_no ? `${e.address} 탈리` : camFull(ui, e.before.tally_no);
    return `${who} ${parts.join(", ")}`;
  });
  return `${record.reverted ? "되돌림" : kind}: ${items.join(" · ")}`;
}

/** 표에 보일 그 탈리의 읽은 값(없으면 null). 값은 주소로 보관하므로, 지금 그 주소의 탈리가 읽은 때의 탈리라는
 * 근거가 없으면(엔진이 아는 번호가 읽은 번호와 다름, 번호를 모르는데 읽은 뒤 다시 접속함) 보이지 않는다. */
export function readOf(reads: TallyRead[], device: TallyDevice): TallyRead | null {
  const read = reads.find((r) => r.ip === device.ip);
  if (!read) return null;
  // 두 가지를 따로 판정한다. (1) 보관된 값(번호·밝기·초록 모드)이 이 탈리 것인지. (2) 마지막 읽기 시도의 결과
  // (실패·건너뜀)가 지금 이 접속에서 난 것인지.
  const owns =
    device.tally_no !== null
      ? read.tally_no === device.tally_no
      : read.connect_count !== null && read.connect_count === device.connect_count;
  const attemptHere = read.attempt_connect_count !== null && read.attempt_connect_count === device.connect_count;
  // 값도 없고 이 접속의 실패·건너뜀도 없으면 보일 것이 없다(성공한 읽기인데 번호가 다르면 다른 탈리의 값이다).
  if (!owns && !(attemptHere && read.last !== "ok")) return null;
  const values = owns
    ? {}
    : { tally_no: null, brightness: null, percent: null, read_unix_ms: null, green_off: false, connect_count: null };
  // 다른 접속에서 난 시도 결과는 붙이지 않는다: 값만 보이면 그 값을 읽은 성공으로 본다.
  const attempt = attemptHere ? {} : { last: "ok" as const, error: null };
  return { ...read, ...values, ...attempt };
}

/** '차례로 모두 켜 보기'로 켜 볼 수 있는 번호(1~40, 그 번호의 탈리 중 하나라도 불 켜 보기를 막는 이유가 없음).
 * 확인창과 시작 명령이 이 목록 하나를 쓴다. */
export function sweepNumbers(snapshot: Snapshot, reads: TallyRead[]): number[] {
  const numbers = new Set<number>();
  for (const device of snapshot.server.devices) {
    if (device.active_sessions === 0 || device.tally_no === null) continue;
    if (identifyBlock(snapshot, device, readOf(reads, device)) === null) numbers.add(device.tally_no);
  }
  return [...numbers].sort((a, b) => a - b);
}
