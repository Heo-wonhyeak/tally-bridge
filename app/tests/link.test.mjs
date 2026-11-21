// 두 대 연결 화면 판정(상태 그림·랜 주소·안내 문구). node --test tests/ 로 실행한다.
import { test } from "node:test";
import assert from "node:assert/strict";
import { diagramOf, linkMessages, problemMessage, tallyLanAddress } from "../src/lib/link.ts";

function receiver(name, ip, tallies) {
  return {
    ip,
    port: 50000,
    name,
    app_version: "0.2.0",
    proto_version: 1,
    version_mismatch: false,
    tally_count: tallies,
    tally_numbers: Array.from({ length: tallies }, (_, i) => i + 1),
    tally_unknown: 0,
    reported: true,
    sees_atem: false,
    connected_unix_ms: 0,
    last_recv_age_ms: 100,
    resend_count: 0,
  };
}

function snapshot(over = {}) {
  return {
    atem: { state: "connected", target: { ip: "192.168.10.240" }, product_name: "ATEM Television Studio HD8 ISO" },
    server: { bind_ip: "0.0.0.0", devices: [], socket: { state: "listening" }, port: 9910 },
    network: {
      addrs: [
        { name: "en0", ip: "192.168.219.20", prefix_len: 24, link_local: false },
        { name: "utun4", ip: "100.64.1.2", prefix_len: 32, link_local: false },
      ],
    },
    discovery: { candidates: [] },
    link: {
      send_enabled: true,
      socket: { state: "listening" },
      port: 9911,
      name: "청년부 맥미니",
      app_version: "0.2.0",
      receivers: [],
      refusals: [],
      departed: [],
      reverted: null,
      source: null,
      ...(over.link ?? {}),
    },
    ...Object.fromEntries(Object.entries(over).filter(([k]) => k !== "link")),
  };
}

test("보내는 쪽 포트 열기 실패는 문제 구간으로 그린다(연결 대기 아님)", () => {
  const snap = snapshot({
    link: { socket: { state: "bind_failed", kind: "addr_in_use", message: "UDP 9911을 다른 프로그램이 씀" } },
  });
  const d = diagramOf(snap);
  assert.equal(d.state, "problem");
  assert.equal(d.nodes[1].tone, "bad");
  assert.equal(d.edges[1].tone, "bad");
  assert.match(d.problem, /포트/);
});

test("받는 PC 하나라도 탈리 0대면 문제 구간이고 그 PC 이름을 적는다", () => {
  const snap = snapshot({ link: { receivers: [receiver("A PC", "100.64.0.5", 3), receiver("B PC", "100.64.0.6", 0)] } });
  const d = diagramOf(snap);
  assert.equal(d.state, "problem");
  assert.equal(d.edges[2].tone, "warn");
  assert.match(d.problem, /B PC/);
  assert.doesNotMatch(d.problem, /A PC/);
  assert.match(d.nodes[3].sub, /B PC/);
  // 같은 입력에서 안내 문구도 B의 0대를 알린다(그림과 문구가 어긋나지 않는다).
  assert.ok(linkMessages(snap).some((m) => m.title.includes("B PC") && m.title.includes("0대")));
});

test("모든 받는 PC에 탈리가 있으면 정상", () => {
  const snap = snapshot({ link: { receivers: [receiver("A PC", "100.64.0.5", 3)] } });
  assert.equal(diagramOf(snap).state, "ok");
});

test("탈리용 랜 주소: Tailscale 바인딩이면 주소 대신 바꿀 곳을 알린다", () => {
  const tailscaleBound = snapshot({ server: { bind_ip: "100.64.1.2", devices: [], socket: { state: "listening" }, port: 9910 } });
  const r = tallyLanAddress(tailscaleBound);
  assert.equal(r.ip, null);
  assert.match(r.problem, /모든 네트워크/);
  assert.equal(tallyLanAddress(snapshot()).ip, "192.168.219.20");
  const onlyTailscale = snapshot({ network: { addrs: [{ name: "utun4", ip: "100.64.1.2", prefix_len: 32, link_local: false }] } });
  assert.equal(tallyLanAddress(onlyTailscale).ip, null, "100.x로 대체하지 않는다");
  const lanBound = snapshot({ server: { bind_ip: "192.168.219.20", devices: [], socket: { state: "listening" }, port: 9910 } });
  assert.equal(tallyLanAddress(lanBound).ip, "192.168.219.20");
});

test("처음 쓰는 주소에서 답이 없으면 ATEM 직접 연결도 해결 방법에 넣는다", () => {
  const snap = snapshot({
    link: {
      send_enabled: false,
      source: { target: { ip: "192.168.10.77", port: 9911 }, peer: null },
    },
  });
  const message = problemMessage(
    { code: "no_answer", peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false, count: null },
    snap,
  );
  assert.ok(message.fix.some((f) => f.includes("IP 주소로 직접 연결")));
  const lost = problemMessage(
    { code: "link_lost", peer_version: null, peer_proto: null, product_name: null, refused: false, not_tailscale: false, count: null },
    snap,
  );
  assert.ok(!lost.fix.some((f) => f.includes("IP 주소로 직접 연결")), "받다가 끊긴 것은 주소 문제가 아니다");
});
