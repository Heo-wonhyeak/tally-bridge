// 러스트 명령 호출. 오류는 러스트가 만든 한국어 문장(문자열)으로 온다.
import { invoke } from "@tauri-apps/api/core";
import type {
  ArrivalView,
  BackupSummary,
  CardFilter,
  CheckResult,
  ImportResult,
  Initial,
  JobView,
  Mode,
  RevertTarget,
  ScanReport,
  ScanState,
  SiteInput,
  SiteView,
  Snapshot,
  Theme,
  UiView,
} from "./types";

/** 오류를 사용자 문장으로 바꾼다. */
export function errorText(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "알 수 없는 오류가 났습니다. 다시 시도하세요.";
}

export const api = {
  initial: () => invoke<Initial>("get_initial"),
  snapshot: () => invoke<Snapshot>("get_snapshot"),
  ui: () => invoke<UiView>("get_ui"),

  connect: (address: string) => invoke<void>("connect_atem", { address }),
  disconnect: () => invoke<void>("disconnect_atem"),
  setMode: (mode: Mode) => invoke<void>("set_mode", { mode }),
  setMappingEntry: (slot: number, input: number) => invoke<void>("set_mapping_entry", { slot, input }),
  resetMapping: () => invoke<void>("reset_mapping"),
  setBind: (ip: string) => invoke<void>("set_bind_interface", { ip }),
  setSignalPoll: (seconds: number) => invoke<number>("set_signal_poll", { seconds }),

  setTheme: (theme: Theme) => invoke<UiView>("set_theme", { theme }),
  setExpected: (numbers: number[]) => invoke<UiView>("set_expected", { numbers }),
  setAlias: (slot: number, name: string) => invoke<UiView>("set_alias", { slot, name }),
  setCardFilter: (filter: CardFilter) => invoke<UiView>("set_card_filter", { filter }),

  copy: (value: string) => invoke<void>("copy_text", { value }),
  openLogs: () => invoke<void>("open_log_folder"),
  setAutostart: (enabled: boolean) => invoke<boolean>("set_autostart", { enabled }),

  listSites: () => invoke<SiteView[]>("list_sites"),
  saveSite: (input: SiteInput) => invoke<SiteView>("save_site", { input }),
  deleteSite: (id: string) => invoke<void>("delete_site", { id }),
  exportSite: (id: string, includePassword: boolean) =>
    invoke<string | null>("export_site", { id, includePassword }),
  importSite: () => invoke<ImportResult | null>("import_site"),
  checkSite: (id: string) => invoke<CheckResult>("check_site_addresses", { id }),

  job: () => invoke<JobView | null>("get_job"),
  startMove: (siteId: string, addresses: string[]) => invoke<JobView>("start_move", { siteId, addresses }),
  sendTrial: (index: number) => invoke<JobView>("send_trial", { index }),
  confirmTrial: () => invoke<JobView>("confirm_trial"),
  sendRest: () => invoke<JobView>("send_rest"),
  stopRest: () => invoke<void>("stop_rest"),
  sendOne: (index: number) => invoke<JobView>("send_one", { index }),
  closeJob: () => invoke<void>("close_job"),
  backups: () => invoke<BackupSummary[]>("list_backups"),
  revertTargets: (backupId: string) => invoke<RevertTarget[]>("revert_targets", { backupId }),
  /** `addresses`: 백업 항목 번호 → DHCP로 옮긴 탈리의 지금 주소. */
  startRevert: (backupId: string, addresses: Record<number, string> = {}) =>
    invoke<JobView>("start_revert", { backupId, addresses }),
  startRecovery: (siteId: string) => invoke<JobView>("start_recovery", { siteId }),
  recoveryRead: (expectedTallyNo: number | null) => invoke<JobView>("recovery_read", { expectedTallyNo }),
  recoverySend: () => invoke<JobView>("recovery_send"),
  recoveryForget: (tallyNo: number) => invoke<JobView>("recovery_forget", { tallyNo }),

  getScan: () => invoke<ScanState>("get_scan"),
  /** `start`·`end`를 비우면 연결의 네트워크 전체(/24 이하)를 찾는다. */
  scanTallies: (interfaceIp: string, start: string | null, end: string | null) =>
    invoke<ScanReport>("scan_tallies", { interfaceIp, start, end }),
  scanAddress: (address: string) => invoke<ScanReport>("scan_address", { address }),
  startRelink: (addresses: string[], relayIp: string) => invoke<JobView>("start_relink", { addresses, relayIp }),
  checkArrival: (restart = false) => invoke<ArrivalView>("check_arrival", { restart }),
  dismissOnboarding: () => invoke<UiView>("dismiss_onboarding"),

  qaEnabled: () => invoke<boolean>("qa_enabled"),
  qaFlow: () => invoke<string | null>("qa_flow"),
  qaSave: (name: string, dataUrl: string) => invoke<string>("qa_save", { name, dataUrl }),
  qaLog: (line: string) => invoke<void>("qa_log", { line }),
};
