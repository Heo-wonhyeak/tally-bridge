// 도움말 내용. 단계마다 무엇을 하는지·왜·어디를 누르는지와, 실제 화면으로 가는 곳(go)·강조할 요소(target)를 적는다.
// 문구의 버튼 이름은 실제 화면의 버튼 이름과 같아야 한다(없는 버튼을 안내하지 않는다).
import type { LinkSide } from "./link";
import type { MoveView, Screen } from "./state.svelte";

export interface HelpGo {
  screen: Screen;
  move?: MoveView;
  /** 'PC 두 대 연결' 화면에서 미리 고를 쪽. */
  linkSide?: LinkSide;
}

export interface HelpStep {
  title: string;
  /** 무엇을 하는지. */
  what: string;
  /** 왜 하는지. */
  why: string;
  /** 어디를 누르는지(여러 줄이면 목록으로 보인다). */
  where: string | string[];
  /** '이 화면으로 가기'로 열 화면. 없으면 읽기만 하는 단계다. */
  go?: HelpGo;
  /** 그 화면에서 강조할 요소(CSS 선택자). */
  target?: string;
  /** 강조할 요소가 조건에 따라 안 보일 때의 설명. */
  missing?: string;
}

export interface HelpTopic {
  id: string;
  title: string;
  summary: string;
  steps: HelpStep[];
}

/** 탈리 펌웨어 웹 설치 페이지(크롬·엣지). */
export const INSTALL_PAGE = "aronhetlam.github.io/ATEM_tally_light_with_ESP8266/install";

export const HELP_TOPICS: HelpTopic[] = [
  {
    id: "start",
    title: "처음 시작하기",
    summary: "맥 로컬 네트워크 허용, 맥미니 IP 고정, ATEM 연결, 탈리 접속 확인",
    steps: [
      {
        title: "맥: 로컬 네트워크 허용",
        what: "처음 실행할 때 \"TallyBridge가 로컬 네트워크의 기기를 찾으려고 합니다\" 창이 뜨면 '허용'을 누릅니다.",
        why: "허용하지 않으면 ATEM 자동 검색이 되지 않고 탈리 접속도 막힐 수 있습니다.",
        where: [
          "창을 놓쳤다면 맥의 시스템 설정 → 개인정보 보호 및 보안 → 로컬 네트워크에서 TallyBridge를 켭니다.",
          "같은 내용이 '네트워크' 화면 아래 '권한 안내'에 있습니다(윈도우는 방화벽 허용).",
        ],
        go: { screen: "network" },
        target: '[data-help="permissions"]',
      },
      {
        title: "맥미니 IP 주소 고정",
        what: "이 PC(맥미니)의 IP 주소가 바뀌지 않게 고정합니다.",
        why: "탈리에는 이 PC의 주소가 'ATEM switcher IP'로 저장됩니다. 주소가 바뀌면 탈리가 이 PC를 찾지 못해 불이 들어오지 않습니다.",
        where: [
          "'네트워크' 화면 맨 위 'ATEM switcher IP에 넣을 값' 칸의 '고정 IP 안내 보기'를 누르면 맥·윈도우 순서가 나옵니다.",
          "교회 내부망처럼 관리자가 있는 네트워크에서는 직접 바꾸지 말고 관리자에게 'DHCP 예약'을 요청합니다.",
        ],
        go: { screen: "network" },
        target: '[data-help="relay"]',
      },
      {
        title: "ATEM 연결",
        what: "메인 화면에서 ATEM에 연결합니다. 같은 네트워크의 ATEM이 하나면 저절로 연결하고, 여러 대면 고르라고 묻습니다.",
        why: "TallyBridge가 ATEM에서 송출·프리뷰 정보를 받아 탈리에 나눠 줍니다.",
        where: [
          "찾지 못하면 'IP 주소로 직접 연결' 칸에 ATEM 주소를 넣고 '연결'을 누릅니다. ATEM 주소는 ATEM Setup에서 확인합니다(출고값은 보통 192.168.10.240).",
          "연결되면 초록 '연결됨'과 제품명이 보입니다.",
        ],
        go: { screen: "main" },
        target: '[data-help="atem"]',
      },
      {
        title: "탈리 접속 확인",
        what: "'탈리 목록'에서 탈리가 '접속'으로 보이는지 봅니다.",
        why: "탈리 설정의 ATEM switcher IP가 이 PC 주소일 때만 이 PC에 접속합니다.",
        where: "목록에 없는 탈리가 있으면 도움말 '탈리 처음 연결하기'를 따라 합니다.",
        go: { screen: "tallies" },
        target: '[data-help="tally-table"]',
      },
      {
        title: "있어야 하는 탈리 정하기",
        what: "쓰는 탈리 번호를 눌러 고릅니다.",
        why: "고른 번호의 탈리가 접속하지 않으면 큰 빨강 경고(예: 'CAM 3 미접속')로 알려 줍니다.",
        where: "'탈리 목록' 아래 '있어야 하는 탈리'의 번호 버튼을 누릅니다. ATEM에 연결돼 있어야 고를 수 있습니다.",
        go: { screen: "tallies" },
        target: '[data-help="expected"]',
      },
    ],
  },
  {
    id: "first-connect",
    title: "탈리 처음 연결하기",
    summary: "탈리 상태 판단 → 펌웨어 설치 / 복구 모드 / 탈리 찾기 → 이 PC로 연결",
    steps: [
      {
        title: "먼저 탈리 상태를 봅니다",
        what: "탈리를 켜고 상태 칸(LED 막대의 마지막 LED) 색으로 어느 경우인지 고릅니다.",
        why: "경우마다 할 일이 다릅니다.",
        where: [
          "불이 하나도 안 들어오고 'Tally Light setup' 와이파이도 안 보임 → 펌웨어 없음(다음 단계)",
          "상태 칸이 흰색 → 와이파이에 못 붙음, 복구 모드(3단계)",
          "상태 칸이 분홍인데 이 PC의 탈리 목록에 없음 → 예전 중계기 주소를 보는 중(4단계)",
          "상태 칸이 어두운 주황(연결됨·정상)이고 탈리 목록에 '접속' → 이미 연결됨(할 일 없음)",
        ],
      },
      {
        title: "펌웨어가 없을 때: USB로 설치(앱 밖)",
        what: `크롬이나 엣지에서 탈리 펌웨어 웹 설치 페이지(${INSTALL_PAGE})를 열고, 데이터 USB 케이블로 탈리를 연결해 'Tally light'를 고른 뒤 'Install'을 누릅니다.`,
        why: "펌웨어가 없으면 와이파이도 설정 페이지도 없어 이 앱이 할 수 있는 일이 없습니다. 이 단계는 TallyBridge 밖에서 합니다.",
        where: [
          "설치가 끝나면 와이파이 이름·비밀번호를 넣습니다(2.4GHz만 됩니다). 충전 전용 케이블로는 설치되지 않습니다.",
          "탈리 설정 페이지의 'ATEM switcher IP'에는 '네트워크' 화면 맨 위의 값(이 PC 주소)을 넣고 저장합니다.",
        ],
        go: { screen: "network" },
        target: '[data-help="relay"]',
      },
      {
        title: "상태 칸이 흰색일 때: 복구 모드",
        what: "탈리가 저장된 와이파이에 붙지 못해 설정용 와이파이 'Tally Light setup'을 켠 상태입니다.",
        why: "이 와이파이로 붙어 올바른 와이파이·주소를 보내면 USB 없이 고칠 수 있습니다.",
        where: "'탈리 장소 이동' 화면의 '복구 모드'에서 적용할 장소를 고르고 '복구 모드 열기'를 누릅니다. 자세한 순서는 도움말 '탈리 복구 방법'에 있습니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="recovery"]',
      },
      {
        title: "분홍인데 목록에 없을 때: 탈리 찾기",
        what: "탈리가 와이파이에는 붙었지만 ATEM switcher IP에 예전 중계기(D1 중계기나 이전 프로그램 PC)의 주소가 들어 있어 이 PC로 오지 않습니다.",
        why: "탈리 목록은 이 PC에 접속한 탈리만 보여 줍니다. '탈리 찾기'는 같은 네트워크에서 탈리 설정 페이지를 직접 찾습니다(읽기만 합니다).",
        where: [
          "'탈리 찾기' 화면에서 찾을 연결을 고르고 '탈리 찾기'를 누릅니다.",
          "결과의 '지금 보는 ATEM switcher IP'에 '다른 주소'가 붙은 탈리가 그 탈리입니다.",
        ],
        go: { screen: "move", move: "finder" },
        target: '[data-help="scan-controls"]',
      },
      {
        title: "이 PC로 연결",
        what: "찾은 탈리를 고르고 '이 PC 주소'를 확인한 뒤 '고른 n대 현재 설정 읽기'를 누릅니다. 미리보기 → '1대 시험 연결' → 이 PC 접속 자동 확인 → '나머지 n대 연결' → 결과 순서입니다.",
        why: "ATEM switcher IP만 바꾸고 와이파이·탈리 주소·번호·이름은 그대로 둡니다. 먼저 1대로 확인해 잘못된 값이 여러 대에 퍼지지 않게 합니다.",
        where: [
          "이 PC 주소는 탈리와 같은 네트워크의 주소만 쓸 수 있습니다(다르면 미리보기에서 막습니다).",
          "잘못 바꿨으면 '탈리 장소 이동' → '백업 목록 보기'에서 원래 주소로 되돌립니다.",
        ],
        go: { screen: "move", move: "finder" },
        target: '[data-help="relink"]',
        missing: "'이 PC로 연결' 칸은 '탈리 찾기'를 한 번 한 뒤에 나타납니다.",
      },
    ],
  },
  {
    id: "recovery",
    title: "탈리 복구 방법",
    summary: "상태 칸이 흰색일 때 'Tally Light setup' 와이파이로 한 대씩 다시 설정",
    steps: [
      {
        title: "탈리를 한 대만 켭니다",
        what: "복구할 탈리 한 대만 켜고 나머지 탈리는 끕니다.",
        why: "모든 탈리가 같은 이름의 설정용 와이파이('Tally Light setup')와 같은 주소(192.168.4.1)를 씁니다. 두 대 이상 켜져 있으면 어느 탈리를 바꾸는지 구분할 수 없습니다.",
        where: "탈리 전원 스위치.",
      },
      {
        title: "상태 칸이 흰색인지 봅니다",
        what: "켠 뒤 10초쯤 기다려 상태 칸 LED가 흰색인지 봅니다.",
        why: "흰색이어야 설정용 와이파이가 켜진 것입니다.",
        where: [
          "파랑: 아직 와이파이에 붙는 중입니다. 조금 더 기다립니다.",
          "분홍·어두운 주황(연결됨·정상): 이미 와이파이에 붙었습니다. 복구 모드가 아니라 '탈리 찾기'나 장소 이동을 씁니다.",
        ],
      },
      {
        title: "복구 모드 열기",
        what: "'탈리 장소 이동' 화면의 '복구 모드'에서 적용할 장소를 고르고 '복구 모드 열기'를 누릅니다.",
        why: "장소 프로필(와이파이 이름·비밀번호·주소 규칙)대로 탈리에 보낼 설정을 만듭니다.",
        where: "장소 프로필이 없으면 먼저 같은 화면의 '장소 추가'로 만듭니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="recovery"]',
      },
      {
        title: "이 PC를 'Tally Light setup'에 연결",
        what: "맥의 와이파이 메뉴에서 'Tally Light setup'(비밀번호 없음)을 직접 고릅니다.",
        why: "탈리의 설정용 와이파이에 붙어야 192.168.4.1에 닿습니다. 프로그램이 대신 바꾸지 않습니다.",
        where: "와이파이가 하나뿐인 PC는 이동안 중계가 끊기므로 방송 중에는 하지 않습니다. 유선 랜이 함께 연결돼 있으면 중계는 유지됩니다.",
      },
      {
        title: "읽고 보내기",
        what: "복구 모드 화면에서 '탈리 설정 읽기'를 누르고, 읽은 번호·이름과 새 주소를 확인한 뒤 '…에 새 설정 보내기'를 누릅니다.",
        why: "보내기 전에 원래 설정을 백업하고, 검사에서 오류가 나오면 보내지 않습니다.",
        where: "번호 칸에 탈리 번호를 넣고 읽으면, 읽은 번호가 다를 때 보내지 않습니다.",
      },
      {
        title: "기다렸다가 다음 탈리",
        what: "15~25초 뒤 상태 칸이 분홍이나 어두운 주황(연결됨·정상)이 되면 성공입니다. 그 탈리는 그대로 두고 다음 탈리 한 대를 켜서 반복합니다.",
        why: "탈리가 재시작하며 설정용 와이파이를 끄고 새 와이파이에 붙습니다.",
        where: [
          "다시 흰색이 되면 와이파이 이름이나 비밀번호가 틀린 것입니다. 장소 프로필을 확인하고 다시 합니다.",
          "모두 끝나면 PC의 와이파이를 원래 네트워크로 돌리고 '탈리 목록'에서 접속을 확인합니다.",
        ],
      },
    ],
  },
  {
    id: "workaround",
    title: "우회 방법",
    summary: "맥미니 주소를 예전 중계기 주소와 같게 / 탈리 웹 설정 페이지에서 직접 바꾸기",
    steps: [
      {
        title: "방법 1: 맥미니 주소를 예전 중계기 주소와 같게",
        what: "탈리 설정은 그대로 두고, 맥미니의 고정 IP를 탈리들이 보고 있는 예전 중계기 주소로 정합니다.",
        why: "탈리를 한 대도 건드리지 않아 빠릅니다.",
        where: [
          "먼저 예전 중계기(D1 중계기나 이전 PC)를 반드시 끄거나 네트워크에서 뺍니다. 같은 주소가 둘이면 충돌해 둘 다 불안정해집니다.",
          "예전 주소는 '탈리 찾기' 결과의 '지금 보는 ATEM switcher IP'에서 확인합니다.",
          "'네트워크' 화면의 '고정 IP 안내 보기' 순서대로 그 주소를 맥미니에 넣습니다.",
        ],
        go: { screen: "network" },
        target: '[data-help="relay"]',
      },
      {
        title: "방법 2: 탈리 웹 설정 페이지에서 직접 바꾸기",
        what: "브라우저 주소창에 http://탈리주소/ 를 열고 'ATEM switcher IP' 칸에 이 PC 주소를 넣은 뒤 'Save Changes'를 누릅니다.",
        why: "한두 대만 바꿀 때 빠릅니다.",
        where: [
          "탈리 주소는 '탈리 찾기' 결과에서 확인합니다. 넣을 값은 '네트워크' 화면 맨 위의 값입니다.",
          "다른 칸(와이파이 이름·고정 IP)은 건드리지 않습니다.",
          "비밀번호 칸이 비어 보이면 그대로 저장하지 마세요(열린 네트워크로 저장돼 탈리가 와이파이에 못 붙습니다). 그 칸에 공유기 와이파이 비밀번호를 직접 넣은 뒤 저장합니다. 이런 탈리는 '탈리 찾기 → 이 PC로 연결'로도 바꿀 수 없습니다(비밀번호를 읽지 못해 미리보기에서 막힙니다).",
        ],
        go: { screen: "move", move: "finder" },
        target: '[data-help="scan-controls"]',
      },
    ],
  },
  {
    id: "move",
    title: "장소 이동·되돌리기",
    summary: "장소 프로필 → 주소 점검 → 1대 시험 → 나머지, 백업으로 되돌리기",
    steps: [
      {
        title: "장소 프로필 만들기",
        what: "'탈리 장소 이동' 화면의 '장소 추가'에서 장소 이름, 와이파이 이름·비밀번호, 주소 방식, 중계 PC(맥미니) 주소를 넣고 '저장'합니다.",
        why: "탈리에 보낼 와이파이·주소를 장소마다 한 번만 정해 두려는 것입니다. 비밀번호는 파일이 아니라 맥 키체인(윈도우는 자격 증명 관리자)에 저장합니다.",
        where: "장소 프로필 표의 '편집'·'내보내기'·'삭제'로 관리합니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="sites"]',
      },
      {
        title: "주소 점검(도착 장소의 PC에서)",
        what: "도착 장소에 있는 PC에서 '이 장소에서 주소 점검'을 누릅니다.",
        why: "탈리에 줄 주소를 다른 기기가 이미 쓰고 있는지 확인합니다. 결과는 프로필과 내보내기 파일에 함께 들어갑니다.",
        where: "점검한 프로필을 '내보내기'로 저장하고, 출발 PC에서 '파일에서 가져오기'로 받습니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="sites"]',
      },
      {
        title: "장소 이동 시작",
        what: "'장소 이동 시작' → 옮길 장소와 탈리 고르기 → '현재 설정 읽기' → 미리보기 → '1대 시험 이동' → 반대쪽 맥미니에서 도착 확인 → '나머지 n대 이동' → 결과.",
        why: "먼저 1대로 확인해야 잘못된 설정이 여러 대에 퍼지지 않습니다. 미리보기에 오류가 하나라도 있으면 전체를 막습니다.",
        where: "'수락'은 탈리가 설정을 받았다는 뜻이지 도착이 아닙니다. 반대쪽 맥미니의 탈리 목록에서 '접속'을 확인합니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="move-start"]',
      },
      {
        title: "되돌리기",
        what: "'백업 목록 보기' → '이 이동 되돌리기'를 누릅니다. 이동과 같은 순서로 1대 시험 → 확인 → 나머지입니다.",
        why: "보내기 전에 저장한 백업으로 원래 와이파이·주소를 돌립니다.",
        where: "탈리가 지금 있는 네트워크에 이 PC가 있어야 탈리에 닿습니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="revert"]',
      },
      {
        title: "한 번에 한 작업",
        what: "이동·되돌리기·복구·이 PC로 연결은 한 번에 하나만 열립니다.",
        why: "같은 탈리에 설정이 두 번 가는 것을 막습니다. 작업이 열려 있는 동안에는 장소 프로필도 바꿀 수 없습니다.",
        where: "작업 화면의 '작업 닫기'로 닫으면 다시 할 수 있습니다.",
      },
    ],
  },
  {
    id: "mapping",
    title: "번호 매핑·카메라 이름",
    summary: "카메라 이름 붙이기, 탈리 번호가 따라갈 ATEM 입력 정하기",
    steps: [
      {
        title: "카메라 이름",
        what: "'이름·번호 매핑' 화면에서 탈리 번호마다 이름(예: 중앙, 지미집)을 넣습니다.",
        why: "메인 카드와 경고에 'CAM 3' 대신 이름이 보여 알아보기 쉽습니다. 비우면 'CAM n'입니다.",
        where: "이름은 화면 표시에만 쓰이고 탈리나 ATEM에는 보내지 않습니다. ATEM 장비마다 따로 기억합니다.",
        go: { screen: "mapping" },
        target: '[data-help="mapping-table"]',
        missing: "ATEM에 연결해야 이 표가 나타납니다.",
      },
      {
        title: "탈리 번호 ← ATEM 입력",
        what: "'따라갈 ATEM 입력'에서 그 탈리가 어느 입력의 송출·프리뷰를 따라갈지 고릅니다.",
        why: "기본은 1:1(1번 탈리 = 입력 1)입니다. 카메라를 다른 입력에 꽂았을 때 탈리를 다시 설정하지 않고 맞출 수 있습니다.",
        where: "고르면 바로 적용됩니다. 기본값과 다르면 '기본값과 다름'이 붙습니다.",
        go: { screen: "mapping" },
        target: '[data-help="mapping-table"]',
        missing: "ATEM에 연결해야 이 표가 나타납니다.",
      },
      {
        title: "1:1로 되돌리기",
        what: "'번호를 1:1로 되돌리기'를 누르고 확인합니다.",
        why: "매핑이 헷갈릴 때 기본값으로 돌립니다.",
        where: "이미 1:1이면 버튼이 꺼져 있습니다.",
        go: { screen: "mapping" },
        target: '[data-help="mapping-reset"]',
        missing: "ATEM에 연결해야 이 버튼이 나타납니다.",
      },
    ],
  },
  {
    id: "colors",
    title: "LED 색과 화면 경고의 뜻",
    summary: "탈리 칸 빨강·초록, 상태 칸 파랑·흰색·분홍·어두운 주황, 화면의 빨강·노랑 띠",
    steps: [
      {
        title: "탈리 칸(뚜껑) 색",
        what: "탈리 뚜껑 전체의 색입니다.",
        why: "카메라맨이 지금 자기 화면이 나가는지 알 수 있습니다.",
        where: [
          "빨강 = 송출(프로그램) 중",
          "초록 = 프리뷰(다음에 나갈 화면)",
          "꺼짐 = 둘 다 아님, 또는 아직 연결 전",
          "메인 화면 카드도 같은 색과 글자(송출 중·프리뷰·대기)로 보입니다.",
        ],
        go: { screen: "main" },
        target: '[data-help="cards"]',
      },
      {
        title: "상태 칸(막대의 마지막 LED) 색",
        what: "탈리의 연결 상태를 보여 주는 LED 하나입니다.",
        why: "탈리에 불이 안 들어올 때 어디가 문제인지 바로 알 수 있습니다.",
        where: [
          "파랑 = 와이파이에 연결하는 중",
          "흰색 = 와이파이 연결 실패. 'Tally Light setup' 와이파이를 켜고 계속 시도 중 → 복구 모드",
          "분홍 = 와이파이는 연결됨, 이 PC(ATEM switcher IP)를 찾는 중 → 주소 확인·탈리 찾기",
          "어두운 주황 = 연결됨·정상(탈리 칸의 초록 = 프리뷰와 다릅니다)",
        ],
      },
      {
        title: "화면의 색과 경고 띠",
        what: "화면 맨 위 경고 띠와 상태 표시의 색입니다.",
        why: "급한 것부터 보여 줍니다. 상태는 항상 색과 글자를 함께 씁니다.",
        where: [
          "빨강 띠 = 지금 탈리 불이 틀리거나 꺼질 수 있음(바로 확인)",
          "노랑 띠 = 확인이 필요함",
          "경고가 여러 개면 가장 급한 1개만 보이고 '외 n건 보기'로 펼칩니다.",
          "탈리 목록의 '신호 약함'은 와이파이 세기가 −75 dBm보다 약할 때, '불안정'은 응답이 늦거나 최근에 끊겼을 때입니다.",
        ],
      },
    ],
  },
  {
    id: "trouble",
    title: "문제 해결",
    summary: "자주 나는 경고별 조치",
    steps: [
      {
        title: "'CAM n 미접속'",
        what: "있어야 하는 탈리가 이 PC에 접속하지 않았습니다.",
        why: "그 카메라의 탈리에 불이 들어오지 않습니다.",
        where: [
          "탈리 전원과 배터리를 확인합니다.",
          "상태 칸이 흰색이면 복구 모드, 분홍이면 '탈리 찾기'로 그 탈리의 ATEM switcher IP를 확인합니다.",
        ],
        go: { screen: "tallies" },
        target: '[data-help="tally-table"]',
      },
      {
        title: "'탈리가 접속할 수 없습니다'",
        what: "탈리를 받는 포트(UDP 9910)를 열지 못했습니다.",
        why: "이 상태에서는 어떤 탈리에도 불이 들어오지 않습니다.",
        where: "'네트워크' 화면의 '탈리 접속 상태'에 원인과 조치가 나옵니다. 보통 TallyBridge를 두 번 켰거나 다른 탈리 중계 프로그램이 켜져 있을 때입니다.",
        go: { screen: "network" },
        target: '[data-help="server-status"]',
      },
      {
        title: "'ATEM에 연결되지 않았습니다'",
        what: "ATEM과 연결이 끊겨 다시 연결하는 중입니다.",
        why: "연결될 때까지 모든 탈리가 꺼집니다.",
        where: "ATEM 전원과 랜선을 확인합니다. ATEM 주소가 바뀌었으면 메인 화면에서 다시 연결합니다.",
        go: { screen: "main" },
        target: '[data-help="atem"]',
      },
      {
        title: "'이 PC의 IP 주소가 바뀌었습니다'",
        what: "이 PC의 주소가 앱을 켠 뒤 바뀌었습니다.",
        why: "탈리에 예전 주소가 들어 있으면 접속하지 못합니다.",
        where: [
          "'네트워크' 화면의 '고정 IP 안내 보기'대로 주소를 고정합니다.",
          "이미 탈리들이 예전 주소를 보고 있으면 '탈리 찾기 → 이 PC로 연결'로 한 번에 바꿉니다.",
        ],
        go: { screen: "network" },
        target: '[data-help="relay"]',
      },
      {
        title: "'…을 다른 기기가 쓰고 있어요'",
        what: "이 장소의 탈리 주소를 탈리가 아닌 다른 기기가 쓰고 있습니다.",
        why: "그 주소의 탈리가 접속하지 못하거나 끊길 수 있습니다.",
        where: "그 기기의 주소를 바꾸거나, 장소 프로필의 탈리 주소를 옮긴 뒤 '이 장소에서 주소 점검'을 다시 합니다.",
        go: { screen: "move", move: "home" },
        target: '[data-help="sites"]',
      },
      {
        title: "'번호의 탈리가 2대 이상 접속해 있습니다'",
        what: "같은 번호의 탈리가 두 대 이상입니다.",
        why: "같은 카메라의 불을 함께 켭니다.",
        where: "의도한 것이 아니면 한 대의 탈리 설정 페이지(http://탈리주소/)에서 'Tally Light number'를 바꿉니다.",
        go: { screen: "tallies" },
        target: '[data-help="tally-table"]',
      },
      {
        title: "'예전에 저장한 번호 매핑을 적용했습니다'",
        what: "ATEM 주소가 바뀌어, 제품명이 같은 장비의 매핑을 가져왔습니다.",
        why: "다른 장소의 같은 모델 ATEM이면 번호가 맞지 않을 수 있습니다.",
        where: "같은 장비가 아니면 '이름·번호 매핑'에서 '번호를 1:1로 되돌리기'를 누르거나 다시 맞춥니다.",
        go: { screen: "mapping" },
        target: '[data-help="mapping-reset"]',
        missing: "ATEM에 연결해야 이 버튼이 나타납니다.",
      },
      {
        title: "'신호 약함'·'불안정'",
        what: "탈리의 와이파이 신호가 약하거나 응답이 고르지 않습니다.",
        why: "불이 늦게 바뀌거나 잠깐 꺼질 수 있습니다.",
        where: "탈리와 공유기 사이 거리·장애물을 줄이고, 공유기를 가운데 둡니다. '탈리 목록'의 상태 칸에 이유가 나옵니다.",
        go: { screen: "tallies" },
        target: '[data-help="tally-table"]',
      },
    ],
  },
  {
    id: "link",
    title: "PC 두 대 연결(Tailscale)",
    summary: "ATEM이 다른 건물에 있을 때: Tailscale, 어느 PC에 무엇을, 탈리는 받는 PC로, 방화벽, 직접 연결 확인, 20ch로 돌아가기",
    steps: [
      {
        title: "Tailscale 설치와 같은 계정 로그인",
        what: "두 PC(ATEM 쪽 PC, 탈리 쪽 PC) 모두에 Tailscale을 설치하고 같은 계정으로 로그인합니다.",
        why: "두 건물의 네트워크가 달라도 Tailscale이 두 PC를 100.x 주소로 잇습니다. 계정이 다르면 서로 보이지 않습니다.",
        where: [
          "tailscale.com/download 에서 맥·윈도우용을 받아 설치합니다.",
          "메뉴 막대(맥)·작업 표시줄(윈도우)의 Tailscale 아이콘 → 'Log in'을 누르고 두 PC 모두 같은 계정으로 로그인합니다.",
          "'PC 두 대 연결' 화면의 'Tailscale 설치·로그인' 칸에 이 PC의 Tailscale 주소(100.x)가 보이면 됩니다. 없으면 설치나 로그인이 안 된 것입니다.",
        ],
        go: { screen: "link", linkSide: "sender" },
        target: '[data-help="link-tailscale"]',
      },
      {
        title: "어느 PC에 무엇을 연결하나요",
        what: "ATEM 쪽 PC는 '보내는 쪽', 탈리 쪽 PC는 '받는 쪽'입니다. 화면에서 이 PC가 어느 쪽인지 고릅니다.",
        why: "방향이 바뀌면(탈리 쪽 PC가 보내는 쪽) 탈리에 불이 들어오지 않습니다. 앱이 방향이 반대인 것 같으면 경고합니다.",
        where: [
          "ATEM 쪽 PC(예: 청년부 맥미니): ATEM을 랜선으로 연결하고 TallyBridge 메인에서 ATEM에 연결합니다. 탈리는 붙이지 않습니다.",
          "탈리 쪽 PC(예: 비전홀 윈도우 PC): 탈리들이 와이파이로 붙습니다. '다른 TallyBridge에서 받기'에 ATEM 쪽 PC의 Tailscale 주소를 넣습니다.",
          "번호 매핑·카메라 이름은 ATEM 쪽 PC에서만 정합니다(받는 쪽은 바꿀 수 없음, 두 번 적용 금지).",
        ],
        go: { screen: "link" },
        target: '[data-help="link-side"]',
      },
      {
        title: "보내는 PC에서 '보내기 켜기'",
        what: "ATEM 쪽 PC의 'PC 두 대 연결' → 'ATEM 쪽 PC' 첫 칸에서 '보내기 켜기'를 누릅니다.",
        why: "보내기를 켠 PC만 다른 TallyBridge에 탈리 불 상태·카메라 이름을 내줍니다(기본 꺼짐). 꺼져 있으면 받는 PC에 \"보내기가 꺼져 있습니다\"가 뜹니다.",
        where: "켜면 '보내기 켜짐'이 초록으로 보입니다. 끄면 붙어 있던 받는 PC의 탈리가 모두 꺼집니다(확인 단계가 있습니다).",
        go: { screen: "link", linkSide: "sender" },
        target: '[data-help="link-send"]',
      },
      {
        title: "보내는 PC 주소 확인",
        what: "ATEM 쪽 PC의 'PC 두 대 연결' → 'ATEM 쪽 PC'에서 이 PC의 Tailscale 주소를 확인하고 '복사'합니다.",
        why: "탈리 쪽 PC가 이 주소로 붙습니다. 다른 건물의 랜 주소(192.168.x.x)는 Tailscale로 닿지 않습니다.",
        where: "큰 글씨로 보이는 100.x 주소를 탈리 쪽 PC 담당에게 전합니다(같은 건물·같은 공유기일 때만 랜 주소도 됩니다).",
        go: { screen: "link", linkSide: "sender" },
        target: '[data-help="link-address"]',
      },
      {
        title: "받는 PC에서 받기 시작",
        what: "탈리 쪽 PC의 'PC 두 대 연결' → '탈리 쪽 PC'에서 보내는 PC 주소를 넣고 '받기 시작'을 누릅니다.",
        why: "한 번에 한 출처만 씁니다. 받는 동안 이 PC의 ATEM 연결은 끊깁니다.",
        where: [
          "메인 화면 ATEM 칸 아래 '다른 TallyBridge에서 받기'에서도 같은 일을 합니다.",
          "이미 ATEM이나 다른 PC에서 받는 중이면 '출처를 바꿀까요?'가 뜹니다. 바꾸는 동안 탈리가 꺼집니다.",
          "새 출처가 받아 주지 않으면 저절로 되돌리지 않습니다. 이유·해결 방법이 보이고, 전에 연결됐던 출처가 있으면 '이전 출처로 다시 연결'도 보입니다(눌러야 연결합니다).",
          "위쪽 상태 그림의 ATEM → 보내는 PC → 받는 PC → 탈리가 모두 초록이면 정상입니다.",
          "링크가 5초 끊기면 탈리를 모두 끄고 저절로 다시 연결합니다. 보내는 PC가 ATEM과 끊겨도 바로 꺼집니다.",
        ],
        go: { screen: "link", linkSide: "receiver" },
        target: '[data-help="link-receive"]',
      },
      {
        title: "탈리는 받는 PC로",
        what: "탈리 설정의 ATEM switcher IP가 받는 PC(탈리 쪽 PC)의 랜 주소여야 합니다.",
        why: "탈리는 같은 건물의 받는 PC에 붙어 불을 받습니다. 보내는 PC에 탈리가 붙어 있으면 양쪽 화면에 경고가 뜹니다.",
        where: [
          "탈리 쪽 PC에서 '탈리 찾기 열기' → 탈리 찾기 → '이 PC로 연결'로 한꺼번에 바꿉니다.",
          "Tailscale 주소(100.x)는 탈리에 넣지 않습니다(탈리는 Tailscale을 모릅니다).",
        ],
        go: { screen: "link", linkSide: "receiver" },
        target: '[data-help="link-tallies"]',
      },
      {
        title: "방화벽 허용",
        what: "두 PC의 방화벽이 TallyBridge를 막지 않게 합니다.",
        why: "보내는 PC는 UDP 9911(두 대 연결), 받는 PC는 UDP 9910(탈리)을 받습니다. 막혀 있으면 '응답하지 않습니다'가 뜹니다.",
        where: [
          "윈도우: 처음 실행 때 뜨는 창에서 '액세스 허용'을 누릅니다. 놓쳤다면 Windows 보안 → 방화벽 및 네트워크 보호 → '방화벽에서 앱 허용' → TallyBridge의 개인·공용을 체크합니다.",
          "맥: 시스템 설정 → 네트워크 → 방화벽이 켜져 있으면 '옵션'에서 TallyBridge를 '들어오는 연결 허용'으로 둡니다.",
        ],
        go: { screen: "network" },
        target: '[data-help="permissions"]',
      },
      {
        title: "tailscale ping으로 직접 연결 확인",
        what: "탈리 쪽 PC에서 보내는 PC까지 Tailscale이 직접(direct) 이어졌는지 봅니다.",
        why: "중계 서버(DERP)를 거치면 지연이 늘 수 있습니다. 직접 연결이면 가장 빠릅니다.",
        where: [
          "터미널(윈도우: 명령 프롬프트)에서 tailscale ping 100.x.x.x(보내는 PC 주소)를 입력합니다.",
          "'via DERP(...)'로 나오다가 'via 공인IP:포트'로 바뀌면 직접 연결입니다. 계속 DERP면 두 건물 공유기의 UDP가 막혀 있을 수 있습니다(동작은 하지만 느릴 수 있음).",
          "답이 없으면 두 PC가 같은 계정인지, Tailscale이 켜져 있는지 확인합니다.",
        ],
      },
      {
        title: "20ch(이 건물 ATEM)로 돌아가기",
        what: "탈리 쪽 PC에서 '받기 끊기'를 누르고 메인에서 이 건물 ATEM에 연결합니다.",
        why: "한 번에 한 출처만 씁니다. 탈리는 이 PC에 그대로 붙어 있어 바꿀 것이 없습니다.",
        where: [
          "메인 ATEM 칸의 'ATEM에 직접 연결' → 검색된 ATEM 고르기 또는 'IP 주소로 직접 연결'.",
          "번호 매핑은 이 PC에 저장된 그 ATEM의 매핑을 다시 씁니다.",
          "다시 청년부 ATEM을 쓸 때는 '다른 TallyBridge에서 받기'에 주소를 다시 넣습니다.",
        ],
        go: { screen: "link", linkSide: "receiver" },
        target: '[data-help="link-back"]',
      },
    ],
  },
];

export function topicById(id: string | null): HelpTopic | undefined {
  return HELP_TOPICS.find((topic) => topic.id === id);
}
