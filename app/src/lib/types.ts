// 러스트 쪽 자료형(serde JSON)과 같은 모양. 필드 이름은 러스트 그대로다.

export type Mode = "tlin" | "me1";
export type AtemState = "idle" | "connecting" | "syncing" | "connected" | "reconnecting" | "full";

export interface AtemTarget {
  ip: string;
  port: number;
}

export interface AtemStatus {
  state: AtemState;
  target: AtemTarget | null;
  origin: "manual" | "auto" | null;
  product_name: string | null;
  model_code: number | null;
  protocol_version: string | null;
  me_count: number | null;
  source_count: number | null;
  input_count: number | null;
  rtt_ms: number | null;
  last_recv_age_ms: number | null;
  reconnect_count: number;
  program: (number | null)[];
  preview: (number | null)[];
  tlin: number[];
  last_error: string | null;
}

export type ServerSocket =
  | { state: "starting" }
  | { state: "listening" }
  | { state: "bind_failed"; kind: "addr_in_use" | "addr_not_available" | "permission_denied" | "other"; message: string };

export interface TallyClient {
  ip: string;
  port: number;
  initialized: boolean;
  last_recv_age_ms: number;
  connected_unix_ms: number;
  resend_count: number;
}

export interface TallyDevice {
  ip: string;
  tally_no: number | null;
  active_sessions: number;
  connect_count: number;
  disconnect_count: number;
  last_recv_age_ms: number | null;
  last_recv_unix_ms: number | null;
  signal_dbm: number | null;
  signal_age_ms: number | null;
}

export interface ServerStatus {
  socket: ServerSocket;
  bind_ip: string;
  port: number;
  /** 마지막으로 요청한 바인딩(바꾸는 중이면 bind_ip와 다를 수 있다). */
  requested_bind_ip?: string;
  /** 바인딩을 바꾸는 중(요청한 바인딩이 아직 적용되지 않음). 이때 socket·bind_ip는 곧 버려질 옛 값이다. */
  bind_pending?: boolean;
  max_clients: number;
  clients: TallyClient[];
  devices: TallyDevice[];
  rejected_count: number;
  invalid_packets: number;
}

export interface MappingStatus {
  profile_key: string | null;
  profile_match: "exact" | "product_name" | "ambiguous" | "none";
  matched_profile_key: string | null;
  table: number[];
  identity: boolean;
}

export interface AtemCandidate {
  name: string;
  ip: string;
  port: number;
  services: string[];
  host: string | null;
}

export interface LocalAddr {
  name: string;
  ip: string;
  prefix_len: number;
  link_local: boolean;
}

export interface AddressConflict {
  ip: string;
  mac: string | null;
  since_unix_ms: number;
}

export type LinkState = "connecting" | "handshaking" | "connected" | "no_answer" | "refused" | "reconnecting" | "stopped";

export type LinkProblemCode =
  | "self_address"
  | "looks_like_atem"
  | "no_answer"
  | "peer_receiving"
  | "loop"
  | "version_incompatible"
  | "full"
  | "kicked"
  | "link_lost"
  | "peer_no_atem"
  | "peer_atem_lost"
  | "peer_has_tallies"
  | "many_receivers"
  | "version_mismatch"
  | "source_now_receiving"
  | "send_disabled"
  | "not_tally_bridge";

export interface LinkProblem {
  code: LinkProblemCode;
  peer_version: string | null;
  peer_proto: number | null;
  product_name: string | null;
  refused: boolean;
  not_tailscale: boolean;
  count: number | null;
}

export interface LinkTarget {
  ip: string;
  port: number;
}

export interface LinkPeerInfo {
  name: string;
  app_version: string;
  proto_version: number;
  node_id: string;
}

export interface LinkSource {
  target: LinkTarget;
  state: LinkState;
  peer: LinkPeerInfo | null;
  problem: LinkProblem | null;
  warnings: LinkProblem[];
  atem_connected: boolean;
  atem_state: AtemState | null;
  product_name: string | null;
  profile_key: string | null;
  input_count: number | null;
  mode: Mode | null;
  table: number[];
  aliases: Record<string, string>;
  /** 카메라 이름 확인 중(지금 상태와 같은 판의 이름이 아직 오지 않음). 이때 aliases는 비어 있다. */
  names_pending: boolean;
  /** 매핑 전 ATEM 입력별 플래그(입력 1부터, bit0 = PGM, bit1 = PVW). 'ATEM 입력 전체' 카드용. */
  inputs: number[];
  sender_tally_count: number;
  receiver_count: number;
  last_recv_age_ms: number | null;
  connected_since_unix_ms: number | null;
  reconnect_count: number;
  rtt_ms: number | null;
}

export interface LinkReceiver {
  ip: string;
  port: number;
  name: string;
  app_version: string;
  proto_version: number;
  version_mismatch: boolean;
  tally_count: number;
  tally_numbers: number[];
  /** 접속했지만 번호를 아직 읽지 못한 탈리 수. */
  tally_unknown: number;
  /** 그 PC가 탈리 접속을 한 번이라도 알려 왔는지(거짓이면 탈리 수·번호는 아직 모름). */
  reported: boolean;
  sees_atem: boolean;
  connected_unix_ms: number;
  last_recv_age_ms: number;
  resend_count: number;
  /** 그 PC의 설치 식별 번호(16진수). 거절 기록과 같은 PC인지 이것으로 본다. */
  install: string;
}

export interface LinkRefusal {
  ip: string;
  name: string | null;
  code: LinkProblemCode;
  peer_version: string | null;
  /** 요청한 PC의 연동 프로토콜 번호(앱 버전을 모를 때도 버전 안내에 쓴다). */
  peer_proto?: number | null;
  at_unix_ms: number;
  /** 마지막 거절 뒤 지난 시간(ms). */
  age_ms?: number;
  /** 같은 PC가 같은 이유로 거절된 횟수(1 = 처음 요청). 2 이상이면 그 PC가 다시 요청한 것이다. */
  count?: number;
  /** 요청한 PC의 설치 식별 번호(그 PC가 스스로 밝힌 뒤의 거절만). 같은 PC인지 이것으로 본다. */
  install?: string | null;
}

export interface LinkDeparted {
  ip: string;
  name: string;
  at_unix_ms: number;
}


export interface LinkStatus {
  send_enabled: boolean;
  socket: ServerSocket;
  port: number;
  name: string;
  node_id: string;
  app_version: string;
  proto_version: number;
  min_peer_proto: number;
  receivers: LinkReceiver[];
  refusals: LinkRefusal[];
  departed: LinkDeparted[];
  /** 마지막으로 연결됐던 출처(지금 출처와 다를 때만). */
  previous: PreviousSource | null;
  /** 받는 PC 끊기 결과(최근 1분). */
  kicks: KickView[];
  source: LinkSource | null;
}

export type IdentifyEndReason = "completed" | "stopped" | "replaced" | "on_program" | "on_preview" | "number_changed" | "shutdown";

/** 지금 초록을 깜빡이는 번호('불 켜 보기'). */
export interface IdentifyActive {
  tally_no: number;
  /** 접속해 있고 그 번호인 탈리 대수. 2 이상이면 함께 깜빡인다. */
  same_number: number;
  lit: boolean;
  blink: number;
  blinks: number;
  remaining_ms: number;
}

export interface IdentifyEnded {
  tally_no: number;
  reason: IdentifyEndReason;
  at_unix_ms: number;
}

export interface IdentifySweepItem {
  tally_no: number;
  same_number: number;
  state: "waiting" | "running" | "done";
  /** 끝난 이유. 송출·프리뷰 중이라 건너뛴 번호는 on_program·on_preview. */
  reason: IdentifyEndReason | null;
}

/** '차례로 모두 켜 보기' 진행 상태. */
export interface IdentifySweep {
  running: boolean;
  total: number;
  done: number;
  items: IdentifySweepItem[];
}

export interface IdentifyStatus {
  active: IdentifyActive | null;
  sweep: IdentifySweep | null;
  last: IdentifyEnded | null;
}

/** 진행 중인 '색 진단'(화면 맨 위에 '시험 중' 띠를 띄운다). */
export interface DiagRunning {
  tally_no: number;
  same_number: number;
  interval_ms: number;
  count: number;
  step: number;
  remaining: number;
  color: "green" | "red" | "off";
  started_unix_ms: number;
  elapsed_ms: number;
}

export interface DiagStatus {
  running: DiagRunning | null;
  last: { tally_no: number; reason: string; sent: number; count: number; interval_ms: number; at_unix_ms: number } | null;
}

export interface Snapshot {
  engine_version: string;
  now_unix_ms: number;
  mode: Mode;
  default_mode: Mode;
  atem: AtemStatus;
  server: ServerStatus;
  tally: number[];
  mapping: MappingStatus;
  discovery: {
    available: boolean;
    note: string | null;
    candidates: AtemCandidate[];
    needs_selection: boolean;
    auto_connect: boolean;
  };
  network: {
    addrs: LocalAddr[];
    changed_since_start: boolean;
    bind_ip_missing: boolean;
  };
  data_dir: string | null;
  signal_poll_secs: number;
  address_watch: {
    watching: number;
    interval_secs: number;
    last_checked_unix_ms: number | null;
    conflicts: AddressConflict[];
    /** 마지막 바퀴에서 확인하지 못한 주소(충돌이 없다는 뜻이 아니다). */
    unchecked: string[];
    unchecked_reason: string | null;
  };
  link: LinkStatus;
  /** '불 켜 보기' 상태(탈리 플래그 `tally`에는 시험 신호가 들어 있지 않다). */
  identify?: IdentifyStatus;
  /** '색 진단' 상태. */
  diag?: DiagStatus;
  /** 화면이 덧붙이는 값(엔진이 주지 않는다): 방금 밝기·번호를 저장해 재시작 중인 탈리의 번호·주소. 이 번호는
   * 그동안 '미접속'으로 보지 않는다(`domain.numberPresence`). */
  restarting?: { numbers: number[]; ips: string[] };
}

export type Theme = "system" | "light" | "dark";
export type CardFilter = "used" | "all";

export interface DeviceUi {
  product_name: string;
  expected: number[];
  aliases: Record<string, string>;
  card_filter: CardFilter | null;
}

export interface UiView {
  settings: { version: number; theme: Theme; devices: Record<string, DeviceUi>; onboarding_dismissed: boolean };
  device_key: string | null;
  product_name: string | null;
  device: { ui: DeviceUi; source_key: string | null; exact: boolean };
}

export interface AppInfo {
  version: string;
  platform: "macos" | "windows" | "linux";
  data_dir: string;
  log_dir: string;
  sim_note: string | null;
  warnings: string[];
  secret_store: string;
}

export interface ViolationView {
  code: string;
  error: boolean;
  message: string;
}

export interface NetView {
  wifi_ssid: string;
  static_ip: boolean;
  tally_ip: string;
  subnet_mask: string;
  gateway: string;
  relay_ip: string;
}

export interface EntryView {
  index: number;
  address: string;
  expected_tally_no: number | null;
  tally_no: number | null;
  tally_name: string | null;
  current: NetView | null;
  new: NetView | null;
  changes: { field: string; label: string; before: string; after: string }[];
  violations: ViolationView[];
  read_error: string | null;
  readiness: "ready" | "rejected" | "read_failed";
  wifi_connected: boolean | null;
  signal_dbm: number | null;
  /** 지금 기기 설정(탈리 번호·LED 막대 밝기). */
  device_current: DeviceValues | null;
  /** 바꿀 기기 설정. */
  device_new: DeviceValues | null;
}

/** 탈리 한 대의 기기 설정 값. 밝기 %는 러스트(tally-config)가 계산한 값이다. */
export interface DeviceValues {
  tally_no: number;
  /** LED 막대 밝기 값(0~255). 255가 최대. */
  brightness: number;
  percent: number;
}

export type DevicePhase =
  | "idle"
  | "sending"
  | "rejoining"
  | "verified"
  | "rejoined_unread"
  | "unverified"
  | "mismatch"
  | "no_rejoin"
  | "skipped_program"
  | "halted";

/** 기기 설정 작업에서 탈리 한 대의 진행 단계(전송 상태에 더해 다시 접속·값 확인). */
export interface DeviceRow {
  index: number;
  phase: DevicePhase;
  waited_ms: number | null;
  detail: string | null;
  /** halted: 못 보낸 탈리의 순번. */
  blocked_by: number | null;
  /** no_rejoin: 사용자가 기다리기를 멈췄는지. */
  stopped: boolean;
  /** skipped_program: 앞선 시도의 요청이 나갔을 수 있는지(설정이 바뀌었을 수 있다). */
  earlier_sent: boolean;
  /** halted: 앞 탈리를 못 보낸 것이 아니라 그 새 번호를 아직 확인하지 못해 멈췄는지. */
  unconfirmed: boolean;
  /** 이 탈리에 마지막으로 보내기 시작한 뒤 지난 시간(재시작 중 판정용). */
  sent_age_ms: number | null;
  /** 마지막으로 보내기 시작한 시각(유닉스 ms). */
  sent_unix_ms: number | null;
}

export type HaltKind = "failed" | "no_rejoin" | "unverified" | "mismatch" | "stopped";

/** 기기 설정(밝기·번호) 작업의 진행 상태. */
export interface DeviceRunView {
  /** 밝기·번호를 되돌리는 작업인지. */
  revert: boolean;
  started: boolean;
  rows: DeviceRow[];
  /** 진행이 멈춘 자리(사용자가 계속할지 정한다). */
  halt: { index: number | null; kind: HaltKind; detail: string | null } | null;
  limit_ms: number;
}

/** 기기 설정 작업을 진행하라는 요청. */
export type DeviceStep = { step: "start" } | { step: "retry"; index: number } | { step: "recheck"; index: number };

/** 화면이 정한 탈리 한 대의 변경(밝기는 1~100%). */
export interface DeviceEditInput {
  address: string;
  tally_no?: number | null;
  brightness_percent?: number | null;
}

/** 탈리 한 대에서 읽은 기기 설정('탈리 설정' 화면). */
export interface TallyRead {
  ip: string;
  tally_no: number | null;
  brightness: number | null;
  percent: number | null;
  read_unix_ms: number | null;
  last: "ok" | "skipped_program" | "skipped_unknown" | "failed";
  error: string | null;
  /** LED 막대가 따르는 LED 1 모드가 초록을 켜지 않는 모드(Program only, On Air)인지. */
  green_off: boolean;
  /** 읽은 때 그 주소의 접속 횟수(같은 탈리인지 가리는 근거). */
  connect_count: number | null;
  /** 마지막 읽기 시도(last·error) 때 그 주소의 접속 횟수. */
  attempt_connect_count: number | null;
}

/** '같은 번호로 두 대 쓰기'에서 확인창으로 본 탈리 한 대(주소와 그때 번호). */
export interface ApprovedHolder {
  ip: string;
  tally_no: number;
}

/** 바꾼 기록(밝기·번호 백업) 한 줄. */
export interface EditRecord {
  id: string;
  created_unix_ms: number;
  /** 되돌린 기록(다시 되돌릴 수 없다). */
  reverted: boolean;
  entries: {
    address: string;
    before: DeviceValues;
    after: DeviceValues;
    applied: boolean;
    /** accepted(탈리가 받았다고 답함) · uncertain(요청이 나갔지만 결과 모름) · not_sent(보내지 않음). */
    result: "accepted" | "uncertain" | "not_sent";
  }[];
  possibly_applied: number;
}

export interface IdentifyStarted {
  tally_no: number;
  same_number: number;
}

export type MoveState = "pending" | "sending" | "accepted" | "failed" | "rejected";

export interface StateView {
  index: number;
  address: string;
  tally_no: number | null;
  tally_name: string | null;
  new_ip: string | null;
  state: MoveState;
  message: string;
  request_sent: boolean;
  explicit: boolean;
}

export interface RecoveryStep {
  id: string;
  actor: "user" | "app";
  title: string;
  detail: string;
}

export interface RecoveredTally {
  tally_no: number | null;
  tally_name: string | null;
  new_ip: string | null;
}

export type JobKind = "move" | "revert" | "recovery" | "relink" | "device_edit";

export interface JobView {
  id: number;
  kind: JobKind;
  label: string;
  site_name: string | null;
  busy: boolean;
  /** 진행 중인 일괄 전송의 실행 번호(멈추기에 쓴다). */
  rest_run?: number | null;
  trial_index: number | null;
  trial_confirmed: boolean;
  backup_id: string | null;
  entries: EntryView[];
  states: StateView[];
  /** 이 작업에 쓴 장소 프로필의 개정 번호(이동·복구). */
  site_revision: number | null;
  /** '이 PC로 연결'을 되돌리는 작업인지. */
  reverts_relink: boolean;
  /** 기기 설정(밝기·번호) 작업이면 그 진행 상태. '탈리 설정' 화면에서 진행한다. */
  device_edit?: DeviceRunView | null;
  recovery: {
    guide: RecoveryStep[];
    done: RecoveredTally[];
    uncertain: RecoveredTally[];
    has_preview: boolean;
  } | null;
}

export type Addressing =
  | { mode: "dhcp" }
  | {
      mode: "static";
      subnet_mask: string;
      gateway: string;
      tally_ips: { rule: "sequential"; first_ip: string } | { rule: "table"; entries: { tally_no: number; ip: string }[] };
    };

export interface AddressCheck {
  checked_unix_ms: number;
  checked: string[];
  /** 다른 기기(탈리가 아닌 기기, 또는 번호가 다른 탈리 `tally_no`)가 쓰고 있던 주소. */
  in_use: { ip: string; mac: string | null; tally_no?: number | null }[];
  /** 점검한 네트워크. */
  network?: { wifi_ssid: string; relay_ip: string } | null;
}

export interface SiteView {
  id: string;
  name: string;
  wifi_ssid: string;
  open_network: boolean;
  has_password: boolean;
  relay_ip: string;
  addressing: Addressing;
  violations: ViolationView[];
  updated_unix_ms: number;
  tally_count: number;
  addresses: [number, string][];
  /** 지금 네트워크에서 한 점검만. */
  address_check: AddressCheck | null;
  /** 점검 결과가 있지만 그 뒤 와이파이 이름·중계 PC·주소 규칙이 바뀌어 쓰지 않는다. */
  address_check_stale: boolean;
}

export interface ImportResult {
  site: SiteView;
  note: string | null;
}

export type PasswordInput = { action: "keep" } | { action: "set"; value: string } | { action: "clear" };

export type AddressingInput =
  | { mode: "dhcp" }
  | { mode: "sequential"; subnet_mask: string; gateway: string; first_ip: string }
  | { mode: "table"; subnet_mask: string; gateway: string; entries: { tally_no: number; ip: string }[] };

export interface SiteInput {
  id: string | null;
  name: string;
  wifi_ssid: string;
  open_network: boolean;
  password: PasswordInput;
  relay_ip: string;
  addressing: AddressingInput;
  tally_count: number;
}

export type CheckRow =
  | { state: "tally"; tally_no: number | null }
  | { state: "tally_not_joined" }
  | { state: "other_tally"; tally_no: number }
  | { state: "not_checked"; reason: string }
  | { state: "free" }
  | { state: "in_use"; mac: string | null }
  | { state: "recorded"; mac: string };

export interface CheckResult {
  report: { rows: [number, string, CheckRow][]; check: AddressCheck };
  site: SiteView;
}

export interface RevertTarget {
  index: number;
  tally_no: number;
  original_ssid: string;
  password_from: string | null;
  /** 이 PC로 연결을 되돌릴 때: 비밀번호를 지금 탈리에서 읽은 값으로 쓴다. */
  password_from_tally: boolean;
  moved_ip: string | null;
  suggested_ip: string | null;
  needs_address: boolean;
}

export interface BackupSummary {
  id: string;
  created_unix_ms: number;
  kind: JobKind;
  label: string;
  tally_count: number;
  possibly_applied: number;
}

export interface Initial {
  info: AppInfo;
  snapshot: Snapshot;
  ui: UiView;
  autostart: boolean | null;
  job: JobView | null;
}

export type ScanKind = "tally" | "old_firmware" | "unreadable" | "not_tally" | "no_response";

export interface ScanRow {
  address: string;
  kind: ScanKind;
  tally_no: number | null;
  tally_name: string | null;
  /** 탈리가 지금 보고 있는 ATEM switcher IP. */
  relay_ip: string | null;
  atem_status: string | null;
  wifi_ssid: string | null;
  static_ip: boolean | null;
  signal_dbm: number | null;
  wifi_connected: boolean | null;
  connected_here: boolean;
  points_here: boolean;
  /** 이 PC의 주소이긴 하지만 탈리 접속을 받지 않는 주소(Tailscale 등)를 보고 있다. '이 PC로 연결'로 고칠 수 있다. */
  points_other_local: boolean;
  duplicate: boolean;
  detail: string | null;
}

export interface ScanReport {
  interface: string;
  interface_ip: string;
  prefix_len: number;
  range: string;
  scanned: number;
  rows: ScanRow[];
  other_devices: string[];
  silent: number;
  duplicates: number[];
  sim_note: string | null;
  finished_unix_ms: number;
}

export interface ScanState {
  running: boolean;
  done: number;
  total: number;
  report: ScanReport | null;
}

export interface ArrivalView {
  job: JobView;
  arrived: string | null;
  waited_ms: number;
  limit_ms: number;
  timed_out: boolean;
  /** 수락된 탈리 중 지금 그 탈리의 주소로 이 PC에 접속해 있는 것의 순번. */
  joined: number[];
}

/** 받기 시작 요청 결과. 같은 출처를 이미 받는 중(또는 확인 중)이면 엔진이 그대로 두고 kept=true. */
export interface LinkConnectOutcome {
  target: LinkTarget;
  kept: boolean;
  state: string | null;
}

/** 지금 출처(확인창이 본 출처). 엔진은 확인 시점에 그대로일 때만 실행한다. */
export type SourceRef = { kind: "none" } | { kind: "atem"; ip: string; port: number } | { kind: "link"; ip: string; port: number };

/** 화면이 보내는 엔진 상태 변경 명령. 확인창을 거치는 명령은 확인창이 가리킨 대상을 함께 싣는다. */
export type Control =
  | { op: "connect_atem"; address: string; from: SourceRef }
  | { op: "connect_link"; address: string; from: SourceRef }
  | { op: "disconnect"; from: SourceRef }
  | { op: "set_link_send"; enabled: boolean }
  | { op: "kick_receiver"; ip: string; port: number; install: string }
  | { op: "set_mode"; mode: Mode; receiving: boolean }
  | { op: "set_mapping_entry"; slot: number; input: number; device: string }
  | { op: "reset_mapping"; device: string }
  | { op: "set_bind"; ip: string; from: string }
  | { op: "set_signal_poll"; seconds: number };

export type ControlOutcome =
  | { kind: "done" }
  | { kind: "atem"; target: AtemTarget }
  | { kind: "link"; outcome: LinkConnectOutcome }
  | { kind: "signal_poll"; seconds: number }
  | { kind: "kick_requested"; request: number };

/** 마지막으로 실제 연결됐던 출처('이전 출처로 다시 연결'). */
export interface PreviousSource {
  source: SourceRef;
  label: string;
}

/** 받는 PC 끊기 결과(서버가 확정). */
export interface KickView {
  ip: string;
  port: number;
  install: string;
  /** 끊기 요청 번호(kick_requested가 돌려준 값). 화면은 이 번호로 결과를 찾는다. */
  request: number;
  result: "kicked" | "gone" | "other";
  at_unix_ms: number;
}
