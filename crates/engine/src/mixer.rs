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

struct Inner {
    mode: Mode,
    table: MapTable,
    up: Upstream,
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
            }),
            tx,
            events,
        };
        (Arc::new(mixer), rx)
    }

    fn publish(&self, inner: &Inner) {
        let frame = synthesize(inner.mode, &inner.table, &inner.up);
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

    pub(crate) fn mode(&self) -> Mode {
        lock(&self.inner).mode
    }

    pub(crate) fn table(&self) -> MapTable {
        lock(&self.inner).table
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
    fn bus_index_is_bounded() {
        let mut up = Upstream::default();
        up.set_program(200, 1);
        assert!(up.program.is_empty());
        up.set_program(3, 9);
        assert_eq!(up.program, vec![None, None, None, Some(9)]);
    }
}
