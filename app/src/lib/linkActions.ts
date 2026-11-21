// 두 대 연결 조작. 메인 화면과 'PC 두 대 연결' 화면이 함께 쓴다.
//
// 출처 바꾸기는 0.1.0의 ATEM 연결과 같은 흐름이다: 지금 출처가 있으면 확인창(바꾸는 동안 탈리가 꺼집니다) → 지금 연결을
// 끊고 새로 연결한다. 확인창을 거치는 명령은 확인창이 가리킨 대상(지금 출처 등)을 함께 보내고, 엔진은 확인 시점에 그
// 대상이 그대로일 때만 실행한다(바뀌었으면 거절하고 화면은 최신 상태로 다시 확인받는다). 새 출처가 거절돼도 저절로
// 되돌리지 않는다: 화면이 이유와 '이전 출처로 다시 연결'을 보이고, 사용자가 누르면 연결한다.
import { api } from "./api";
import { currentSource } from "./domain";
import { describeSource, previousAfterSwitch, sameLinkAddress } from "./link";
import { app } from "./state.svelte";
import type { ControlOutcome, PreviousSource, Snapshot, SourceRef } from "./types";

function describe(source: SourceRef): string {
  return app.snapshot ? describeSource(app.snapshot, source) : "";
}

/** 이 PC에서 받는 PC들(지금 붙은 것). 확인 문구가 실제 영향 범위를 말하도록 여러 확인창이 함께 쓴다. */
export function receiversOf(snap: Snapshot): string | null {
  const receivers = snap.link.receivers;
  if (receivers.length === 0) return null;
  return `이 PC에서 받는 PC ${receivers.length}대(${receivers.map((r) => r.name).join(", ")})`;
}

/** 이 PC에서 받는 PC들도 함께 영향을 받는다는 확인 문구(없으면 빈 목록). `effect`는 '탈리도 꺼집니다' 같은 뒷말. */
export function receiversLine(snap: Snapshot, effect: string): string[] {
  const who = receiversOf(snap);
  return who ? [`${who}의 ${effect}`] : [];
}

function linkDone(address: string, outcome: ControlOutcome | undefined, done?: () => void) {
  if (outcome?.kind !== "link") return;
  if (outcome.outcome.kept) {
    const doing = outcome.outcome.state === "connected" ? "받는 중" : "연결하는 중";
    app.showToast(`이미 ${address.trim()} 에서 ${doing}입니다. 그대로 유지합니다(탈리는 끊기지 않습니다).`);
  } else {
    app.showToast(`${address} 에서 받기 시작합니다`);
  }
  done?.();
}

/** 바꾼 뒤 새 출처가 거절했을 때 실제로 할 수 있는 일(이전 출처 버튼은 실제로 생길 때만 말한다). */
function recoveryLine(snap: Snapshot, from: SourceRef, address: string): string {
  const after = previousAfterSwitch(snap, from, address);
  if (after === "none")
    return "새 출처가 받아 주지 않으면 탈리는 꺼진 채로 있고 이유와 해결 방법이 보입니다(저절로 되돌리지 않습니다). 되돌아갈 이전 출처가 없으니 주소를 고쳐 다시 넣거나, '받기 끊기'를 누른 뒤 메인에서 ATEM에 연결하세요.";
  if (after === "maybe")
    return "새 출처가 받아 주지 않으면 탈리는 꺼진 채로 있고 이유와 해결 방법이 보입니다(저절로 되돌리지 않습니다). '이전 출처로 다시 연결' 버튼이 보이면 눌러 전에 정상으로 연결됐던 출처로 돌아가고, 없으면 주소를 고쳐 다시 넣거나 '받기 끊기'를 누른 뒤 메인에서 ATEM에 연결하세요.";
  return `새 출처가 받아 주지 않으면 탈리는 꺼진 채로 있고, 이유와 '이전 출처로 다시 연결: ${after.label}'이 보입니다(누를 때만 연결, 저절로 되돌리지 않습니다).`;
}

/** 다른 TallyBridge에서 받기 시작한다. 지금 출처가 있으면(같은 출처를 다시 넣은 경우 말고) 바꾸기 확인을 받는다. */
export function startReceiving(address: string, done?: () => void) {
  const snap = app.snapshot;
  if (!snap) return;
  const from = currentSource(snap);
  const run = async () => linkDone(address, await app.run(() => api.connectLink(address, from)), done);
  const same = from.kind === "link" && sameLinkAddress(address, from);
  // 이 PC가 보내는 중이면(보내기 켜짐) 받기로 바꾸는 순간 이 PC에서 받는 PC가 모두 끊기고, 받는 동안은 다시 받을 수
  // 없다(연쇄 금지). 출처가 없어도 이 영향은 확인받는다.
  const sending = snap.link.send_enabled;
  if (same || (from.kind === "none" && !sending)) {
    void run();
    return;
  }
  const who = receiversOf(snap);
  app.confirm = {
    title: from.kind === "none" ? "다른 TallyBridge에서 받을까요?" : "출처를 바꿀까요?",
    lines: [
      from.kind === "none"
        ? `${address.trim()}에서 받습니다.`
        : `지금 ${describe(from)}에서 받는 연결을 끊고 ${address.trim()}에서 받습니다. 바꾸는 동안 이 PC의 탈리가 꺼집니다.`,
      ...(sending
        ? [
            who
              ? `${who}의 연결이 모두 끊겨 그 PC들의 탈리가 꺼집니다. 이 PC가 받는 동안에는 어떤 PC도 이 PC에서 다시 받을 수 없습니다(받는 PC는 출처가 될 수 없음).`
              : "이 PC는 보내기가 켜져 있습니다. 이 PC가 받는 동안에는 어떤 PC도 이 PC에서 받을 수 없습니다(받는 PC는 출처가 될 수 없음).",
          ]
        : []),
      recoveryLine(snap, from, address),
      "번호 매핑은 보내는 PC의 것을 쓰고, 이 PC의 매핑은 적용하지 않습니다.",
    ],
    confirm: "바꾸기",
    run: async () => {
      await run();
    },
  };
}

/** ATEM에 직접 연결한다. 받는 중이면(출처를 다른 TallyBridge에서 ATEM으로 바꾸기) 확인을 받는다. ATEM끼리는 0.1.0처럼 바로. */
export function connectAtem(address: string, done?: () => void) {
  const snap = app.snapshot;
  if (!snap) return;
  const from = currentSource(snap);
  const run = async () => {
    const ok = await app.run(() => api.connect(address, from));
    if (ok !== undefined) {
      app.showToast(`${address} 에 연결합니다`);
      done?.();
    }
  };
  // ATEM끼리는 0.1.0처럼 바로 바꾼다. 다만 이 PC에서 받는 PC가 있으면 그 PC들의 탈리도 바꾸는 동안 꺼지므로 확인받는다.
  const who = receiversOf(snap);
  if (from.kind !== "link" && !(from.kind === "atem" && who)) {
    void run();
    return;
  }
  app.confirm = {
    title: from.kind === "link" ? "출처를 ATEM으로 바꿀까요?" : "ATEM을 바꿀까요?",
    lines:
      from.kind === "link"
        ? [`지금 ${describe(from)}에서 받는 연결을 끊고 ATEM ${address.trim()}에 직접 연결합니다. 바꾸는 동안 이 PC의 탈리가 꺼집니다.`]
        : [
            `지금 ${describe(from)} 연결을 끊고 ATEM ${address.trim()}에 연결합니다. 바꾸는 동안 이 PC의 탈리와 ${who}의 탈리가 꺼집니다.`,
            "받는 PC들은 새 ATEM의 상태를 받고, 번호 매핑은 새 ATEM에 저장된 매핑을 씁니다.",
          ],
    confirm: "바꾸기",
    run: async () => {
      await run();
    },
  };
}

/** '이전 출처로 다시 연결'(마지막으로 연결됐던 출처). 누를 때만 연결한다. */
export function reconnectPrevious(previous: PreviousSource) {
  const source = previous.source;
  if (source.kind === "atem") connectAtem(source.port === 9910 ? source.ip : `${source.ip}:${source.port}`);
  else if (source.kind === "link") startReceiving(source.port === 9911 ? source.ip : `${source.ip}:${source.port}`);
}


/** 받기를 끊는다(확인 단계). 확인창이 본 출처가 그대로일 때만 끊는다. */
export function stopReceiving() {
  const snap = app.snapshot;
  if (!snap) return;
  const from = currentSource(snap);
  app.confirm = {
    title: "받기를 끊을까요?",
    lines: ["이 PC의 탈리가 모두 꺼집니다.", "다시 받거나 ATEM에 연결하기 전까지 꺼져 있습니다."],
    confirm: "받기 끊기",
    danger: true,
    run: async () => {
      await app.run(() => api.disconnect(from));
    },
  };
}

/** '이 PC에서 보내기'를 켜거나 끈다. 끌 때는 확인 문구가 실제 영향 범위 전체(지금과 이후의 모든 받는 PC)를 말한다. */
export function setSending(enabled: boolean) {
  const run = async () => {
    const ok = await app.run(() => api.setLinkSend(enabled));
    if (ok !== undefined) app.showToast(enabled ? "이 PC에서 보내기를 켰습니다" : "이 PC에서 보내기를 껐습니다");
  };
  if (enabled) {
    void run();
    return;
  }
  const receivers = app.snapshot?.link.receivers ?? [];
  app.confirm = {
    title: "이 PC에서 보내기를 끌까요?",
    lines: [
      receivers.length > 0
        ? `지금 붙어 있는 받는 PC ${receivers.length}대(${receivers.map((r) => r.name).join(", ")})와, 확인하는 사이 붙은 PC를 포함해 이 PC에서 받는 모든 PC의 탈리가 꺼집니다.`
        : "지금 붙어 있는 받는 PC는 없지만, 확인하는 사이 붙은 PC가 있으면 그 PC의 탈리도 꺼집니다.",
      "다시 켤 때까지 어떤 TallyBridge도 이 PC에서 받을 수 없습니다.",
    ],
    confirm: "보내기 끄기",
    danger: true,
    run,
  };
}

/** 보내는 쪽: 받는 PC 하나를 끊는다(확인 단계). 그 PC의 설치 번호를 서버까지 실어 그 PC일 때만 끊고, 서버 결과가 올
 * 때까지 '끊는 중'으로 보이다 실제 결과로 알린다. */
export function kickReceiver(name: string, ip: string, port: number, install: string) {
  app.confirm = {
    title: `받는 PC ${name}의 연결을 끊을까요?`,
    lines: [
      `${name}(${ip})의 탈리가 모두 꺼집니다(끊기 통지가 닿으면 바로, 망이 끊겨 닿지 않으면 그 PC가 5초 뒤 스스로 끕니다).`,
      "그 PC에서 '다시 받기'를 누를 때까지 다시 붙지 않습니다.",
    ],
    confirm: "연결 끊기",
    danger: true,
    run: async () => {
      const outcome = await app.run(() => api.kickLinkReceiver(ip, port, install));
      if (outcome?.kind === "kick_requested") {
        // 엔진이 돌려준 요청 번호로 서버 결과를 찾는다(결과가 이미 와 있으면 지금 스냅샷으로 바로 확정한다).
        app.showToast(`${name} 연결을 끊는 중입니다…`);
        app.startKick(outcome.request, install);
      }
    },
  };
}
