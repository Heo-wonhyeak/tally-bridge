// '불 켜 보기'와 '차례로 모두 켜 보기'를 누를 때의 동작(세 화면이 함께 쓴다). ATEM(또는 보내는 PC)에 연결돼
// 있으면 둘 다 한 번 확인받은 뒤에만 시작한다. 시작 결과의 same_number로 함께 깜빡이는 대수를 알린다.
import { api } from "./api";
import { camFull, devicesFor } from "./domain";
import { app } from "./state.svelte";
import { identifyNeedsConfirm, sweepNumbers } from "./tallyEdit";
import type { TallyDevice } from "./types";

const STOP_LINE = "깜빡이는 동안 실제로 송출·프리뷰가 되면 바로 그만두고 실제 불을 켭니다.";

/** 확인이 필요하면 확인창을 띄우고, 아니면 바로 실행한다. */
function confirmFirst(title: string, lines: string[], confirm: string, run: () => Promise<void>) {
  if (!app.snapshot || !identifyNeedsConfirm(app.snapshot)) {
    void run();
    return;
  }
  app.confirm = { title, lines, confirm, run };
}

/** 탈리 한 대(번호가 같은 탈리가 여러 대면 그 탈리들)에 초록 불을 깜빡인다. */
export function pressIdentify(device: TallyDevice) {
  if (!device.tally_no || !app.snapshot) return;
  const name = camFull(app.ui, device.tally_no);
  const same = devicesFor(app.snapshot, device.tally_no).length;
  const start = async () => {
    const started = await app.run(() => api.identifyStart(device.ip));
    if (started && started.same_number > 1)
      app.showToast(`${name} 번호의 탈리 ${started.same_number}대가 함께 깜빡입니다(번호가 같습니다)`);
  };
  confirmFirst(
    `${name}의 불을 켜 볼까요?`,
    [
      same > 1
        ? `번호가 ${device.tally_no}번인 탈리 ${same}대에 함께 초록 불을 0.4초씩 5번(약 4초) 깜빡입니다. 빨강(송출)은 켜지 않습니다.`
        : "이 탈리 한 대에만 초록 불을 0.4초씩 5번(약 4초) 깜빡입니다. 빨강(송출)은 켜지 않습니다.",
      "지금 ATEM에 연결되어 있습니다. 방송 중이면 카메라맨이 프리뷰로 오해할 수 있습니다.",
      STOP_LINE,
    ],
    "불 켜 보기",
    start,
  );
}

/** 접속한 탈리의 번호를 순서대로 하나씩 깜빡인다. */
export function pressIdentifyAll() {
  if (!app.snapshot) return;
  // 확인창과 시작 명령이 같은 번호 목록을 쓴다(번호 모름·1~40 밖·송출·프리뷰·초록 안 켜는 모드는 뺀다).
  const numbers = sweepNumbers(app.snapshot, app.tallyReads);
  if (numbers.length === 0) {
    app.showToast("지금 켜 볼 수 있는 번호가 없습니다(송출·프리뷰 중, 번호 확인 중, 초록을 켜지 않는 모드).");
    return;
  }
  confirmFirst(
    "접속한 탈리를 차례로 켜 볼까요?",
    [
      `번호 ${numbers.length}개(${numbers.join("·")}번)를 번호 순서로 하나씩 초록 불을 0.4초씩 5번 깜빡입니다. 번호가 같은 탈리는 함께 깜빡입니다. 빨강(송출)은 켜지 않습니다.`,
      "지금 ATEM에 연결되어 있습니다. 방송 중이면 카메라맨이 프리뷰로 오해할 수 있습니다.",
      "차례가 왔을 때 송출·프리뷰 중인 번호는 건너뜁니다. " + STOP_LINE,
    ],
    "차례로 모두 켜 보기",
    async () => {
      // 승인하는 순간 다시 본다: 확인창에 보인 번호와 달라졌으면(끊김·송출 시작 등) 시작하지 않는다.
      const now = app.snapshot ? sweepNumbers(app.snapshot, app.tallyReads) : [];
      if (now.join(",") !== numbers.join(",")) {
        app.showToast("확인창을 연 뒤 켜 볼 수 있는 탈리가 바뀌어 시작하지 않았습니다. 다시 누르세요.");
        return;
      }
      await app.run(() => api.identifyAllStart(numbers));
    },
  );
}
