// revision 5 재현 시험: 리뷰 R4-07~R4-11과 같은 종류 점검(모름/없음, 확인되지 않은 단정).
import { test } from "node:test";
import assert from "node:assert/strict";
import * as domain from "../src/lib/domain.ts";
import * as link from "../src/lib/link.ts";

function receiver(name, count, numbers, extra = {}) {
  return {
    ip: "100.64.0.5", port: 50000, name, app_version: "0.2.0", proto_version: 1, version_mismatch: false,
    tally_count: count, tally_numbers: numbers, tally_unknown: 0, reported: true, sees_atem: false,
    connected_unix_ms: 0, last_recv_age_ms: 100, resend_count: 0, ...extra,
  };
}

function snapshot(over = {}) {
  const base = {
    atem: { state: "connected", target: { ip: "192.168.10.240" }, product_name: "HD8" },
    server: { bind_ip: "0.0.0.0", devices: [], socket: { state: "listening" }, port: 9910 },
    network: { addrs: [{ name: "en0", ip: "192.168.219.20", prefix_len: 24, link_local: false }], bind_ip_missing: false },
    discovery: { candidates: [] },
    link: { send_enabled: true, socket: { state: "listening" }, port: 9911, name: "맥미니", app_version: "0.2.0", receivers: [], refusals: [], departed: [], reverted: null, source: null },
  };
  return { ...base, ...over, server: { ...base.server, ...(over.server ?? {}) }, link: { ...base.link, ...(over.link ?? {}) } };
}

const ui = (expected) => ({ device: { ui: { expected, aliases: {}, card_filter: null } } });

test("R4-07: 고정 주소가 지금 이 PC에 없으면 탈리용 주소로 내놓지 않는다", () => {
  const gone = snapshot({ server: { bind_ip: "192.168.50.9", devices: [] } });
  assert.equal(link.tallyLanAddress(gone).ip, null);
  assert.ok(link.tallyLanAddress(gone).problem);
});

test("R4-07: 네트워크 화면의 '탈리에 넣을 값'도 같은 판정(Tailscale 바인딩이면 없음)", () => {
  const ts = snapshot({
    server: { bind_ip: "100.64.0.2", devices: [] },
    network: { addrs: [{ name: "utun4", ip: "100.64.0.2", prefix_len: 32, link_local: false }], bind_ip_missing: false },
  });
  assert.equal(domain.relayAddress(ts), null);
  assert.equal(domain.relayAddress(snapshot()), link.tallyLanAddress(snapshot()).ip);
});

test("R4-08: 번호를 아직 못 읽은 탈리가 있으면 그 번호를 미접속으로 단정하지 않는다", () => {
  const snap = snapshot({ link: { receivers: [receiver("비전홀", 2, [], { tally_unknown: 2 })] } });
  assert.deepEqual(domain.missingNumbers(snap, ui([1, 2])), []);
  assert.equal(domain.numberPresence(snap, 1), "unknown");
  const local = snapshot({ link: { send_enabled: false }, server: { bind_ip: "0.0.0.0", devices: [{ ip: "192.168.219.31", tally_no: null, active_sessions: 1 }] } });
  assert.equal(domain.numberPresence(local, 3), "unknown");
  assert.deepEqual(domain.missingNumbers(local, ui([3])), []);
});

test("R4-08(같은 종류): 보고 전 받는 PC는 탈리 0대로 단정하지 않는다", () => {
  const snap = snapshot({ link: { receivers: [receiver("비전홀", 0, [], { reported: false })] } });
  const d = link.diagramOf(snap);
  assert.notEqual(d.state, "problem", d.problem);
  assert.ok(!link.linkMessages(snap).some((m) => m.title.includes("0대")));
});

test("R4-09: 보내는 PC의 빈 탈리 목록은 받는 PC에서 확인하라고 안내한다", () => {
  const snap = snapshot({ link: { receivers: [receiver("비전홀", 3, [1, 2, 3])] } });
  const hint = link.talliesHint(snap);
  assert.match(hint.empty, /받는 PC/);
  assert.doesNotMatch(hint.empty, /이 PC의 주소/);
});

test("R4-10: PGM·PVW가 함께 켜진 입력은 둘 다 적는다", () => {
  const label = domain.stateLabel(3);
  assert.match(label, /PGM/);
  assert.match(label, /PVW/);
  assert.equal(domain.stateClass(3), "pgm");
});

test("R4-11: 받는 PC 응답이 끊긴 것만으로 그 PC의 탈리가 꺼졌다고 단정하지 않는다", () => {
  const snap = snapshot({ link: { departed: [{ ip: "100.64.0.5", name: "비전홀", at_unix_ms: 1 }] } });
  const m = link.linkMessages(snap).find((x) => x.title.includes("비전홀"));
  assert.ok(m);
  assert.doesNotMatch(m.body, /모두 꺼졌습니다/);
});

// ---- revision 6 재현 ----

test("R5-02: '이 PC로 연결' 후보는 탈리 접속을 실제로 받는 랜 주소만(공통 판정)", () => {
  const addrs = [
    { name: "en0", ip: "192.168.219.20", prefix_len: 24, link_local: false },
    { name: "utun4", ip: "100.64.1.2", prefix_len: 32, link_local: false },
  ];
  const tsBound = snapshot({ server: { bind_ip: "100.64.1.2", devices: [] }, network: { addrs, bind_ip_missing: false } });
  assert.deepEqual(domain.tallyReceivableAddrs(tsBound), [], "Tailscale에만 묶였으면 후보 없음");
  const any = snapshot({ network: { addrs, bind_ip_missing: false } });
  assert.deepEqual(domain.tallyReceivableAddrs(any).map((a) => a.ip), ["192.168.219.20"]);
  assert.equal(domain.relinkSuggestion(any, "192.168.219.20"), "192.168.219.20");
  assert.equal(domain.relinkSuggestion(any, "100.64.1.2"), "192.168.219.20", "찾은 인터페이스가 후보가 아니면 공통 판정");
  assert.equal(domain.relinkSuggestion(tsBound, "192.168.219.20"), "", "판정이 없으면 기본값을 주지 않는다");
});

test("R5-03: 있어야 하는 번호가 모두 확인됐을 때만 '모두 접속'", () => {
  const snap = snapshot({
    link: { send_enabled: false },
    server: { bind_ip: "0.0.0.0", devices: [
      { ip: "192.168.219.31", tally_no: 1, active_sessions: 1 },
      { ip: "192.168.219.32", tally_no: null, active_sessions: 1 },
    ] },
  });
  const summary = domain.expectedSummary(snap, ui([1, 2, 3]));
  assert.deepEqual(summary.confirmed, [1]);
  assert.deepEqual(summary.pending, [2, 3]);
  assert.equal(summary.allConfirmed, false);
});

test("R5-04: 첫 보고 전에는 상태 그림 전체가 '대기'이고 접속 수는 '확인 중'", () => {
  const snap = snapshot({ link: { receivers: [receiver("비전홀", 0, [], { reported: false })] } });
  assert.equal(link.diagramOf(snap).state, "waiting");
  assert.equal(link.receiverTallyText(snap.link.receivers[0]), "확인 중");
  assert.equal(link.remoteTallySummary(snap).text, "확인 중");
});

test("R5-05: 마지막 받는 PC가 끊기면 보내는 PC의 로컬 탈리로 판정하지 않는다(확인 불가)", () => {
  const snap = snapshot({
    link: { receivers: [], departed: [{ ip: "100.64.0.5", name: "비전홀", at_unix_ms: 1 }] },
    server: { bind_ip: "0.0.0.0", devices: [{ ip: "192.168.10.31", tally_no: 1, active_sessions: 1 }] },
  });
  assert.equal(domain.numberPresence(snap, 1), "unknown");
  assert.equal(domain.numberPresence(snap, 2), "unknown");
  assert.deepEqual(domain.missingNumbers(snap, ui([1, 2])), []);
});

test("R5-06: 받는 중이 아니면 예전 상태의 경고를 보이지 않는다", () => {
  const warning = { code: "peer_has_tallies", peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false, count: 1 };
  const snap = snapshot({
    link: {
      send_enabled: false,
      source: { target: { ip: "100.64.0.9", port: 9911 }, state: "reconnecting", peer: null, problem: { ...warning, code: "link_lost", count: null }, warnings: [warning] },
    },
  });
  assert.ok(!link.linkMessages(snap).some((m) => m.id === "link-peer-tallies"));
});

// ---- revision 7 재현 ----
import * as warnings from "../src/lib/warnings.ts";

const departedB = { ip: "100.64.0.6", name: "로비 PC", at_unix_ms: 1 };

test("R6-01: 탈리 서버가 열려 있지 않으면 '이 PC로 연결' 후보·탈리에 넣을 값을 주지 않는다", () => {
  const failed = snapshot({ server: { bind_ip: "0.0.0.0", devices: [], socket: { state: "bind_failed", kind: "addr_in_use", message: "사용 중" }, port: 9910 } });
  assert.deepEqual(domain.tallyReceivableAddrs(failed), []);
  assert.equal(domain.tallyLanAddress(failed).ip, null);
  assert.match(domain.tallyLanAddress(failed).problem, /9910/);
});

test("R6-04: 받는 PC 한 대만 끊겨도 그 PC 때문에 모르는 번호는 미확인", () => {
  const snap = snapshot({ link: { receivers: [receiver("비전홀", 1, [1])], departed: [departedB] } });
  assert.equal(domain.numberPresence(snap, 1), "remote");
  assert.equal(domain.numberPresence(snap, 2), "unknown");
  assert.deepEqual(domain.missingNumbers(snap, ui([1, 2])), []);
});

test("R6-05: 받는 PC가 끊긴 뒤 이 PC에 붙은 탈리로 원격 접속을 보이지 않는다(카드·그림)", () => {
  const snap = snapshot({
    link: { receivers: [], departed: [departedB] },
    server: { bind_ip: "0.0.0.0", devices: [{ ip: "192.168.10.31", tally_no: 1, active_sessions: 1 }] },
  });
  const status = domain.tallyCardStatus(snap, ui([1]), 1);
  assert.notEqual(status.tone, "ok");
  assert.match(status.text, /확인/);
  assert.match(status.local ?? "", /이 PC/);
  const d = link.diagramOf(snap);
  assert.doesNotMatch(d.nodes[3].label, /0대/);
});

test("R6-06: 보내는 PC의 9910 실패는 받는 PC 탈리까지 꺼진다고 하지 않고, 원격 미접속 경고를 가리지 않는다", () => {
  const snap = snapshot({
    server: { bind_ip: "0.0.0.0", devices: [], socket: { state: "bind_failed", kind: "addr_in_use", message: "사용 중" }, port: 9910 },
    link: { receivers: [receiver("비전홀", 1, [1])] },
    address_watch: { conflicts: [], unchecked: [], unchecked_reason: null },
    mapping: { profile_match: "matched", matched_profile_key: null },
    network: { addrs: [{ name: "en0", ip: "192.168.219.20", prefix_len: 24, link_local: false }], bind_ip_missing: false, changed_since_start: false },
  });
  const list = warnings.warningsOf(snap, ui([1, 2]), null);
  const bind = list.find((w) => w.id === "bind");
  assert.ok(bind);
  assert.doesNotMatch(bind.body, /어떤 탈리에도/);
  assert.ok(list.some((w) => w.id === "missing"), "받는 PC가 알려 준 미접속은 그대로 알린다");
});

test("점검: 끊긴 받는 PC가 있으면 탈리 구간을 정상(초록)으로 그리지 않는다", () => {
  const snap = snapshot({ link: { receivers: [receiver("비전홀", 3, [1, 2, 3])], departed: [departedB] } });
  const d = link.diagramOf(snap);
  assert.notEqual(d.edges[2].tone, "ok");
  assert.notEqual(d.nodes[3].tone, "ok");
});

// ---- revision 8 재현 ----

test("R7-03: 보내기 켜짐·받는 PC 0대면 원격 번호는 미확인(이 PC 탈리로 확인·미접속 단정 안 함)", () => {
  const snap = snapshot({
    link: { send_enabled: true, receivers: [], departed: [] },
    server: { bind_ip: "0.0.0.0", devices: [{ ip: "192.168.10.31", tally_no: 1, active_sessions: 1 }] },
  });
  assert.equal(domain.linkRole(snap), "sender");
  assert.equal(domain.numberPresence(snap, 1), "unknown");
  assert.deepEqual(domain.missingNumbers(snap, ui([1, 2])), []);
});

test("R7-03: 보내기를 끄면 끊김 기록이 남아 있어도 바로 단독 운용 판정", () => {
  const snap = snapshot({
    link: { send_enabled: false, receivers: [], departed: [departedB] },
    server: { bind_ip: "0.0.0.0", devices: [{ ip: "192.168.10.31", tally_no: 1, active_sessions: 1 }] },
  });
  assert.equal(domain.linkRole(snap), "none");
  assert.equal(domain.numberPresence(snap, 1), "here");
  assert.equal(domain.tallyCardStatus(snap, ui([1]), 1), null, "이 PC 탈리로 신호 세기 표시");
});

test("R7-06: ATEM 선택 화면도 메인 패널과 같은 받기 상태 글자·색", () => {
  for (const state of ["reconnecting", "stopped", "no_answer", "refused"]) {
    const s = link.sourceStatus({ state, atem_connected: true });
    assert.notEqual(s.tone, "ok", state);
    assert.doesNotMatch(s.text, /^받는 중$/);
  }
  assert.equal(link.sourceStatus({ state: "connected", atem_connected: true }).tone, "ok");
  assert.equal(link.sourceStatus({ state: "connected", atem_connected: false }).tone, "bad");
});

test("점검(R7-05 같은 종류): 오래된 보고의 탈리 수·ATEM 보임은 합계·방향 안내에 쓰지 않는다", () => {
  const stale = receiver("비전홀", 3, [1, 2, 3], { reported: false, sees_atem: true });
  const snap = snapshot({ link: { receivers: [stale] }, atem: { state: "idle", target: null, product_name: null } });
  assert.equal(link.remoteTallyCount(snap), 0);
  assert.equal(link.remoteTallySummary(snap).text, "확인 중");
  const noAtem = link.linkMessages(snap).find((m) => m.id === "link-send-noatem");
  assert.ok(noAtem);
  assert.doesNotMatch(noAtem.body, /네트워크에는 ATEM이 있습니다/);
});

// ---- revision 9 재현 ----

test("R8-03: 보고가 만료된 받는 PC의 번호는 확인됨으로 쓰지 않는다", () => {
  const stale = receiver("비전홀", 1, [3], { reported: false });
  const snap = snapshot({ link: { receivers: [stale] } });
  assert.equal(domain.numberPresence(snap, 3), "unknown");
  assert.equal(domain.expectedSummary(snap, ui([3])).allConfirmed, false);
  assert.deepEqual([...domain.remoteNumbers(snap)], []);
  assert.equal(link.receiverNumbersText(stale), "");
});

test("R8-04: 포트 안내는 실제 받기 대상 포트", () => {
  const source = { target: { ip: "127.0.0.1", port: 19912 }, state: "no_answer", peer: null, problem: null, warnings: [] };
  const snap = snapshot({ link: { send_enabled: false, source } });
  const problem = { code: "looks_like_atem", peer_version: null, peer_proto: null, product_name: "HD8", refused: false, not_tailscale: false, count: null };
  const m = link.problemMessage(problem, snap);
  assert.match(m.body, /UDP 19912/);
  assert.doesNotMatch(m.body + m.fix.join(" "), /UDP 9911\b/);
  const na = link.problemMessage({ ...problem, code: "no_answer" }, snap);
  assert.ok(na.fix.some((f) => f.includes("UDP 19912")));
});

test("R8-05: 출처 자료(입력 수·매핑)가 오기 전에는 미확인", () => {
  const source = { target: { ip: "100.64.0.9", port: 9911 }, state: "handshaking", peer: null, problem: null, warnings: [], input_count: null, table: [], inputs: [] };
  const snap = snapshot({ link: { send_enabled: false, source } });
  assert.equal(domain.sourceDataPending(snap), true);
  assert.equal(domain.inputCount(snap), null);
  const ready = snapshot({ link: { send_enabled: false, source: { ...source, state: "connected", input_count: 8, table: [1, 2, 3, 4, 5, 6, 7, 8] } } });
  assert.equal(domain.sourceDataPending(ready), false);
});

// ---- revision 11 재현 ----

test("R10-04: 같은 IP의 다른 포트 받는 PC 두 대의 경고 키가 겹치지 않는다", () => {
  const a = receiver("A", 1, [1], { port: 50101, version_mismatch: true, app_version: "0.1.9" });
  const b = receiver("B", 1, [2], { port: 50102, version_mismatch: true, app_version: "0.1.9" });
  const ids = link.linkMessages(snapshot({ link: { receivers: [a, b] } })).map((m) => m.id);
  assert.equal(new Set(ids).size, ids.length, ids.join(","));
});


test("R10-07: 그림 끝 상자도 미보고·만료 PC가 있으면 '이상(확인 중)'(요약과 같은 글자)", () => {
  const snap = snapshot({ link: { receivers: [receiver("A", 1, [1]), receiver("B", 2, [2, 3], { port: 50002, reported: false })] } });
  const d = link.diagramOf(snap);
  assert.match(d.nodes[3].label, /이상|확인 중/);
  assert.ok(d.nodes[3].label.includes(link.remoteTallySummary(snap).text));
});

test("R10-04 같은 종류: 경고·주소 목록 키는 어떤 조합에서도 겹치지 않는다", () => {
  const a = receiver("A", 0, [], { port: 50101, version_mismatch: true, app_version: "0.1.9", reported: true });
  const b = receiver("A", 0, [], { port: 50102, version_mismatch: true, app_version: "0.1.9", reported: true });
  const departed = [{ ip: "100.64.0.5", name: "A", at_unix_ms: 7 }, { ip: "100.64.0.5", name: "B", at_unix_ms: 7 }];
  const refusals = [
    { ip: "100.64.0.6", name: "C", code: "chain", peer_version: null, at_unix_ms: 9 },
    { ip: "100.64.0.6", name: "C", code: "version", peer_version: "9.0.0", at_unix_ms: 9 },
  ];
  const ids = link.linkMessages(snapshot({ link: { receivers: [a, b], departed, refusals } })).map((m) => m.id);
  assert.equal(new Set(ids).size, ids.length, ids.join(","));
  const snap = snapshot({});
  snap.network.addrs = [
    { name: "utun4", ip: "100.64.0.9", prefix_len: 32, link_local: false },
    { name: "utun5", ip: "100.64.0.9", prefix_len: 32, link_local: false },
  ];
  assert.deepEqual(link.tailscaleAddrs(snap), ["100.64.0.9"]);
});

// ---- revision 12 재현 ----

function revertedSnap(code, extra = {}) {
  const problem = { code, peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false, count: null, ...extra };
  const reverted = { target: { ip: "100.64.0.31", port: 9911 }, problem, restored: "TallyBridge 100.64.0.9", at_unix_ms: 3 };
  const source = { target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null, warnings: [], atem_connected: true, atem_state: "connected" };
  return snapshot({ link: { send_enabled: false, reverted, source } });
}


test("R11-04: 받는 쪽 그림도 보내는 PC에 붙은 탈리(B4)를 이상으로 그린다", () => {
  const source = { target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null,
    warnings: [{ code: "peer_has_tallies", count: 1, peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false }],
    atem_connected: true, atem_state: "connected", product_name: "HD8", input_count: 8 };
  const snap = snapshot({ link: { send_enabled: false, source }, server: { devices: [{ ip: "192.168.219.31", tally_no: 1, active_sessions: 2 }] } });
  const d = link.diagramOf(snap);
  assert.notEqual(d.state, "ok");
  assert.notEqual(d.nodes[1].tone, "ok");
  assert.match(d.problem, /보내는 PC/);
  assert.ok(link.linkMessages(snap).some((m) => m.id === "link-peer-tallies"));
});

test("R11-05: 마지막 선도 알려진 합계를 유지한다(보고 1대 + 미보고 1대)", () => {
  const snap = snapshot({ link: { receivers: [receiver("A", 1, [1]), receiver("B", 0, [], { port: 50002, reported: false })] } });
  const d = link.diagramOf(snap);
  const summary = link.remoteTallySummary(snap).text;
  assert.equal(d.edges[2].text, summary);
  assert.ok(d.nodes[3].label.includes(summary));
});

// ---- revision 13 재현 ----

const ALL_CODES = ["self_address", "looks_like_atem", "no_answer", "peer_receiving", "loop", "version_incompatible", "full", "kicked", "link_lost",
  "peer_no_atem", "peer_atem_lost", "peer_has_tallies", "many_receivers", "version_mismatch", "source_now_receiving", "send_disabled", "not_tally_bridge"];

test("R12-03: 보내는 PC 화면의 B1(ATEM 없음)은 보내는 쪽 안내", () => {
  const snap = snapshot({ atem: { state: "idle", target: null, product_name: null }, link: { receivers: [receiver("비전홀", 2, [1, 2])] } });
  const m = link.linkMessages(snap).find((x) => x.id === "link-send-noatem");
  assert.ok(m);
  assert.ok(!m.fix.some((f) => f.includes("이 PC에서 '받기 끊기'")), m.fix.join(" / "));
  assert.ok(m.fix.some((f) => f.includes("메인") && f.includes("ATEM")), "이 PC가 ATEM 옆이면 메인에서 ATEM 연결");
  assert.ok(m.fix.some((f) => f.includes("받기 끊기") && f.includes("비전홀")), "상대 쪽 ATEM이면 상대에서 받기 끊고 역할 바꾸기");
});


test("R12-04 같은 종류: 보내는 쪽 거절 기록도 원인별 해결 방법", () => {
  for (const code of ALL_CODES) {
    const snap = snapshot({ link: { refusals: [{ ip: "100.64.0.7", name: "로비 PC", code, peer_version: "0.3.0", at_unix_ms: 1 }] } });
    const m = link.linkMessages(snap).find((x) => x.id.startsWith("link-refused"));
    assert.ok(m.fix.length > 0, `${code}: 해결 방법 없음`);
  }
});

// ---- revision 14 재현 ----

test("R13-02: 받는 중의 송출 기준은 보내는 PC의 기준(모르면 확인 중), 로컬 설정과 구분", () => {
  const src = (mode) => ({ target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null, warnings: [], atem_connected: true, atem_state: "connected", mode });
  const me1 = snapshot({ mode: "tlin", link: { send_enabled: false, source: src("me1") } });
  assert.deepEqual(domain.currentMode(me1), { text: "M/E 1만", remote: true, pending: false });
  const unknown = snapshot({ mode: "tlin", link: { send_enabled: false, source: src(null) } });
  assert.deepEqual(domain.currentMode(unknown), { text: "확인 중", remote: true, pending: true });
  const local = snapshot({ mode: "me1" });
  assert.deepEqual(domain.currentMode(local), { text: "M/E 1만", remote: false, pending: false });
});


test("R13-03: 보내기 꺼짐 거절 안내는 받는 PC가 재시도 중인지/되돌아갔는지 구분하고 저절로 연결된다고 단정하지 않는다", () => {
  const refusal = (age) => ({ ip: "100.64.0.7", name: "비전홀 PC", code: "send_disabled", peer_version: null, at_unix_ms: 1, age_ms: age, count: 3 });
  for (const age of [1000, 60000]) {
    const m = link.linkMessages(snapshot({ link: { send_enabled: false, refusals: [refusal(age)] } })).find((x) => x.id.startsWith("link-refused"));
    const all = [m.body, ...m.fix].join(" / ");
    assert.doesNotMatch(all, /누르면 (그 PC가 )?몇 초 안에 저절로 연결됩니다|누르면 연결됩니다/, all);
    assert.ok(m.fix.some((f) => f.includes("보내기 켜기")), all);
    assert.ok(m.fix.some((f) => f.includes("다시 넣고") && f.includes("받기 시작")), "되돌아간 경우: 그 PC에서 다시 선택");
  }
  const recent = link.linkMessages(snapshot({ link: { send_enabled: false, refusals: [refusal(1000)] } })).find((x) => x.id.startsWith("link-refused"));
  const stale = link.linkMessages(snapshot({ link: { send_enabled: false, refusals: [refusal(60000)] } })).find((x) => x.id.startsWith("link-refused"));
  // revision 15(R14-03): 같은 요청을 다시 보낸 기록(count ≥ 2)이 최근일 때만 재시도 중이라고 말한다.
  assert.match(recent.fix.join(" "), /같은 요청을 다시 보내고 있습니다/);
  assert.match(stale.fix.join(" "), /다시 요청할지는 이 PC에서 알 수 없습니다/);
});


// ---- revision 15 재현 ----


test("R14-02: 받는 중인 PC도 자기에게 온 거절 기록(연쇄 요청)과 해결 방법을 본다", () => {
  const src = { target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null, warnings: [], atem_connected: true, atem_state: "connected" };
  const refusal = { ip: "100.64.0.33", name: "교육관 PC", code: "peer_receiving", peer_version: null, at_unix_ms: 1, age_ms: 500, count: 1 };
  const snap = snapshot({ link: { send_enabled: false, source: src, refusals: [refusal] }, server: { devices: [{ ip: "192.168.219.31", tally_no: 1, active_sessions: 1 }] } });
  const m = link.linkMessages(snap).find((x) => x.id.startsWith("link-refused"));
  assert.ok(m, "거절 기록이 보인다");
  assert.ok(m.fix.some((f) => f.includes("ATEM에 직접 연결된 PC")), m.fix.join(" / "));
});

test("R14-03: 보내기를 켠 뒤에도 거절됐던 받는 PC별 수동 복구 안내를 그 PC가 붙거나 만료될 때까지 보이고, 재요청을 단정하지 않는다", () => {
  const first = { ip: "100.64.0.7", name: "비전홀 PC", code: "send_disabled", peer_version: null, at_unix_ms: 1, age_ms: 300, count: 1, install: "00000000000000aa" };
  const off = link.linkMessages(snapshot({ link: { send_enabled: false, refusals: [first] } })).find((x) => x.id.startsWith("link-refused"));
  assert.doesNotMatch(off.fix.join(" "), /다시 붙으려는 중/, "처음 요청을 재요청으로 단정하지 않는다");
  const on = link.linkMessages(snapshot({ link: { send_enabled: true, refusals: [first] } })).find((x) => x.id.startsWith("link-refused"));
  assert.ok(on, "켠 뒤에도 그 PC 안내가 남는다");
  assert.ok(on.fix.some((f) => f.includes("다시 넣고") && f.includes("받기 시작")), on.fix.join(" / "));
  assert.doesNotMatch([on.title, on.body, ...on.fix].join(" "), /저절로 연결됩니다|다시 붙으려는 중/);
  const joined = snapshot({ link: { send_enabled: true, refusals: [first], receivers: [receiver("비전홀 PC", 2, [1, 2], { ip: "100.64.0.7", install: "00000000000000aa" })] } });
  assert.ok(!link.linkMessages(joined).some((x) => x.id.startsWith("link-refused")), "그 PC가 붙으면 사라진다");
});

test("R14-02 같은 종류: 같은 주소의 다른 PC가 붙어 있어도 그 PC 이름의 거절 기록은 숨기지 않는다", () => {
  const refusal = { ip: "100.64.0.7", name: "새 버전 PC", code: "version_incompatible", peer_version: "0.2.0", at_unix_ms: 1, age_ms: 100, count: 1 };
  const snap = snapshot({ link: { refusals: [refusal], receivers: [receiver("비전홀 PC", 2, [1, 2], { ip: "100.64.0.7" })] } });
  assert.ok(link.linkMessages(snap).some((m) => m.id.startsWith("link-refused")));
});

// ---- revision 16 재현 ----
import { readdirSync, readFileSync } from "node:fs";

test("R15-01: 같은 출처 중복 판정을 화면 사본으로 하지 않는다(엔진 결과 kept로 안내)", () => {
  const src = readFileSync(new URL("../src/lib/linkActions.ts", import.meta.url), "utf8");
  assert.doesNotMatch(src, /sameSource(Connected|Pending)\(/, "화면 사본으로 명령을 버리지 않는다");
  assert.match(src, /\.kept/, "엔진이 돌려준 결과로 '그대로 유지'를 안내한다");
});

// 어떤 PC를 보내는 쪽으로 바꾸는 안내(ATEM 옆 PC·보내는 쪽). ATEM에 직접 붙여 자기 탈리를 쓰는 안내는 해당하지 않는다.
const SENDER_STEPS = (fix) => fix.some((f) => f.includes("보내기 켜기")) && fix.some((f) => /다시 (넣|받)|받기 시작/.test(f));
const switchesRole = (fix) => fix.some((f) => f.includes("받기 끊기") && (f.includes("ATEM 옆") || f.includes("보내는 쪽")));

test("R15-02: 방향 전환·연쇄 정정 안내는 받기 끊기 → ATEM 연결 → 보내기 켜기 → 요청한 PC에서 다시 받기를 모두 담는다", () => {
  const src = { target: { ip: "100.64.0.9", port: 9911 }, state: "refused", peer: { name: "교육관 PC" }, problem: null, warnings: [], atem_connected: false, atem_state: null };
  for (const code of ALL_CODES) {
    const snap = snapshot({ link: { send_enabled: false, source: { ...src, problem: { code, peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false, count: null } } } });
    for (const m of link.linkMessages(snap)) if (switchesRole(m.fix)) assert.ok(SENDER_STEPS(m.fix), `${code}/${m.id}: ${m.fix.join(" / ")}`);
  }
});

test("R15-03: 이 PC가 받는 중이면 거절 기록 안내는 다시 요청해도 연결될 수 없음과 올바른 출처를 말한다", () => {
  const src = { target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null, warnings: [], atem_connected: true, atem_state: "connected" };
  const refusal = { ip: "100.64.0.7", name: "로비 PC", code: "send_disabled", peer_version: null, at_unix_ms: 1, age_ms: 300, count: 1, install: "00000000000000aa" };
  const snap = snapshot({ link: { send_enabled: true, source: src, refusals: [refusal] }, server: { devices: [{ ip: "192.168.219.31", tally_no: 1, active_sessions: 1 }] } });
  const m = link.linkMessages(snap).find((x) => x.id.startsWith("link-refused"));
  const all = [m.title, m.body, ...m.fix].join(" / ");
  assert.doesNotMatch(all, /다시 요청하면 아래 받는 PC 목록에 나타나/, all);
  assert.match(all, /받는 중이라/);
  assert.ok(m.fix.some((f) => f.includes("ATEM에 직접 연결된 PC")), all);
});

test("R15-04: 거절 기록과 접속 목록은 설치 번호로 같은 PC를 본다(다른 경로로 붙으면 숨기고, 같은 주소·이름의 다른 PC는 남긴다)", () => {
  const refusal = { ip: "100.64.0.7", name: "비전홀 PC", code: "send_disabled", peer_version: null, at_unix_ms: 1, age_ms: 300, count: 1, install: "00000000000000aa" };
  const viaLan = snapshot({ link: { send_enabled: true, refusals: [refusal], receivers: [receiver("비전홀 PC", 2, [1, 2], { ip: "192.168.219.40", install: "00000000000000aa" })] } });
  assert.ok(!link.linkMessages(viaLan).some((x) => x.id.startsWith("link-refused")), "같은 PC가 LAN으로 붙으면 사라진다");
  const other = snapshot({ link: { send_enabled: true, refusals: [refusal], receivers: [receiver("비전홀 PC", 2, [1, 2], { ip: "100.64.0.7", install: "00000000000000bb" })] } });
  assert.ok(link.linkMessages(other).some((x) => x.id.startsWith("link-refused")), "주소·이름이 같아도 다른 PC면 남는다");
});

test("R15-03 같은 종류: 받는 중에는 사라진 받는 PC 안내도 실행할 수 있는 조치만", () => {
  const src = { target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null, warnings: [], atem_connected: true, atem_state: "connected" };
  const snap = snapshot({ link: { send_enabled: false, source: src, departed: [{ ip: "100.64.0.5", name: "로비 PC", at_unix_ms: 3 }] }, server: { devices: [{ ip: "192.168.219.31", tally_no: 1, active_sessions: 1 }] } });
  const m = link.linkMessages(snap).find((x) => x.id.startsWith("link-departed"));
  assert.ok(m.fix.some((f) => f.includes("다시 붙을 수 없습니다")), m.fix.join(" / "));
  assert.ok(SENDER_STEPS(m.fix));
});

// ---- revision 17 재현 ----

test("R16-03: 거절 안내는 원인 조합(역할+버전, 보내기 꺼짐+버전)을 모두 해결 단계에 넣는다", () => {
  const src = { target: { ip: "100.64.0.9", port: 9911 }, state: "connected", peer: { name: "청년부 맥미니" }, problem: null, warnings: [], atem_connected: true, atem_state: "connected" };
  const version = { ip: "100.64.0.7", name: "로비 PC", code: "version_incompatible", peer_version: "0.3.0", at_unix_ms: 1, age_ms: 300, count: 1, install: "00000000000000aa" };
  const receiving = snapshot({ link: { send_enabled: true, source: src, refusals: [version] }, server: { devices: [{ ip: "192.168.219.31", tally_no: 1, active_sessions: 1 }] } });
  const m = link.linkMessages(receiving).find((x) => x.id.startsWith("link-refused"));
  assert.ok(m.fix.some((f) => f.includes("같은 빌드") && f.includes("0.3.0")), m.fix.join(" / "));
  assert.ok(SENDER_STEPS(m.fix), "역할 전환 단계도 함께");
  const off = link.linkMessages(snapshot({ link: { send_enabled: false, refusals: [version] } })).find((x) => x.id.startsWith("link-refused"));
  assert.ok(off.fix.some((f) => f.includes("같은 빌드")), off.fix.join(" / "));
  assert.ok(off.fix.some((f) => f.includes("보내기 켜기")), "보내기도 꺼져 있으면 그 단계도");
});



test("R16-04: 확인창을 여는 선택은 취소하면 실제 값으로 표시를 되돌린다", () => {
  for (const [f, name] of [["../src/views/NetworkView.svelte", "bind"], ["../src/views/SettingsView.svelte", "mode"]]) {
    const src = readFileSync(new URL(f, import.meta.url), "utf8");
    assert.match(src, new RegExp(`cancel: \\(\\) => showRadio\\("${name}"`), f);
    assert.match(src, /type="radio" name="[a-z]+" value=/, `${f}: 라디오에 값이 있어야 되돌릴 수 있다`);
  }
  const dialog = readFileSync(new URL("../src/components/ConfirmDialog.svelte", import.meta.url), "utf8");
  assert.match(dialog, /request\?\.cancel\?\.\(\)/);
});


// ---- revision 19: 단순화(저절로 되돌리지 않음, 확인 시점에 대상 확인) ----

test("R19: 새 출처가 거절되면 그 출처의 원인별 해결 방법을 보인다(되돌림 안내는 없다)", () => {
  const src = (code, extra = {}) => ({
    target: { ip: "100.64.0.31", port: 9911 }, state: "refused", peer: { name: "교육관 PC" }, warnings: [], atem_connected: false, atem_state: null,
    problem: { code, peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false, count: null, ...extra },
  });
  const chain = link.linkMessages(snapshot({ link: { send_enabled: false, source: src("peer_receiving"), previous: { source: { kind: "atem", ip: "192.0.2.1", port: 9910 }, label: "HD8 (192.0.2.1)" } } }));
  const m = chain.find((x) => x.id === "link-chain");
  assert.ok(m.fix.some((f) => f.includes("ATEM이 연결된 PC의 주소")), m.fix.join(" / "));
  assert.ok(!chain.some((x) => x.id.startsWith("link-reverted")), "되돌림 안내 없음");
  const off = link.linkMessages(snapshot({ link: { send_enabled: false, source: src("send_disabled") } })).find((x) => x.id === "link-send-off");
  assert.ok(off.fix.some((f) => f.includes("보내기 켜기")));
  const version = link.linkMessages(snapshot({ link: { send_enabled: false, source: src("version_incompatible", { peer_version: "0.3.0" }) } })).find((x) => x.id === "link-version");
  assert.ok(version.fix.some((f) => f.includes("같은 버전")));
});

test("R19: 확인창을 거치는 명령은 확인창이 가리킨 대상을 함께 싣는다(엔진이 확인 시점에 그대로일 때만 실행)", () => {
  const api = readFileSync(new URL("../src/lib/api.ts", import.meta.url), "utf8");
  for (const [name, arg] of [["connect", "from: SourceRef"], ["disconnect", "from: SourceRef"], ["connectLink", "from: SourceRef"], ["kickLinkReceiver", "install: string"], ["setMode", "receiving: boolean"], ["setMappingEntry", "device: string"], ["resetMapping", "device: string"], ["setBind", "from: string"], ["setExpected", "device: string"], ["setAlias", "device: string"], ["setCardFilter", "device: string"]]) {
    assert.match(api, new RegExp(`\\n  ${name}: \\([^)]*${arg.replace(/[()]/g, "")}`), `${name}: ${arg}`);
  }
  assert.doesNotMatch(api, /version/, "상태 버전은 없앴다");
});

test("R19: 출처 바꾸기는 확인창(바꾸는 동안 탈리가 꺼집니다)을 거치고, 보내기 끄기 문구는 지금과 이후의 모든 받는 PC를 말한다", () => {
  const actions = readFileSync(new URL("../src/lib/linkActions.ts", import.meta.url), "utf8");
  assert.match(actions, /바꾸는 동안 이 PC의 탈리가 꺼집니다/);
  assert.match(actions, /확인하는 사이 붙은 PC를 포함해 이 PC에서 받는 모든 PC/);
  assert.match(actions, /저절로 되돌리지 않습니다/);
  assert.doesNotMatch(actions, /needs_confirm|control_version/);
});

// ---- revision 20 ----

function sources(dir) {
  const out = [];
  for (const name of readdirSync(new URL(dir, import.meta.url), { withFileTypes: true })) {
    const path = `${dir}/${name.name}`;
    if (name.isDirectory()) out.push(...sources(path));
    else if (/\.(ts|svelte)$/.test(name.name)) out.push([path, readFileSync(new URL(path, import.meta.url), "utf8")]);
  }
  return out;
}

test("R19-03: '이전 출처로 다시 연결'은 공통 컴포넌트 하나뿐이고 링크·ATEM 실패 화면이 모두 그것을 쓴다", () => {
  const files = sources("../src").filter(([p]) => !p.includes("qa"));
  const own = files.filter(([p, s]) => s.includes("data-reconnect-previous") && !p.endsWith("PreviousSourceButton.svelte"));
  assert.deepEqual(own.map(([p]) => p), [], "다른 곳에 따로 만든 버튼이 없다");
  const main = files.find(([p]) => p.endsWith("MainView.svelte"))[1];
  assert.ok((main.match(/<PreviousSourceButton \/>/g) ?? []).length >= 2, "메인: 링크 실패와 ATEM 실패 화면");
  const link = files.find(([p]) => p.endsWith("LinkView.svelte"))[1];
  assert.match(link, /data-recovery[\s\S]*?<PreviousSourceButton \/>/);
});

test("R19-04: 장비별 화면 설정을 받는 응답은 모두 acceptUi 하나로만 반영한다", () => {
  for (const [path, src] of sources("../src")) {
    assert.doesNotMatch(src, /\bapp\.ui\s*=(?!=)|this\.ui\s*=(?!=)/, `${path}: 화면 설정 직접 대입`);
    if (!path.endsWith("state.svelte.ts")) assert.doesNotMatch(src, /rawUi\s*=(?!=)/, `${path}: rawUi 직접 대입`);
  }
  const state = readFileSync(new URL("../src/lib/state.svelte.ts", import.meta.url), "utf8");
  assert.equal((state.match(/this\.rawUi\s*=(?!=)/g) ?? []).length, 1, "rawUi는 acceptUi 안에서만 바뀐다");
  assert.match(state, /acceptUi\(ui[^)]*\)[^{]*\{[\s\S]*?ui\.device_key !== deviceKeyOf\(this\.snapshot\)/);
});

test("R19-05: 끊기 결과는 엔진이 돌려준 요청 번호로 찾는다(시각으로 짝짓지 않는다)", () => {
  const state = readFileSync(new URL("../src/lib/state.svelte.ts", import.meta.url), "utf8");
  const settle = state.slice(state.indexOf("settleKicks(snapshot"), state.indexOf("get uiForCurrentDevice"));
  assert.match(settle, /kick\.request === request/);
  assert.doesNotMatch(settle, /at_unix_ms|Date\.now/);
  const actions = readFileSync(new URL("../src/lib/linkActions.ts", import.meta.url), "utf8");
  assert.match(actions, /outcome\.request/);
});

test("R19-02: 보내는 중인 PC에서 받기로 바꾸는 확인창은 받는 PC들의 끊김과 다시 받을 수 없음을 말한다", () => {
  const actions = readFileSync(new URL("../src/lib/linkActions.ts", import.meta.url), "utf8");
  assert.match(actions, /연결이 모두 끊겨 그 PC들의 탈리가 꺼집니다/);
  assert.match(actions, /어떤 PC도 이 PC에서 다시 받을 수 없습니다/);
  assert.match(actions, /from\.kind === "none" && !sending/, "출처가 없어도 보내는 중이면 확인받는다");
});

// ---- revision 21 ----

const prevA = { source: { kind: "link", ip: "100.64.0.9", port: 9911 }, label: "청년부 맥미니" };

test("R20-05: 복구 버튼은 이전 출처가 있고 지금 연결이 실패·대기 중이면 역할과 무관하게 보인다(초기 동기화 중 포함)", () => {
  // 보내기 켜진 PC(보내는 쪽 역할)가 ATEM B로 바꿨는데 B가 동기화 중에 멈춤.
  const stalled = snapshot({ atem: { state: "syncing", target: { ip: "192.0.2.7", port: 9910 }, product_name: "ATEM Mini Pro" }, link: { previous: prevA } });
  assert.equal(domain.recoveryOffer(stalled)?.label, "청년부 맥미니");
  const failingLink = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA, source: { state: "refused", target: { ip: "100.64.0.31", port: 9911 } } } });
  assert.ok(domain.recoveryOffer(failingLink));
  assert.equal(domain.recoveryOffer(snapshot({ link: { previous: prevA } })), null, "지금 연결이 정상이면 없음");
  assert.equal(domain.recoveryOffer(snapshot({ atem: { state: "disconnected", target: null } , link: { previous: prevA } })), null, "사용자가 끊어 아무 출처도 없으면 없음");
  const view = readFileSync(new URL("../src/views/LinkView.svelte", import.meta.url), "utf8");
  assert.ok(view.indexOf("data-recovery") < view.indexOf('{#if side === "sender"}'), "역할 탭 밖(위)에 있다");
});

test("R20-06: 확인창은 바꾼 뒤 실제로 생기는 복구 버튼만 말한다", () => {
  const none = { kind: "none" };
  // 처음 실행한 PC: ATEM 없이 보내기만 켬 → 이전 출처 없음.
  const first = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: null } });
  assert.equal(link.previousAfterSwitch(first, none, "100.64.0.31"), "none");
  // 정상 ATEM에서 바꾸면 그 ATEM.
  assert.deepEqual(link.previousAfterSwitch(snapshot(), { kind: "atem", ip: "192.168.10.240", port: 9910 }, "100.64.0.31"), { label: "ATEM(HD8)" });
  // 실패 중인 링크 B에서 이전 출처 A 주소로 바꾸면 A가 지금 출처가 되므로 버튼 없음.
  const failing = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA, source: { state: "refused", target: { ip: "100.64.0.31", port: 9911 } } } });
  assert.equal(link.previousAfterSwitch(failing, { kind: "link", ip: "100.64.0.31", port: 9911 }, "100.64.0.9"), "maybe");
  // 출처가 없으면(연결될 것이 없어 엔진의 기억이 바뀌지 않는다) 이름을 단정한다.
  const idle = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA } });
  assert.deepEqual(link.previousAfterSwitch(idle, { kind: "none" }, "100.64.0.50"), { label: "청년부 맥미니" });
  assert.equal(link.previousAfterSwitch(idle, { kind: "none" }, "100.64.0.9"), "none");
  assert.equal(link.previousAfterSwitch(failing, { kind: "link", ip: "100.64.0.31", port: 9911 }, "100.64.0.50"), "maybe");
  const actions = readFileSync(new URL("../src/lib/linkActions.ts", import.meta.url), "utf8");
  assert.match(actions, /되돌아갈 이전 출처가 없으니/);
});

test("R20-02·04: 끊기 대기는 결과를 놓쳐도 끝나고, 화면 설정 재요청은 화면 스냅샷 하나당 한 번", () => {
  const state = readFileSync(new URL("../src/lib/state.svelte.ts", import.meta.url), "utf8");
  assert.match(state, /startKick\(request: number, install: string\)[\s\S]*?setTimeout\([\s\S]*?KICK_WAIT_MS\)/);
  assert.match(state, /if \(this\.uiRequestedFor === this\.snapshotSeq\) return;/);
  assert.doesNotMatch(state, /uiFetching/);
});

// ---- revision 22 ----

test("R21-01: 정상이던 링크 A가 끊겨 재연결 중일 때 바꾸면(A는 지금 출처라 previous에 숨음) 확인창은 단정하지 않고 조건부로 안내한다", () => {
  const aTarget = { ip: "100.64.0.9", port: 9911 };
  // 바꾸기 전: A 재연결 중, 엔진은 A를 기억하지만 지금 출처라 previous는 비어 있다.
  const before = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: null, source: { state: "reconnecting", target: aTarget } } });
  assert.equal(link.previousAfterSwitch(before, { kind: "link", ...aTarget }, "100.64.0.31"), "maybe");
  // 바꾼 뒤(B 무응답): 엔진이 A를 previous로 알린다 → 버튼이 생긴다. 확인창의 조건부 안내와 맞는다.
  const after = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA, source: { state: "connecting", target: { ip: "100.64.0.31", port: 9911 } } } });
  assert.equal(domain.recoveryOffer(after)?.label, "청년부 맥미니");
  const actions = readFileSync(new URL("../src/lib/linkActions.ts", import.meta.url), "utf8");
  assert.match(actions, /'이전 출처로 다시 연결' 버튼이 보이면 눌러/);
});

// ---- revision 23 ----

test("R22-01: 지금 출처가 연결 대기 중이면 이전 출처가 보여도 이름을 단정하지 않는다(확인창을 읽는 사이 연결되면 바뀐다)", () => {
  // 이전 정상 출처 A, 지금 B에 연결하는 중 → A로 바꾸는 확인창.
  const connecting = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA, source: { state: "connecting", target: { ip: "100.64.0.31", port: 9911 } } } });
  assert.equal(link.previousAfterSwitch(connecting, { kind: "link", ip: "100.64.0.31", port: 9911 }, "100.64.0.9"), "maybe");
  for (const state of ["handshaking", "reconnecting", "refused", "stopped"]) {
    const s = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA, source: { state, target: { ip: "100.64.0.31", port: 9911 } } } });
    assert.equal(link.previousAfterSwitch(s, { kind: "link", ip: "100.64.0.31", port: 9911 }, "100.64.0.50"), "maybe", state);
  }
  // ATEM이 동기화 중이어도 같다.
  const syncing = snapshot({ atem: { state: "syncing", target: { ip: "192.0.2.7", port: 9910 }, product_name: "ATEM Mini Pro" }, link: { previous: prevA } });
  assert.equal(link.previousAfterSwitch(syncing, { kind: "atem", ip: "192.0.2.7", port: 9910 }, "100.64.0.50"), "maybe");
  // 정상 연결 중일 때만 이름을 단정한다.
  const live = snapshot({ atem: { state: "disconnected", target: null }, link: { previous: prevA, source: { state: "connected", peer: { name: "본당 PC" }, target: { ip: "100.64.0.31", port: 9911 } } } });
  assert.deepEqual(link.previousAfterSwitch(live, { kind: "link", ip: "100.64.0.31", port: 9911 }, "100.64.0.9"), { label: "다른 TallyBridge(본당 PC)" });
});

// ---- revision 28 ----

test("R27-03: 상대 앱 버전을 모르면 확인된 연동 방식 번호를 양쪽 화면에 보인다", () => {
  const src = {
    target: { ip: "100.64.0.31", port: 9911 }, state: "refused", peer: null, warnings: [], atem_connected: false, atem_state: null,
    problem: { code: "version_incompatible", peer_version: null, peer_proto: 9, product_name: null, refused: false, not_tailscale: false, count: null },
  };
  const receiver = link.linkMessages(snapshot({ link: { send_enabled: false, proto_version: 3, app_version: "0.1.0", source: src } }));
  const version = receiver.find((m) => m.id === "link-version");
  assert.match(version.body, /상대 연동 방식 9/, version.body);
  assert.match(version.body, /이 PC 0\.1\.0\(연동 방식 3\)/, version.body);
  assert.doesNotMatch(version.body, /알 수 없음/);
  // 보내는 쪽 거절 기록도 번호를 보인다.
  const refused = link.linkMessages(snapshot({ link: { proto_version: 3, refusals: [{ ip: "100.64.0.9", name: null, code: "version_incompatible", peer_version: null, peer_proto: 9, at_unix_ms: 1, age_ms: 10, count: 1 }] } }));
  const row = refused.find((m) => m.id.startsWith("link-refused-"));
  assert.match(row.body, /그 PC 버전 연동 방식 9/, row.body);
  assert.ok(row.fix.some((f) => f.includes("그 PC 연동 방식 9")), row.fix.join(" / "));
  assert.equal(link.peerVersionText("0.3.0", 4), "0.3.0(연동 방식 4)");
  assert.equal(link.peerVersionText(null, null), "알 수 없음");
});
