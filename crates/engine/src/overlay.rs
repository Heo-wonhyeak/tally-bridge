//! 시험 신호 덧씌우기: '불 켜 보기'와 '색 진단'.
//!
//! 시험 신호는 믹서가 탈리 서버에 넘기는 프레임 한 곳에서만 만든다:
//! **보낼 프레임 = [`Overlay::frame`](실제 프레임, 시험 상태, 지금 시각)**.
//! 탈리 서버는 받은 프레임을 모든 세션에 똑같이 보내므로 세션별 사본·복원 패킷이 없다. 시험이 끝나면 다음
//! 게시가 곧 실제 값이다. 두 대 연결로 보내는 값, 스냅샷의 탈리 40칸, 이벤트는 이 파일을 거치지 않는다.
//!
//! 이 파일에는 잠금·소켓·타이머가 없다. 상태([`Overlay`])는 믹서의 잠금 안에 있고, 믹서가 실제 값을 바꿀 때마다
//! 같은 잠금 안에서 [`Overlay::settle`]을 부른다. 그래서 실제 값의 짧은 전환도 놓치지 않는다.
//!
//! 안전 규칙:
//! - '불 켜 보기'가 프레임을 바꾸는 길은 [`add_preview`] 하나다. 한 칸에 프리뷰 비트만 더한다(송출 비트를
//!   만들거나 지우는 코드가 없다).
//! - '색 진단'의 색은 실제 프레임이 모두 꺼져 있을 때만 얹는다([`diag_frame`]). 출처(ATEM 접속 대상 또는 두 대
//!   연결의 보내는 PC)가 정해지면 [`Overlay::settle`]이 게시 전에 먼저 끝낸다.

use std::time::{Duration, Instant};

use atem_proto::tally;

use crate::defaults::{IDENTIFY_BLINKS, IDENTIFY_OFF, IDENTIFY_ON, TALLY_SLOTS};
use crate::mixer::Frame;
use crate::model::{
    DiagColor, DiagEndReason, DiagEnded, DiagRefusal, DiagRunning, DiagStatus, IdentifyActive,
    IdentifyEndReason, IdentifyEnded, IdentifyRefusal, IdentifyStatus, IdentifySweep,
    IdentifySweepItem, IdentifySweepState,
};
use crate::util::{age_ms, Clock};

/// 탈리 번호(1~40). 범위 밖 번호로는 만들 수 없다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Slot(u8);

impl Slot {
    /// 1~40이면 만든다. 0, 41 이상은 `None`.
    pub(crate) fn new(tally_no: u8) -> Option<Slot> {
        (1..=TALLY_SLOTS as u8)
            .contains(&tally_no)
            .then_some(Slot(tally_no))
    }

    /// 탈리 번호.
    pub(crate) fn number(self) -> u8 {
        self.0
    }

    fn index(self) -> usize {
        usize::from(self.0) - 1
    }
}

/// 칸 하나에 프리뷰 비트만 더한다. '불 켜 보기'가 프레임을 바꾸는 유일한 길이다.
pub(crate) fn add_preview(real: &Frame, slot: Slot) -> Frame {
    let mut frame = *real;
    frame[slot.index()] |= tally::PREVIEW;
    frame
}

/// 실제 프레임이 모두 꺼져 있을 때만 칸 하나에 진단 색을 얹는다. 켜진 칸이 하나라도 있으면 실제 프레임 그대로다.
pub(crate) fn diag_frame(real: &Frame, slot: Slot, color: DiagColor) -> Frame {
    let mut frame = *real;
    if real.iter().any(|flags| *flags != 0) {
        return frame;
    }
    frame[slot.index()] = match color {
        DiagColor::Green => tally::PREVIEW,
        DiagColor::Red => tally::PROGRAM,
        DiagColor::Off => 0,
    };
    frame
}

/// 실제 칸이 송출·프리뷰라서 '불 켜 보기'를 할 수 없으면 그 이유.
fn real_block(real: &Frame, slot: Slot) -> Option<IdentifyEndReason> {
    let flags = real[slot.index()];
    if flags & tally::PROGRAM != 0 {
        Some(IdentifyEndReason::OnProgram)
    } else if flags & tally::PREVIEW != 0 {
        Some(IdentifyEndReason::OnPreview)
    } else {
        None
    }
}

/// 깜빡임 한 번(켬 + 끔)의 길이.
fn blink_period() -> Duration {
    IDENTIFY_ON + IDENTIFY_OFF
}

/// 진행 중인 '불 켜 보기'. 켬/끔은 시작 시각과 지금 시각만으로 정해진다.
#[derive(Debug, Clone, Copy)]
struct Blink {
    slot: Slot,
    started: Instant,
}

impl Blink {
    fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started)
    }

    /// 지금 몇 번째 깜빡임인지(0부터).
    fn index(&self, now: Instant) -> u32 {
        let index = self.elapsed(now).as_millis() / blink_period().as_millis().max(1);
        u32::try_from(index).unwrap_or(u32::MAX)
    }

    fn finished(&self, now: Instant) -> bool {
        self.index(now) >= IDENTIFY_BLINKS
    }

    /// 지금 켬 구간인지. 끝난 뒤에는 언제나 거짓이다(타이머가 늦어도 켜진 채 남지 않는다).
    fn lit(&self, now: Instant) -> bool {
        if self.finished(now) {
            return false;
        }
        let within = self.elapsed(now).as_millis() % blink_period().as_millis().max(1);
        within < IDENTIFY_ON.as_millis()
    }

    /// 다음에 켬/끔이 바뀌는(또는 끝나는) 시각.
    fn next_change(&self, now: Instant) -> Instant {
        let cycle_start = self.started + blink_period() * self.index(now);
        if self.lit(now) {
            cycle_start + IDENTIFY_ON
        } else {
            cycle_start + blink_period()
        }
    }

    fn ends_at(&self) -> Instant {
        self.started + blink_period() * IDENTIFY_BLINKS
    }
}

/// '차례로 모두 켜 보기'.
#[derive(Debug, Clone)]
struct Sweep {
    items: Vec<SweepItem>,
    /// 지금(또는 다음에) 깜빡일 차례.
    next: usize,
    running: bool,
}

#[derive(Debug, Clone, Copy)]
struct SweepItem {
    slot: Slot,
    state: IdentifySweepState,
    reason: Option<IdentifyEndReason>,
}

/// 진행 중인 '색 진단'. 단계는 믹서 타이머가 [`Overlay::settle`]에서 하나씩 넘긴다(건너뛰지 않는다).
#[derive(Debug, Clone, Copy)]
struct Diag {
    slot: Slot,
    interval: Duration,
    count: u32,
    /// 지금 게시한 색이 몇 번째인지(1부터).
    step: u32,
    /// 이 시각이 되면 다음 색으로 넘어간다(마지막 색이면 끝난다).
    step_until: Instant,
    started: Instant,
}

impl Diag {
    fn color(&self) -> DiagColor {
        match (self.step.max(1) - 1) % 3 {
            0 => DiagColor::Green,
            1 => DiagColor::Red,
            _ => DiagColor::Off,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct EndedBlink {
    slot: Slot,
    reason: IdentifyEndReason,
    at: Instant,
}

#[derive(Debug, Clone, Copy)]
struct EndedDiag {
    slot: Slot,
    reason: DiagEndReason,
    sent: u32,
    count: u32,
    interval: Duration,
    at: Instant,
}

/// 시험 상태. 한 번에 '불 켜 보기' 하나 또는 '색 진단' 하나만 있다.
#[derive(Debug, Default)]
pub(crate) struct Overlay {
    blink: Option<Blink>,
    sweep: Option<Sweep>,
    diag: Option<Diag>,
    last_blink: Option<EndedBlink>,
    last_diag: Option<EndedDiag>,
    /// 마지막으로 시험이 끝난 시각. 직후에는 실제 값으로 되돌린 프레임이 아직 탈리로 나가는 중일 수 있다.
    last_end: Option<Instant>,
    /// 엔진이 내려갔다. 새 시험을 받지 않는다.
    closed: bool,
}

/// 시험이 끝난 뒤 이 시간 안에는, 되돌린 프레임이 아직 탈리로 나가는 중일 수 있다고 본다.
const RESTORE_WINDOW: Duration = Duration::from_secs(1);

impl Overlay {
    /// 탈리 서버로 보낼 프레임 = f(실제 프레임, 시험 상태, 지금 시각).
    pub(crate) fn frame(&self, real: &Frame, now: Instant) -> Frame {
        if let Some(blink) = &self.blink {
            return if blink.lit(now) {
                add_preview(real, blink.slot)
            } else {
                *real
            };
        }
        if let Some(diag) = &self.diag {
            return diag_frame(real, diag.slot, diag.color());
        }
        *real
    }

    /// 시험 상태를 지금의 실제 프레임·출처·시각에 맞춘다. 믹서가 프레임을 게시하기 직전에 같은 잠금 안에서 부른다.
    /// 끝낼 시험은 여기서 끝난다. 상태가 바뀌었으면 참.
    ///
    /// - '불 켜 보기': 실제 칸이 송출·프리뷰가 됐으면 끝낸다. 다 깜빡였으면 끝낸다.
    /// - '색 진단': 출처가 정해졌거나(`source_present`) 실제 프레임에 켜진 칸이 생겼으면 끝낸다. 간격이 지났으면
    ///   다음 색으로 한 단계만 넘긴다.
    pub(crate) fn settle(&mut self, real: &Frame, source_present: bool, now: Instant) -> bool {
        let mut changed = false;
        // 차례로 모두 켜 보기는 하나를 끝내면 다음 번호가 바로 시작되므로 되풀이해 본다. 새로 시작한 것은 방금
        // 실제 값을 확인했고 시작 시각이 지금이라 다음 바퀴에서 멈춘다.
        while let Some(blink) = &self.blink {
            let reason = match real_block(real, blink.slot) {
                Some(reason) => reason,
                None if blink.finished(now) => IdentifyEndReason::Completed,
                None => break,
            };
            self.end_blink(reason, real, now);
            changed = true;
        }
        if let Some(diag) = &mut self.diag {
            let end = if source_present {
                Some(DiagEndReason::SourceConnected)
            } else if real.iter().any(|flags| *flags != 0) {
                Some(DiagEndReason::RealTally)
            } else if now >= diag.step_until {
                if diag.step >= diag.count {
                    Some(DiagEndReason::Completed)
                } else {
                    diag.step += 1;
                    diag.step_until = now + diag.interval;
                    changed = true;
                    None
                }
            } else {
                None
            };
            if let Some(reason) = end {
                self.end_diag(reason, now);
                changed = true;
            }
        }
        changed
    }

    /// 믹서 타이머가 다음에 깨어나야 할 시각. 시험이 없으면 `None`.
    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if let Some(blink) = &self.blink {
            return Some(blink.next_change(now));
        }
        self.diag.as_ref().map(|diag| diag.step_until)
    }

    /// '불 켜 보기'를 시작한다. 깜빡이던 다른 번호(차례로 모두 포함)는 그만둔다.
    pub(crate) fn start_identify(
        &mut self,
        slot: Slot,
        real: &Frame,
        now: Instant,
    ) -> Result<(), IdentifyRefusal> {
        self.identify_allowed()?;
        match real_block(real, slot) {
            Some(IdentifyEndReason::OnProgram) => return Err(IdentifyRefusal::OnProgram),
            Some(_) => return Err(IdentifyRefusal::OnPreview),
            None => {}
        }
        self.end_blink(IdentifyEndReason::Replaced, real, now);
        self.blink = Some(Blink { slot, started: now });
        Ok(())
    }

    /// '차례로 모두 켜 보기'를 시작한다. 번호 순서로 하나씩 하고, 차례가 왔을 때 실제 송출·프리뷰인 번호는 건너뛴다.
    pub(crate) fn start_sweep(
        &mut self,
        mut slots: Vec<Slot>,
        real: &Frame,
        now: Instant,
    ) -> Result<(), IdentifyRefusal> {
        self.identify_allowed()?;
        slots.sort_unstable();
        slots.dedup();
        if slots.is_empty() {
            return Err(IdentifyRefusal::NoTallies);
        }
        self.end_blink(IdentifyEndReason::Replaced, real, now);
        self.sweep = Some(Sweep {
            items: slots
                .into_iter()
                .map(|slot| SweepItem {
                    slot,
                    state: IdentifySweepState::Waiting,
                    reason: None,
                })
                .collect(),
            next: 0,
            running: true,
        });
        self.advance_sweep(real, now);
        Ok(())
    }

    fn identify_allowed(&self) -> Result<(), IdentifyRefusal> {
        if self.closed {
            // 엔진이 내려간 뒤다. 엔진 쪽이 먼저 '종료 중'으로 거절하므로 여기까지 오면 접속 없음과 같다.
            return Err(IdentifyRefusal::NotConnected);
        }
        if self.diag.is_some() {
            return Err(IdentifyRefusal::DiagRunning);
        }
        Ok(())
    }

    /// '불 켜 보기'(차례로 모두 포함)를 멈춘다. 멈춘 것이 있었으면 참.
    pub(crate) fn stop_identify(
        &mut self,
        reason: IdentifyEndReason,
        real: &Frame,
        now: Instant,
    ) -> bool {
        self.end_blink(reason, real, now)
    }

    /// 번호가 `tally_no`이던 탈리의 번호를 다시 읽게 됐다. 그 번호를 깜빡이던 중이면 끝낸다(다른 칸으로 옮기지
    /// 않는다). 차례로 모두 켜 보기는 다음 번호로 넘어간다.
    pub(crate) fn number_changed(&mut self, tally_no: u8, real: &Frame, now: Instant) -> bool {
        if self
            .blink
            .is_some_and(|blink| blink.slot.number() == tally_no)
        {
            return self.end_blink(IdentifyEndReason::NumberChanged, real, now);
        }
        false
    }

    /// '색 진단'을 시작한다. 출처가 없고 실제 프레임이 모두 꺼져 있을 때만 된다.
    pub(crate) fn start_diag(
        &mut self,
        slot: Slot,
        interval: Duration,
        count: u32,
        real: &Frame,
        source_present: bool,
        now: Instant,
    ) -> Result<(), DiagRefusal> {
        if self.closed || source_present {
            return Err(DiagRefusal::SourceConnected);
        }
        if real.iter().any(|flags| *flags != 0) {
            return Err(DiagRefusal::TallyActive);
        }
        if self.blink.is_some() {
            return Err(DiagRefusal::IdentifyRunning);
        }
        if self.diag.is_some() {
            return Err(DiagRefusal::AlreadyRunning);
        }
        self.diag = Some(Diag {
            slot,
            interval,
            count: count.max(1),
            step: 1,
            step_until: now + interval,
            started: now,
        });
        Ok(())
    }

    /// '색 진단'을 멈춘다. 멈춘 것이 있었으면 참.
    pub(crate) fn stop_diag(&mut self, reason: DiagEndReason, now: Instant) -> bool {
        self.end_diag(reason, now)
    }

    /// 엔진이 내려간다: 모든 시험을 끝내고 새 시험을 받지 않는다.
    ///
    /// 실제 값으로 되돌린 프레임이 아직 탈리로 나가는 중일 수 있으면 참이다: 지금 끝낸 시험이 있거나, 처음 닫는
    /// 것인데 시험이 방금([`RESTORE_WINDOW`] 안에) 끝났다(타이머나 직전의 게시가 먼저 끝낸 경우도 놓치지 않는다).
    pub(crate) fn close(&mut self, real: &Frame, now: Instant) -> bool {
        let first = !self.closed;
        self.closed = true;
        let blink = self.end_blink(IdentifyEndReason::Shutdown, real, now);
        let diag = self.end_diag(DiagEndReason::Shutdown, now);
        let recent = self
            .last_end
            .is_some_and(|at| now.saturating_duration_since(at) < RESTORE_WINDOW);
        blink || diag || (first && recent)
    }

    /// 깜빡임을 끝낸다. 차례로 모두 켜 보기 중이면 그 차례를 닫고, 멈춤·교체·종료가 아니면 다음 번호로 넘어간다.
    fn end_blink(&mut self, reason: IdentifyEndReason, real: &Frame, now: Instant) -> bool {
        let Some(blink) = self.blink.take() else {
            return false;
        };
        self.last_blink = Some(EndedBlink {
            slot: blink.slot,
            reason,
            at: now,
        });
        self.last_end = Some(now);
        let Some(sweep) = self.sweep.as_mut().filter(|sweep| sweep.running) else {
            return true;
        };
        if let Some(item) = sweep.items.get_mut(sweep.next) {
            item.state = IdentifySweepState::Done;
            item.reason = Some(reason);
        }
        sweep.next += 1;
        if matches!(
            reason,
            IdentifyEndReason::Stopped | IdentifyEndReason::Replaced | IdentifyEndReason::Shutdown
        ) {
            sweep.running = false;
        } else {
            self.advance_sweep(real, now);
        }
        true
    }

    /// 다음 차례를 시작한다. 실제 송출·프리뷰인 번호는 그 이유를 적고 건너뛴다. 남은 것이 없으면 끝낸다.
    fn advance_sweep(&mut self, real: &Frame, now: Instant) {
        let Some(sweep) = self.sweep.as_mut().filter(|sweep| sweep.running) else {
            return;
        };
        while let Some(item) = sweep.items.get_mut(sweep.next) {
            match real_block(real, item.slot) {
                Some(reason) => {
                    item.state = IdentifySweepState::Done;
                    item.reason = Some(reason);
                    sweep.next += 1;
                }
                None => {
                    item.state = IdentifySweepState::Running;
                    self.blink = Some(Blink {
                        slot: item.slot,
                        started: now,
                    });
                    return;
                }
            }
        }
        sweep.running = false;
    }

    fn end_diag(&mut self, reason: DiagEndReason, now: Instant) -> bool {
        let Some(diag) = self.diag.take() else {
            return false;
        };
        self.last_diag = Some(EndedDiag {
            slot: diag.slot,
            reason,
            sent: diag.step,
            count: diag.count,
            interval: diag.interval,
            at: now,
        });
        self.last_end = Some(now);
        true
    }

    /// 진행 중인 시험이 있는지.
    #[cfg(test)]
    pub(crate) fn active(&self) -> bool {
        self.blink.is_some() || self.diag.is_some()
    }

    /// 스냅샷에 실을 상태. `same_number`(그 번호인 접속 탈리 대수)는 탈리 목록을 아는 엔진이 채운다.
    pub(crate) fn status(&self, clock: Clock, now: Instant) -> (IdentifyStatus, DiagStatus) {
        let identify = IdentifyStatus {
            active: self.blink.as_ref().map(|blink| IdentifyActive {
                tally_no: blink.slot.number(),
                same_number: 0,
                lit: blink.lit(now),
                blink: blink.index(now).min(IDENTIFY_BLINKS - 1) + 1,
                blinks: IDENTIFY_BLINKS,
                remaining_ms: age_ms(blink.ends_at(), now),
            }),
            sweep: self.sweep.as_ref().map(|sweep| IdentifySweep {
                running: sweep.running,
                total: sweep.items.len() as u32,
                done: sweep
                    .items
                    .iter()
                    .filter(|item| item.state == IdentifySweepState::Done)
                    .count() as u32,
                items: sweep
                    .items
                    .iter()
                    .map(|item| IdentifySweepItem {
                        tally_no: item.slot.number(),
                        same_number: 0,
                        state: item.state,
                        reason: item.reason,
                    })
                    .collect(),
            }),
            last: self.last_blink.as_ref().map(|ended| IdentifyEnded {
                tally_no: ended.slot.number(),
                reason: ended.reason,
                at_unix_ms: clock.unix_ms(ended.at),
            }),
        };
        let diag = DiagStatus {
            running: self.diag.as_ref().map(|diag| DiagRunning {
                tally_no: diag.slot.number(),
                same_number: 0,
                interval_ms: diag.interval.as_millis() as u32,
                count: diag.count,
                step: diag.step,
                remaining: diag.count.saturating_sub(diag.step),
                color: diag.color(),
                started_unix_ms: clock.unix_ms(diag.started),
                elapsed_ms: age_ms(now, diag.started),
            }),
            last: self.last_diag.as_ref().map(|ended| DiagEnded {
                tally_no: ended.slot.number(),
                reason: ended.reason,
                sent: ended.sent,
                count: ended.count,
                interval_ms: ended.interval.as_millis() as u32,
                at_unix_ms: clock.unix_ms(ended.at),
            }),
        };
        (identify, diag)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const OFF: Frame = [0u8; TALLY_SLOTS];

    fn slot(tally_no: u8) -> Slot {
        Slot::new(tally_no).unwrap()
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn slot_accepts_only_1_to_40() {
        assert!(Slot::new(0).is_none());
        assert_eq!(Slot::new(1).unwrap().index(), 0);
        assert_eq!(Slot::new(40).unwrap().index(), 39);
        assert!(Slot::new(41).is_none(), "41은 칸이 없다");
        assert!(Slot::new(255).is_none());
    }

    /// 전수 시험: 실제 값 0~255 × 번호 1~40 × 40칸. '불 켜 보기'가 바꾸는 것은 고른 칸의 프리뷰 비트뿐이다.
    #[test]
    fn identify_never_touches_the_program_bit() {
        let t0 = Instant::now();
        for value in 0..=255u8 {
            let real: Frame = [value; TALLY_SLOTS];
            for tally_no in 1..=TALLY_SLOTS as u8 {
                let target = slot(tally_no);
                // 덧씌우기 함수 자체.
                let added = add_preview(&real, target);
                // 시험 상태를 거친 길(켬 구간과 끔 구간).
                let overlay = Overlay {
                    blink: Some(Blink {
                        slot: target,
                        started: t0,
                    }),
                    ..Overlay::default()
                };
                let lit = overlay.frame(&real, t0 + IDENTIFY_ON / 2);
                let dark = overlay.frame(&real, t0 + IDENTIFY_ON + IDENTIFY_OFF / 2);
                assert_eq!(lit, added, "켬 구간은 add_preview 그대로");
                assert_eq!(dark, real, "끔 구간은 실제 값 그대로");
                for (index, flags) in added.iter().copied().enumerate() {
                    let expected = if index == target.index() {
                        value | tally::PREVIEW
                    } else {
                        value
                    };
                    assert_eq!(flags, expected, "값 {value} 번호 {tally_no} 칸 {index}");
                    assert_eq!(
                        flags & tally::PROGRAM,
                        value & tally::PROGRAM,
                        "송출 비트는 실제 값 그대로: 값 {value} 번호 {tally_no} 칸 {index}"
                    );
                    assert_eq!(
                        flags & !tally::PREVIEW,
                        value & !tally::PREVIEW,
                        "프리뷰 밖의 비트는 그대로: 값 {value} 번호 {tally_no} 칸 {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn blink_is_on_400_off_400_five_times_then_ends_by_itself() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay.start_identify(slot(3), &OFF, t0).unwrap();
        let mut lit_phases = 0;
        for cycle in 0..IDENTIFY_BLINKS {
            let start = t0 + blink_period() * cycle;
            assert!(!overlay.settle(&OFF, false, start + ms(200)));
            let lit = overlay.frame(&OFF, start + ms(200));
            assert_eq!(lit[2], tally::PREVIEW, "{cycle}번째 켬");
            assert_eq!(
                lit.iter().filter(|f| **f != 0).count(),
                1,
                "다른 칸은 그대로"
            );
            lit_phases += 1;
            assert_eq!(overlay.frame(&OFF, start + ms(600)), OFF, "{cycle}번째 끔");
            assert_eq!(
                overlay.next_deadline(start + ms(200)),
                Some(start + IDENTIFY_ON)
            );
            assert_eq!(
                overlay.next_deadline(start + ms(600)),
                Some(start + blink_period())
            );
        }
        assert_eq!(lit_phases, 5);
        let end = t0 + blink_period() * IDENTIFY_BLINKS;
        // 타이머가 늦어 settle이 아직 안 돌았어도 끝난 뒤의 프레임은 실제 값이다.
        assert_eq!(overlay.frame(&OFF, end + ms(1)), OFF);
        assert!(overlay.settle(&OFF, false, end));
        assert!(!overlay.active());
        assert_eq!(overlay.next_deadline(end), None);
        let (status, _) = overlay.status(Clock::new(), end);
        assert_eq!(status.active, None);
        assert_eq!(status.last.unwrap().reason, IdentifyEndReason::Completed);
        assert_eq!(status.last.unwrap().tally_no, 3);
    }

    #[test]
    fn identify_is_refused_while_the_real_slot_is_program_or_preview() {
        let t0 = Instant::now();
        let mut real = OFF;
        real[0] = tally::PROGRAM;
        real[1] = tally::PREVIEW;
        real[2] = tally::PROGRAM | tally::PREVIEW;
        let mut overlay = Overlay::default();
        assert_eq!(
            overlay.start_identify(slot(1), &real, t0),
            Err(IdentifyRefusal::OnProgram)
        );
        assert_eq!(
            overlay.start_identify(slot(2), &real, t0),
            Err(IdentifyRefusal::OnPreview)
        );
        assert_eq!(
            overlay.start_identify(slot(3), &real, t0),
            Err(IdentifyRefusal::OnProgram),
            "둘 다면 송출이 먼저"
        );
        assert!(!overlay.active());
        // 다른 칸이 송출이어도 꺼진 칸은 켜 볼 수 있고, 송출 칸은 그대로 나간다.
        overlay.start_identify(slot(4), &real, t0).unwrap();
        let sent = overlay.frame(&real, t0 + ms(100));
        assert_eq!(&sent[..4], &[1, 2, 3, tally::PREVIEW]);
    }

    #[test]
    fn identify_ends_the_moment_the_real_slot_turns_program_or_preview() {
        for (flags, reason) in [
            (tally::PROGRAM, IdentifyEndReason::OnProgram),
            (tally::PREVIEW, IdentifyEndReason::OnPreview),
            (
                tally::PROGRAM | tally::PREVIEW,
                IdentifyEndReason::OnProgram,
            ),
        ] {
            let t0 = Instant::now();
            let mut overlay = Overlay::default();
            overlay.start_identify(slot(5), &OFF, t0).unwrap();
            // 다른 칸이 바뀌는 것은 상관없다.
            let mut real = OFF;
            real[0] = tally::PROGRAM;
            assert!(!overlay.settle(&real, false, t0 + ms(100)));
            assert_eq!(overlay.frame(&real, t0 + ms(100))[4], tally::PREVIEW);
            // 고른 칸이 실제로 켜지는 순간 끝나고, 보낼 프레임은 실제 값이다.
            real[4] = flags;
            assert!(overlay.settle(&real, false, t0 + ms(150)));
            assert!(!overlay.active());
            assert_eq!(overlay.frame(&real, t0 + ms(150)), real);
            // 실제 값이 바로 되돌아와도 다시 깜빡이지 않는다(짧은 전환도 끝낸 것으로 남는다).
            assert_eq!(overlay.frame(&OFF, t0 + ms(160)), OFF);
            let (status, _) = overlay.status(Clock::new(), t0 + ms(160));
            assert_eq!(status.last.unwrap().reason, reason);
        }
    }

    #[test]
    fn only_one_identify_at_a_time_and_a_new_one_replaces_the_old() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay.start_identify(slot(1), &OFF, t0).unwrap();
        overlay.start_identify(slot(2), &OFF, t0 + ms(100)).unwrap();
        let sent = overlay.frame(&OFF, t0 + ms(200));
        assert_eq!(&sent[..2], &[0, tally::PREVIEW], "1번은 그만두고 2번만");
        // 거절된 시작은 깜빡이던 것을 건드리지 않는다.
        let mut real = OFF;
        real[2] = tally::PROGRAM;
        assert_eq!(
            overlay.start_identify(slot(3), &real, t0 + ms(200)),
            Err(IdentifyRefusal::OnProgram)
        );
        assert_eq!(overlay.frame(&real, t0 + ms(200))[1], tally::PREVIEW);
        assert!(overlay.stop_identify(IdentifyEndReason::Stopped, &real, t0 + ms(300)));
        assert_eq!(overlay.frame(&real, t0 + ms(300)), real);
        assert!(!overlay.stop_identify(IdentifyEndReason::Stopped, &real, t0 + ms(300)));
    }

    #[test]
    fn number_change_ends_the_blink_without_moving_it() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay.start_identify(slot(7), &OFF, t0).unwrap();
        assert!(!overlay.number_changed(8, &OFF, t0 + ms(50)), "다른 번호");
        assert!(overlay.active());
        assert!(overlay.number_changed(7, &OFF, t0 + ms(60)));
        assert!(!overlay.active());
        assert_eq!(
            overlay.frame(&OFF, t0 + ms(60)),
            OFF,
            "어느 칸에도 얹지 않는다"
        );
        let (status, _) = overlay.status(Clock::new(), t0 + ms(60));
        assert_eq!(
            status.last.unwrap().reason,
            IdentifyEndReason::NumberChanged
        );
    }

    #[test]
    fn sweep_goes_in_number_order_and_skips_live_slots() {
        let t0 = Instant::now();
        let mut real = OFF;
        real[1] = tally::PROGRAM; // 2번은 송출 중
        let mut overlay = Overlay::default();
        overlay
            .start_sweep(vec![slot(4), slot(2), slot(1), slot(4)], &real, t0)
            .unwrap();
        let (status, _) = overlay.status(Clock::new(), t0);
        let sweep = status.sweep.unwrap();
        assert_eq!(
            sweep.items.iter().map(|i| i.tally_no).collect::<Vec<_>>(),
            vec![1, 2, 4],
            "번호 순서, 중복 없음"
        );
        assert!(sweep.running);
        assert_eq!(status.active.unwrap().tally_no, 1);

        // 1번이 끝나면 2번(송출 중)은 건너뛰고 4번으로 간다.
        let t1 = t0 + blink_period() * IDENTIFY_BLINKS;
        assert!(overlay.settle(&real, false, t1));
        let (status, _) = overlay.status(Clock::new(), t1);
        assert_eq!(status.active.unwrap().tally_no, 4);
        let sweep = status.sweep.unwrap();
        assert_eq!(sweep.done, 2);
        assert_eq!(sweep.items[0].reason, Some(IdentifyEndReason::Completed));
        assert_eq!(sweep.items[1].state, IdentifySweepState::Done);
        assert_eq!(sweep.items[1].reason, Some(IdentifyEndReason::OnProgram));
        assert_eq!(sweep.items[2].state, IdentifySweepState::Running);
        let sent = overlay.frame(&real, t1 + ms(100));
        assert_eq!(&sent[..4], &[0, tally::PROGRAM, 0, tally::PREVIEW]);

        // 4번이 도중에 프리뷰가 되면 그 차례만 끝나고, 남은 것이 없으니 전체가 끝난다.
        real[3] = tally::PREVIEW;
        assert!(overlay.settle(&real, false, t1 + ms(200)));
        let (status, _) = overlay.status(Clock::new(), t1 + ms(200));
        assert_eq!(status.active, None);
        let sweep = status.sweep.unwrap();
        assert!(!sweep.running);
        assert_eq!(sweep.done, 3);
        assert_eq!(sweep.items[2].reason, Some(IdentifyEndReason::OnPreview));
        assert_eq!(overlay.frame(&real, t1 + ms(200)), real);
    }

    #[test]
    fn sweep_can_be_stopped_and_empty_sweep_is_refused() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        assert_eq!(
            overlay.start_sweep(Vec::new(), &OFF, t0),
            Err(IdentifyRefusal::NoTallies)
        );
        overlay
            .start_sweep(vec![slot(1), slot(2), slot(3)], &OFF, t0)
            .unwrap();
        assert!(overlay.stop_identify(IdentifyEndReason::Stopped, &OFF, t0 + ms(100)));
        let (status, _) = overlay.status(Clock::new(), t0 + ms(100));
        assert_eq!(status.active, None);
        let sweep = status.sweep.unwrap();
        assert!(!sweep.running);
        assert_eq!(sweep.items[0].reason, Some(IdentifyEndReason::Stopped));
        assert_eq!(sweep.items[1].state, IdentifySweepState::Waiting);
        // 시간이 지나도 남은 번호를 이어서 깜빡이지 않는다.
        assert!(!overlay.settle(&OFF, false, t0 + ms(10_000)));
        assert_eq!(overlay.frame(&OFF, t0 + ms(10_000)), OFF);

        // 모든 번호가 실제로 켜져 있으면 아무것도 깜빡이지 않고 바로 끝난다.
        let real: Frame = [tally::PREVIEW; TALLY_SLOTS];
        overlay
            .start_sweep(vec![slot(1), slot(2)], &real, t0)
            .unwrap();
        assert!(!overlay.active());
        let (status, _) = overlay.status(Clock::new(), t0);
        assert!(!status.sweep.unwrap().running);
    }

    #[test]
    fn diag_cycles_green_red_off_on_one_slot_and_counts_published_colors() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay
            .start_diag(slot(6), ms(1000), 5, &OFF, false, t0)
            .unwrap();
        let expected = [
            tally::PREVIEW,
            tally::PROGRAM,
            0,
            tally::PREVIEW,
            tally::PROGRAM,
        ];
        let mut now = t0;
        for (index, flags) in expected.iter().enumerate() {
            let sent = overlay.frame(&OFF, now);
            assert_eq!(sent[5], *flags, "{}번째 색", index + 1);
            assert!(
                sent.iter().enumerate().all(|(i, f)| i == 5 || *f == 0),
                "다른 칸은 꺼짐 그대로"
            );
            let (_, status) = overlay.status(Clock::new(), now);
            let running = status.running.unwrap();
            assert_eq!(running.step, index as u32 + 1);
            assert_eq!(running.remaining, 4 - index as u32);
            assert_eq!(overlay.next_deadline(now), Some(now + ms(1000)));
            // 간격이 지나기 전에는 넘어가지 않는다.
            assert!(!overlay.settle(&OFF, false, now + ms(999)));
            // 타이머가 늦어도 한 번에 한 단계만 넘어간다(건너뛰지 않는다).
            now += ms(1000 + index as u64 * 700);
            assert!(overlay.settle(&OFF, false, now));
        }
        assert!(!overlay.active(), "다섯 번을 다 게시한 뒤 스스로 끝난다");
        assert_eq!(overlay.frame(&OFF, now), OFF);
        let (_, status) = overlay.status(Clock::new(), now);
        let last = status.last.unwrap();
        assert_eq!(last.reason, DiagEndReason::Completed);
        assert_eq!((last.sent, last.count, last.interval_ms), (5, 5, 1000));
    }

    #[test]
    fn diag_starts_only_without_a_source_and_with_a_dark_frame() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        assert_eq!(
            overlay.start_diag(slot(1), ms(1000), 3, &OFF, true, t0),
            Err(DiagRefusal::SourceConnected)
        );
        let mut real = OFF;
        real[9] = tally::PREVIEW;
        assert_eq!(
            overlay.start_diag(slot(1), ms(1000), 3, &real, false, t0),
            Err(DiagRefusal::TallyActive)
        );
        overlay.start_identify(slot(2), &OFF, t0).unwrap();
        assert_eq!(
            overlay.start_diag(slot(1), ms(1000), 3, &OFF, false, t0),
            Err(DiagRefusal::IdentifyRunning)
        );
        overlay.stop_identify(IdentifyEndReason::Stopped, &OFF, t0);
        overlay
            .start_diag(slot(1), ms(1000), 3, &OFF, false, t0)
            .unwrap();
        assert_eq!(
            overlay.start_diag(slot(2), ms(1000), 3, &OFF, false, t0),
            Err(DiagRefusal::AlreadyRunning)
        );
        assert_eq!(
            overlay.start_identify(slot(3), &OFF, t0),
            Err(IdentifyRefusal::DiagRunning)
        );
        assert_eq!(
            overlay.start_sweep(vec![slot(3)], &OFF, t0),
            Err(IdentifyRefusal::DiagRunning)
        );
    }

    #[test]
    fn diag_ends_before_the_frame_is_built_when_a_source_or_real_tally_appears() {
        // 빨강 단계에서 출처가 정해진다.
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay
            .start_diag(slot(1), ms(1000), 300, &OFF, false, t0)
            .unwrap();
        assert!(overlay.settle(&OFF, false, t0 + ms(1000)));
        assert_eq!(overlay.frame(&OFF, t0 + ms(1000))[0], tally::PROGRAM);
        assert!(overlay.settle(&OFF, true, t0 + ms(1100)));
        assert_eq!(
            overlay.frame(&OFF, t0 + ms(1100)),
            OFF,
            "진단 색이 남지 않는다"
        );
        let (_, status) = overlay.status(Clock::new(), t0 + ms(1100));
        let last = status.last.unwrap();
        assert_eq!(last.reason, DiagEndReason::SourceConnected);
        assert_eq!(last.sent, 2);

        // 실제 탈리 신호가 켜진다. settle을 거치지 않은 프레임 계산조차 진단 색을 얹지 않는다.
        let mut overlay = Overlay::default();
        overlay
            .start_diag(slot(1), ms(1000), 300, &OFF, false, t0)
            .unwrap();
        assert!(overlay.settle(&OFF, false, t0 + ms(1000)));
        let mut real = OFF;
        real[7] = tally::PREVIEW;
        assert_eq!(overlay.frame(&real, t0 + ms(1100)), real);
        assert!(overlay.settle(&real, false, t0 + ms(1100)));
        let (_, status) = overlay.status(Clock::new(), t0 + ms(1100));
        assert_eq!(status.last.unwrap().reason, DiagEndReason::RealTally);
        assert_eq!(status.running, None);
    }

    /// 진단 색은 실제 프레임이 모두 꺼져 있을 때만 얹는다(실제 값 0~255 × 색 × 번호).
    #[test]
    fn diag_colors_never_cover_a_live_frame() {
        for value in 1..=255u8 {
            for position in [0usize, 17, 39] {
                let mut real = OFF;
                real[position] = value;
                for tally_no in [1u8, 18, 40] {
                    for color in [DiagColor::Green, DiagColor::Red, DiagColor::Off] {
                        assert_eq!(diag_frame(&real, slot(tally_no), color), real);
                    }
                }
            }
        }
        assert_eq!(diag_frame(&OFF, slot(2), DiagColor::Red)[1], tally::PROGRAM);
        assert_eq!(
            diag_frame(&OFF, slot(2), DiagColor::Green)[1],
            tally::PREVIEW
        );
        assert_eq!(diag_frame(&OFF, slot(2), DiagColor::Off), OFF);
    }

    #[test]
    fn close_reports_a_restore_that_may_still_be_on_its_way() {
        // R1-08: 닫기 직전에 타이머나 다른 게시가 먼저 시험을 끝냈어도, 되돌린 프레임이 나갈 틈이 필요하다.
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay
            .start_diag(slot(1), ms(200), 2, &OFF, false, t0)
            .unwrap();
        assert!(overlay.settle(&OFF, false, t0 + ms(200)), "빨강");
        assert!(overlay.settle(&OFF, false, t0 + ms(400)), "다 게시해 끝남");
        assert!(!overlay.active());
        assert!(overlay.close(&OFF, t0 + ms(401)), "방금 끝났다");
        assert!(
            !overlay.close(&OFF, t0 + ms(402)),
            "두 번째 닫기는 할 일이 없다"
        );

        // 끝난 지 오래면 기다릴 것이 없다.
        let mut overlay = Overlay::default();
        overlay.start_identify(slot(1), &OFF, t0).unwrap();
        overlay.stop_identify(IdentifyEndReason::Stopped, &OFF, t0 + ms(100));
        assert!(!overlay.close(&OFF, t0 + ms(100) + RESTORE_WINDOW));
        // 시험을 한 번도 하지 않았으면 거짓이다.
        assert!(!Overlay::default().close(&OFF, t0));
    }

    #[test]
    fn close_ends_everything_and_refuses_new_tests() {
        let t0 = Instant::now();
        let mut overlay = Overlay::default();
        overlay
            .start_diag(slot(1), ms(1000), 300, &OFF, false, t0)
            .unwrap();
        assert!(overlay.close(&OFF, t0 + ms(10)));
        assert_eq!(overlay.frame(&OFF, t0 + ms(10)), OFF);
        let (_, status) = overlay.status(Clock::new(), t0 + ms(10));
        assert_eq!(status.last.unwrap().reason, DiagEndReason::Shutdown);
        assert!(overlay.start_identify(slot(1), &OFF, t0 + ms(20)).is_err());
        assert!(overlay
            .start_sweep(vec![slot(1)], &OFF, t0 + ms(20))
            .is_err());
        assert!(overlay
            .start_diag(slot(1), ms(1000), 3, &OFF, false, t0 + ms(20))
            .is_err());
        assert!(!overlay.active());

        let mut overlay = Overlay::default();
        overlay
            .start_sweep(vec![slot(1), slot(2)], &OFF, t0)
            .unwrap();
        assert!(overlay.close(&OFF, t0 + ms(10)));
        let (status, _) = overlay.status(Clock::new(), t0 + ms(10));
        assert_eq!(status.last.unwrap().reason, IdentifyEndReason::Shutdown);
        assert!(!status.sweep.unwrap().running);
    }
}
