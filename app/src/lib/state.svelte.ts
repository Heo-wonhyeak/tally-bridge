// 화면 전체가 함께 보는 상태. 엔진 스냅샷은 러스트 펌프가 초당 최대 4번 보내 준다.
import { listen } from "@tauri-apps/api/event";
import { api, errorText } from "./api";
import type { AppInfo, JobView, SiteView, Snapshot, UiView } from "./types";

export type Screen = "main" | "tallies" | "mapping" | "network" | "move" | "settings" | "help";
export type MoveView = "home" | "wizard" | "revert" | "recovery" | "check" | "finder";

/** 도움말 따라하기: 실제 화면 위에 단계 카드와 강조 표시를 띄운다. */
export interface GuideState {
  topic: string;
  step: number;
}

export interface ConfirmRequest {
  title: string;
  lines: string[];
  confirm: string;
  danger?: boolean;
  run: () => Promise<void> | void;
}

class AppState {
  ready = $state(false);
  loadError = $state<string | null>(null);
  info = $state<AppInfo | null>(null);
  snapshot = $state<Snapshot | null>(null);
  ui = $state<UiView | null>(null);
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
  /** 탈리별 재전송·끊김 기록(불안정 판정용). */
  history = new Map<string, { at: number; resends: number; disconnects: number }[]>();

  private toastTimer: ReturnType<typeof setTimeout> | null = null;
  private jobTimer: ReturnType<typeof setInterval> | null = null;

  async start() {
    try {
      const initial = await api.initial();
      this.info = initial.info;
      this.setSnapshot(initial.snapshot);
      this.ui = initial.ui;
      this.autostart = initial.autostart;
      this.job = initial.job;
      this.sites = await api.listSites();
      await listen<Snapshot>("tb:snapshot", (event) => this.setSnapshot(event.payload));
      this.ready = true;
    } catch (error) {
      this.loadError = errorText(error);
    }
  }

  setSnapshot(snapshot: Snapshot) {
    const previousKey = this.snapshot?.mapping.profile_key ?? null;
    this.snapshot = snapshot;
    this.recordHistory(snapshot);
    // 연결된 장비가 바뀌면 그 장비의 화면 설정(별칭·있어야 하는 탈리)을 다시 받는다.
    if (snapshot.mapping.profile_key !== previousKey) {
      api.ui().then((ui) => (this.ui = ui)).catch(() => {});
    }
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
      return undefined;
    }
  }

  async refreshSites() {
    const sites = await this.run(() => api.listSites());
    if (sites) this.sites = sites;
  }

  setJob(job: JobView | null) {
    this.job = job;
    // 보내는 동안에는 진행 상황을 자주 읽는다.
    if (job?.busy && !this.jobTimer) {
      this.jobTimer = setInterval(async () => {
        const latest = await api.job().catch(() => null);
        this.job = latest;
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
}

/** 불안정 판정에 쓰는 기록 길이. */
const HISTORY_MS = 5 * 60 * 1000;

export const app = new AppState();
