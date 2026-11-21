//! ATEM 상태 → 탈리 플래그 40개 합성.
//!
//! ATEM 클라이언트(수신 직후)와 명령 처리(모드·매핑 변경)가 같은 [`Mixer`]를 갱신하고,
//! 결과가 바뀔 때만 탈리 서버로 흘려보낸다.

use std::sync::{Arc, Mutex};

use atem_proto::tally;
use tokio::sync::{broadcast, watch};

use crate::defaults::TALLY_SLOTS;
use crate::model::{Event, Mode};
use crate::util::lock;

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
}

impl Inner {
    fn output(&self) -> Frame {
        if self.from_link {
            return self.link.unwrap_or([0u8; TALLY_SLOTS]);
        }
        synthesize(self.mode, &self.table, &self.up)
    }
}

/// 합성 상태를 쥐고 결과를 탈리 서버로 내보낸다.
pub(crate) struct Mixer {
    inner: Mutex<Inner>,
    tx: watch::Sender<Frame>,
    events: broadcast::Sender<Event>,
}

impl Mixer {
    pub(crate) fn new(
        mode: Mode,
        events: broadcast::Sender<Event>,
    ) -> (Arc<Mixer>, watch::Receiver<Frame>) {
        let (tx, rx) = watch::channel([0u8; TALLY_SLOTS]);
        let mixer = Mixer {
            inner: Mutex::new(Inner {
                mode,
                table: identity_table(),
                up: Upstream::default(),
                from_link: false,
                link: None,
                link_generation: 0,
            }),
            tx,
            events,
        };
        (Arc::new(mixer), rx)
    }

    fn publish(&self, inner: &Inner) {
        let frame = inner.output();
        let changed = self.tx.send_if_modified(|current| {
            if *current == frame {
                false
            } else {
                *current = frame;
                true
            }
        });
        if changed {
            let _ = self.events.send(Event::TallyChanged {
                flags: frame.to_vec(),
            });
        }
    }

    /// ATEM 상태를 고치고 결과를 내보낸다. 패킷 하나를 한 번에 반영하려고 클로저를 받는다.
    pub(crate) fn update_upstream<R>(&self, f: impl FnOnce(&mut Upstream) -> R) -> R {
        let mut inner = lock(&self.inner);
        let result = f(&mut inner.up);
        self.publish(&inner);
        result
    }

    /// ATEM 연결이 없어졌다. 탈리를 모두 끈다(명세 R17).
    pub(crate) fn reset_upstream(&self) {
        let mut inner = lock(&self.inner);
        inner.up = Upstream::default();
        self.publish(&inner);
    }

    pub(crate) fn set_mode(&self, mode: Mode) {
        let mut inner = lock(&self.inner);
        inner.mode = mode;
        self.publish(&inner);
    }

    pub(crate) fn set_table(&self, table: MapTable) {
        let mut inner = lock(&self.inner);
        inner.table = table;
        self.publish(&inner);
    }

    /// 출처를 바꾼다(`true` = 다른 TallyBridge, `false` = ATEM)와 그 출처의 세대. 바꾸는 순간 받은
    /// 플래그는 지워 예전 출처의 불이 남지 않는다.
    pub(crate) fn set_from_link(&self, from_link: bool, generation: u64) {
        let mut inner = lock(&self.inner);
        inner.from_link = from_link;
        inner.link_generation = generation;
        inner.link = None;
        self.publish(&inner);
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
        self.publish(&inner);
    }

    pub(crate) fn mode(&self) -> Mode {
        lock(&self.inner).mode
    }

    pub(crate) fn table(&self) -> MapTable {
        lock(&self.inner).table
    }

    /// 두 대 연동으로 보낼 값을 **한 잠금 안에서** 함께 읽는다: 탈리 출력 플래그(매핑 뒤), 매핑 전 입력별
    /// 플래그, 모드, 매핑 표. 출력과 입력 상태가 서로 다른 시점의 값으로 한 상태 패킷에 섞이지 않게 한다.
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

    pub(crate) fn frame(&self) -> Frame {
        *self.tx.borrow()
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

    #[test]
    fn bus_index_is_bounded() {
        let mut up = Upstream::default();
        up.set_program(200, 1);
        assert!(up.program.is_empty());
        up.set_program(3, 9);
        assert_eq!(up.program, vec![None, None, None, Some(9)]);
    }
}
