//! 복구 모드: 탈리가 켠 설정 AP(`Tally Light setup`, 192.168.4.1)로 한 대씩 설정을 보낸다.
//!
//! 탈리는 저장된 와이파이에 붙지 못하면 비밀번호 없는 AP를 켠다(명세 §4.1). 장소를 옮겨 옛 공유기가
//! 안 잡힐 때 USB 없이 설정을 바꿀 수 있는 길이다. 단, **모든 탈리가 같은 AP 이름과 같은 주소**를
//! 쓰므로 한 번에 한 대만 켜 놓고 작업해야 한다.
//!
//! PC의 와이파이를 바꾸는 일은 이 크레이트가 하지 않는다(OS 권한이 필요하고, 잘못 바꾸면 중계가
//! 끊긴다). [`recovery_guide`]가 사용자에게 보여 줄 단계를 자료로 준다.
//!
//! 설정 AP로 접속했을 때는 탈리가 비밀번호를 내보내지 않으므로, 이 경로의 백업에는 원래 비밀번호가
//! 없다.

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tokio::sync::Mutex as AsyncMutex;

use crate::mover::{run_owned, MoveStatus, Mover, SessionError, TallyMoveState};
use crate::plan::{MovePlan, MoveTarget, PlanKind, Readiness};
use crate::profile::SiteProfile;

/// 탈리 설정 AP의 이름. 모든 탈리가 같다. 비밀번호는 없다.
pub const SETUP_AP_SSID: &str = "Tally Light setup";
/// 설정 AP에서 탈리의 주소. 모든 탈리가 같다.
pub const SETUP_AP_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);

/// 단계를 누가 하는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StepActor {
    /// 사용자가 손으로 한다.
    User,
    /// 프로그램이 한다(사용자가 버튼을 누른다).
    App,
}

/// 복구 절차의 단계 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStepId {
    /// 탈리 한 대만 켠다.
    PowerOnOneTally,
    /// LED가 흰색(AP 켜짐)인지 본다.
    CheckWhiteLed,
    /// PC 와이파이를 설정 AP로 바꾼다.
    JoinSetupAp,
    /// 현재 설정을 읽어 어느 탈리인지 확인한다.
    ReadAndPreview,
    /// 새 설정을 보낸다.
    Send,
    /// 탈리가 재시작해 새 와이파이에 붙기를 기다린다.
    WaitForRestart,
    /// 다음 탈리로 넘어간다.
    NextTally,
    /// PC 와이파이를 원래대로 돌린다.
    ReturnToNetwork,
}

/// 사용자에게 보여 줄 복구 단계 하나.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecoveryStep {
    /// 단계 종류.
    pub id: RecoveryStepId,
    /// 누가 하는지.
    pub actor: StepActor,
    /// 제목.
    pub title: String,
    /// 설명.
    pub detail: String,
}

/// 복구 절차 안내. 화면에 순서대로 보여 준다.
pub fn recovery_guide(profile_name: &str) -> Vec<RecoveryStep> {
    let step = |id, actor, title: &str, detail: String| RecoveryStep {
        id,
        actor,
        title: title.to_string(),
        detail,
    };
    vec![
        step(
            RecoveryStepId::PowerOnOneTally,
            StepActor::User,
            "탈리를 한 대만 켭니다",
            "나머지 탈리는 전원을 끕니다. 모든 탈리가 같은 이름의 설정용 와이파이와 같은 주소를 쓰기 때문에, 두 대 이상 켜져 있으면 어느 탈리를 바꾸는지 구분할 수 없습니다.".to_string(),
        ),
        step(
            RecoveryStepId::CheckWhiteLed,
            StepActor::User,
            "탈리 LED가 흰색인지 확인합니다",
            "흰색은 저장된 와이파이에 붙지 못해 설정용 와이파이를 켰다는 뜻입니다. 켠 뒤 10초쯤 걸립니다. 파란색이면 아직 접속을 시도하는 중이고, 분홍색이나 어두운 주황(연결됨·정상)이면 와이파이에 이미 붙은 것이므로 복구 모드가 아니라 일반 이동을 쓰면 됩니다.".to_string(),
        ),
        step(
            RecoveryStepId::JoinSetupAp,
            StepActor::User,
            "이 PC의 와이파이를 설정용 와이파이로 바꿉니다",
            format!(
                "와이파이 목록에서 \"{SETUP_AP_SSID}\"(비밀번호 없음)를 직접 고릅니다. 프로그램이 대신 바꾸지 않습니다. 와이파이가 하나뿐인 PC는 이 동안 중계가 끊기므로 방송 중에는 하지 않습니다. 유선 랜이 함께 연결돼 있으면 중계는 유지됩니다."
            ),
        ),
        step(
            RecoveryStepId::ReadAndPreview,
            StepActor::App,
            "탈리의 현재 설정을 읽습니다",
            format!(
                "{SETUP_AP_ADDRESS} 에서 설정을 읽어 탈리 번호와 이름을 보여 줍니다. 지금 켜 둔 탈리가 맞는지, \"{profile_name}\"에서 받을 새 주소가 맞는지 확인합니다."
            ),
        ),
        step(
            RecoveryStepId::Send,
            StepActor::App,
            "새 설정을 보냅니다",
            "보내는 동안 탈리 전원을 끄지 않습니다. 보내기 전에 원래 설정을 백업해 둡니다(이 경로에서는 원래 와이파이 비밀번호를 읽을 수 없어 백업에 들어가지 않습니다).".to_string(),
        ),
        step(
            RecoveryStepId::WaitForRestart,
            StepActor::User,
            "탈리가 다시 켜질 때까지 기다립니다",
            "탈리가 재시작하면서 설정용 와이파이가 사라집니다. 15~25초 뒤 상태 칸 LED가 분홍색(와이파이 연결됨, 중계 PC를 찾는 중)이나 어두운 주황(연결됨·정상)이 되면 성공입니다. 다시 흰색이 되면 와이파이 이름이나 비밀번호가 틀린 것이니 4번부터 다시 합니다. 흰색도 아니고 연결도 안 되면 주소 설정이 틀린 것입니다. 공유기를 잠시 끄면 탈리가 설정용 와이파이를 다시 켭니다.".to_string(),
        ),
        step(
            RecoveryStepId::NextTally,
            StepActor::User,
            "다음 탈리로 넘어갑니다",
            format!(
                "방금 끝낸 탈리는 그대로 두고 다음 탈리 한 대를 켭니다. PC가 다른 와이파이로 넘어갔을 수 있으니 \"{SETUP_AP_SSID}\"에 다시 붙었는지 확인하고 4번부터 반복합니다."
            ),
        ),
        step(
            RecoveryStepId::ReturnToNetwork,
            StepActor::User,
            "PC의 와이파이를 원래대로 돌립니다",
            "모든 탈리를 끝냈으면 PC를 원래 쓰던 네트워크에 다시 연결합니다. 탈리가 새 장소에 도착했는지는 TallyBridge의 탈리 목록에서 확인합니다.".to_string(),
        ),
    ]
}

/// 복구 모드에서 설정을 끝낸 탈리.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecoveredTally {
    /// 탈리 번호.
    pub tally_no: Option<u16>,
    /// 탈리 이름.
    pub tally_name: Option<String>,
    /// 배정한 새 고정 IP(DHCP면 `None`).
    pub new_ip: Option<Ipv4Addr>,
}

/// 복구 API를 잘못 썼을 때의 오류.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecoveryError {
    /// 복구용으로 만든 계획이 아니다.
    #[error("복구 모드에서 만든 계획이 아닙니다.")]
    NotRecoveryPlan,
    /// 그 주소는 이번 복구에서 이미 다른 탈리에 줬다.
    #[error("새 주소 {ip} 은(는) 이번 복구에서 이미 다른 탈리에 배정했습니다. 같은 탈리를 다시 읽은 것은 아닌지 확인하세요.")]
    AddressAlreadyAssigned {
        /// 겹친 주소.
        ip: Ipv4Addr,
    },
    /// 전송 단계 오류.
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// 잡아 둔 주소 하나. `id`로 정확히 그 예약만 뺀다.
#[derive(Debug, Clone)]
struct Reservation {
    id: u64,
    tally: RecoveredTally,
}

/// 복구의 변하는 상태. 표준 뮤텍스로 감싸고 `await`를 넘겨 쥐지 않는다.
#[derive(Debug, Default)]
struct RecoveryState {
    done: Vec<RecoveredTally>,
    uncertain: Vec<Reservation>,
    next_id: u64,
}

impl RecoveryState {
    /// 다시 배정하면 안 되는 주소: 수락된 탈리와 결과를 모르는 탈리의 새 주소.
    fn reserved(&self) -> Vec<Ipv4Addr> {
        self.done
            .iter()
            .chain(self.uncertain.iter().map(|reservation| &reservation.tally))
            .filter_map(|tally| tally.new_ip)
            .collect()
    }
}

#[derive(Debug)]
struct RecoveryCore {
    mover: Mover,
    profile: SiteProfile,
    state: Mutex<RecoveryState>,
    /// 한 번에 한 대만 보낸다. 보내는 작업이 처음부터 끝까지 쥔다.
    step: AsyncMutex<()>,
}

/// 복구 작업 한 번(탈리 여러 대를 한 대씩 처리).
///
/// 이번 복구에서 배정한 주소를 기억해, 같은 주소를 두 번 주지 않는다(같은 탈리를 실수로 두 번
/// 읽었거나 번호가 같은 탈리가 두 대인 경우).
///
/// 요청이 탈리로 나갔지만 결과를 모르는 경우(응답 시간 초과 등)에도 그 주소는 잡아 둔다. 탈리가
/// 실제로는 저장했을 수 있기 때문이다. 그 탈리에 적용되지 않았음을 확인한 뒤
/// [`RecoverySession::forget`]으로 직접 풀어야 다시 배정된다.
///
/// [`RecoverySession::send`]는 이 세션이 소유한 작업에서 끝까지 실행된다. 기다리던 future를 버려도
/// 전송과 결과 정리(수락·결과 불명·해제)는 마저 진행된다. 복제한 손잡이는 같은 복구를 가리킨다.
#[derive(Debug, Clone)]
pub struct RecoverySession {
    core: Arc<RecoveryCore>,
}

impl RecoverySession {
    /// 목표 프로필로 복구를 시작한다. 아직 아무것도 보내지 않는다.
    pub fn new(mover: Mover, profile: SiteProfile) -> RecoverySession {
        RecoverySession {
            core: Arc::new(RecoveryCore {
                mover,
                profile,
                state: Mutex::new(RecoveryState::default()),
                step: AsyncMutex::new(()),
            }),
        }
    }

    /// 사용자에게 보여 줄 단계.
    pub fn guide(&self) -> Vec<RecoveryStep> {
        recovery_guide(&self.core.profile.name)
    }

    /// 이번 복구에서 전송이 수락된 탈리들.
    pub fn done(&self) -> Vec<RecoveredTally> {
        self.core.lock().done.clone()
    }

    /// 요청은 나갔지만 결과를 모르는 탈리들(지금 보내는 중인 탈리 포함). 설정이 바뀌었을 수 있어
    /// 그 주소는 계속 잡혀 있다.
    pub fn uncertain(&self) -> Vec<RecoveredTally> {
        self.core
            .lock()
            .uncertain
            .iter()
            .map(|reservation| reservation.tally.clone())
            .collect()
    }

    /// 지금 설정 AP에 붙어 있는 탈리 한 대를 읽어 미리보기를 만든다. 아무것도 바꾸지 않는다.
    ///
    /// PC가 `Tally Light setup`에 붙어 있어야 한다. `expected_tally_no`를 주면 읽은 번호와 다를 때
    /// 전송하지 않는다.
    pub async fn read_current(&self, expected_tally_no: Option<u16>) -> MovePlan {
        let reserved = self.core.lock().reserved();
        self.core
            .mover
            .prepare_recovery(
                &self.core.profile,
                MoveTarget {
                    address: SETUP_AP_ADDRESS,
                    expected_tally_no,
                },
                &reserved,
            )
            .await
    }

    /// [`RecoverySession::read_current`]가 만든 계획을 보낸다(한 대).
    pub async fn send(&self, plan: MovePlan) -> Result<TallyMoveState, RecoveryError> {
        let core = Arc::clone(&self.core);
        match run_owned(async move { core.step_send(plan).await }).await {
            Ok(result) => result,
            // 작업이 비정상 종료했다. 잡아 둔 예약은 풀리지 않고 남는다.
            Err(()) => Err(RecoveryError::Session(SessionError::StepAborted)),
        }
    }

    /// 이 번호의 탈리를 수락·결과 불명 목록에서 빼고 그 주소를 다시 쓸 수 있게 한다.
    ///
    /// 그 탈리에 새 설정이 **적용되지 않았음을 확인한 뒤에만** 부른다(탈리가 여전히 설정 AP를 켜고
    /// 있고 옛 설정을 보여 주는 경우). 적용됐는데 풀면 같은 주소를 다른 탈리에 줄 수 있다.
    pub fn forget(&self, tally_no: u16) {
        let mut state = self.core.lock();
        state.done.retain(|tally| tally.tally_no != Some(tally_no));
        state
            .uncertain
            .retain(|reservation| reservation.tally.tally_no != Some(tally_no));
    }
}

impl RecoveryCore {
    fn lock(&self) -> MutexGuard<'_, RecoveryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn step_send(&self, plan: MovePlan) -> Result<TallyMoveState, RecoveryError> {
        let _step = self.step.lock().await;
        let [entry] = plan.entries() else {
            return Err(RecoveryError::NotRecoveryPlan);
        };
        if plan.kind() != PlanKind::Recovery || entry.address() != SETUP_AP_ADDRESS {
            return Err(RecoveryError::NotRecoveryPlan);
        }
        let tally = RecoveredTally {
            tally_no: entry.current().map(|current| current.tally_no),
            tally_name: entry.current().map(|current| current.tally_name.clone()),
            new_ip: entry.new_ip(),
        };
        // 보내기 **전에** 주소를 결과 불명으로 잡아 둔다. 아무것도 나가지 않았음이 확인된 경우에만 푼다.
        let reservation = {
            let mut state = self.lock();
            // 미리보기를 두 개 만들어 두고 차례로 보내는 경우를 막는다.
            if entry.readiness() == Readiness::Ready {
                if let Some(ip) = entry.new_ip().filter(|ip| state.reserved().contains(ip)) {
                    return Err(RecoveryError::AddressAlreadyAssigned { ip });
                }
            }
            state.next_id += 1;
            let id = state.next_id;
            state.uncertain.push(Reservation {
                id,
                tally: tally.clone(),
            });
            id
        };

        let session = self.mover.start(plan);
        let result = session.send_trial(0).await;

        let mut state = self.lock();
        match &result {
            // 전송 작업이 비정상 종료했다: 나갔는지 모른다. 예약을 그대로 둔다.
            Err(SessionError::StepAborted) => {}
            // 보내기 전에 거절됐다(검증 거부 등): 아무것도 나가지 않았다.
            Err(_) => state.uncertain.retain(|held| held.id != reservation),
            Ok(sent) => match &sent.status {
                MoveStatus::Accepted { .. } => {
                    state.uncertain.retain(|held| held.id != reservation);
                    state.done.push(tally);
                }
                // 요청이 나갔으면 탈리가 저장했을 수 있다. 예약을 그대로 둔다.
                // (그 사이 forget으로 지워졌다면 다시 넣는다. 이제는 나간 것을 안다.)
                MoveStatus::Failed {
                    request_sent: true, ..
                } => {
                    if !state.uncertain.iter().any(|held| held.id == reservation) {
                        state.uncertain.push(Reservation {
                            id: reservation,
                            tally,
                        });
                    }
                }
                _ => state.uncertain.retain(|held| held.id != reservation),
            },
        }
        drop(state);
        Ok(result?)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn guide_is_ordered_and_never_automates_wifi_switching() {
        let guide = recovery_guide("렉케이스");
        let ids: Vec<RecoveryStepId> = guide.iter().map(|step| step.id).collect();
        assert_eq!(
            ids,
            vec![
                RecoveryStepId::PowerOnOneTally,
                RecoveryStepId::CheckWhiteLed,
                RecoveryStepId::JoinSetupAp,
                RecoveryStepId::ReadAndPreview,
                RecoveryStepId::Send,
                RecoveryStepId::WaitForRestart,
                RecoveryStepId::NextTally,
                RecoveryStepId::ReturnToNetwork,
            ]
        );
        // PC 와이파이를 바꾸는 단계는 모두 사용자 몫이다.
        for step in &guide {
            let app = step.actor == StepActor::App;
            assert_eq!(
                app,
                matches!(
                    step.id,
                    RecoveryStepId::ReadAndPreview | RecoveryStepId::Send
                ),
                "{:?}",
                step.id
            );
        }
        let join = &guide[2];
        assert!(join.detail.contains(SETUP_AP_SSID));
        assert!(guide[3].detail.contains("192.168.4.1"));
        assert!(guide[3].detail.contains("렉케이스"));
        let json = serde_json::to_value(&guide).unwrap();
        assert_eq!(json[2]["id"], "join_setup_ap");
        assert_eq!(json[2]["actor"], "user");
    }
}
