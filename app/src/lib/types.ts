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

export type JobKind = "move" | "revert" | "recovery" | "relink";

export interface JobView {
  id: number;
  kind: JobKind;
  label: string;
  site_name: string | null;
  busy: boolean;
  trial_index: number | null;
  trial_confirmed: boolean;
  backup_id: string | null;
  entries: EntryView[];
  states: StateView[];
  /** 이 작업에 쓴 장소 프로필의 개정 번호(이동·복구). */
  site_revision: number | null;
  /** '이 PC로 연결'을 되돌리는 작업인지. */
  reverts_relink: boolean;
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
