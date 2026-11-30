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
  Control,
  ControlOutcome,
  DeviceEditInput,
  DeviceStep,
  EditRecord,
  IdentifyStarted,
  IdentifyStatus,
  SourceRef,
  TallyRead,
  Mode,
  RevertTarget,
  ScanReport,
  ScanState,
  SiteInput,
  SiteView,
  Snapshot,
  Theme,
  UiView,
  ApprovedHolder,
} from "./types";

/** 오류를 사용자 문장으로 바꾼다. */
export function errorText(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "알 수 없는 오류가 났습니다. 다시 시도하세요.";
}

const applyControl = (control: Control) => invoke<ControlOutcome>("apply_control", { control });

/** 엔진이 '확인한 뒤 상태가 바뀌어 실행하지 않았다'고 거절했는지. */
export function isStale(error: unknown): boolean {
  return errorText(error).includes("상태가 바뀌어 실행하지 않았습니다");
}

export const api = {
  initial: () => invoke<Initial>("get_initial"),
  snapshot: () => invoke<Snapshot>("get_snapshot"),
  ui: () => invoke<UiView>("get_ui"),

  /** 엔진 상태 변경 명령. 확인창을 거치는 명령은 확인창이 가리킨 대상을 함께 싣는다. */
  control: (control: Control) => applyControl(control),
  connect: (address: string, from: SourceRef) => applyControl({ op: "connect_atem", address, from }),
  disconnect: (from: SourceRef) => applyControl({ op: "disconnect", from }),
  connectLink: (address: string, from: SourceRef) => applyControl({ op: "connect_link", address, from }),
  kickLinkReceiver: (ip: string, port: number, install: string) => applyControl({ op: "kick_receiver", ip, port, install }),
  setLinkSend: (enabled: boolean) => applyControl({ op: "set_link_send", enabled }),
  setMode: (mode: Mode, receiving: boolean) => applyControl({ op: "set_mode", mode, receiving }),
  setMappingEntry: (slot: number, input: number, device: string) => applyControl({ op: "set_mapping_entry", slot, input, device }),
  resetMapping: (device: string) => applyControl({ op: "reset_mapping", device }),
  setBind: (ip: string, from: string) => applyControl({ op: "set_bind", ip, from }),
  setSignalPoll: async (seconds: number) => {
    const outcome = await applyControl({ op: "set_signal_poll", seconds });
    return outcome.kind === "signal_poll" ? outcome.seconds : seconds;
  },

  setTheme: (theme: Theme) => invoke<UiView>("set_theme", { theme }),
  /** 장비별 화면 설정. `device`는 그 설정이 속한 장비 키(화면 설정의 device_key). 지금 장비와 같을 때만 바꾼다. */
  setExpected: (numbers: number[], device: string) => invoke<UiView>("set_expected", { numbers, device }),
  setAlias: (slot: number, name: string, device: string) => invoke<UiView>("set_alias", { slot, name, device }),
  setCardFilter: (filter: CardFilter, device: string) => invoke<UiView>("set_card_filter", { filter, device }),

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
  sendRest: (run: number) => invoke<JobView>("send_rest", { run }),
  stopRest: (run: number) => invoke<void>("stop_rest", { run }),
  sendOne: (index: number) => invoke<JobView>("send_one", { index }),
  closeJob: () => invoke<void>("close_job"),
  backups: () => invoke<BackupSummary[]>("list_backups"),
  revertTargets: (backupId: string) => invoke<RevertTarget[]>("revert_targets", { backupId }),
  /** `addresses`: 백업 항목 번호 → DHCP로 옮긴 탈리의 지금 주소. */
  /** `approved`: '같은 번호로 두 대 쓰기'를 고를 때 확인한 (주소, 번호) 쌍(그 밖의 탈리·번호면 거절). */
  startRevert: (backupId: string, addresses: Record<number, string> = {}, allowDuplicate = false, approved: ApprovedHolder[] = []) =>
    invoke<JobView>("start_revert", { backupId, addresses, allowDuplicate, approved }),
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

  /** 보관해 둔 탈리 설정(밝기). 탈리에 아무것도 보내지 않는다. */
  tallySettings: () => invoke<TallyRead[]>("get_tally_settings"),
  /** 탈리 설정 페이지를 한 대씩 읽는다(`addresses`가 없으면 접속한 탈리 전부). 송출 중인 탈리는 읽지 않는다. */
  readTallySettings: (addresses: string[] | null) => invoke<TallyRead[]>("read_tally_settings", { addresses }),
  /** 밝기 %(1~100) → 값(1~255) 표. 0번째가 1%. */
  brightnessScale: () => invoke<number[]>("brightness_scale"),
  tallyEditHistory: () => invoke<EditRecord[]>("tally_edit_history"),
  startDeviceEdit: (edits: DeviceEditInput[], allowDuplicate: boolean, approved: ApprovedHolder[] = []) =>
    invoke<JobView>("start_device_edit", { edits, allowDuplicate, approved }),
  /** 한 대씩 보내고 다시 접속을 확인한다. 멈추기는 `stopRest(run)`. */
  runDeviceEdit: (run: number, step: DeviceStep) => invoke<JobView>("run_device_edit", { run, step }),
  identifyStart: (address: string) => invoke<IdentifyStarted>("identify_start", { address }),
  /** 확인창에 보인 번호(켜 볼 수 있는 번호)만 차례로 켠다. */
  identifyAllStart: (numbers: number[]) => invoke<IdentifyStatus>("identify_all_start", { numbers }),
  identifyStop: () => invoke<boolean>("identify_stop"),

  qaEnabled: () => invoke<boolean>("qa_enabled"),
  qaFlow: () => invoke<string | null>("qa_flow"),
  qaSave: (name: string, dataUrl: string) => invoke<string>("qa_save", { name, dataUrl }),
  qaLog: (line: string) => invoke<void>("qa_log", { line }),
};
