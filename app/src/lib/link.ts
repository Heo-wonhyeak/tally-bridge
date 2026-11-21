// PC 두 대 연결(TallyBridge → TallyBridge, Tailscale)의 화면 판정과 문장.
// 엔진은 문제의 종류(code)와 값만 주고, 문장·해결 방법은 모두 이 파일에서 만든다.
// 확장자를 붙여 node 시험(tests/*.test.mjs)에서도 그대로 읽힌다.
import { isTailscale, linkRole, tallyLanAddress } from "./domain.ts";
import type { LinkProblem, LinkReceiver, LinkRefusal, LinkSource, Snapshot, SourceRef } from "./types";

// 랜 주소·Tailscale 판정은 모든 화면이 domain.ts의 같은 함수를 쓴다.
export { isTailscale, tallyLanAddress };

/** 이 PC의 지금 역할. */
export type LinkRole = "sender" | "receiver" | "none";

/** 연결 도우미에서 고르는 쪽. */
export type LinkSide = "sender" | "receiver";

export interface LinkMessage {
  id: string;
  /** red = 탈리 불이 꺼졌거나 틀릴 수 있음, yellow = 확인 필요. */
  kind: "red" | "yellow";
  title: string;
  body: string;
  /** 해결 방법(순서대로). */
  fix: string[];
}

/** 이 PC의 역할([`linkRole`]과 같은 판정). */
export function roleOf(snapshot: Snapshot): LinkRole {
  return linkRole(snapshot);
}

/** 받는 쪽 출처 상태의 글자와 색. 메인 패널·ATEM 선택 화면·사이드바가 모두 이것을 쓴다. */
export function sourceStatus(source: Pick<LinkSource, "state" | "atem_connected">): { tone: Tone; text: string; short: string } {
  if (source.state === "connected")
    return source.atem_connected
      ? { tone: "ok", text: "받는 중", short: "받는 중" }
      : { tone: "bad", text: "받는 중 · 출처 ATEM 끊김", short: "출처 끊김" };
  const text = LINK_STATE_TEXT[source.state] ?? source.state;
  const waiting = source.state === "connecting" || source.state === "handshaking";
  return { tone: waiting ? "warn" : "bad", text, short: waiting ? "연결 중" : source.state === "stopped" ? "받기 멈춤" : "받기 끊김" };
}

/** 이 PC의 Tailscale 주소(100.64.0.0/10). 없으면 빈 목록(설치 안 됨 또는 로그인 안 됨). */
export function tailscaleAddrs(snapshot: Snapshot): string[] {
  // 같은 주소가 두 인터페이스에 보일 수 있어 한 번만(화면 목록 키).
  return [...new Set(snapshot.network.addrs.filter((addr) => isTailscale(addr.ip)).map((addr) => addr.ip))];
}

/** 이 PC의 랜 주소(Tailscale·자동 할당 주소 제외). */
export function lanAddrs(snapshot: Snapshot): { name: string; ip: string }[] {
  return snapshot.network.addrs
    .filter((addr) => !addr.link_local && !isTailscale(addr.ip))
    .map((addr) => ({ name: addr.name, ip: addr.ip }));
}

/** 다른 PC가 넣을 이 PC 주소(포트가 기본값이 아니면 붙인다). */
export function linkAddressText(ip: string, snapshot: Snapshot): string {
  return snapshot.link.port && snapshot.link.port !== 9911 ? `${ip}:${snapshot.link.port}` : ip;
}

/** 탈리가 0대라고 알려 온 받는 PC(아직 보고 전이거나 번호 확인 중인 PC는 빼고). 상태 그림과 경고가 같이 쓴다. */
export function zeroTallyReceivers(snapshot: Snapshot): LinkReceiver[] {
  return snapshot.link.receivers.filter((r) => r.reported && r.tally_count === 0 && r.tally_unknown === 0);
}

/** 받는 PC 한 대의 탈리 접속 수 글자(첫 보고 전·번호 확인 중을 구분). 모든 화면이 이것으로 보인다. */
export function receiverTallyText(r: LinkReceiver): string {
  if (!r.reported) return "확인 중";
  return r.tally_unknown > 0 ? `${r.tally_count}대(번호 확인 중 ${r.tally_unknown})` : `${r.tally_count}대`;
}

/** 받는 PC들이 알려 준 탈리 수 요약. 아직 보고하지 않은 PC가 있으면 '확인 중'(0대가 아니다). */
export function remoteTallySummary(snapshot: Snapshot): { count: number; pending: boolean; text: string } {
  const receivers = snapshot.link.receivers;
  const departed = snapshot.link.departed.length > 0;
  // 보고 전인 PC나 끊긴 PC가 있으면 그 PC의 탈리는 모른다(0대가 아니다).
  const pending = receivers.some((r) => !r.reported) || departed;
  const count = remoteTallyCount(snapshot);
  const text =
    receivers.length === 0
      ? departed
        ? "알 수 없음(받는 PC 끊김)"
        : "—"
      : pending
        ? count > 0
          ? `${count}대 이상(확인 중)`
          : "확인 중"
        : `${count}대`;
  return { count, pending, text };
}

/** 받는 PC가 최근에 알려 준 탈리 번호 글자("CAM 1, 2"). 보고가 만료됐으면 빈 글자(지난 번호를 지금 값처럼 보이지 않음). */
export function receiverNumbersText(r: LinkReceiver): string {
  return r.reported && r.tally_numbers.length > 0 ? `CAM ${r.tally_numbers.join(", ")}` : "";
}

/** 받는 PC가 최근(3초 안)에 알려 준 탈리 수의 합. 보고가 오래된 PC의 수는 넣지 않는다(지금 접속이라 단정하지 않음). */
export function remoteTallyCount(snapshot: Snapshot): number {
  return snapshot.link.receivers.filter((r) => r.reported).reduce((sum, r) => sum + r.tally_count, 0);
}

/** 이 PC에 접속한 탈리 수(세션 기준). */
export function localTallyCount(snapshot: Snapshot): number {
  return snapshot.server.devices.reduce((sum, d) => sum + d.active_sessions, 0);
}

/** 보내는 PC까지 닿는지 점검 순서. `port`는 실제 받기 대상 포트(보통 9911). */
function linkCheckFix(port: number): string[] {
  return [
    "주소: 보내는 PC의 'PC 두 대 연결' 화면에 보이는 Tailscale 주소(100.x)와 똑같은지 봅니다.",
    "Tailscale: 두 PC 모두 Tailscale이 켜져 있고 같은 계정으로 로그인돼 있는지 봅니다. 터미널(명령 프롬프트)에서 'tailscale ping <보내는 PC 주소>'가 답하는지 확인합니다.",
    `방화벽: 보내는 PC의 방화벽이 TallyBridge를 막지 않는지 봅니다(윈도우는 'Windows 보안 → 방화벽 → 앱 허용'에서 TallyBridge 허용, UDP ${port}).`,
    "상대 앱: 보내는 PC에서 TallyBridge가 켜져 있는지 봅니다.",
  ];
}

/** 처음부터 답이 없을 때: 위 점검에 더해, ATEM 주소를 넣었을 경우의 해결(이 PC가 모르는 ATEM이어도). */
function noAnswerFix(port: number): string[] {
  return [
    ...linkCheckFix(port),
    "ATEM 주소를 넣었다면: 이 칸은 TallyBridge PC 주소용입니다. '받기 끊기'를 누르고 메인의 'IP 주소로 직접 연결'에 그 주소를 넣어 ATEM에 직접 연결합니다(ATEM이 이 PC와 같은 네트워크에 있을 때).",
  ];
}

/** 어떤 PC를 보내는 쪽으로 바꾸는 순서. 보내기는 기본 꺼짐이라 '보내기 켜기'가 빠지면 다음 요청도 거절된다. */
function becomeSender(who: string, requester: string): string {
  return `${who}에서 ① '받기 끊기' → ② 메인 화면에서 ATEM에 연결 → ③ 'PC 두 대 연결' → 'ATEM 쪽 PC'에서 '보내기 켜기'(기본은 꺼짐) → ④ ${requester}에서 ${who === "이 PC" ? "이 PC" : "그 PC"} 주소를 다시 넣고 '받기 시작'을 누릅니다.`;
}

const REVERSE_FIX = [
  "ATEM이 연결된 PC가 '보내는 쪽', 탈리가 붙은 PC가 '받는 쪽'입니다.",
  "보내는 PC에서 메인 화면의 ATEM 연결을 확인합니다.",
  `이 PC가 ATEM 옆에 있다면 방향이 거꾸로입니다: ${becomeSender("이 PC", "탈리 쪽 PC")}`,
];

/** 상대 버전 표시: 앱 버전을 알면 앱 버전(연동 방식 번호를 알면 함께), 모르면 확인된 연동 방식 번호. */
export function peerVersionText(version: string | null | undefined, proto: number | null | undefined): string {
  if (version && proto != null) return `${version}(연동 방식 ${proto})`;
  if (version) return version;
  if (proto != null) return `연동 방식 ${proto}`;
  return "알 수 없음";
}

/** 이 PC 버전 표시(앱 버전과 연동 방식 번호). */
function ownVersionText(snapshot: Snapshot): string {
  return `${snapshot.link.app_version}(연동 방식 ${snapshot.link.proto_version})`;
}

/** 역할(받는 중·보내기 꺼짐)과 따로, 그때 거절한 원인 자체의 해결(버전·끊음·가득 참). 역할 안내와 함께 보인다. */
function causeFix(refusal: LinkRefusal, ownVersion: string): string[] {
  switch (refusal.code) {
    case "version_incompatible":
      return [`그때 원인은 버전입니다: 두 PC에 같은 빌드의 TallyBridge를 설치합니다(이 PC ${ownVersion}, 그 PC ${peerVersionText(refusal.peer_version, refusal.peer_proto)}).`];
    case "kicked":
      return ["그 PC는 이 PC에서 끊어 둔 PC입니다. 다시 붙으려면 그 PC에서 '다시 받기'를 누릅니다."];
    case "full":
      return ["그때 받는 PC가 가득 찼습니다(최대 8대). 쓰지 않는 받는 PC를 '끊기'합니다."];
    default:
      return [];
  }
}

/** 보내는 쪽 거절 기록의 해결 방법(원인별). 이 PC는 보내는 쪽이므로 이 PC에서 할 일과 그 PC에서 할 일을 나눠 적는다. */
function refusalFix(refusal: LinkRefusal, ownVersion: string, sendEnabled: boolean): string[] {
  const { code } = refusal;
  const peerVersion = peerVersionText(refusal.peer_version, refusal.peer_proto);
  switch (code) {
    case "send_disabled": {
      // 이 PC는 그 PC의 상태를 알 수 없다. 같은 PC가 같은 이유로 다시 요청한 기록(count ≥ 2)이 최근이면 아직 다시
      // 붙으려는 중으로 보인다(받는 쪽은 거절돼도 저절로 되돌리지 않고 5초마다 다시 시도한다). 처음 요청이거나 오래됐으면
      // 그 PC에서 다른 출처를 고르거나 받기를 끊었을 수 있다.
      const retrying = (refusal.count ?? 1) >= 2 && refusal.age_ms !== undefined && refusal.age_ms < REFUSAL_RETRY_FRESH_MS;
      const manual =
        "그 PC에서 다른 출처를 골랐거나 받기를 끊었다면 저절로 붙지 않습니다: 그 PC에서 이 PC 주소를 다시 넣고 '받기 시작'을 누릅니다.";
      if (sendEnabled)
        // 보내기를 켠 뒤: 그 PC가 붙으면 이 안내는 사라진다(엔진이 그 PC의 거절 기록을 지운다). 그 전까지 수동 복구 방법을 남긴다.
        return ["보내기는 켜져 있습니다. 그 PC가 다시 요청하면 아래 받는 PC 목록에 나타나고 이 안내는 사라집니다.", manual];
      return [
        "이 PC에서 위의 '보내기 켜기'를 누릅니다.",
        retrying
          ? `그 PC는 같은 요청을 다시 보내고 있습니다(${refusal.count}번, 최근). 보내기를 켜면 다음 시도(약 5초 안)에 연결될 수 있습니다.`
          : "그 PC가 다시 요청할지는 이 PC에서 알 수 없습니다(처음 요청이었거나 최근 다시 요청하지 않음).",
        manual,
      ];
    }
    case "version_incompatible":
      return [`두 PC에 같은 빌드의 TallyBridge를 설치합니다(이 PC ${ownVersion}, 그 PC ${peerVersion}). 설치한 뒤 그 PC에서 '받기 시작'을 다시 누릅니다.`];
    case "kicked":
      return ["이 PC에서 끊어 둔 PC입니다. 다시 연결하려면 그 PC에서 '다시 받기'를 누릅니다."];
    case "full":
      return ["아래 받는 PC 목록에서 쓰지 않는 PC를 '끊기'하면 자리가 납니다(최대 8대). 그다음 그 PC에서 '받기 시작'을 다시 누릅니다."];
    case "self_address":
      return ["이 PC가 이 PC 자신에게서 받으려 했습니다. 탈리 쪽 PC(받는 PC)에서 이 PC 주소를 넣어 받게 합니다."];
    case "peer_receiving":
    case "source_now_receiving":
      return [
        "이 PC가 다른 TallyBridge에서 받는 중이라 출처가 될 수 없었습니다(연쇄 금지). 그 PC에는 ATEM에 직접 연결된 PC(보내는 쪽)의 주소를 넣도록 합니다.",
        `이 PC가 ATEM 옆에 있어 이 PC가 보내는 쪽이어야 한다면: ${becomeSender("이 PC", "그 PC")}`,
      ];
    case "loop":
      return ["두 PC가 서로 받으려 했습니다. ATEM이 연결된 PC가 보내는 쪽입니다: 이 PC가 ATEM 옆이면 이 PC는 받지 않고 보내기만 켜 둡니다."];
    default:
      return [`그 PC의 'PC 두 대 연결' 화면에 보이는 안내(${code})를 따릅니다.`];
  }
}

/** 받는 쪽의 문제·경고 하나를 문장으로. */
export function problemMessage(problem: LinkProblem, snapshot: Snapshot): LinkMessage {
  const source = snapshot.link.source;
  const target = source ? `${source.target.ip}${source.target.port !== 9911 ? `:${source.target.port}` : ""}` : "";
  const port = source?.target.port ?? 9911;
  const peer = source?.peer?.name ?? target;
  const own = snapshot.link.app_version;
  const seen = snapshot.discovery.candidates;
  switch (problem.code) {
    case "self_address":
      return {
        id: "link-self",
        kind: "red",
        title: "이 PC 자신의 주소를 넣었습니다",
        body: `${target}은(는) 이 PC입니다. 자기 자신에게서는 받을 수 없습니다.`,
        fix: ["ATEM이 연결된 PC(보내는 쪽)의 'PC 두 대 연결' 화면에서 그 PC의 Tailscale 주소(100.x)를 확인해 넣습니다."],
      };
    case "looks_like_atem":
      return {
        id: "link-atem",
        kind: "red",
        title: "넣은 주소는 TallyBridge가 아니라 ATEM으로 보입니다",
        body: `${target}은(는) 이 PC가 아는 ATEM${problem.product_name ? `(${problem.product_name})` : ""}의 주소이고, TallyBridge 연결 포트(UDP ${port})는 답이 없습니다.`,
        fix: [
          "이 PC가 그 ATEM과 같은 네트워크에 있으면: '받기 끊기'를 누르고 메인의 'IP 주소로 직접 연결'에 이 주소를 넣어 ATEM에 연결합니다.",
          "ATEM이 다른 건물(다른 망)에 있으면: ATEM 옆 PC에서 TallyBridge를 켜 ATEM에 연결하고, 여기에는 그 PC의 Tailscale 주소(100.x)를 넣습니다.",
          `상대가 TallyBridge PC라면: 그 PC의 TallyBridge가 두 대 연결을 모르는 옛 버전이거나 UDP ${port}이 막혀 있습니다. 같은 버전으로 맞춥니다.`,
        ],
      };
    case "not_tally_bridge":
      return {
        id: "link-not-tb",
        kind: "red",
        title: "넣은 주소는 TallyBridge가 아닙니다",
        body: `${target}이(가) ATEM 방식으로 답했지만 TallyBridge라고 밝히지 않았습니다. 이 PC는 그 상대에게 TallyBridge 명령을 보내지 않았고, 탈리는 모두 꺼져 있습니다.`,
        fix: [
          "ATEM이나 다른 프로그램의 주소를 넣었다면: '받기 끊기'를 누르고, ATEM은 메인의 'IP 주소로 직접 연결'로 연결합니다.",
          "받으려던 것이 TallyBridge PC라면: 그 PC의 'PC 두 대 연결' 화면에 보이는 주소(100.x)와 포트를 그대로 넣습니다.",
          "상대 TallyBridge가 두 대 연결을 모르는 옛 버전이면 두 PC를 같은 버전으로 맞춥니다.",
        ],
      };
    case "no_answer": {
      const hints: string[] = [];
      if (problem.refused) hints.push("상대 PC에는 닿았지만 TallyBridge 연결 포트가 닫혀 있다는 답이 왔습니다(상대 앱이 꺼졌거나 TallyBridge가 아닌 기기).");
      if (problem.not_tailscale)
        hints.push("넣은 주소가 Tailscale 주소(100.x)도, 이 PC가 있는 네트워크 주소도 아닙니다. 다른 건물의 랜 주소(예: 192.168.x.x)를 넣었을 수 있습니다. 보내는 PC의 Tailscale 주소(100.x)를 넣으세요.");
      return {
        id: "link-noanswer",
        kind: "red",
        title: "보내는 PC가 응답하지 않습니다",
        body: `${target}에서 답이 없습니다. 연결될 때까지 이 PC의 탈리는 모두 꺼져 있습니다. ${hints.join(" ")}`.trim(),
        fix: noAnswerFix(port),
      };
    }
    case "peer_receiving":
      return {
        id: "link-chain",
        kind: "red",
        title: "상대 PC도 다른 TallyBridge에서 받는 중이라 출처가 될 수 없습니다",
        body: `${peer}은(는) 받는 쪽입니다. 받는 중인 TallyBridge에서 다시 받을 수는 없습니다(연쇄 금지). 방향이 반대로 연결됐을 수 있습니다.`,
        fix: ["ATEM이 연결된 PC의 주소를 넣습니다.", `상대 PC가 ATEM 옆에 있다면: ${becomeSender("그 PC", "이 PC")}`],
      };
    case "loop":
      return {
        id: "link-loop",
        kind: "red",
        title: "두 PC가 서로 받으려고 합니다",
        body: `${peer}이(가) 이 PC에서 받고 있습니다. 서로 받을 수는 없습니다(순환 금지).`,
        fix: REVERSE_FIX,
      };
    case "version_incompatible":
      return {
        id: "link-version",
        kind: "red",
        title: "TallyBridge 버전이 맞지 않아 연결할 수 없습니다",
        body: `이 PC ${ownVersionText(snapshot)}, 상대 ${peerVersionText(problem.peer_version, problem.peer_proto)}. 두 대 연결 방식이 달라 받을 수 없습니다.`,
        fix: ["두 PC에 같은 버전의 TallyBridge를 설치합니다(GitHub Actions 산출물에서 같은 빌드를 받습니다)."],
      };
    case "full":
      return {
        id: "link-full",
        kind: "red",
        title: "보내는 PC에 받는 PC가 가득 찼습니다(최대 8대)",
        body: `${peer}에 이미 받는 PC가 많이 붙어 있습니다.`,
        fix: ["보내는 PC의 'PC 두 대 연결' 화면에서 쓰지 않는 받는 PC를 '끊기'합니다."],
      };
    case "kicked":
      return {
        id: "link-kicked",
        kind: "yellow",
        title: "보내는 PC에서 이 PC의 연결을 끊었습니다",
        body: "탈리는 모두 꺼져 있습니다. 이 PC에서 '다시 받기'를 누를 때까지 저절로 다시 붙지 않습니다(앱을 다시 켜도, 끊는 순간 망이 끊겨 있었어도 같습니다).",
        fix: ["보내는 PC에서 일부러 끊은 것이면 그대로 둡니다.", "다시 받으려면 이 PC에서 '다시 받기'를 누릅니다."],
      };
    case "link_lost":
      return {
        id: "link-lost",
        kind: "red",
        title: "보내는 PC와 연결이 끊겼습니다",
        body: "5초 동안 아무것도 받지 못해 이 PC의 탈리를 모두 껐습니다(마지막 불을 남기지 않음). 저절로 다시 연결하는 중입니다.",
        fix: linkCheckFix(port),
      };
    case "source_now_receiving":
      return {
        id: "link-source-receiving",
        kind: "red",
        title: "보내는 PC가 다른 TallyBridge에서 받는 쪽으로 바뀌었습니다",
        body: `${peer}이(가) 받는 쪽이 되어 이 PC에 더 보내지 않습니다. 탈리는 모두 꺼져 있습니다.`,
        fix: REVERSE_FIX,
      };
    case "peer_no_atem": {
      const extra =
        seen.length > 0
          ? ` 이 PC의 네트워크에서도 ATEM(${seen.map((c) => c.name).join(", ")})이 보입니다. 이 건물 ATEM을 쓰려면 '받기 끊기' 후 그 ATEM에 직접 연결하고, 다른 건물 ATEM을 쓰려면 보내는 PC의 ATEM 연결을 확인합니다.`
          : "";
      return {
        id: "link-peer-noatem",
        kind: "red",
        title: "보내는 PC가 ATEM에 연결돼 있지 않습니다 — 방향이 반대일 수 있습니다",
        body: `${peer}에 ATEM 연결이 없어 탈리가 모두 꺼져 있습니다.${extra}`,
        fix: REVERSE_FIX,
      };
    }
    case "peer_atem_lost":
      return {
        id: "link-peer-atemlost",
        kind: "red",
        title: "보내는 PC가 ATEM과 끊겼습니다",
        body: `${peer}이(가) ATEM에 다시 연결하는 동안 이 PC의 탈리도 모두 꺼집니다.`,
        fix: ["보내는 PC 쪽 ATEM의 전원과 랜선을 확인합니다.", "보내는 PC의 메인 화면에서 ATEM 상태를 봅니다."],
      };
    case "peer_has_tallies":
      return {
        id: "link-peer-tallies",
        kind: "yellow",
        title: `보내는 PC에도 탈리 ${problem.count ?? 1}대가 접속해 있습니다`,
        body: "두 대 연결 중에는 탈리를 받는 PC(이 PC)로 연결해야 합니다. 보내는 PC에 붙은 탈리는 이 건물 탈리가 아닐 수 있습니다.",
        fix: ["그 탈리를 이 PC로 옮깁니다: 이 PC에서 '탈리 장소 이동' → '탈리 찾기' → '이 PC로 연결'."],
      };
    case "many_receivers":
      return {
        id: "link-many",
        kind: "yellow",
        title: `같은 보내는 PC에서 받는 PC가 ${problem.count ?? 2}대입니다`,
        body: "여러 대가 같은 ATEM 신호를 받는 것은 허용됩니다. 의도한 것이 아니면 받지 않을 PC에서 '받기 끊기'를 누릅니다.",
        fix: ["보내는 PC의 'PC 두 대 연결' 화면에서 받는 PC 목록을 확인합니다."],
      };
    case "send_disabled":
      return {
        id: "link-send-off",
        kind: "red",
        title: "보내는 PC에서 '이 PC에서 보내기'가 꺼져 있습니다",
        body: `${peer}이(가) 받기 요청을 연결하지 않았습니다. 보내기를 켜면 몇 초 안에 저절로 연결됩니다.`,
        fix: ["보내는 PC(ATEM이 연결된 PC)에서 'PC 두 대 연결' → 'ATEM 쪽 PC' → '보내기 켜기'를 누릅니다."],
      };
    case "version_mismatch":
      return {
        id: "link-version-diff",
        kind: "yellow",
        title: "두 TallyBridge의 버전이 다릅니다",
        body: `이 PC ${own}, 상대 ${problem.peer_version ?? "알 수 없음"}. 연결은 되지만 같은 버전으로 맞추기를 권합니다.`,
        fix: ["두 PC에 같은 버전의 TallyBridge를 설치합니다."],
      };
  }
}

/** 받는 PC는 거절되면 5초마다 다시 시도한다. 이보다 최근의 거절 기록이면 아직 다시 시도하는 중으로 본다. */
const REFUSAL_RETRY_FRESH_MS = 12_000;

const REFUSAL_TEXT: Record<string, string> = {
  version_incompatible: "TallyBridge 버전이 맞지 않음",
  self_address: "자기 자신",
  peer_receiving: "이 PC가 받는 중이라 출처가 될 수 없음(연쇄 금지)",
  loop: "서로 받기(순환 금지)",
  full: "받는 PC가 가득 참",
  kicked: "이 PC에서 끊은 PC — 그 PC에서 '다시 받기'를 누르면 다시 붙을 수 있습니다",
  send_disabled: "이 PC에서 '보내기'가 꺼져 있음",
};

function receiverName(r: LinkReceiver): string {
  return `${r.name}(${r.ip})`;
}

/** 이 PC의 두 대 연결 경고(받는 쪽과 보내는 쪽 모두). 급한 것부터. */
export function linkMessages(snapshot: Snapshot): LinkMessage[] {
  const list: LinkMessage[] = [];
  const source = snapshot.link.source;
  if (source) {
    if (source.problem) list.push(problemMessage(source.problem, snapshot));
    // 경고는 지금 받는 상태에 근거한다. 받는 중이 아니면(끊김·무응답) 예전 상태의 경고를 지금 사실처럼 보이지 않는다.
    if (source.state === "connected") for (const warning of source.warnings) list.push(problemMessage(warning, snapshot));
    if (source.state === "connected" && localTallyCount(snapshot) === 0) {
      list.push({
        id: "link-no-tallies",
        kind: "yellow",
        title: "이 PC에 접속한 탈리가 0대입니다",
        body: "받은 불을 보낼 탈리가 없습니다. 탈리는 받는 PC(이 PC)로 연결해야 합니다.",
        fix: ["탈리 설정의 ATEM switcher IP를 이 PC 주소로 바꿉니다: '탈리 장소 이동' → '탈리 찾기' → '이 PC로 연결'."],
      });
    }
    // 받는 중이어도 이 PC에 온 받기 요청을 거절한 기록(예: 이 PC를 출처로 넣은 연쇄 요청)과 보내던 때 사라진
    // 받는 PC 기록은 보인다(역할 때문에 다른 경고를 숨기지 않는다).
    list.push(...departedMessages(snapshot), ...refusalMessages(snapshot));
    return dedupeSorted(list);
  }
  const receivers = snapshot.link.receivers;
  list.push(...departedMessages(snapshot));
  if (receivers.length > 0) {
    if (snapshot.atem.state !== "connected") {
      // 'ATEM이 보임'도 최근 보고에 근거할 때만 쓴다.
      const reversed = receivers.filter((r) => r.reported && r.sees_atem);
      list.push({
        id: "link-send-noatem",
        kind: "red",
        title: snapshot.atem.target
          ? "이 PC가 ATEM과 끊겨 받는 PC들에 소등을 보내고 있습니다"
          : "이 PC가 ATEM에 연결돼 있지 않습니다 — 방향이 반대일 수 있습니다",
        body:
          `받는 PC ${receivers.length}대가 이 PC에서 받고 있지만 보낼 ATEM 신호가 없습니다.` +
          (reversed.length > 0
            ? ` 받는 PC ${reversed.map(receiverName).join(", ")} 쪽 네트워크에는 ATEM이 있습니다. 그 ATEM을 쓰려는 것이면 방향이 반대입니다: 그 PC에서 '받기 끊기' 후 그 ATEM에 직접 연결합니다.`
            : ""),
        // 이 화면은 보내는 PC다. 받는 쪽 안내(이 PC에서 '받기 끊기')가 아니라 보내는 쪽에서 할 일을 적는다.
        fix: snapshot.atem.target
          ? ["ATEM의 전원과 랜선을 확인합니다."]
          : [
              "이 PC가 ATEM 옆에 있으면(역할이 맞음): 메인 화면에서 ATEM에 연결합니다(검색된 ATEM 고르기 또는 'IP 주소로 직접 연결').",
              `ATEM이 받는 PC(${receivers.map(receiverName).join(", ")}) 쪽에 있으면(방향이 반대): ${becomeSender("그 PC", "탈리가 있는 PC")}`,
              "그때 이 PC는 '이 PC에서 보내기'를 끄고, 탈리가 이 PC 쪽에 있으면 이 PC에서 '다른 TallyBridge에서 받기'에 그 PC 주소를 넣고 '받기 시작'을 누릅니다(역할 바꾸기).",
            ],
      });
    }
    const own = localTallyCount(snapshot);
    if (own > 0) {
      list.push({
        id: "link-send-tallies",
        kind: "yellow",
        title: `이 PC에 탈리 ${own}대가 접속해 있습니다 — 탈리는 받는 PC로 연결하세요`,
        body: `두 대 연결 중에는 탈리를 받는 PC(${receivers.map(receiverName).join(", ")})로 연결합니다.`,
        fix: ["받는 PC에서 '탈리 장소 이동' → '탈리 찾기' → '이 PC로 연결'로 탈리를 옮깁니다."],
      });
    }
    // 아직 보고하지 않은 PC는 0대로 단정하지 않는다(보고는 붙은 뒤 1초 안에 온다).
    for (const r of zeroTallyReceivers(snapshot)) {
      list.push({
        id: `link-send-zero-${r.ip}-${r.port}`,
        kind: "yellow",
        title: `받는 PC ${r.name}에 접속한 탈리가 0대입니다`,
        body: "그 PC가 받은 불을 보낼 탈리가 없습니다(그 PC가 알려 준 접속 수 기준).",
        fix: ["받는 PC에서 탈리 접속을 확인합니다: '탈리 장소 이동' → '탈리 찾기' → '이 PC로 연결'."],
      });
    }
    if (receivers.length > 1) {
      list.push({
        id: "link-send-many",
        kind: "yellow",
        title: `받는 PC ${receivers.length}대가 이 PC에서 받고 있습니다`,
        body: `${receivers.map(receiverName).join(", ")}. 허용되지만, 의도한 것이 아니면 아래 목록에서 '끊기'를 누릅니다.`,
        fix: [],
      });
    }
    for (const r of receivers.filter((r) => r.version_mismatch)) {
      list.push({
        id: `link-send-version-${r.ip}-${r.port}`,
        kind: "yellow",
        title: `받는 PC ${r.name}의 TallyBridge 버전이 다릅니다`,
        body: `이 PC ${snapshot.link.app_version}, 그 PC ${r.app_version}. 연결은 되지만 같은 버전으로 맞추기를 권합니다.`,
        fix: [],
      });
    }
  }
  list.push(...refusalMessages(snapshot));
  return dedupeSorted(list);
}

/** 화면은 id를 목록 키로 쓴다. 고정 id(문제 코드별)가 두 번 나오면 같은 안내이므로 처음 것만 둔다(키 중복 방지). */
function dedupeSorted(list: LinkMessage[]): LinkMessage[] {
  const seen = new Set<string>();
  const unique = list.filter((message) => !seen.has(message.id) && seen.add(message.id) !== undefined);
  return unique.sort((a, b) => (a.kind === b.kind ? 0 : a.kind === "red" ? -1 : 1));
}

/** 응답 없이 사라진 받는 PC(보내던 때의 기록). 이 PC가 그 뒤 받는 쪽으로 바뀌었어도 사실이므로 보인다. */
function departedMessages(snapshot: Snapshot): LinkMessage[] {
  return snapshot.link.departed.map((gone) => ({
      id: `link-departed-${gone.ip}-${gone.name}-${gone.at_unix_ms}`,
      kind: "red",
      title: `받는 PC ${gone.name}과(와) 연결이 끊겼습니다`,
      body: `${gone.ip}에서 5초 동안 응답이 없어 목록에서 뺐습니다. 이 PC에서는 그 PC의 탈리 상태를 알 수 없습니다. 그 PC도 이 PC의 상태를 받지 못하고 있다면 마지막 수신 뒤 5초 안에 탈리를 모두 끕니다. 그 PC가 다시 붙으면 이 알림은 사라집니다.`,
      // 이 PC가 그 뒤 받는 쪽으로 바뀌었으면 그 PC는 이 PC에 다시 붙을 수 없다(받는 중인 PC는 출처가 될 수 없음).
      fix: snapshot.link.source
        ? [
            "이 PC는 지금 다른 TallyBridge에서 받는 중이라 그 PC가 이 PC에 다시 붙을 수 없습니다. 그 PC에는 ATEM에 직접 연결된 PC(보내는 쪽)의 주소를 넣도록 합니다.",
            `이 PC가 다시 보내는 쪽이어야 한다면: ${becomeSender("이 PC", "그 PC")}`,
          ]
        : [
            "그 PC가 켜져 있고 TallyBridge가 '받는 중'인지 봅니다.",
            "두 PC의 Tailscale이 켜져 있는지, tailscale ping으로 서로 닿는지 봅니다.",
            `이 PC의 방화벽이 TallyBridge(UDP ${snapshot.link.port || 9911})를 막지 않는지 봅니다.`,
          ],
  }));
}

/** 이 PC가 받기 요청을 거절한 기록(역할과 상관없이 보인다). 그 PC가 이미 받는 PC로 붙어 있으면 지난 일이라 뺀다.
 * 같은 PC인지는 설치 번호로 본다(주소·이름은 경로에 따라 바뀌거나 다른 PC와 겹칠 수 있다). 설치 번호를 모르는 기록은 남긴다. */
function refusalMessages(snapshot: Snapshot): LinkMessage[] {
  const joined = (refusal: LinkRefusal) =>
    !!refusal.install && snapshot.link.receivers.some((r) => r.install === refusal.install);
  // 이 PC가 지금 받는 중이면 어떤 이유였든 그 PC가 다시 요청해도 연결되지 않는다(받는 중인 PC는 출처가 될 수 없다).
  const receivingNow = !!snapshot.link.source;
  return snapshot.link.refusals
    .filter((refusal) => !joined(refusal))
    .map((refusal) => {
      const sendOnNow = !receivingNow && refusal.code === "send_disabled" && snapshot.link.send_enabled;
      const who = refusal.name ?? refusal.ip;
      return {
        id: `link-refused-${refusal.ip}-${refusal.code}-${refusal.name ?? ""}-${refusal.at_unix_ms}`,
        kind: "yellow" as const,
        title: sendOnNow ? `${who}은(는) 보내기가 꺼져 있을 때 거절됐고 아직 붙지 않았습니다` : `받기 요청을 연결하지 않았습니다: ${who}`,
        body:
          `${refusal.ip} — ${receivingNow ? "그때 이유: " : ""}${REFUSAL_TEXT[refusal.code] ?? refusal.code}${sendOnNow ? "(그때)" : ""}${refusal.peer_version || refusal.peer_proto != null ? ` (그 PC 버전 ${peerVersionText(refusal.peer_version, refusal.peer_proto)})` : ""}.` +
          (receivingNow ? " 지금은 이 PC가 다른 TallyBridge에서 받는 중이라 그 PC가 다시 요청해도 연결되지 않습니다." : ""),
        fix: receivingNow
          ? [
              "이 PC는 받는 중이라 출처가 될 수 없습니다(연쇄 금지). 그 PC에는 ATEM에 직접 연결된 PC(보내는 쪽)의 주소를 넣도록 합니다.",
              `이 PC가 ATEM 옆에 있어 이 PC가 보내는 쪽이어야 한다면: ${becomeSender("이 PC", "그 PC")}`,
              // 역할 말고 그때 거절한 원인도 남아 있으면 그 해결도 함께 해야 다음 요청이 받아진다.
              ...causeFix(refusal, ownVersionText(snapshot)),
            ]
          : [
              ...refusalFix(refusal, ownVersionText(snapshot), snapshot.link.send_enabled),
              // 그때 원인이 보내기 꺼짐이 아니어도 지금 보내기가 꺼져 있으면 그 원인을 고쳐도 다시 거절된다.
              ...(refusal.code !== "send_disabled" && !snapshot.link.send_enabled
                ? ["이 PC의 '보내기'도 꺼져 있습니다. 위의 '보내기 켜기'를 누릅니다(켜지 않으면 다음 요청도 거절됩니다)."]
                : []),
            ],
      };
    });
}

export type Tone = "ok" | "bad" | "warn" | "idle";

export interface DiagramNode {
  label: string;
  sub: string;
  tone: Tone;
}

export interface DiagramEdge {
  tone: Tone;
  text: string;
}

export interface Diagram {
  nodes: DiagramNode[];
  edges: DiagramEdge[];
  /** ok = 모든 구간 정상, waiting = 아직 이어지지 않은 구간이 있음(문제 아님), problem = 문제 구간 있음. */
  state: "ok" | "waiting" | "problem";
  /** 문제 구간이나 기다리는 구간의 설명(정상이면 null). */
  problem: string | null;
}

const LINK_STATE_TEXT: Record<string, string> = {
  connecting: "연결하는 중",
  handshaking: "확인하는 중",
  connected: "받는 중",
  no_answer: "응답 없음",
  refused: "거절됨",
  reconnecting: "끊김 · 다시 연결 중",
  stopped: "멈춤",
};

/** [ATEM] → [보내는 PC] → [받는 PC] → [탈리 n대] 구간별 상태. 두 대 연결이 아니면 null. */
export function diagramOf(snapshot: Snapshot, side: LinkSide | null = null): Diagram | null {
  const source = snapshot.link.source;
  const role = roleOf(snapshot);
  if (source) {
    const live = source.state === "connected";
    const known = live && source.atem_state !== null;
    const tallies = localTallyCount(snapshot);
    const atemTone: Tone = !known ? "idle" : source.atem_connected ? "ok" : "bad";
    const linkTone: Tone = live ? "ok" : source.state === "connecting" || source.state === "handshaking" ? "warn" : "bad";
    const tallyTone: Tone = tallies > 0 ? "ok" : "bad";
    // B4: 보내는 PC에도 탈리가 붙어 있다(경고 목록과 같은 입력: 지금 받는 상태의 warnings).
    const peerTallies = live ? source.warnings.find((w) => w.code === "peer_has_tallies") : undefined;
    const edges: DiagramEdge[] = [
      {
        tone: atemTone,
        text: !known ? "알 수 없음" : source.atem_connected ? "연결됨" : source.atem_state === "idle" ? "ATEM 연결 없음" : "ATEM 끊김",
      },
      { tone: linkTone, text: LINK_STATE_TEXT[source.state] ?? source.state },
      { tone: tallyTone, text: tallies > 0 ? `${tallies}대 접속` : "탈리 0대" },
    ];
    let problem: string | null = null;
    let state: Diagram["state"] = "ok";
    if (linkTone === "bad" || (linkTone === "warn" && source.problem)) {
      state = "problem";
      problem = `보내는 PC → 이 PC: ${source.problem ? problemMessage(source.problem, snapshot).title : LINK_STATE_TEXT[source.state]}`;
    } else if (linkTone === "warn") {
      state = "waiting";
      problem = `보내는 PC → 이 PC: ${LINK_STATE_TEXT[source.state]}. 이어질 때까지 탈리는 꺼져 있습니다`;
    } else if (atemTone === "bad") {
      state = "problem";
      problem = `ATEM → 보내는 PC: ${source.atem_state === "idle" ? "보내는 PC가 ATEM에 연결돼 있지 않습니다(방향이 반대일 수 있음)" : "보내는 PC가 ATEM과 끊겼습니다"}`;
    } else if (peerTallies) {
      state = "problem";
      problem = `보내는 PC: 탈리 ${peerTallies.count ?? 1}대가 보내는 PC에 붙어 있습니다. 탈리는 이 PC(받는 PC)로 연결하세요`;
    } else if (tallyTone === "bad" && live) {
      state = "problem";
      problem = "이 PC → 탈리: 이 PC에 접속한 탈리가 0대입니다";
    }
    return {
      nodes: [
        { label: source.product_name ?? "ATEM", sub: known ? (source.input_count ? `입력 ${source.input_count}개` : "") : "보내는 PC가 알려 줌", tone: atemTone },
        {
          label: source.peer?.name ?? source.target.ip,
          sub: peerTallies ? `보내는 PC · 탈리 ${peerTallies.count ?? 1}대 잘못 붙음` : `보내는 PC · ${source.target.ip}`,
          tone: linkTone !== "ok" ? linkTone : peerTallies ? "warn" : "ok",
        },
        { label: snapshot.link.name, sub: "받는 PC · 이 PC", tone: "ok" },
        { label: `탈리 ${tallies}대`, sub: "이 PC에 접속", tone: tallyTone },
      ],
      edges,
      state,
      problem,
    };
  }
  if (role === "sender" || side === "sender") {
    const receivers = snapshot.link.receivers;
    const atemOk = snapshot.atem.state === "connected";
    const remote = remoteTallyCount(snapshot);
    const departed = snapshot.link.departed;
    const socket = snapshot.link.socket;
    const bindFailed = socket.state === "bind_failed";
    // 보고 전인 PC는 '모름'(0대가 아니다).
    const zero = zeroTallyReceivers(snapshot);
    const unreported = receivers.filter((r) => !r.reported);
    const own = localTallyCount(snapshot);
    const atemTone: Tone = atemOk ? "ok" : "bad";
    const linkTone: Tone = bindFailed ? "bad" : receivers.length > 0 ? (departed.length > 0 ? "warn" : "ok") : departed.length > 0 ? "bad" : "idle";
    const tallyTone: Tone =
      receivers.length === 0
        ? departed.length > 0
          ? "bad"
          : "idle"
        : zero.length > 0
          ? zero.length === receivers.length
            ? "bad"
            : "warn"
          : unreported.length > 0
            ? "idle"
            : departed.length > 0
              ? "warn"
              : "ok";
    const first = receivers[0];
    // 문제는 급한 것부터 하나를 문구로 보인다(나머지는 '지금 알릴 것'에 모두 나온다).
    const problems: string[] = [];
    if (socket.state === "bind_failed")
      problems.push(`이 PC: 두 대 연결 포트(UDP ${snapshot.link.port || 9911})를 열지 못해 받는 PC가 붙을 수 없습니다 — ${socket.message}`);
    if (!atemOk) problems.push(`ATEM → 이 PC: ${snapshot.atem.target ? "ATEM과 끊겼습니다" : "이 PC가 ATEM에 연결돼 있지 않습니다"}`);
    if (departed.length > 0) problems.push(`이 PC → 받는 PC: ${departed.map((d) => d.name).join(", ")}과(와) 연결이 끊겼습니다(5초 무응답)`);
    if (zero.length > 0)
      problems.push(`받는 PC → 탈리: ${zero.map((r) => `${r.name}(${r.ip})`).join(", ")}에 접속한 탈리가 0대입니다(그 PC가 알려 준 수)`);
    if (own > 0 && receivers.length > 0) problems.push(`이 PC에 탈리 ${own}대가 붙어 있습니다. 탈리는 받는 PC로 연결하세요`);
    let state: Diagram["state"] = "ok";
    let problem: string | null = null;
    if (problems.length > 0) {
      state = "problem";
      problem = problems[0]!;
    } else if (unreported.length > 0) {
      // 받아 준 직후 첫 보고(1초 안)가 오기 전에는 끝 구간을 모르므로 '정상'이 아니라 '대기'다.
      state = "waiting";
      problem = `받는 PC → 탈리: ${unreported.map((r) => r.name).join(", ")}이(가) 탈리 접속을 알려 오는 중입니다`;
    } else if (receivers.length === 0) {
      state = "waiting";
      problem = snapshot.link.send_enabled
        ? "이 PC → 받는 PC: 아직 붙은 받는 PC가 없습니다. 받는 PC에서 이 PC 주소를 넣고 '받기 시작'을 누르면 이어집니다"
        : "이 PC → 받는 PC: '이 PC에서 보내기'가 꺼져 있습니다";
    }
    return {
      nodes: [
        { label: snapshot.atem.product_name ?? "ATEM", sub: snapshot.atem.target?.ip ?? "연결 안 됨", tone: atemTone },
        {
          label: snapshot.link.name,
          sub: bindFailed ? "보내는 PC · 포트 열기 실패" : "보내는 PC · 이 PC",
          tone: bindFailed ? "bad" : own > 0 && receivers.length > 0 ? "warn" : "ok",
        },
        {
          label: first
            ? first.name + (receivers.length > 1 ? ` 외 ${receivers.length - 1}대` : "")
            : departed[0]?.name ?? "받는 PC",
          sub: first ? `받는 PC · ${first.ip}` : departed[0] ? `받는 PC · 끊김` : "아직 없음",
          tone: receivers.length > 0 ? (departed.length > 0 ? "warn" : "ok") : linkTone,
        },
        {
          // 수치는 사이드바·탈리 목록과 같은 함수(remoteTallySummary)로: 미보고·만료·끊긴 PC가 있으면 '이상(확인 중)'.
          label: `탈리 ${remoteTallySummary(snapshot).text}`,
          sub:
            receivers.length === 0
              ? departed.length > 0
                ? "받는 PC 연결 끊김"
                : "받는 PC 없음"
              : zero.length > 0
                ? `${zero.map((r) => r.name).join(", ")}: 0대`
                : unreported.length > 0
                  ? "받는 PC가 알려 주는 중"
                  : departed.length > 0
                    ? "끊긴 받는 PC는 알 수 없음"
                    : "받는 PC에 접속",
          tone: tallyTone,
        },
      ],
      edges: [
        { tone: atemTone, text: atemOk ? "연결됨" : snapshot.atem.target ? "끊김" : "연결 안 됨" },
        {
          tone: linkTone,
          text: bindFailed
            ? "포트 열기 실패"
            : receivers.length > 0
              ? `보내는 중 (${receivers.length}대)` + (departed.length > 0 ? ` · ${departed.length}대 끊김` : "")
              : departed.length > 0
                ? "끊김"
                : "받는 PC 없음",
        },
        {
          tone: tallyTone,
          text:
            receivers.length === 0
              ? departed.length > 0
                ? "알 수 없음"
                : "—"
              : zero.length > 0
                ? `${zero.length}대 PC에 탈리 0대`
                : remoteTallySummary(snapshot).pending
                  ? remoteTallySummary(snapshot).text
                  : `${remote}대 접속`,
        },
      ],
      state,
      problem,
    };
  }
  return null;
}

/** 탈리 목록 화면의 안내. 두 대 연결로 보내는 PC는 탈리가 붙지 않는 것이 정상이므로 받는 PC에서 확인하라고 한다. */
export function talliesHint(snapshot: Snapshot): { empty: string; footer: string } {
  if (!snapshot.link.source && roleOf(snapshot) === "sender") {
    const reported = snapshot.link.receivers.filter((r) => r.reported);
    // 합계는 사이드바·그림과 같은 글자(미보고·만료 PC가 있으면 '이상(확인 중)').
    const total = remoteTallySummary(snapshot).text;
    const told =
      reported.length > 0 ? ` 받는 PC가 알려 준 탈리: ${total}(${reported.map((r) => `${r.name} ${r.tally_count}대`).join(", ")}).` : "";
    return {
      empty: `이 PC는 두 대 연결의 보내는 쪽이라 탈리가 이 PC에 붙지 않는 것이 정상입니다. 탈리 접속은 받는 PC의 '탈리 목록'에서 확인하세요.${told}`,
      footer: "탈리를 옮길 때는 받는 PC에서 '탈리 장소 이동' → '탈리 찾기' → '이 PC로 연결'을 씁니다(이 PC로 연결하지 않습니다).",
    };
  }
  return {
    empty: "아직 접속한 탈리가 없습니다. 탈리 설정의 'ATEM switcher IP'에 이 PC의 주소가 들어 있는지 확인하세요(네트워크 화면).",
    footer: "목록에 없는 탈리가 있나요? 와이파이에는 붙어 있지만 예전 중계기 주소를 보고 있는 탈리는 여기 나오지 않습니다. '탈리 찾기'로 같은 네트워크에서 찾아 이 PC로 연결할 수 있습니다.",
  };
}

/** 출처를 사람이 읽는 이름으로(확인창 문구). */
export function describeSource(snapshot: Snapshot, source: SourceRef): string {
  if (source.kind === "atem") return `ATEM(${snapshot.atem.product_name ?? source.ip})`;
  if (source.kind === "link") return `다른 TallyBridge(${snapshot.link.source?.peer?.name ?? source.ip})`;
  return "";
}

/** 받기 주소(IP 또는 IP:포트, 포트 없으면 9911)가 그 출처 주소인지. */
export function sameLinkAddress(address: string, source: { ip: string; port: number }): boolean {
  const match = /^(\d{1,3}(?:\.\d{1,3}){3})(?::(\d{1,5}))?$/.exec(address.trim());
  return !!match && match[1] === source.ip && (match[2] ? Number(match[2]) : 9911) === source.port;
}

/** 출처를 `address`로 바꾼 뒤 새 출처가 거절하면 '이전 출처로 다시 연결' 버튼이 생기는지(확인창 문구용).
 * 엔진은 마지막으로 정상 연결됐던 출처(ATEM 초기 동기화 완료, 링크 첫 상태) 하나를 기억하고, 그것이 지금 출처면
 * 스냅샷 `previous`에서 숨긴다. 확인창을 읽는 사이에도 연결 대기 중인 출처가 정상 연결되면 엔진의 기억이 바뀐다.
 * 그래서 이름을 단정하는 것은 바뀔 수 없는 두 경우뿐이다.
 * - `{ label }`: 지금 출처가 정상 연결 중이다(바꾸면 그 출처가 이전 출처가 된다).
 * - `"none"` / `{ label }`: 지금 출처가 없다(연결될 것이 없어 엔진의 기억이 그대로다): `previous`가 있으면 그 이름,
 *   새 주소가 바로 그 출처거나 없으면 `"none"`.
 * - `"maybe"`: 지금 출처가 연결 대기·재연결·실패 중이다. 바꾼 뒤 버튼이 있으면 누르고 없으면 다른 방법을 쓰라고
 *   조건부로 안내한다(어느 출처인지 단정하지 않는다). */
export function previousAfterSwitch(snapshot: Snapshot, from: SourceRef, address: string): { label: string } | "none" | "maybe" {
  const connectedNow =
    (from.kind === "atem" && snapshot.atem.state === "connected") ||
    (from.kind === "link" && snapshot.link.source?.state === "connected");
  if (connectedNow) return { label: describeSource(snapshot, from) };
  if (from.kind !== "none") return "maybe";
  const previous = snapshot.link.previous;
  if (!previous) return "none";
  if (previous.source.kind === "link" && sameLinkAddress(address, previous.source)) return "none";
  return { label: previous.label };
}
