// 화면 전체가 함께 보는 상태. 엔진 스냅샷은 러스트 펌프가 초당 최대 4번 보내 준다.
import { listen } from "@tauri-apps/api/event";
import { api, errorText, isStale } from "./api";
import { deviceKeyOf } from "./domain";
import type { LinkSide } from "./link";
import { camFull } from "./domain";
import { restartingFromMarks, updateRestartMarks, type RestartMark } from "./tallyEdit";
import type { AppInfo, JobView, SiteView, Snapshot, TallyRead, UiView } from "./types";

export type Screen = "main" | "tallies" | "tally-settings" | "mapping" | "network" | "link" | "move" | "settings" | "help";

/** 밝기·번호를 정하는 창(탈리 설정·이름·번호 매핑 화면이 함께 연다). */
export type DeviceDialog = { kind: "brightness"; ips: string[] } | { kind: "renumber"; ip: string };
export type MoveView = "home" | "wizard" | "revert" | "recovery" | "check" | "finder";

/** 도움말 따라하기: 실제 화면 위에 단계 카드와 강조 표시를 띄운다. */
export interface GuideState {
  topic: string;
  step: number;
}

export interface ConfirmRequest {
  title: string;
  /** 문장들. `{ bold }`는 굵게 보인다(재시작 경고 등). */
  lines: (string | { bold: string })[];
  confirm: string;
  danger?: boolean;
  run: () => Promise<void> | void;
  /** 취소했을 때 할 일(확인창을 연 선택 표시를 실제 값으로 되돌리기 등). */
  cancel?: () => void;
}

class AppState {
  ready = $state(false);
  loadError = $state<string | null>(null);
  info = $state<AppInfo | null>(null);
  snapshot = $state<Snapshot | null>(null);
  /** 러스트가 준 화면 설정 그대로. 화면은 `ui`(받는 중이면 보내는 PC의 카메라 이름을 덮어쓴 것)를 쓴다. */
  rawUi = $state<UiView | null>(null);
  /** 연결 도우미에서 고른 쪽(고르기 전에는 지금 역할을 따른다). */
  linkSide = $state<LinkSide | null>(null);

  /** 화면 설정. 다른 TallyBridge에서 받는 중이면 카메라 이름은 보내는 PC의 값이다. */
  get ui(): UiView | null {
    const raw = this.rawUi;
    const source = this.snapshot?.link.source;
    if (!raw || !source) return raw;
    return { ...raw, device: { ...raw.device, ui: { ...raw.device.ui, aliases: source.aliases } } };
  }

  /** 장비별 화면 설정을 받는 유일한 길(get_ui·각 설정 명령의 응답·처음 불러오기 모두). 응답의 장비 키가 지금
   * 스냅샷의 장비와 같을 때만 반영한다. 다르면(늦게 온 다른 장비의 응답) 버리고 지금 장비의 설정을 다시 받는다. */
  acceptUi(ui: UiView | null | undefined): boolean {
    if (!ui) return false;
    if (this.snapshot && ui.device_key !== deviceKeyOf(this.snapshot)) {
      this.refreshUi();
      return false;
    }
    this.rawUi = ui;
    return true;
  }

  /** 마지막으로 화면 설정을 다시 요청한 화면 스냅샷. 같은 스냅샷에서는 한 번만 요청한다(엔진이 화면보다 앞서
   * 장비가 바뀐 경우 응답마다 다시 요청하지 않게). 다음 스냅샷이 오면 장비 키를 다시 대조한다. */
  private uiRequestedFor = -1;
  /** 받은 화면 스냅샷의 차례 번호(setSnapshot마다 1씩). */
  private snapshotSeq = 0;

  /** 지금 장비의 화면 설정을 다시 받는다(화면 스냅샷 하나당 한 번). 응답도 acceptUi를 거친다. */
  refreshUi() {
    if (this.uiRequestedFor === this.snapshotSeq) return;
    this.uiRequestedFor = this.snapshotSeq;
    api
      .ui()
      .then((ui) => this.acceptUi(ui))
      .catch(() => undefined);
  }
  autostart = $state<boolean | null>(null);
  job = $state<JobView | null>(null);
  sites = $state<SiteView[]>([]);
  screen = $state<Screen>("main");
  moveView = $state<MoveView>("home");
  checkSiteId = $state<string | null>(null);
  confirm = $state<ConfirmRequest | null>(null);
  modal = $state<string | null>(null);
  toast = $state<string | null>(null);
  warnOpen = $state(false);
  /** 도움말 화면에서 보고 있는 주제와 단계. */
  helpTopic = $state<string | null>(null);
  helpStep = $state(0);
  /** 실제 화면에서 따라 하는 중인 도움말 단계(없으면 null). */
  guide = $state<GuideState | null>(null);
  /** 사용자가 "확인"을 누른 PC 주소 목록(이 목록이 그대로면 IP 바뀜 경고를 다시 띄우지 않는다). */
  ackedAddrs = $state<string | null>(null);
  /** 탈리 설정: 탈리에서 읽은 밝기·번호(주소별 마지막 값). */
  tallyReads = $state<TallyRead[]>([]);
  /** 밝기 %(1~100) → 탈리 값 표(러스트가 tally-config 규칙으로 만든 것). 0번째가 1%. */
  brightnessScale = $state<number[]>([]);
  /** 열린 밝기·번호 창. */
  deviceDialog = $state<DeviceDialog | null>(null);
  /** 저장으로 재시작 중인 탈리(주소별 표시). 작업 화면을 닫거나 진행 상황을 더 읽지 않아도 시각·재접속으로 끝난다. */
  private restartMarks: RestartMark[] = [];
  /** 마지막으로 시작한 밝기·번호 되돌리기(같은 번호로 두 대 쓰기로 다시 미리보기할 때 쓴다). */
  deviceRevert = $state<{ id: string; addresses: Record<number, string> } | null>(null);
  /** 마지막으로 알린 불 켜 보기 끝(같은 것을 두 번 알리지 않는다). */
  private identifyNoticed = 0;
  /** 탈리별 재전송·끊김 기록(불안정 판정용). */
  history = new Map<string, { at: number; resends: number; disconnects: number }[]>();

  private toastTimer: ReturnType<typeof setTimeout> | null = null;
  private jobTimer: ReturnType<typeof setInterval> | null = null;

  async start() {
    try {
      const initial = await api.initial();
      this.info = initial.info;
      this.setSnapshot(initial.snapshot);
      this.acceptUi(initial.ui);
      this.autostart = initial.autostart;
      // 처음 받은 작업도 같은 길로(보내는 중이면 진행 상황을 읽기 시작한다).
      this.setJob(initial.job);
      this.sites = await api.listSites();
      this.brightnessScale = await api.brightnessScale().catch(() => []);
      this.identifyNoticed = initial.snapshot.identify?.last?.at_unix_ms ?? 0;
      await listen<Snapshot>("tb:snapshot", (event) => this.setSnapshot(event.payload));
      this.ready = true;
    } catch (error) {
      this.loadError = errorText(error);
    }
  }

  setSnapshot(snapshot: Snapshot) {
    this.restartMarks = updateRestartMarks(this.restartMarks, this.job, snapshot, Date.now());
    snapshot.restarting = restartingFromMarks(this.restartMarks);
    this.noticeIdentify(snapshot);
    this.snapshot = snapshot;
    this.snapshotSeq += 1;
    this.recordHistory(snapshot);
    // 화면 설정이 지금 장비의 것이 아니면(장비가 바뀜) 그 장비의 화면 설정을 다시 받는다. 장비가 바뀐 순간만이
    // 아니라 매 스냅샷마다 보므로, 늦게 온 응답으로 어긋나도 다음 스냅샷에 바로잡는다.
    if (this.rawUi && this.rawUi.device_key !== deviceKeyOf(snapshot)) this.refreshUi();
    this.settleKicks(snapshot);
  }

  /** 끊기를 맡긴 받는 PC(엔진이 돌려준 요청 번호 → 설치 번호). 같은 요청 번호의 서버 결과가 오면 실제 결과로
   * 알리고 지운다(시각으로 짝짓지 않는다). 결과를 놓치면(KICK_WAIT_MS 안에 오지 않음) '끊는 중'을 끝내고 최신
   * 목록으로 다시 조작할 수 있게 한다. */
  kicking = $state<Record<number, string>>({});

  /** 끊기를 맡겼다. 결과가 오지 않으면 일정 시간 뒤 대기를 끝낸다. */
  startKick(request: number, install: string) {
    this.kicking = { ...this.kicking, [request]: install };
    if (this.snapshot) this.settleKicks(this.snapshot);
    setTimeout(() => {
      if (!(request in this.kicking)) return;
      const { [request]: _, ...rest } = this.kicking;
      this.kicking = rest;
      this.showToast("끊기 결과를 확인하지 못했습니다. 받는 PC 목록에서 지금 상태를 보고 필요하면 다시 끊으세요.");
    }, KICK_WAIT_MS);
  }

  /** 그 설치 번호의 받는 PC를 끊는 중인지. */
  isKicking(install: string): boolean {
    return Object.values(this.kicking).includes(install);
  }

  settleKicks(snapshot: Snapshot) {
    for (const key of Object.keys(this.kicking)) {
      const request = Number(key);
      const done = snapshot.link.kicks.find((kick) => kick.request === request);
      if (!done) continue;
      const { [request]: _, ...rest } = this.kicking;
      this.kicking = rest;
      this.showToast(
        done.result === "kicked"
          ? "받는 PC를 끊었습니다"
          : done.result === "gone"
            ? "그 받는 PC는 이미 떠나 있어 끊을 것이 없었습니다"
            : "그 주소에 다른 PC가 붙어 있어 끊지 않았습니다(목록을 다시 확인하세요)",
      );
    }
  }

  /** 화면 설정이 지금 장비의 것인지(아니면 편집하지 않는다: 다른 장비의 값으로 덮어쓰지 않게). */
  get uiForCurrentDevice(): UiView | null {
    const ui = this.ui;
    if (!ui || !this.snapshot) return null;
    return ui.device_key === deviceKeyOf(this.snapshot) ? ui : null;
  }

  /** 기기 설정 작업이 바뀌면 재시작 중인 탈리 표시를 바로 맞춘다(다음 스냅샷을 기다리지 않는다). */
  private markRestarting() {
    if (!this.snapshot) return;
    this.restartMarks = updateRestartMarks(this.restartMarks, this.job, this.snapshot, Date.now());
    this.snapshot.restarting = restartingFromMarks(this.restartMarks);
  }

  /** 불 켜 보기가 끝나면(차례로 모두가 진행 중이 아닐 때) 화면 아래에 한 번 알린다. */
  private noticeIdentify(snapshot: Snapshot) {
    const last = snapshot.identify?.last;
    if (!last || last.at_unix_ms <= this.identifyNoticed) return;
    this.identifyNoticed = last.at_unix_ms;
    if (snapshot.identify?.sweep?.running || snapshot.identify?.active) return;
    const name = camFull(this.ui, last.tally_no);
    const text: Record<string, string> = {
      completed: `${name} 불 켜 보기를 마쳤습니다`,
      on_program: `${name}가 송출이 되어 불 켜 보기를 그만두었습니다`,
      on_preview: `${name}가 프리뷰가 되어 불 켜 보기를 그만두었습니다`,
      number_changed: `${name} 탈리의 번호를 다시 읽게 되어 불 켜 보기를 그만두었습니다`,
    };
    if (text[last.reason]) this.showToast(text[last.reason]!);
  }

  private recordHistory(snapshot: Snapshot) {
    const now = Date.now();
    for (const device of snapshot.server.devices) {
      const resends = snapshot.server.clients
        .filter((client) => client.ip === device.ip)
        .reduce((sum, client) => sum + client.resend_count, 0);
      const list = this.history.get(device.ip) ?? [];
      list.push({ at: now, resends, disconnects: device.disconnect_count });
      while (list.length > 0 && now - list[0]!.at > HISTORY_MS) list.shift();
      this.history.set(device.ip, list);
    }
  }

  showToast(text: string) {
    this.toast = text;
    if (this.toastTimer) clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => (this.toast = null), 2400);
  }

  /** 명령을 실행하고, 실패하면 사용자 문장을 알림으로 보여 준다. */
  async run<T>(work: () => Promise<T>): Promise<T | undefined> {
    try {
      return await work();
    } catch (error) {
      this.showToast(errorText(error));
      // 화면을 그린 뒤 상태가 바뀌어 엔진이 거절했다: 최신 상태를 바로 받아 다시 보이게 한다(사용자가 바뀐 상태로 다시 확인).
      if (isStale(error)) void api.snapshot().then((snapshot) => this.setSnapshot(snapshot)).catch(() => undefined);
      return undefined;
    }
  }

  async refreshSites() {
    const sites = await this.run(() => api.listSites());
    if (sites) this.sites = sites;
  }

  setJob(job: JobView | null) {
    this.job = job;
    this.markRestarting();
    // 보내는 동안에는 진행 상황을 자주 읽는다.
    if (job?.busy && !this.jobTimer) {
      this.jobTimer = setInterval(async () => {
        const latest = await api.job().catch(() => null);
        this.job = latest;
        this.markRestarting();
        if (!latest?.busy && this.jobTimer) {
          clearInterval(this.jobTimer);
          this.jobTimer = null;
        }
      }, 400);
    }
  }

  go(screen: Screen) {
    this.screen = screen;
    this.modal = null;
  }

  /** 기기 설정 작업 화면('탈리 설정')으로 간다. */
  openDeviceJob(job: JobView) {
    this.deviceDialog = null;
    this.setJob(job);
    this.go("tally-settings");
  }
}

/** 끊기 결과를 기다리는 최대 시간. 서버는 결과를 1분 동안 싣고 보통 1초 안에 처리한다. */
const KICK_WAIT_MS = 15_000;

/** 불안정 판정에 쓰는 기록 길이. */
const HISTORY_MS = 5 * 60 * 1000;

export const app = new AppState();
