// S1-3·S1-4: 탈리 설정(밝기·번호)과 불 켜 보기의 화면 판정.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import * as domain from "../src/lib/domain.ts";
import * as edit from "../src/lib/tallyEdit.ts";
import { warningsOf } from "../src/lib/warnings.ts";

function readSource(path) {
  return readFileSync(new URL(path, import.meta.url), "utf8").replaceAll("\r\n", "\n");
}

function device(ip, no, extra = {}) {
  return {
    ip, tally_no: no, active_sessions: 1, connect_count: 1, disconnect_count: 0,
    last_recv_age_ms: 100, last_recv_unix_ms: null, signal_dbm: -50, signal_age_ms: 0, ...extra,
  };
}

function snapshot(over = {}) {
  const tally = new Array(40).fill(0);
  const base = {
    atem: { state: "connected", target: { ip: "127.0.0.1", port: 19910 }, product_name: "HD8" },
    server: { bind_ip: "0.0.0.0", devices: [], clients: [], socket: { state: "listening" }, port: 9910 },
    network: { addrs: [], bind_ip_missing: false, changed_since_start: false },
    discovery: { candidates: [] },
    address_watch: { conflicts: [], unchecked: [] },
    mapping: { profile_match: "exact" },
    link: { send_enabled: false, receivers: [], refusals: [], departed: [], source: null },
    tally,
  };
  return { ...base, ...over, server: { ...base.server, ...(over.server ?? {}) }, link: { ...base.link, ...(over.link ?? {}) } };
}

const ui = (expected) => ({ device: { ui: { expected, aliases: {}, card_filter: null } } });

test("밝기 글자: %로 보이고 값 255만 '(최대)'(254도 100%지만 최대가 아님)", () => {
  assert.equal(edit.brightnessText(128, 50), "50%");
  assert.equal(edit.brightnessText(255, 100), "100% (최대)");
  assert.equal(edit.brightnessText(254, 100), "100%");
  assert.equal(edit.brightnessText(null, null), "모름");
});

test("배터리 예상은 목업·설계서의 식(80 + 140×값÷255 mA, 1600÷전류 시간)", () => {
  assert.deepEqual([edit.batteryEstimate(128).ma, edit.batteryEstimate(128).hours], [150, 11]);
  assert.deepEqual([edit.batteryEstimate(255).ma, edit.batteryEstimate(255).hours], [220, 7]);
  assert.deepEqual([edit.batteryEstimate(64).ma, edit.batteryEstimate(64).hours], [115, 14]);
  assert.equal(edit.batteryEstimate(40).text, "약 102mA · 약 16시간");
});

test("% → 값은 러스트가 준 표로만 찾고 0%·101%는 없다", () => {
  const scale = Array.from({ length: 100 }, (_, i) => i + 1);
  assert.equal(edit.valueOfPercent(scale, 1), 1);
  assert.equal(edit.valueOfPercent(scale, 100), 100);
  assert.equal(edit.valueOfPercent(scale, 0), null);
  assert.equal(edit.valueOfPercent(scale, 101), null);
  assert.equal(edit.valueOfPercent([], 50), null);
  // 화면 코드에 % ↔ 값 계산식(×255)이 없다(변환 규칙은 tally-config 한 곳).
  for (const path of ["../src/lib/tallyEdit.ts", "../src/components/TallyEditDialog.svelte", "../src/views/TallySettingsView.svelte"]) {
    const source = readSource(path).replace(/batteryEstimate[\s\S]*?\n}\n/, "");
    assert.ok(!/\*\s*255|255\s*\/\s*100|\/\s*255\s*\*\s*100/.test(source), path);
  }
});

test("송출 중인 탈리는 밝기·번호를 바꿀 수 없고, 프리뷰 중인 탈리는 바꿀 수 있다", () => {
  const snap = snapshot();
  snap.tally[0] = 1;
  snap.tally[1] = 2;
  assert.equal(edit.editBlock(snap, device("a", 1)), "송출 중에는 할 수 없습니다");
  assert.equal(edit.editBlock(snap, device("b", 2)), null);
  assert.equal(edit.editBlock(snap, device("c", null)), "번호 확인 중이라 바꿀 수 없습니다");
  assert.equal(edit.editBlock(snap, device("d", 3, { active_sessions: 0 })), "접속이 끊겨 바꿀 수 없습니다");
});

test("불 켜 보기: 번호 모름·41번·송출·프리뷰·색 진단 중은 이유와 함께 막는다", () => {
  const snap = snapshot();
  snap.tally[0] = 1;
  snap.tally[1] = 2;
  assert.match(edit.identifyBlock(snap, device("a", 1)), /송출 중/);
  assert.match(edit.identifyBlock(snap, device("b", 2)), /이미 초록/);
  assert.match(edit.identifyBlock(snap, device("c", null)), /번호 확인 중/);
  assert.match(edit.identifyBlock(snap, device("d", 41)), /1~40/);
  assert.equal(edit.identifyBlock(snap, device("e", 3)), null);
  assert.match(edit.identifyBlock({ ...snap, diag: { running: { tally_no: 5 } } }, device("e", 3)), /색 진단/);
  // ATEM에 연결돼 있으면 한 번 확인받고, 끊겨 있으면 바로 켠다.
  assert.equal(edit.identifyNeedsConfirm(snap), true);
  assert.equal(edit.identifyNeedsConfirm(snapshot({ atem: { state: "idle", target: null } })), false);
  assert.equal(edit.identifyNeedsConfirm(snapshot({ atem: { state: "idle", target: null }, link: { source: { state: "connected" } } })), true);
});

test("번호 입력: 1~40만, 41은 이유를 따로, 지금 번호와 같으면 막고, 겹치는 탈리를 찾는다", () => {
  assert.match(edit.renumberProblem(3, 41), /41번/);
  assert.match(edit.renumberProblem(3, 0), /1~40/);
  assert.match(edit.renumberProblem(3, 3), /같습니다/);
  assert.equal(edit.renumberProblem(3, null), "새 번호를 넣으세요.");
  assert.equal(edit.renumberProblem(3, 5), null);
  const snap = snapshot({ server: { devices: [device("a", 3), device("b", 4), device("c", 4, { active_sessions: 0 })] } });
  assert.deepEqual(edit.numberHolders(snap, "a", 4).map((d) => d.ip), ["b"]);
  assert.deepEqual(edit.numberHolders(snap, "a", 5), []);
});

function deviceJob(rows, entries) {
  return {
    id: 1, kind: "device_edit", label: "밝기 바꾸기", site_name: null, busy: false, rest_run: null, trial_index: null,
    trial_confirmed: false, backup_id: "device-edit-1796000000000-1-0", entries, states: entries.map((e) => ({
      index: e.index, address: e.address, tally_no: 3, tally_name: null, new_ip: null, state: "pending", message: "", request_sent: false, explicit: false,
    })),
    site_revision: null, reverts_relink: false, recovery: null,
    device_edit: { revert: false, started: true, rows, halt: null, limit_ms: 90000 },
  };
}

function entry(index, address, from, to) {
  return {
    index, address, expected_tally_no: from.tally_no, tally_no: from.tally_no, tally_name: null, current: null, new: null,
    changes: [{ field: "neoPxBright", label: "LED 막대 밝기", before: "", after: "" }], violations: [], read_error: null,
    readiness: "ready", wifi_connected: true, signal_dbm: -50, device_current: from, device_new: to,
  };
}

const row = (index, phase, extra = {}) => ({
  index, phase, waited_ms: null, detail: null, blocked_by: null, stopped: false, earlier_sent: false, unconfirmed: false, sent_age_ms: null, sent_unix_ms: null, ...extra,
});

test("저장으로 재시작 중인 탈리는 그동안 '미접속' 빨간 경고를 띄우지 않는다(번호를 바꾸면 전·후 번호 모두)", () => {
  const job = deviceJob(
    [row(0, "rejoining", { sent_unix_ms: 0 }), row(1, "idle")],
    [entry(0, "192.168.0.53", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 4, brightness: 128, percent: 50 }),
     entry(1, "192.168.0.55", { tally_no: 5, brightness: 128, percent: 50 }, { tally_no: 5, brightness: 64, percent: 25 })],
  );
  // 3번 탈리가 재시작하며 끊김: 있어야 하는 3번이지만 미접속으로 보지 않는다.
  const snap = snapshot({ server: { devices: [device("192.168.0.53", 3, { active_sessions: 0 })] } });
  const marks = edit.updateRestartMarks([], job, snap, 1000);
  const restarting = edit.restartingFromMarks(marks);
  assert.deepEqual(restarting.numbers, [3, 4]);
  assert.deepEqual(restarting.ips, ["192.168.0.53"]);
  assert.deepEqual(domain.missingNumbers(snap, ui([3])), [3], "덧붙이기 전에는 미접속");
  snap.restarting = restarting;
  assert.deepEqual(domain.missingNumbers(snap, ui([3])), []);
  assert.ok(!warningsOf(snap, ui([3]), null).some((w) => w.id === "missing"));
  assert.equal(domain.tallyCardStatus(snap, ui([3]), 3).text, "재시작 중(설정 저장)");
  // 다시 접속 확인이 한도를 넘기면 다시 경고한다.
  const done = deviceJob([row(0, "no_rejoin", { sent_unix_ms: 0 }), row(1, "idle")], job.entries);
  snap.restarting = edit.restartingFromMarks(edit.updateRestartMarks(marks, done, snap, 2000));
  assert.deepEqual(domain.missingNumbers(snap, ui([3])), [3]);
});

test("송출 중 재접속으로 번호가 '모름'인 탈리가 있으면 그 번호는 '번호 확인 중'이고 미접속 경고가 없다", () => {
  const snap = snapshot({ server: { devices: [device("192.168.0.53", null)] } });
  assert.equal(domain.numberPresence(snap, 3), "unknown");
  assert.deepEqual(domain.missingNumbers(snap, ui([3])), []);
  assert.equal(domain.tallyCardStatus(snap, ui([3]), 3).text, "번호 확인 중");
  // 탈리 목록 줄도 '번호 모름' 대신 '번호 확인 중'.
  assert.ok(readSource("../src/views/TalliesView.svelte").includes("번호 확인 중"));
  assert.ok(!readSource("../src/views/TalliesView.svelte").includes('"번호 모름"'));
});

test("진행 단계: 시작 전 미리보기, 보내는 중·멈춤은 2단계, 끝나면 결과", () => {
  const entries = [entry(0, "a", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 64, percent: 25 })];
  const job = deviceJob([row(0, "idle")], entries);
  job.device_edit.started = false;
  assert.equal(edit.deviceStep(job), 1);
  job.device_edit.started = true;
  job.busy = true;
  assert.equal(edit.deviceStep(job), 2);
  job.busy = false;
  job.device_edit.halt = { index: 0, kind: "failed", detail: null };
  assert.equal(edit.deviceStep(job), 2);
  job.device_edit.halt = null;
  job.device_edit.rows = [row(0, "verified", { waited_ms: 15000 })];
  assert.equal(edit.deviceStep(job), 3);
});

test("번호 변경이 멈춘 탈리(Pending)는 완료로 보이지 않는다", () => {
  const entries = [
    entry(0, "a", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 4, brightness: 128, percent: 50 }),
    entry(1, "b", { tally_no: 4, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 128, percent: 50 }),
  ];
  const job = deviceJob([row(0, "idle"), row(1, "halted", { blocked_by: 0 })], entries);
  job.states[0].state = "failed";
  job.states[0].message = "탈리 연결 시간이 초과됐습니다.";
  const halted = edit.rowStatus(job, job.device_edit.rows[1]);
  assert.equal(halted.text, "멈춤");
  assert.match(halted.detail, /앞 탈리를 못 보내 멈췄습니다/);
  // 세션 상태가 대기(pending)여도 '바뀜'·'수락'으로 보이지 않는다.
  assert.equal(job.states[1].state, "pending");
  assert.ok(!/바뀜|수락/.test(halted.text));
  assert.equal(edit.rowStatus(job, job.device_edit.rows[0]).text, "실패");
});

test("미리보기 검사: '바꿀 것 없음'(TARGET)만 걸린 탈리는 전체를 막지 않고, 다른 오류는 막는다", () => {
  const ok = entry(0, "a", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 64, percent: 25 });
  const same = { ...entry(1, "b", { tally_no: 4, brightness: 64, percent: 25 }, null), readiness: "rejected", violations: [{ code: "TARGET", error: true, message: "이미 25%입니다" }] };
  const job = deviceJob([row(0, "idle"), row(1, "idle")], [ok, same]);
  assert.equal(edit.entryCheck(same, true).tag, "바꿀 것 없음");
  assert.equal(edit.planBlocked(job), false);
  assert.deepEqual(edit.sendableEntries(job).map((e) => e.index), [0]);
  const dup = { ...same, violations: [{ code: "T2", error: true, message: "바꾼 뒤 탈리 번호 4번을 …" }] };
  const dupJob = deviceJob([row(0, "idle"), row(1, "idle")], [ok, dup]);
  assert.equal(edit.planBlocked(dupJob), true);
  assert.equal(edit.blockedOnlyByDuplicates(dupJob), true, "되돌리기에서 '두 대 쓰기'를 물을 수 있다");
  // 장소 이동 마법사는 같은 함수를 쓰지만 '바꿀 것 없음'도 오류로 막는다(R1-22).
  assert.equal(edit.entryCheck(same).tag, "오류 — 보낼 수 없음");
  assert.ok(readSource("../src/views/move/Wizard.svelte").includes("entryCheck(e)"));
  assert.ok(!readSource("../src/views/move/Wizard.svelte").includes('return { tag: "문제 없음"'));
});

test("바꾼 기록 글자: 밝기는 카메라 이름으로, 번호는 주소로, 되돌린 기록은 '되돌림'", () => {
  const record = (entries, reverted = false) => ({ id: "x", created_unix_ms: 1, reverted, entries, possibly_applied: 1 });
  const bright = record([{ address: "192.168.10.216", before: { tally_no: 6, brightness: 128, percent: 50 }, after: { tally_no: 6, brightness: 40, percent: 16 }, applied: true, result: "accepted" }]);
  assert.equal(edit.recordText(bright, ui([])), "밝기 바꾸기: CAM 6 50% → 16%");
  const number = record([{ address: "192.168.10.218", before: { tally_no: 5, brightness: 64, percent: 25 }, after: { tally_no: 8, brightness: 64, percent: 25 }, applied: true, result: "accepted" }]);
  assert.equal(edit.recordText(number, ui([])), "번호 바꾸기: 192.168.10.218 탈리 5번 → 8번");
  assert.match(edit.recordText({ ...bright, reverted: true }, ui([])), /^되돌림:/);
  // 보내지 않은 탈리는 바뀐 것으로 적지 않고, 결과를 모르는 탈리는 따로 센다(R1-19).
  const mixed = record([
    { ...bright.entries[0] },
    { address: "192.168.10.217", before: { tally_no: 7, brightness: 64, percent: 25 }, after: { tally_no: 7, brightness: 40, percent: 16 }, applied: false, result: "not_sent" },
    { address: "192.168.10.218", before: { tally_no: 8, brightness: 64, percent: 25 }, after: { tally_no: 8, brightness: 40, percent: 16 }, applied: true, result: "uncertain" },
  ]);
  assert.ok(!edit.recordText(mixed, ui([])).includes("CAM 7"));
  assert.equal(edit.recordCounts(mixed), "저장 응답 1대 · 결과 모름 1대 · 보내지 않음 1대");
});

test("R1-14: 재시작 표시는 보낸 시도마다 한 번, 보낸 시각+한도까지만이고 끝난 표시는 되살아나지 않는다", () => {
  const entries = [entry(0, "192.168.0.53", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 64, percent: 25 })];
  const offline = snapshot({ server: { devices: [device("192.168.0.53", 3, { active_sessions: 0, connect_count: 1 })] } });
  const live = (marks) => edit.restartingFromMarks(marks).ips;
  // 0초에 보냈다(한도 90초).
  let marks = edit.updateRestartMarks([], deviceJob([row(0, "rejoining", { sent_unix_ms: 0, sent_age_ms: 1000 })], entries), offline, 1000);
  assert.deepEqual(live(marks), ["192.168.0.53"]);
  // 사용자가 기다리기를 멈췄다. 폴링이 멈춰 같은 행(멈춘 때의 경과 시간)이 계속 온다.
  const stopped = deviceJob([row(0, "no_rejoin", { stopped: true, sent_unix_ms: 0, sent_age_ms: 1000 })], entries);
  marks = edit.updateRestartMarks(marks, stopped, offline, 30_000);
  assert.deepEqual(live(marks), ["192.168.0.53"]);
  marks = edit.updateRestartMarks(marks, null, offline, 60_000);
  assert.deepEqual(live(marks), ["192.168.0.53"], "작업을 닫아도 바로 지우지 않는다");
  // 91초: 한도가 지나 다시 경고. 92초에 같은 멈춘 행이 다시 와도 되살아나지 않는다.
  let late = edit.updateRestartMarks(marks, stopped, offline, 91_000);
  assert.deepEqual(live(late), []);
  late = edit.updateRestartMarks(late, stopped, offline, 92_000);
  assert.deepEqual(live(late), [], "끝난 표시는 같은 시도의 행으로 되살리지 않는다");
  // 그 주소로 다시 접속하면(접속 횟수가 늘면) 바로 끝나고, 다음 스냅샷에서도 되살아나지 않는다.
  const back = snapshot({ server: { devices: [device("192.168.0.53", 3, { connect_count: 2 })] } });
  let rejoined = edit.updateRestartMarks(marks, stopped, back, 40_000);
  assert.deepEqual(live(rejoined), []);
  rejoined = edit.updateRestartMarks(rejoined, stopped, offline, 41_000);
  assert.deepEqual(live(rejoined), []);
  // 한도 초과(사용자가 멈춘 것이 아님)는 다시 경고.
  const timedOut = deviceJob([row(0, "no_rejoin", { stopped: false, sent_unix_ms: 0, sent_age_ms: 90_000 })], entries);
  assert.deepEqual(live(edit.updateRestartMarks(marks, timedOut, offline, 40_000)), []);
  // 새로 보낸 시도(보낸 시각이 다름)는 새 표시를 만든다.
  const resent = deviceJob([row(0, "rejoining", { sent_unix_ms: 95_000, sent_age_ms: 0 })], entries);
  assert.deepEqual(live(edit.updateRestartMarks(late, resent, offline, 95_000)), ["192.168.0.53"]);
  // 번호가 같은 다른 실물(다른 주소)은 재시작 중으로 보지 않는다.
  const snap = snapshot();
  snap.restarting = edit.restartingFromMarks(marks);
  assert.equal(edit.isRestarting(snap, device("192.168.0.53", 3, { active_sessions: 0 })), true);
  assert.equal(edit.isRestarting(snap, device("192.168.0.99", 3, { active_sessions: 0 })), false);
});

test("R1-12·01: 요청이 나간 뒤 실패는 '결과 모름', 결과를 모르는 번호 변경은 다시 보내지 않는다", () => {
  const dimEntry = entry(0, "a", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 64, percent: 25 });
  const renumberEntry = entry(1, "b", { tally_no: 4, brightness: 128, percent: 50 }, { tally_no: 5, brightness: 128, percent: 50 });
  const job = deviceJob([row(0, "idle"), row(1, "idle")], [dimEntry, renumberEntry]);
  for (const s of job.states) {
    s.state = "failed";
    s.request_sent = true;
    s.message = "탈리가 시간 안에 응답하지 않았습니다.";
  }
  assert.deepEqual(edit.resultCounts(job), { changed: 0, unconfirmed: 2, failed: 0, skipped: 0, halted: 0, waiting: 0 });
  assert.equal(edit.rowStatus(job, job.device_edit.rows[0]).text, "결과 모름");
  assert.equal(edit.canRetry(job, job.device_edit.rows[0]), true, "밝기는 같은 탈리임을 확인한 뒤 다시 보낼 수 있다");
  assert.equal(edit.canRetry(job, job.device_edit.rows[1]), false, "번호 변경은 다시 보내지 않는다");
  assert.match(edit.rowStatus(job, job.device_edit.rows[1]).detail, /새로 미리보기/);
  // 요청이 나가지 않은 실패는 '실패'이고 다시 보낼 수 있다.
  job.states[1].request_sent = false;
  assert.equal(edit.rowStatus(job, job.device_edit.rows[1]).text, "실패");
  assert.equal(edit.canRetry(job, job.device_edit.rows[1]), true);
});

test("R1-28·16: 읽은 값은 지금 그 주소의 탈리 것일 때만 쓰고, 차례로 모두는 켜 볼 수 있는 번호만", () => {
  const read = { ip: "a", tally_no: 3, brightness: 90, percent: 35, read_unix_ms: 1, last: "ok", error: null, green_off: true, connect_count: 1, attempt_connect_count: 1 };
  assert.deepEqual(edit.readOf([read], device("a", 3)), read);
  assert.equal(edit.readOf([read], device("a", 7)), null, "같은 주소의 다른 번호");
  assert.equal(edit.readOf([read], device("a", null, { connect_count: 2 })), null, "번호 모름 + 다시 접속");
  assert.deepEqual(edit.readOf([read], device("a", null, { connect_count: 1 })), read);
  const snap = snapshot({ server: { devices: [device("a", 3), device("b", 41), device("c", 5), device("d", null)] } });
  assert.deepEqual(edit.sweepNumbers(snap, [read]), [5], "초록 안 켜는 3번·41번·번호 모름은 뺀다");
  assert.ok(readSource("../src/lib/identifyActions.ts").includes("api.identifyAllStart(numbers)"));
});

test("R3-03: 처음 읽기가 실패·송출 중 건너뜀이면 값은 없어도 그 결과는 그 탈리 줄에 보인다", () => {
  const failed = { ip: "a", tally_no: null, brightness: null, percent: null, read_unix_ms: null, last: "failed", error: "시간 초과", green_off: false, connect_count: null, attempt_connect_count: 1 };
  assert.equal(edit.readOf([failed], device("a", 3, { connect_count: 1 }))?.last, "failed");
  const skipped = { ...failed, last: "skipped_program", error: null };
  assert.equal(edit.readOf([skipped], device("a", 3, { connect_count: 1 }))?.last, "skipped_program");
  // 다시 접속한 뒤에는 예전 시도의 결과를 보이지 않는다.
  assert.equal(edit.readOf([failed], device("a", 3, { connect_count: 2 })), null);
  // 다른 탈리(7번)가 그 주소로 왔고 같은 접속에서 읽기에 실패했다: 실패만 보이고 예전 3번의 값은 보이지 않는다.
  const old = { ip: "a", tally_no: 3, brightness: 90, percent: 35, read_unix_ms: 1, last: "failed", error: "시간 초과", green_off: true, connect_count: 1, attempt_connect_count: 2 };
  const shown = edit.readOf([old], device("a", 7, { connect_count: 2 }));
  assert.equal(shown?.last, "failed");
  assert.equal(shown?.percent, null);
  assert.equal(shown?.green_off, false);
  // 접속 1에서 3번 밝기를 읽고, 접속 2(그 주소의 7번)에서 실패한 뒤, 접속 3에서 3번이 돌아왔다: 3번 밝기는 보이지만
  // 접속 2의 실패는 붙이지 않는다.
  const back = edit.readOf([old], device("a", 3, { connect_count: 3 }));
  assert.equal(back?.percent, 35);
  assert.equal(back?.last, "ok");
  assert.equal(back?.error, null);
  // 같은 접속에서 난 실패는 그 값과 함께 보인다.
  assert.equal(edit.readOf([old], device("a", 3, { connect_count: 2 }))?.last, "failed");
});

test("R3-04·R1-29: 승인하는 순간 대상을 다시 대조하고, 같은 번호 두 대 승인은 (주소, 번호) 쌍으로 넘긴다", () => {
  const identify = readSource("../src/lib/identifyActions.ts");
  assert.ok(identify.includes("const now = app.snapshot ? sweepNumbers(app.snapshot, app.tallyReads) : [];"));
  assert.ok(identify.indexOf("now.join") < identify.indexOf("api.identifyAllStart(numbers)"));
  const job = readSource("../src/views/tallies/DeviceEditJob.svelte");
  assert.ok(job.includes("pairKey(holdersNow()) !== pairKey(holders)"));
  assert.ok(job.includes("api.startRevert(source.id, source.addresses, true, holders)"));
  assert.ok(readSource("../src/components/TallyEditDialog.svelte").includes("holders.map((h) => ({ ip: h.ip, tally_no: newNumber! }))"));
});

test("R1-18: 같은 번호 두 대의 밝기만 바꾸는 계획은 맞바꾸기가 아니다", () => {
  const same = (i, ip) => entry(i, ip, { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 64, percent: 25 });
  assert.equal(edit.isSwap([same(0, "a"), same(1, "b")]), false);
  const swap = [
    entry(0, "a", { tally_no: 3, brightness: 128, percent: 50 }, { tally_no: 4, brightness: 128, percent: 50 }),
    entry(1, "b", { tally_no: 4, brightness: 128, percent: 50 }, { tally_no: 3, brightness: 128, percent: 50 }),
  ];
  assert.equal(edit.isSwap(swap), true);
});

test("R1-12·13: 결과 집계는 바뀜 확인·확인 못 함·실패·건너뜀을 나누고, 앞선 요청이 나간 건너뜀은 '결과 모름'", () => {
  const e = (i) => entry(i, `ip${i}`, { tally_no: i + 1, brightness: 128, percent: 50 }, { tally_no: i + 1, brightness: 64, percent: 25 });
  const job = deviceJob(
    [row(0, "verified"), row(1, "rejoined_unread"), row(2, "skipped_program", { earlier_sent: true }), row(3, "skipped_program"), row(4, "mismatch"), row(5, "no_rejoin")],
    [0, 1, 2, 3, 4, 5].map(e),
  );
  assert.deepEqual(edit.resultCounts(job), { changed: 1, unconfirmed: 3, failed: 1, skipped: 1, halted: 0, waiting: 0 });
  assert.equal(edit.rowStatus(job, job.device_edit.rows[2]).text, "결과 모름");
  assert.ok(!edit.rowStatus(job, job.device_edit.rows[2]).detail.includes("바뀌지 않았습니다"));
  assert.match(edit.rowStatus(job, job.device_edit.rows[1]).text, /값 확인 전/);
  // '확인 못 함'만 있으면 '다시 읽어 확인했습니다'라고 단정하지 않는다.
  assert.ok(readSource("../src/views/tallies/DeviceEditJob.svelte").includes("counts.unconfirmed > 0"));
  const halted = deviceJob([row(0, "halted", { blocked_by: 1, unconfirmed: true })], [e(0)]);
  assert.match(edit.rowStatus(halted, halted.device_edit.rows[0]).detail, /새 번호를 아직 확인하지 못해/);
});

test("R1-16·21: 초록을 켜지 않는 모드는 불 켜 보기를 막고, 상태 표시는 domain의 stateClass·stateLabel을 쓴다", () => {
  const snap = snapshot();
  const read = { ip: "a", tally_no: 3, brightness: 128, percent: 50, read_unix_ms: 1, last: "ok", error: null, green_off: true, connect_count: 1 };
  assert.match(edit.identifyBlock(snap, device("a", 3), read), /초록을 켜지 않는 모드/);
  assert.equal(edit.identifyBlock(snap, device("a", 3), { ...read, green_off: false }), null);
  snap.tally[2] = 3;
  assert.deepEqual(edit.stateBadge(snap, 3), { cls: "bad", text: domain.stateLabel(3) });
  assert.ok(domain.stateLabel(3).includes("프리뷰"), "송출과 프리뷰가 함께면 둘 다");
  for (const view of ["TallySettingsView", "MappingView"]) {
    assert.ok(!/flags & 1 \? \{ cls/.test(readSource(`../src/views/${view}.svelte`)), view);
  }
});

test("R1-04·25: 차례로 모두 켜 보기도 같은 확인 경로를 쓰고, 같은 번호 여러 대면 '한 대에만'이라고 하지 않는다", () => {
  const actions = readSource("../src/lib/identifyActions.ts");
  assert.ok(actions.includes("export function pressIdentifyAll") && actions.includes("confirmFirst("));
  for (const view of ["TalliesView", "TallySettingsView"]) {
    const src = readSource(`../src/views/${view}.svelte`);
    assert.ok(src.includes("pressIdentifyAll") && !src.includes("api.identifyAllStart()"), view);
  }
  assert.ok(/same > 1\s*\?/.test(actions));
  assert.ok(readSource("../src/components/IdentifyBanner.svelte").includes("번호 {sweep.total}개 중"));
});

test("R1-24·30: 읽는 동안 창 취소를 막고, 처음 받은 작업도 setJob으로 받는다", () => {
  assert.equal((readSource("../src/components/TallyEditDialog.svelte").match(/onclick=\{close\} disabled=\{opening\}/g) ?? []).length, 2);
  assert.ok(readSource("../src/lib/state.svelte.ts").includes("this.setJob(initial.job)"));
});

test("새 화면이 사이드바에서 '탈리 목록' 바로 아래, 불 켜 보기는 세 화면에서 같은 버튼, 도움말에 항목", () => {
  const app = readSource("../src/App.svelte");
  assert.ok(app.indexOf('["tallies", "탈리 목록"]') < app.indexOf('["tally-settings", "탈리 설정"]'));
  assert.ok(app.indexOf('["tally-settings", "탈리 설정"]') < app.indexOf('["mapping", "이름·번호 매핑"]'));
  for (const view of ["TalliesView", "TallySettingsView", "MappingView"]) {
    assert.ok(readSource(`../src/views/${view}.svelte`).includes("IdentifyButton"), view);
  }
  const help = readSource("../src/lib/help.ts");
  assert.ok(help.includes('id: "tally-settings"'));
  for (const target of ["tally-settings-table", "tally-settings-history"]) {
    assert.ok(readSource("../src/views/TallySettingsView.svelte").includes(`data-help="${target}"`), target);
  }
  // 매핑 표 첫 칸은 'n번', 두 겹 번호 설명이 있다.
  const mapping = readSource("../src/views/MappingView.svelte");
  assert.ok(mapping.includes("{n}번") && !mapping.includes(">CAM {n}<"));
  assert.ok(mapping.includes("번호는 두 가지입니다"));
  // 재시작 경고는 화면 맨 위 노란 띠와 저장 확인창(굵게) 두 곳.
  assert.ok(readSource("../src/views/TallySettingsView.svelte").includes("저장하면 탈리가 10~20초 꺼졌다 켜집니다"));
  assert.ok(/\{ bold: "저장하면 그 탈리가 10~20초/.test(readSource("../src/views/tallies/DeviceEditJob.svelte")));
});

test("R1-24: 읽는 동안 매핑 링크로도 창을 떠나지 않는다", () => {
  assert.ok(readSource("../src/components/TallyEditDialog.svelte").includes('class="link" disabled={opening}'));
});
