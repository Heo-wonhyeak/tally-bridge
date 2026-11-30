// 경고 띠에 보일 것들. 급한 것부터 줄을 세운다(맨 앞 1개만 보이고 나머지는 "외 n건"으로 접힌다).
// 확장자를 붙여 node 시험(tests/*.test.mjs)에서도 그대로 읽힌다.
import { camFull, duplicateNumbers, missingNumbers, remoteMode } from "./domain.ts";
import { linkMessages } from "./link.ts";
import type { Screen } from "./state.svelte";
import type { Snapshot, UiView } from "./types";

export interface Warning {
  id: string;
  /** red = 지금 탈리 불이 틀리거나 꺼질 수 있음, yellow = 확인 필요. */
  kind: "red" | "yellow";
  title: string;
  body: string;
  go: Screen;
  label: string;
}

export function addrSignature(snapshot: Snapshot): string {
  return snapshot.network.addrs.map((addr) => addr.ip).join(",");
}

export function warningsOf(snapshot: Snapshot, ui: UiView | null, ackedAddrs: string | null): Warning[] {
  const list: Warning[] = [];
  const socket = snapshot.server.socket;
  // 두 대 연결로 보내는 중이면 탈리는 받는 PC에 붙는다. 이 PC의 9910 문제는 이 PC에 직접 붙는 탈리에만 해당한다.
  const remote = remoteMode(snapshot);
  if (socket.state === "bind_failed") {
    list.push(
      remote
        ? {
            id: "bind",
            kind: "yellow",
            title: "이 PC의 탈리 접속 포트를 열지 못했습니다",
            body: `이 PC에 직접 붙는 탈리는 접속할 수 없습니다(UDP ${snapshot.server.port}). 두 대 연결로 받는 PC에 붙은 탈리는 이 문제와 상관없이 받는 PC를 통해 계속 동작합니다.`,
            go: "network",
            label: "해결 방법 보기",
          }
        : {
            id: "bind",
            kind: "red",
            title: "탈리가 접속할 수 없습니다",
            body: `탈리를 받는 포트(UDP ${snapshot.server.port})를 열지 못했습니다. 지금은 이 PC에 붙는 어떤 탈리에도 불이 들어오지 않습니다.`,
            go: "network",
            label: "해결 방법 보기",
          },
    );
  }
  // 두 대 연결: 급한 것(빨강)은 ATEM 경고와 같은 자리에, 노랑은 뒤에 둔다.
  const link = linkMessages(snapshot).map(
    (message): Warning => ({
      id: message.id,
      kind: message.kind,
      title: message.title,
      body: message.body,
      go: "link",
      label: "해결 방법 보기",
    }),
  );
  list.push(...link.filter((w) => w.kind === "red"));
  const atem = snapshot.atem;
  if (atem.target && (atem.state === "reconnecting" || atem.state === "connecting" || atem.state === "full")) {
    list.push({
      id: "atem",
      kind: "red",
      title: atem.state === "full" ? "ATEM 접속 자리가 가득 찼습니다" : "ATEM에 연결되지 않았습니다",
      body: `${atem.target.ip} 에 다시 연결하는 중입니다. 연결될 때까지 모든 탈리가 꺼져 있습니다.`,
      go: "main",
      label: "메인 보기",
    });
  }
  const missing = missingNumbers(snapshot, ui);
  // 단독 운용에서 9910이 막혔으면 미접속은 그 결과라 따로 알리지 않는다. 받는 PC 보고로 판단할 때는 그대로 알린다.
  if (missing.length > 0 && (remote || socket.state !== "bind_failed")) {
    list.push({
      id: "missing",
      kind: "red",
      title: `${missing.map((n) => camFull(ui, n)).join(", ")} 탈리 미접속`,
      body: "있어야 하는 탈리가 접속하지 않았습니다.",
      go: "tallies",
      label: "탈리 목록 보기",
    });
  }
  for (const conflict of snapshot.address_watch.conflicts) {
    list.push({
      id: `addr-${conflict.ip}`,
      kind: "red",
      title: `${conflict.ip}을 다른 기기가 쓰고 있어요`,
      body: `이 장소의 탈리 주소인데 탈리가 아닌 기기${conflict.mac ? `(기기 번호 ${conflict.mac})` : ""}가 응답합니다. 그 주소의 탈리가 접속하지 못하거나 끊길 수 있습니다.`,
      go: "move",
      label: "주소 점검 보기",
    });
  }
  const unchecked = snapshot.address_watch.unchecked;
  if (unchecked.length > 0) {
    list.push({
      id: "addr-unchecked",
      kind: "yellow",
      title: `탈리 주소 ${unchecked.length}개를 확인하지 못했습니다`,
      body: `주소 감시가 ${unchecked.join(", ")}을(를) 확인하지 못해, 다른 기기가 쓰고 있어도 알 수 없습니다. ${snapshot.address_watch.unchecked_reason ?? ""}`.trim(),
      go: "move",
      label: "주소 점검 보기",
    });
  }
  if (snapshot.network.changed_since_start && ackedAddrs !== addrSignature(snapshot)) {
    const now = snapshot.network.addrs.map((addr) => addr.ip).join(", ") || "없음";
    list.push({
      id: "ip",
      kind: "yellow",
      title: "이 PC의 IP 주소가 바뀌었습니다",
      body: `지금 주소: ${now}. 탈리에는 예전 주소가 들어 있으면 접속하지 못합니다.`,
      go: "network",
      label: "네트워크 화면 보기",
    });
  }
  if (snapshot.network.bind_ip_missing) {
    list.push({
      id: "bind-ip",
      kind: "yellow",
      title: `탈리를 받기로 한 주소(${snapshot.server.bind_ip})가 지금 이 PC에 없습니다`,
      body: "받을 네트워크를 '모든 네트워크'로 바꾸거나 PC의 주소를 확인하세요.",
      go: "network",
      label: "네트워크 화면 보기",
    });
  }
  for (const number of duplicateNumbers(snapshot)) {
    list.push({
      id: `dup-${number}`,
      kind: "yellow",
      title: `${camFull(ui, number)} 번호의 탈리가 2대 이상 접속해 있습니다`,
      body: "같은 번호의 탈리들이 같은 카메라의 불을 켭니다. 의도한 것이 아니면 '탈리 설정'에서 한 대의 탈리 번호를 바꾸세요.",
      go: "tallies",
      label: "탈리 목록 보기",
    });
  }
  if (snapshot.mapping.profile_match === "product_name") {
    list.push({
      id: "profile",
      kind: "yellow",
      title: "예전에 저장한 번호 매핑을 적용했습니다",
      body: `ATEM의 주소가 바뀌어, 제품명이 같은 장비(${snapshot.mapping.matched_profile_key ?? "?"})의 매핑을 가져왔습니다. 같은 장비가 아니면 번호 매핑 화면에서 1:1로 되돌리세요.`,
      go: "mapping",
      label: "번호 매핑 보기",
    });
  } else if (snapshot.mapping.profile_match === "ambiguous") {
    list.push({
      id: "profile-ambiguous",
      kind: "yellow",
      title: "저장된 매핑 중 어느 것인지 알 수 없어 1:1로 시작했습니다",
      body: "제품명이 같은 장비의 매핑이 여러 개 있습니다. 필요하면 번호 매핑 화면에서 다시 맞추세요.",
      go: "mapping",
      label: "번호 매핑 보기",
    });
  }
  list.push(...link.filter((w) => w.kind === "yellow"));
  return list;
}
