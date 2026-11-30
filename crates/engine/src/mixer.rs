//! ATEM 상태 → 탈리 플래그 40개 합성.
//!
//! ATEM 클라이언트(수신 직후)와 명령 처리(모드·매핑 변경)가 같은 [`Mixer`]를 갱신하고,
//! 결과가 바뀔 때만 탈리 서버로 흘려보낸다.
//!
//! 시험 신호('불 켜 보기'·'색 진단')도 여기 한 곳에서만 얹는다: 탈리 서버로 가는 프레임 =
//! [`Overlay::frame`](실제 프레임, 시험 상태, 지금 시각). 실제 값과 시험 상태를 같은 잠금 안에서 함께 읽는다.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use atem_proto::tally;
use tokio::sync::{broadcast, watch, Notify};

use crate::defaults::TALLY_SLOTS;
use crate::model::{
    DiagEndReason, DiagRefusal, DiagStatus, Event, IdentifyEndReason, IdentifyRefusal,
    IdentifyStatus, Mode,
};
use crate::overlay::{Overlay, Slot};
use crate::util::{lock, Clock};

/// 탈리에게 보내는 플래그 배열.
pub type Frame = [u8; TALLY_SLOTS];

/// 매핑 표. `table[k]` = 탈리 슬롯 k+1이 보는 ATEM 입력 번호(0 = 꺼짐).
pub type MapTable = [u16; TALLY_SLOTS];

/// M/E 버스 값을 기억하는 최대 M/E 수.
const MAX_ME: usize = 8;

/// 항등 매핑(슬롯 n ← 입력 n).
pub fn identity_table() -> MapTable {
    let mut table = [0u16; TALLY_SLOTS];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = (i + 1) as u16;
    }
    table
}

/// ATEM에서 받은 상태 중 탈리에 쓰는 부분.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Upstream {
    /// 초기 덤프가 끝나 믿을 수 있는 상태인지. 아니면 탈리는 모두 꺼진다.
    pub ready: bool,
    /// M/E별 Program source id.
    pub program: Vec<Option<u16>>,
    /// M/E별 Preview source id.
    pub preview: Vec<Option<u16>>,
    /// ATEM `TlIn` 원본.
    pub tlin: Vec<u8>,
}

impl Upstream {
    /// M/E `me`(0 = M/E 1)의 Program을 기록한다.
    pub fn set_program(&mut self, me: u8, source: u16) {
        set_bus(&mut self.program, me, source);
    }

    /// M/E `me`의 Preview를 기록한다.
    pub fn set_preview(&mut self, me: u8, source: u16) {
        set_bus(&mut self.preview, me, source);
    }
}

fn set_bus(bus: &mut Vec<Option<u16>>, me: u8, source: u16) {
    let me = usize::from(me);
    if me >= MAX_ME {
        return;
    }
    if bus.len() <= me {
        bus.resize(me + 1, None);
    }
    bus[me] = Some(source);
}

/// 모드·매핑·ATEM 상태로 탈리 플래그를 계산한다(명세 §5.3).
pub fn synthesize(mode: Mode, table: &MapTable, up: &Upstream) -> Frame {
    let mut frame = [0u8; TALLY_SLOTS];
    if !up.ready {
        return frame;
    }
    match mode {
        Mode::Me1 => {
            let program = up.program.first().copied().flatten();
            let preview = up.preview.first().copied().flatten();
            for (slot, input) in frame.iter_mut().zip(table.iter()) {
                if *input == 0 {
                    continue;
                }
                if program == Some(*input) {
                    *slot |= tally::PROGRAM;
                }
                if preview == Some(*input) {
                    *slot |= tally::PREVIEW;
                }
            }
        }
        Mode::Tlin => {
            for (slot, input) in frame.iter_mut().zip(table.iter()) {
                if *input == 0 {
                    continue;
                }
                if let Some(flags) = up.tlin.get(usize::from(*input) - 1) {
                    *slot = flags & tally::MASK;
                }
            }
        }
    }
    frame
}

/// 매핑 전 ATEM 입력별 플래그(입력 1부터 `count`개, 최대 40개). 두 대 연동에서 받는 쪽 화면의
/// 'ATEM 입력 전체'에 쓴다. 탈리 출력에는 쓰지 않는다.
pub fn input_flags(mode: Mode, up: &Upstream, count: usize) -> Vec<u8> {
    let count = count.min(TALLY_SLOTS);
    if !up.ready {
        return Vec::new();
    }
    match mode {
        Mode::Tlin => (0..count)
            .map(|i| up.tlin.get(i).copied().unwrap_or(0) & tally::MASK)
            .collect(),
        Mode::Me1 => {
            let program = up.program.first().copied().flatten();
            let preview = up.preview.first().copied().flatten();
            (1..=count as u16)
                .map(|input| {
                    let mut flags = 0;
                    if program == Some(input) {
                        flags |= tally::PROGRAM;
                    }
                    if preview == Some(input) {
                        flags |= tally::PREVIEW;
                    }
                    flags
                })
                .collect()
        }
    }
}

/// 이 번호의 칸이 송출(Program) 중인지. 번호를 모르거나 1~40 밖이면 거짓이다. 실제 프레임([`Mixer::frame`])을
/// 넘긴다. 탈리 웹 요청(번호·신호 세기 읽기)을 보내도 되는지 볼 때 쓴다.
pub(crate) fn on_program(frame: &Frame, tally_no: Option<u8>) -> bool {
    tally_no
        .and_then(|no| usize::from(no).checked_sub(1))
        .and_then(|index| frame.get(index).copied())
        .is_some_and(|flags| flags & tally::PROGRAM != 0)
}

/// [`Mixer::link_view`]의 결과(같은 순간의 값).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkView {
    pub frame: Frame,
    pub inputs: Vec<u8>,
    pub mode: Mode,
    pub table: MapTable,
}

struct Inner {
    mode: Mode,
    table: MapTable,
    up: Upstream,
    /// 다른 TallyBridge에서 받는 중인지. 켜져 있으면 ATEM 상태·모드·매핑은 쓰지 않고
    /// `link` 플래그를 그대로 내보낸다(매핑은 보내는 쪽에서 이미 적용했다).
    from_link: bool,
    /// 보내는 쪽에서 받은 플래그. `None`이면(아직 못 받음·끊김) 모두 끈다.
    link: Option<Frame>,
    /// 지금 출처의 세대. 다른 세대(예전 출처)에서 온 플래그는 버린다.
    link_generation: u64,
    /// ATEM 접속 대상이 정해져 있는지(접속 시도 중 포함). 엔진이 대상을 바꿀 때 알린다
    /// ([`Mixer::set_atem_target`]). '색 진단'은 이것과 `from_link`가 모두 거짓일 때만 있을 수 있다.
    atem_target: bool,
    /// 시험 신호('불 켜 보기'·'색 진단') 상태. 탈리 서버로 가는 프레임에만 얹는다.
    overlay: Overlay,
    /// 마지막으로 게시한 탈리 서버용 프레임이 실제 값과 달랐는지(시험 신호가 켜져 있었는지).
    overlaid: bool,
}

impl Inner {
    /// 실제 프레임(시험 신호 없음).
    fn output(&self) -> Frame {
        if self.from_link {
            return self.link.unwrap_or([0u8; TALLY_SLOTS]);
        }
        synthesize(self.mode, &self.table, &self.up)
    }

    /// 실제 탈리 신호의 출처(ATEM 접속 대상 또는 두 대 연결의 보내는 PC)가 정해져 있는지.
    fn source_present(&self) -> bool {
        self.atem_target || self.from_link
    }
}

/// [`Mixer::commit`]이 한 일.
struct Committed {
    /// 시험 상태 변화를 이벤트([`Event::TallyTestChanged`])로 알렸다.
    notified: bool,
}

/// 합성 상태를 쥐고 결과를 내보낸다.
///
/// 내보내는 값은 둘이다.
/// - **실제 값**(`real_tx`): 모드·매핑·ATEM 상태(또는 두 대 연결로 받은 플래그)로 만든 프레임. 이벤트
///   [`Event::TallyChanged`], 스냅샷, 두 대 연결로 보내는 값, 송출 중 판정은 언제나 이것이다.
/// - **탈리 서버로 가는 프레임**(`tx`): 실제 값에 시험 신호('불 켜 보기'·'색 진단')를 얹은 것
///   ([`Overlay::frame`]). 탈리 서버는 이 프레임을 모든 세션에 똑같이 보낸다.
///
/// 실제 값을 바꾸는 모든 길과 시험을 시작·끝내는 모든 길이 같은 잠금(`inner`) 안에서 [`Mixer::commit`]을 거친다.
pub(crate) struct Mixer {
    inner: Mutex<Inner>,
    /// 탈리 서버로 가는 프레임(실제 값 + 시험 신호).
    tx: watch::Sender<Frame>,
    /// 실제 값.
    real_tx: watch::Sender<Frame>,
    events: broadcast::Sender<Event>,
    /// 시험 타이머([`run_test_timer`])를 깨운다(시험이 시작됐거나 다음에 깰 시각이 바뀌었다).
    wake: Notify,
    /// 시험용: 믹서가 보는 시각을 이만큼(ms) 앞당긴다.
    #[cfg(test)]
    skew_ms: std::sync::atomic::AtomicU64,
}

fn replace_if_different(current: &mut Frame, frame: Frame) -> bool {
    if *current == frame {
        false
    } else {
        *current = frame;
        true
    }
}

impl Mixer {
    /// 믹서와, 탈리 서버가 받을 프레임(실제 값 + 시험 신호)의 수신기를 만든다.
    pub(crate) fn new(
        mode: Mode,
        events: broadcast::Sender<Event>,
    ) -> (Arc<Mixer>, watch::Receiver<Frame>) {
        let (tx, rx) = watch::channel([0u8; TALLY_SLOTS]);
        let (real_tx, _) = watch::channel([0u8; TALLY_SLOTS]);
        let mixer = Mixer {
            inner: Mutex::new(Inner {
                mode,
                table: identity_table(),
                up: Upstream::default(),
                from_link: false,
                link: None,
                link_generation: 0,
                atem_target: false,
                overlay: Overlay::default(),
                overlaid: false,
            }),
            tx,
            real_tx,
            events,
            wake: Notify::new(),
            #[cfg(test)]
            skew_ms: std::sync::atomic::AtomicU64::new(0),
        };
        (Arc::new(mixer), rx)
    }

    /// 지금 시각. 잠금을 쥔 뒤에 읽어, 게시 순서와 시각 순서가 같게 한다.
    fn now(&self) -> Instant {
        #[cfg(test)]
        {
            Instant::now()
                + Duration::from_millis(self.skew_ms.load(std::sync::atomic::Ordering::SeqCst))
        }
        #[cfg(not(test))]
        {
            Instant::now()
        }
    }

    /// 실제 값을 게시하고, 시험 상태를 그 값에 맞춘 뒤, 탈리 서버로 가는 프레임을 게시한다. 잠금을 쥔 채 부른다.
    ///
    /// 순서가 규칙이다: 시험을 끝낼지([`Overlay::settle`])를 먼저 정하고 그다음에 보낼 프레임을 만든다. 그래서
    /// 실제 칸이 송출·프리뷰가 된 변경, 출처가 정해진 변경과 **같은 게시**에서 시험 신호가 빠진다.
    fn commit(&self, inner: &mut Inner, now: Instant) -> Committed {
        let real = inner.output();
        if self
            .real_tx
            .send_if_modified(|current| replace_if_different(current, real))
        {
            let _ = self.events.send(Event::TallyChanged {
                flags: real.to_vec(),
            });
        }
        let test_changed = inner.overlay.settle(&real, inner.source_present(), now);
        let sent = inner.overlay.frame(&real, now);
        self.tx
            .send_if_modified(|current| replace_if_different(current, sent));
        // 시험 신호가 켜지거나 꺼진 것(깜빡임의 켬/끔)도 어느 게시에서 일어났든 알린다. 타이머보다 먼저
        // 다른 게시가 그 경계를 넘겨도 구독자가 놓치지 않는다.
        let overlaid = sent != real;
        let flipped = overlaid != inner.overlaid;
        inner.overlaid = overlaid;
        let notified = test_changed || flipped;
        if notified {
            let _ = self.events.send(Event::TallyTestChanged);
        }
        if test_changed {
            self.wake.notify_one();
        }
        Committed { notified }
    }

    /// 실제 값을 바꾸고 게시한다.
    fn change<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let mut inner = lock(&self.inner);
        let result = f(&mut inner);
        let now = self.now();
        self.commit(&mut inner, now);
        result
    }

    /// ATEM 상태를 고치고 결과를 내보낸다. 패킷 하나를 한 번에 반영하려고 클로저를 받는다.
    pub(crate) fn update_upstream<R>(&self, f: impl FnOnce(&mut Upstream) -> R) -> R {
        self.change(|inner| f(&mut inner.up))
    }

    /// ATEM 연결이 없어졌다. 탈리를 모두 끈다(명세 R17).
    pub(crate) fn reset_upstream(&self) {
        self.change(|inner| inner.up = Upstream::default());
    }

    /// ATEM 접속 대상이 바뀌었다(`present` = 대상이 있음). 예전 장비의 상태로 불이 켜져 있지 않게 ATEM 상태를
    /// 지운다. 대상이 생기면 같은 잠금 안에서 '색 진단'이 먼저 끝난다.
    pub(crate) fn set_atem_target(&self, present: bool) {
        self.change(|inner| {
            inner.atem_target = present;
            inner.up = Upstream::default();
        });
    }

    pub(crate) fn set_mode(&self, mode: Mode) {
        self.change(|inner| inner.mode = mode);
    }

    pub(crate) fn set_table(&self, table: MapTable) {
        self.change(|inner| inner.table = table);
    }

    /// 출처를 바꾼다(`true` = 다른 TallyBridge, `false` = ATEM)와 그 출처의 세대. 바꾸는 순간 받은
    /// 플래그는 지워 예전 출처의 불이 남지 않는다. 받기 시작하면 같은 잠금 안에서 '색 진단'이 먼저 끝난다.
    pub(crate) fn set_from_link(&self, from_link: bool, generation: u64) {
        self.change(|inner| {
            inner.from_link = from_link;
            inner.link_generation = generation;
            inner.link = None;
        });
    }

    /// 보내는 쪽에서 받은 플래그를 반영한다. `None`이면 모두 끈다. 받는 중이 아니거나, `generation`이
    /// 지금 출처의 세대가 아니면(출처가 바뀐 뒤 늦게 처리된 예전 출처의 패킷) 같은 잠금 안에서 버린다.
    pub(crate) fn set_link_frame(&self, generation: u64, frame: Option<Frame>) {
        let mut inner = lock(&self.inner);
        if !inner.from_link || inner.link_generation != generation {
            return;
        }
        inner.link = frame.map(|mut f| {
            for flag in f.iter_mut() {
                *flag &= tally::MASK;
            }
            f
        });
        let now = self.now();
        self.commit(&mut inner, now);
    }

    pub(crate) fn mode(&self) -> Mode {
        lock(&self.inner).mode
    }

    pub(crate) fn table(&self) -> MapTable {
        lock(&self.inner).table
    }

    /// 두 대 연동으로 보낼 값을 **한 잠금 안에서** 함께 읽는다: 탈리 출력 플래그(매핑 뒤), 매핑 전 입력별
    /// 플래그, 모드, 매핑 표. 출력과 입력 상태가 서로 다른 시점의 값으로 한 상태 패킷에 섞이지 않게 한다.
    /// 출력 플래그는 실제 값이다(시험 신호는 이 PC의 탈리로만 간다).
    pub(crate) fn link_view(&self, input_count: Option<u8>) -> LinkView {
        let inner = lock(&self.inner);
        let count = input_count.map_or(inner.up.tlin.len(), usize::from);
        LinkView {
            frame: inner.output(),
            inputs: input_flags(inner.mode, &inner.up, count),
            mode: inner.mode,
            table: inner.table,
        }
    }

    pub(crate) fn upstream(&self) -> Upstream {
        lock(&self.inner).up.clone()
    }

    /// 실제 탈리 플래그(시험 신호 없음). 스냅샷·송출 중 판정에 쓴다.
    pub(crate) fn frame(&self) -> Frame {
        *self.real_tx.borrow()
    }

    /// 실제 값이 바뀔 때만 깨어나는 수신기(두 대 연결의 보내는 쪽이 쓴다). 시험 신호로는 깨어나지 않는다.
    pub(crate) fn subscribe_real(&self) -> watch::Receiver<Frame> {
        self.real_tx.subscribe()
    }

    /// 시험 상태를 고치는 공통 길: 먼저 지금 시각으로 상태를 맞추고(끝난 시험 정리), 고친 뒤 다시 게시한다.
    /// `f`는 (시험 상태, 실제 프레임, 출처가 있는지, 지금 시각)을 받아 (결과, 상태를 바꿨는지)를 돌려준다.
    fn test_op<R>(&self, f: impl FnOnce(&mut Overlay, &Frame, bool, Instant) -> (R, bool)) -> R {
        let mut inner = lock(&self.inner);
        let now = self.now();
        self.commit(&mut inner, now);
        let real = inner.output();
        let source_present = inner.source_present();
        let (result, changed) = f(&mut inner.overlay, &real, source_present, now);
        // 시작·멈춤 자체도 상태 변화다(commit은 그 뒤에 더 바뀐 것만 센다).
        if changed {
            if !self.commit(&mut inner, now).notified {
                let _ = self.events.send(Event::TallyTestChanged);
            }
            self.wake.notify_one();
        }
        result
    }

    /// '불 켜 보기'를 시작한다: 번호 `slot`의 칸에 프리뷰를 깜빡인다. 실제 칸이 송출·프리뷰면 거부한다.
    pub(crate) fn identify_start(&self, slot: Slot) -> Result<(), IdentifyRefusal> {
        self.test_op(|overlay, real, _, now| {
            let started = overlay.start_identify(slot, real, now);
            (started, started.is_ok())
        })
    }

    /// '차례로 모두 켜 보기'를 시작한다(번호 순서로 하나씩). 시작한 순간의 시험 상태를 시작한 잠금 안에서 복사해
    /// 돌려준다(`same_number`는 0, 엔진이 채운다). 복사는 시작 직후 같은 시각·같은 실제 값으로 하므로, 바로
    /// 뒤따르는 게시(`commit`)에서 끝날 시험이 없어 이 상태가 그대로 게시된다.
    pub(crate) fn identify_sweep_start(
        &self,
        slots: Vec<Slot>,
        clock: Clock,
    ) -> Result<(IdentifyStatus, DiagStatus), IdentifyRefusal> {
        self.test_op(
            |overlay, real, _, now| match overlay.start_sweep(slots, real, now) {
                Ok(()) => (Ok(overlay.status(clock, now)), true),
                Err(refusal) => (Err(refusal), false),
            },
        )
    }

    /// '불 켜 보기'(차례로 모두 포함)를 멈춘다. 멈춘 것이 있었으면 참.
    pub(crate) fn identify_stop(&self) -> bool {
        self.test_op(|overlay, real, _, now| {
            let stopped = overlay.stop_identify(IdentifyEndReason::Stopped, real, now);
            (stopped, stopped)
        })
    }

    /// 번호가 `tally_no`이던 탈리의 번호를 다시 읽게 됐다. 그 번호를 깜빡이던 중이면 끝낸다.
    pub(crate) fn tally_number_changed(&self, tally_no: u8) {
        self.test_op(|overlay, real, _, now| {
            let ended = overlay.number_changed(tally_no, real, now);
            ((), ended)
        });
    }

    /// '색 진단'을 시작한다. ATEM 접속 대상과 받기 출처가 모두 없을 때만 된다(같은 잠금 안에서 본다).
    pub(crate) fn diag_start(
        &self,
        slot: Slot,
        interval: Duration,
        count: u32,
    ) -> Result<(), DiagRefusal> {
        self.test_op(|overlay, real, source_present, now| {
            let started = overlay.start_diag(slot, interval, count, real, source_present, now);
            (started, started.is_ok())
        })
    }

    /// '색 진단'을 멈춘다. 멈춘 것이 있었으면 참.
    pub(crate) fn diag_stop(&self) -> bool {
        self.test_op(|overlay, _, _, now| {
            let stopped = overlay.stop_diag(DiagEndReason::Stopped, now);
            (stopped, stopped)
        })
    }

    /// 엔진이 내려간다: 모든 시험을 끝내고 실제 값을 게시한다. 그 뒤에는 새 시험을 받지 않는다.
    /// 되돌린 프레임이 아직 탈리로 나가는 중일 수 있으면 참([`Overlay::close`]).
    pub(crate) fn close_tests(&self) -> bool {
        self.test_op(|overlay, real, _, now| {
            let ended = overlay.close(real, now);
            (ended, ended)
        })
    }

    /// 시험 상태만(시험용).
    #[cfg(test)]
    pub(crate) fn test_status(&self, clock: Clock) -> (IdentifyStatus, DiagStatus) {
        let (_, identify, diag) = self.view(clock);
        (identify, diag)
    }

    /// 실제 탈리 플래그와 시험 상태를 **한 잠금 안에서** 함께 읽는다(스냅샷용). 따로 읽으면 그 사이의 게시로
    /// "3번을 깜빡이는 중"과 "3번이 실제 송출"이 한 스냅샷에 함께 실릴 수 있다. 믹서는 그 조합을 같은 게시에서
    /// 이미 풀었다.
    pub(crate) fn view(&self, clock: Clock) -> (Frame, IdentifyStatus, DiagStatus) {
        let inner = lock(&self.inner);
        let (identify, diag) = inner.overlay.status(clock, self.now());
        (inner.output(), identify, diag)
    }

    /// 시험 타이머의 한 걸음: 지금 시각으로 시험 상태를 맞추고 프레임을 다시 게시한다. 다음에 깨어날 시각을
    /// 돌려준다(시험이 없으면 `None`).
    pub(crate) fn tick(&self) -> Option<Instant> {
        let mut inner = lock(&self.inner);
        let now = self.now();
        self.commit(&mut inner, now);
        inner.overlay.next_deadline(now)
    }

    /// 탈리 서버로 가는 프레임(실제 값 + 시험 신호).
    #[cfg(test)]
    pub(crate) fn sent_frame(&self) -> Frame {
        *self.tx.borrow()
    }

    /// 시험용: 믹서가 보는 시각을 `by`만큼 앞당긴다(타이머는 돌리지 않는다).
    #[cfg(test)]
    pub(crate) fn skip(&self, by: Duration) {
        self.skew_ms
            .fetch_add(by.as_millis() as u64, std::sync::atomic::Ordering::SeqCst);
    }

    /// 시험용: 믹서가 보는 시각을 `by`만큼 앞당기고 타이머 한 걸음을 돌린다.
    #[cfg(test)]
    pub(crate) fn advance(&self, by: Duration) -> Option<Instant> {
        self.skip(by);
        self.tick()
    }
}

/// 시험 타이머: 시험이 있는 동안 켬/끔·진단 단계가 바뀔 시각마다 [`Mixer::tick`]을 돌려 프레임을 다시 게시한다.
/// 시험이 없으면 깨워 줄 때까지 잔다.
pub(crate) async fn run_test_timer(mixer: Arc<Mixer>) {
    loop {
        match mixer.tick() {
            Some(at) => {
                tokio::select! {
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(at)) => {}
                    () = mixer.wake.notified() => {}
                }
            }
            None => mixer.wake.notified().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(program: &[u16], preview: &[u16], tlin: &[u8]) -> Upstream {
        Upstream {
            ready: true,
            program: program.iter().map(|s| Some(*s)).collect(),
            preview: preview.iter().map(|s| Some(*s)).collect(),
            tlin: tlin.to_vec(),
        }
    }

    #[test]
    fn me1_uses_only_me1_buses() {
        // constellation-2me-hd-v9.6.2: M/E1 PGM 6, M/E2 PGM 4, PVW 5/5 (명세 §5.3)
        let up = ready(&[6, 4], &[5, 5], &[]);
        let frame = synthesize(Mode::Me1, &identity_table(), &up);
        assert_eq!(frame[5], 1);
        assert_eq!(frame[4], 2);
        assert_eq!(frame[3], 0, "M/E 2 프로그램은 켜지 않는다");
        assert_eq!(frame.iter().filter(|f| **f != 0).count(), 2);
    }

    #[test]
    fn me1_same_source_on_both_buses_is_three() {
        let up = ready(&[1], &[1], &[]);
        assert_eq!(synthesize(Mode::Me1, &identity_table(), &up)[0], 3);
    }

    #[test]
    fn me1_internal_sources_light_nothing() {
        // SuperSource(6000), Black(0), MP1(3010)
        for src in [6000u16, 0, 3010, 10010] {
            let up = ready(&[src], &[src], &[1, 2, 3]);
            let frame = synthesize(Mode::Me1, &identity_table(), &up);
            assert!(frame.iter().all(|f| *f == 0), "source {src}");
        }
    }

    #[test]
    fn tlin_passes_upstream_flags() {
        // constellation-2me-hd-v8.7.0: SuperSource에 쓰인 입력 1·11이 Program
        let mut tlin = vec![0u8; 20];
        tlin[0] = 1;
        tlin[1] = 2;
        tlin[10] = 0xFD; // 상위 비트는 버린다
        let up = ready(&[6000], &[2], &tlin);
        let frame = synthesize(Mode::Tlin, &identity_table(), &up);
        assert_eq!(frame[0], 1);
        assert_eq!(frame[1], 2);
        assert_eq!(frame[10], 1);
        assert!(
            frame[20..].iter().all(|f| *f == 0),
            "입력 수를 넘는 슬롯은 꺼짐"
        );
    }

    #[test]
    fn mapping_redirects_slots() {
        let mut table = identity_table();
        table[0] = 3; // 탈리 1번 ← 입력 3
        table[2] = 1; // 탈리 3번 ← 입력 1
        table[3] = 0; // 탈리 4번 꺼짐
        table[4] = 3; // 탈리 5번도 입력 3
        let up = ready(&[3], &[4], &[0, 0, 1, 2]);
        for mode in [Mode::Me1, Mode::Tlin] {
            let frame = synthesize(mode, &table, &up);
            assert_eq!(frame[0], 1, "{mode:?}");
            assert_eq!(frame[2], 0, "{mode:?}");
            assert_eq!(frame[3], 0, "{mode:?}");
            assert_eq!(frame[4], 1, "{mode:?}");
        }
    }

    #[test]
    fn not_ready_means_all_off() {
        let mut up = ready(&[1], &[2], &[1, 2]);
        up.ready = false;
        assert!(synthesize(Mode::Me1, &identity_table(), &up)
            .iter()
            .all(|f| *f == 0));
        assert!(synthesize(Mode::Tlin, &identity_table(), &up)
            .iter()
            .all(|f| *f == 0));
    }

    #[test]
    fn mixer_publishes_only_on_change() {
        let (events, mut event_rx) = broadcast::channel(16);
        let (mixer, mut rx) = Mixer::new(Mode::Me1, events);
        mixer.update_upstream(|up| {
            up.ready = true;
            up.set_program(0, 2);
            up.set_preview(0, 3);
        });
        assert!(rx.has_changed().unwrap_or(false));
        let frame = *rx.borrow_and_update();
        assert_eq!(&frame[..4], &[0, 1, 2, 0]);
        assert!(matches!(
            event_rx.try_recv(),
            Ok(Event::TallyChanged { .. })
        ));

        // 같은 값이면 다시 내보내지 않는다.
        mixer.update_upstream(|up| up.set_program(0, 2));
        assert!(!rx.has_changed().unwrap_or(true));
        assert!(event_rx.try_recv().is_err());

        mixer.reset_upstream();
        assert!(rx.borrow_and_update().iter().all(|f| *f == 0));
    }

    #[test]
    fn link_frames_pass_through_without_mapping() {
        let (events, _rx) = broadcast::channel(16);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        // ATEM 쪽 상태와 비항등 매핑이 남아 있어도 받는 동안에는 쓰지 않는다.
        let mut table = identity_table();
        table[0] = 3;
        mixer.set_table(table);
        mixer.update_upstream(|up| {
            up.ready = true;
            up.tlin = vec![0, 0, 1];
        });
        assert_eq!(rx.borrow()[0], 1);
        mixer.set_from_link(true, 1);
        assert!(rx.borrow().iter().all(|f| *f == 0), "받기 전에는 모두 꺼짐");
        let mut frame = [0u8; TALLY_SLOTS];
        frame[1] = 2;
        frame[4] = 0xFD;
        mixer.set_link_frame(1, Some(frame));
        assert_eq!(rx.borrow()[0], 0);
        assert_eq!(rx.borrow()[1], 2);
        assert_eq!(rx.borrow()[4], 1, "상위 비트는 버린다");
        mixer.set_link_frame(1, None);
        assert!(rx.borrow().iter().all(|f| *f == 0));
        // ATEM으로 돌아오면 받은 플래그는 남지 않는다.
        mixer.set_link_frame(1, Some(frame));
        mixer.set_from_link(false, 2);
        assert_eq!(rx.borrow()[0], 1);
        assert_eq!(rx.borrow()[1], 0);
        mixer.set_link_frame(1, Some(frame));
        assert_eq!(rx.borrow()[1], 0, "받는 중이 아니면 무시");
    }

    #[test]
    fn frames_from_a_previous_source_are_dropped() {
        // A에서 B로 바꾼 뒤, A의 수신 태스크가 늦게 처리한 패킷이 와도 B를 기다리는 동안 불이 켜지지 않는다.
        let (events, _rx) = broadcast::channel(16);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        mixer.set_from_link(true, 1);
        let mut lit = [0u8; TALLY_SLOTS];
        lit[0] = 1;
        mixer.set_link_frame(1, Some(lit));
        assert_eq!(rx.borrow()[0], 1);
        mixer.set_from_link(true, 2);
        assert_eq!(rx.borrow()[0], 0, "바꾸는 순간 끔");
        mixer.set_link_frame(1, Some(lit));
        assert_eq!(rx.borrow()[0], 0, "예전 출처(세대 1)의 늦은 패킷은 버린다");
        mixer.set_link_frame(2, Some(lit));
        assert_eq!(rx.borrow()[0], 1);
    }

    #[test]
    fn link_view_reads_output_and_inputs_from_one_state() {
        let (events, _rx) = broadcast::channel(16);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        let mut table = identity_table();
        table[1] = 1;
        mixer.set_table(table);
        mixer.update_upstream(|up| {
            up.ready = true;
            up.tlin = vec![2, 1, 0, 0];
        });
        let view = mixer.link_view(Some(4));
        assert_eq!(
            view.frame,
            *rx.borrow(),
            "보내는 출력은 탈리로 나가는 것과 같다"
        );
        assert_eq!(view.inputs, vec![2, 1, 0, 0]);
        assert_eq!(view.table, table);
        assert_eq!(&view.frame[..2], &[2, 2]);
    }

    #[test]
    fn input_flags_are_before_mapping() {
        // 탈리 1·2가 모두 입력 1을 보고 입력 2가 송출 중이어도, 입력별 상태에는 입력 2가 보인다.
        let up = ready(&[2], &[1], &[2, 1, 0, 0]);
        assert_eq!(input_flags(Mode::Tlin, &up, 4), vec![2, 1, 0, 0]);
        assert_eq!(input_flags(Mode::Me1, &up, 3), vec![2, 1, 0]);
        let mut table = identity_table();
        table[1] = 1;
        let frame = synthesize(Mode::Tlin, &table, &up);
        assert_eq!(&frame[..2], &[2, 2], "탈리 출력은 매핑 그대로");
        assert!(input_flags(Mode::Tlin, &Upstream::default(), 8).is_empty());
        assert_eq!(input_flags(Mode::Tlin, &up, 60).len(), TALLY_SLOTS);
    }

    fn slot(tally_no: u8) -> Slot {
        Slot::new(tally_no).unwrap_or_else(|| unreachable!("시험용 번호 {tally_no}"))
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn drain(rx: &mut broadcast::Receiver<Event>) -> Vec<Event> {
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        events
    }

    /// 입력 1 송출, 입력 2 프리뷰인 믹서(tlin, 항등 매핑).
    fn live_mixer() -> (
        Arc<Mixer>,
        watch::Receiver<Frame>,
        broadcast::Receiver<Event>,
    ) {
        let (events, event_rx) = broadcast::channel(256);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        mixer.set_atem_target(true);
        mixer.update_upstream(|up| {
            up.ready = true;
            up.tlin = vec![1, 2, 0, 0, 0, 0];
        });
        (mixer, rx, event_rx)
    }

    fn set_tlin(mixer: &Mixer, tlin: &[u8]) {
        mixer.update_upstream(|up| up.tlin = tlin.to_vec());
    }

    #[test]
    fn on_program_reads_the_program_bit_of_a_known_number() {
        let mut frame = [0u8; TALLY_SLOTS];
        frame[1] = tally::PROGRAM;
        frame[2] = tally::PREVIEW;
        frame[39] = tally::PROGRAM | tally::PREVIEW;
        assert!(on_program(&frame, Some(2)));
        assert!(!on_program(&frame, Some(3)), "프리뷰는 송출이 아니다");
        assert!(on_program(&frame, Some(40)));
        assert!(!on_program(&frame, Some(1)));
        assert!(!on_program(&frame, None), "번호를 모르면 거짓");
        assert!(!on_program(&frame, Some(0)));
        assert!(!on_program(&frame, Some(41)), "41은 칸이 없다");
    }

    #[test]
    fn identify_is_laid_only_on_the_frame_for_the_tally_server() {
        let (mixer, rx, mut event_rx) = live_mixer();
        let mut real_rx = mixer.subscribe_real();
        real_rx.borrow_and_update();
        drain(&mut event_rx);

        mixer
            .identify_start(slot(3))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        // 탈리 서버로 가는 프레임에만 3번 칸의 프리뷰가 얹힌다. 다른 칸은 그대로다.
        assert_eq!(&rx.borrow()[..4], &[1, 2, tally::PREVIEW, 0]);
        assert_eq!(mixer.sent_frame(), *rx.borrow());
        // 스냅샷·송출 판정이 읽는 값, 두 대 연결로 보내는 값은 실제 값 그대로다.
        assert_eq!(&mixer.frame()[..4], &[1, 2, 0, 0]);
        assert_eq!(&mixer.link_view(Some(4)).frame[..4], &[1, 2, 0, 0]);
        assert!(
            !real_rx.has_changed().unwrap_or(true),
            "실제 값 수신기(두 대 연결의 보내는 쪽)는 시험 신호로 깨어나지 않는다"
        );
        let events = drain(&mut event_rx);
        assert!(events.contains(&Event::TallyTestChanged));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::TallyChanged { .. })),
            "시험 신호는 탈리 변경 이벤트를 내지 않는다: {events:?}"
        );

        // 깜빡이는 동안 다른 칸의 실제 값이 바뀌면 그 값은 그대로 나가고 이벤트도 실제 값이다.
        mixer.advance(ms(100));
        set_tlin(&mixer, &[0, 2, 0, 1, 0, 0]);
        assert_eq!(&rx.borrow()[..4], &[0, 2, tally::PREVIEW, 1]);
        assert_eq!(&mixer.frame()[..4], &[0, 2, 0, 1]);
        let events = drain(&mut event_rx);
        assert!(events.iter().any(|event| matches!(
            event,
            Event::TallyChanged { flags } if flags[..4] == [0, 2, 0, 1]
        )));
        assert!(real_rx.has_changed().unwrap_or(false));
    }

    #[test]
    fn identify_blinks_by_the_timer_and_ends_by_itself() {
        let (mixer, rx, mut event_rx) = live_mixer();
        mixer
            .identify_start(slot(4))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        drain(&mut event_rx);
        // 구간 한가운데에서 본다: 0.2초(켬), 0.6초(끔), 1.0초(켬) …
        assert!(mixer.advance(ms(200)).is_some());
        for blink in 0..crate::defaults::IDENTIFY_BLINKS {
            assert_eq!(rx.borrow()[3], tally::PREVIEW, "{blink}번째 켬");
            assert!(mixer.advance(ms(400)).is_some());
            assert_eq!(rx.borrow()[3], 0, "{blink}번째 끔");
            let (status, _) = mixer.test_status(Clock::new());
            assert_eq!(status.active.map(|active| active.blink), Some(blink + 1));
            let next = mixer.advance(ms(400));
            assert_eq!(
                next.is_some(),
                blink + 1 < crate::defaults::IDENTIFY_BLINKS,
                "다섯 번 뒤에는 타이머가 더 깨어날 일이 없다"
            );
        }
        assert_eq!(&rx.borrow()[..4], &[1, 2, 0, 0], "끝나면 실제 값");
        let (status, _) = mixer.test_status(Clock::new());
        assert_eq!(status.active, None);
        assert_eq!(
            status.last.map(|ended| (ended.tally_no, ended.reason)),
            Some((4, IdentifyEndReason::Completed))
        );
        assert!(drain(&mut event_rx).contains(&Event::TallyTestChanged));
        assert_eq!(mixer.advance(ms(10_000)), None);
        assert_eq!(&rx.borrow()[..4], &[1, 2, 0, 0]);
    }

    #[test]
    fn identify_is_refused_on_a_live_number_and_ends_in_the_publish_that_turns_it_live() {
        let (mixer, rx, _event_rx) = live_mixer();
        assert_eq!(
            mixer.identify_start(slot(1)),
            Err(IdentifyRefusal::OnProgram)
        );
        assert_eq!(
            mixer.identify_start(slot(2)),
            Err(IdentifyRefusal::OnPreview)
        );
        assert_eq!(
            &rx.borrow()[..4],
            &[1, 2, 0, 0],
            "거절하면 아무것도 얹지 않는다"
        );

        for (flags, reason) in [
            (tally::PROGRAM, IdentifyEndReason::OnProgram),
            (tally::PREVIEW, IdentifyEndReason::OnPreview),
        ] {
            mixer
                .identify_start(slot(3))
                .unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(rx.borrow()[2], tally::PREVIEW);
            // 실제 값이 바뀌는 바로 그 게시에서 시험 신호가 빠진다(프리뷰를 더한 값이 한 번도 나가지 않는다).
            set_tlin(&mixer, &[1, 2, flags, 0]);
            assert_eq!(&rx.borrow()[..4], &[1, 2, flags, 0]);
            let (status, _) = mixer.test_status(Clock::new());
            assert_eq!(status.active, None);
            assert_eq!(status.last.map(|ended| ended.reason), Some(reason));
            // 실제 값이 곧바로 되돌아가도(짧은 전환) 다시 깜빡이지 않는다.
            set_tlin(&mixer, &[1, 2, 0, 0]);
            assert_eq!(&rx.borrow()[..4], &[1, 2, 0, 0]);
            mixer.advance(ms(900));
            assert_eq!(&rx.borrow()[..4], &[1, 2, 0, 0]);
        }
    }

    #[test]
    fn identify_works_on_frames_received_from_another_tallybridge() {
        // 받는 PC: 실제 값은 보내는 PC에서 받은 플래그다. 그 위에 이 PC의 탈리 프레임에만 얹는다.
        let (events, _event_rx) = broadcast::channel(64);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        mixer.set_from_link(true, 7);
        let mut received = [0u8; TALLY_SLOTS];
        received[0] = tally::PROGRAM;
        mixer.set_link_frame(7, Some(received));
        mixer
            .identify_start(slot(2))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(&rx.borrow()[..3], &[1, tally::PREVIEW, 0]);
        assert_eq!(mixer.frame(), received, "실제 값은 받은 그대로");
        // 보내는 PC가 2번을 송출로 바꾸면 그 게시에서 끝난다.
        received[1] = tally::PROGRAM;
        mixer.set_link_frame(7, Some(received));
        assert_eq!(*rx.borrow(), received);
        assert_eq!(
            mixer.identify_start(slot(2)),
            Err(IdentifyRefusal::OnProgram)
        );
    }

    #[test]
    fn diag_runs_only_without_a_source_and_ends_before_a_source_command_returns() {
        let (events, mut event_rx) = broadcast::channel(256);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        let dark = [0u8; TALLY_SLOTS];
        let start = |mixer: &Mixer| mixer.diag_start(slot(4), ms(1000), 300);
        let last_reason = |mixer: &Mixer| {
            mixer
                .test_status(Clock::new())
                .1
                .last
                .map(|ended| ended.reason)
        };
        // 빨강 단계까지 보낸다.
        let to_red = |mixer: &Mixer| {
            start(mixer).unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(rx.borrow()[3], tally::PREVIEW, "첫 색은 초록");
            mixer.advance(ms(1000));
            assert_eq!(rx.borrow()[3], tally::PROGRAM, "둘째 색은 빨강");
            assert_eq!(
                rx.borrow().iter().filter(|flags| **flags != 0).count(),
                1,
                "다른 칸은 꺼짐 그대로"
            );
            assert_eq!(mixer.frame(), dark, "실제 값은 모두 꺼짐");
            assert_eq!(mixer.link_view(Some(8)).frame, dark);
        };

        // ATEM 접속 대상을 정하는 명령: 돌아왔을 때 게시된 프레임에 진단 색이 없다.
        to_red(&mixer);
        mixer.set_atem_target(true);
        assert_eq!(*rx.borrow(), dark);
        assert_eq!(last_reason(&mixer), Some(DiagEndReason::SourceConnected));
        assert_eq!(start(&mixer), Err(DiagRefusal::SourceConnected));
        mixer.advance(ms(5000));
        assert_eq!(*rx.borrow(), dark, "시간이 흘러도 되살아나지 않는다");
        mixer.set_atem_target(false);

        // 다른 TallyBridge에서 받기를 시작하는 명령도 같다.
        to_red(&mixer);
        mixer.set_from_link(true, 1);
        assert_eq!(*rx.borrow(), dark);
        assert_eq!(last_reason(&mixer), Some(DiagEndReason::SourceConnected));
        assert_eq!(start(&mixer), Err(DiagRefusal::SourceConnected));
        mixer.set_from_link(false, 2);

        // 출처 표시 없이 실제 신호가 들어와도(늦게 처리된 패킷 등) 그 게시에서 끝난다.
        to_red(&mixer);
        mixer.update_upstream(|up| {
            up.ready = true;
            up.tlin = vec![0, 2];
        });
        assert_eq!(&rx.borrow()[..4], &[0, 2, 0, 0]);
        assert_eq!(last_reason(&mixer), Some(DiagEndReason::RealTally));
        assert_eq!(start(&mixer), Err(DiagRefusal::TallyActive));
        mixer.reset_upstream();

        // 진단은 탈리 변경 이벤트를 내지 않는다(실제 값이 바뀐 한 번뿐).
        let changes = drain(&mut event_rx)
            .into_iter()
            .filter(|event| matches!(event, Event::TallyChanged { .. }))
            .count();
        assert_eq!(changes, 2, "실제 신호가 들어온 때와 지워진 때");
    }

    #[test]
    fn diag_publishes_each_colour_once_in_order_and_counts_them() {
        let (events, _event_rx) = broadcast::channel(256);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        mixer
            .diag_start(slot(2), ms(200), 4)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let colours = [tally::PREVIEW, tally::PROGRAM, 0, tally::PREVIEW];
        for (index, flags) in colours.iter().enumerate() {
            assert_eq!(rx.borrow()[1], *flags, "{}번째 색", index + 1);
            let (_, status) = mixer.test_status(Clock::new());
            assert_eq!(
                status
                    .running
                    .map(|running| (running.step, running.remaining)),
                Some((index as u32 + 1, 3 - index as u32))
            );
            mixer.advance(ms(200));
        }
        assert!(
            rx.borrow().iter().all(|flags| *flags == 0),
            "끝나면 실제 값"
        );
        let (_, status) = mixer.test_status(Clock::new());
        assert_eq!(status.running, None);
        assert_eq!(
            status
                .last
                .map(|ended| (ended.reason, ended.sent, ended.count)),
            Some((DiagEndReason::Completed, 4, 4))
        );
        // 멈춘 것은 게시한 횟수까지만 센다.
        mixer
            .diag_start(slot(2), ms(200), 300)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        mixer.advance(ms(200));
        assert!(mixer.diag_stop());
        assert!(!mixer.diag_stop());
        assert!(rx.borrow().iter().all(|flags| *flags == 0));
        let (_, status) = mixer.test_status(Clock::new());
        assert_eq!(
            status.last.map(|ended| (ended.reason, ended.sent)),
            Some((DiagEndReason::Stopped, 2))
        );
    }

    #[test]
    fn number_change_and_shutdown_end_tests_and_publish_the_real_frame() {
        let (mixer, rx, _event_rx) = live_mixer();
        mixer
            .identify_start(slot(5))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        mixer.tally_number_changed(6);
        assert_eq!(rx.borrow()[4], tally::PREVIEW, "다른 번호는 상관없다");
        mixer.tally_number_changed(5);
        assert_eq!(
            &rx.borrow()[..6],
            &[1, 2, 0, 0, 0, 0],
            "다른 칸으로 옮기지 않는다"
        );
        let (status, _) = mixer.test_status(Clock::new());
        assert_eq!(
            status.last.map(|ended| ended.reason),
            Some(IdentifyEndReason::NumberChanged)
        );

        mixer
            .identify_start(slot(5))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert!(mixer.close_tests());
        assert_eq!(
            &rx.borrow()[..6],
            &[1, 2, 0, 0, 0, 0],
            "마지막 게시는 실제 값"
        );
        assert!(!mixer.close_tests());
        assert!(
            mixer.identify_start(slot(5)).is_err(),
            "내려간 뒤에는 받지 않는다"
        );
        assert!(mixer
            .identify_sweep_start(vec![slot(5)], Clock::new())
            .is_err());
        assert_eq!(&rx.borrow()[..6], &[1, 2, 0, 0, 0, 0]);
        // 실제 값 중계는 그대로 된다.
        set_tlin(&mixer, &[0, 0, 0, 0, 1, 0]);
        assert_eq!(rx.borrow()[4], 1);
    }

    #[test]
    fn sweep_blinks_numbers_one_at_a_time_in_order() {
        use crate::model::IdentifySweepState;
        let (mixer, rx, _event_rx) = live_mixer();
        let clock = Clock::new();
        let (started, _) = mixer
            .identify_sweep_start(vec![slot(4), slot(1), slot(3)], clock)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        // 1번은 송출 중이라 건너뛰고 3번부터.
        assert_eq!(&rx.borrow()[..4], &[1, 2, tally::PREVIEW, 0]);
        // 돌려준 상태는 시작을 게시한 순간의 상태다: 3번이 막 켜졌고 남은 시간이 통째로 남아 있다.
        let period = crate::defaults::IDENTIFY_ON + crate::defaults::IDENTIFY_OFF;
        let active = started
            .active
            .as_ref()
            .unwrap_or_else(|| unreachable!("깜빡이는 번호"));
        assert_eq!((active.tally_no, active.lit, active.blink), (3, true, 1));
        assert_eq!(
            u128::from(active.remaining_ms),
            (period * crate::defaults::IDENTIFY_BLINKS).as_millis()
        );
        let sweep = started
            .sweep
            .as_ref()
            .unwrap_or_else(|| unreachable!("진행 상태"));
        assert_eq!((sweep.running, sweep.done, sweep.total), (true, 1, 3));
        assert_eq!(
            sweep
                .items
                .iter()
                .map(|item| item.state)
                .collect::<Vec<_>>(),
            [
                IdentifySweepState::Done,
                IdentifySweepState::Running,
                IdentifySweepState::Waiting
            ]
        );
        // 지금 읽은 진행 상태와도 같다(남은 시간만 흐른다).
        assert_eq!(mixer.test_status(clock).0.sweep.as_ref(), Some(sweep));
        mixer.advance(period * crate::defaults::IDENTIFY_BLINKS + ms(100));
        assert_eq!(&rx.borrow()[..4], &[1, 2, 0, tally::PREVIEW], "다음은 4번");
        let (status, _) = mixer.test_status(Clock::new());
        let sweep = status.sweep.unwrap_or_else(|| unreachable!("진행 상태"));
        assert!(sweep.running);
        assert_eq!((sweep.done, sweep.total), (2, 3));
        assert!(mixer.identify_stop());
        assert_eq!(&rx.borrow()[..4], &[1, 2, 0, 0]);
        let (status, _) = mixer.test_status(Clock::new());
        assert!(!status.sweep.is_some_and(|sweep| sweep.running));
    }

    #[test]
    fn r1_14_a_blink_edge_is_announced_whichever_publish_crosses_it() {
        // 타이머보다 먼저, 같은 실제 값을 다시 받은 ATEM 처리가 켬→끔 경계를 넘긴다. 그 게시가 프레임을 바꾸므로
        // 그 게시에서 알린다(뒤따른 타이머에는 바뀔 것이 없다).
        let (mixer, rx, mut event_rx) = live_mixer();
        mixer
            .identify_start(slot(3))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(rx.borrow()[2], tally::PREVIEW);
        drain(&mut event_rx);
        mixer.skip(ms(450));
        set_tlin(&mixer, &[1, 2, 0, 0, 0, 0]);
        assert_eq!(rx.borrow()[2], 0, "끔 구간의 프레임이 나갔다");
        let events = drain(&mut event_rx);
        assert_eq!(
            events,
            vec![Event::TallyTestChanged],
            "실제 값은 그대로라 탈리 변경은 없다"
        );
        mixer.tick();
        assert!(
            drain(&mut event_rx).is_empty(),
            "타이머는 더 알릴 것이 없다"
        );
        // 끔→켬도 같다.
        mixer.skip(ms(400));
        set_tlin(&mixer, &[1, 2, 0, 0, 0, 0]);
        assert_eq!(rx.borrow()[2], tally::PREVIEW);
        assert_eq!(drain(&mut event_rx), vec![Event::TallyTestChanged]);
        // 시작·멈춤은 한 번씩만 알린다.
        assert!(mixer.identify_stop());
        assert_eq!(drain(&mut event_rx), vec![Event::TallyTestChanged]);
        mixer
            .identify_start(slot(3))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(drain(&mut event_rx), vec![Event::TallyTestChanged]);
    }

    #[test]
    fn r1_08_closing_reports_a_restore_even_if_something_else_ended_the_test_first() {
        // 마지막 색이 빨강인 2단계 진단. 타이머보다 종료가 먼저 만료를 처리한다.
        let (events, _event_rx) = broadcast::channel(64);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        let start = |mixer: &Mixer| {
            mixer
                .diag_start(slot(1), ms(200), 2)
                .unwrap_or_else(|e| unreachable!("{e:?}"))
        };
        start(&mixer);
        mixer.advance(ms(200));
        assert_eq!(rx.borrow()[0], tally::PROGRAM, "마지막 색은 빨강");
        mixer.skip(ms(200));
        assert!(mixer.close_tests(), "되돌린 프레임이 나갈 틈이 필요하다");
        assert!(rx.borrow().iter().all(|flags| *flags == 0));
        assert!(!mixer.close_tests());

        // 타이머가 방금 끝낸 직후에 닫는 경우도 같다.
        let (events, _event_rx) = broadcast::channel(64);
        let (mixer, rx) = Mixer::new(Mode::Tlin, events);
        start(&mixer);
        mixer.advance(ms(200));
        mixer.advance(ms(200));
        assert!(
            rx.borrow().iter().all(|flags| *flags == 0),
            "타이머가 끝냈다"
        );
        assert!(mixer.close_tests());
        // 끝난 지 오래면 기다릴 것이 없다.
        let (events, _event_rx) = broadcast::channel(64);
        let (mixer, _rx) = Mixer::new(Mode::Tlin, events);
        start(&mixer);
        assert!(mixer.diag_stop());
        mixer.skip(ms(5000));
        assert!(!mixer.close_tests());
    }

    #[test]
    fn r1_09_view_gives_the_real_frame_and_the_test_state_of_one_moment() {
        let (mixer, _rx, _event_rx) = live_mixer();
        mixer
            .identify_start(slot(3))
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let (real, identify, diag) = mixer.view(Clock::new());
        assert_eq!(&real[..4], &[1, 2, 0, 0], "시험 신호는 들어 있지 않다");
        assert_eq!(identify.active.map(|active| active.tally_no), Some(3));
        assert_eq!(diag.running, None);
        // 3번이 실제 송출이 되면, 한 번에 읽은 값에는 "3번 송출"과 "깜빡임 없음"이 함께 있다.
        set_tlin(&mixer, &[0, 2, 1, 0, 0, 0]);
        let (real, identify, _) = mixer.view(Clock::new());
        assert_eq!(real[2], tally::PROGRAM);
        assert_eq!(identify.active, None);
    }

    #[test]
    fn bus_index_is_bounded() {
        let mut up = Upstream::default();
        up.set_program(200, 1);
        assert!(up.program.is_empty());
        up.set_program(3, 9);
        assert_eq!(up.program, vec![None, None, None, Some(9)]);
    }
}
