# 탈리 중계 프로그램 — ATEM 프로토콜 명세 (v0, 조사용)

- 작성: 리서치 담당 (작업 e637e74aecee), 확인일 **2026-11-18**
- 대상: Rust+Tauri 맥/윈도우 중계 프로그램 (A: 실제 ATEM 클라이언트 / B: UDP 9910 가짜 ATEM 중계 서버)
- 탈리 펌웨어(aronhetlam/ATEM_tally_light_with_ESP8266)는 **수정하지 않는다**. 이 문서는 코드가 아니라 명세다.
- 표기: **[확인]** 소스/파일/실데이터에서 직접 확인 · **[추정]** 확인한 사실에서 이끌어낸 추론 · **[미확인]** 근거를 못 구함(장비 캡처 필요) · **[2차]** 다른 사람의 보고를 요약으로만 확인
- 인용 형식: `파일:줄`. 저장소·커밋은 §11 출처 표 참고.

---

## 0. 한 장 요약

1. 탈리 펌웨어가 ATEM에서 **실제로 소비하는 명령은 `TlIn` 하나**다. `PrgI/PrvI/_pin`은 파싱하지만 메인 펌웨어가 값을 읽어 쓰지 않고, `TlSr`은 읽기 크기만 처리하며, `_ver/_top/InCm`은 파싱 코드가 아예 없다. [확인]
2. 탈리 펌웨어는 **Hello 응답 패킷을 받으면 "접속됨"** 으로 본다(거절 응답(b12=3)이어도 `isConnected`는 true, `isRejected`만 따로 켜짐). 이후 **5초간 아무 패킷도 못 받으면** 새 포트로 재접속한다. [확인]
3. 중계 서버가 재현해야 하는 최소 흐름: `Hello(요청) → Hello(수락) → Ack → TlIn(id1) + 빈 AckRequest(id2) → 변경 시 TlIn, 1.5초마다 keepalive, 클라이언트 Ack 확인`. 바이트 예시는 §4.
4. 탈리 번호: 웹 UI는 1부터 입력(1~41)하고 내부는 `입력값-1`(0 기준)로 저장해 `TlIn[tallyNo]`를 읽는다. 즉 **UI 1번 = TlIn 인덱스 0 = ATEM 입력 1번(source id 1)**. [확인] (실 ATEM 덤프로 index↔source id 대응 검증, §5.3)
5. `TlIn` 개수는 **40 초과 금지**. 40을 넘으면 펌웨어 클라이언트(ATEMmin)가 그 명령 전체를 무시한다. [확인]
6. `TlIn`은 M/E별 `PrgI/PrvI`가 아니라 **스위처가 계산한 "최종 송출 체인 기준" 탈리**다(SuperSource 등 경유 소스까지 포함, M/E1 출력에 연결되지 않은 M/E2 프로그램은 제외). 실 ATEM 덤프로 확인. [확인]
7. ATEM 자동 검색: Blackmagic 공식 사양은 못 찾았다. 오픈소스가 질의하는 mDNS 타입은 **`_switcher_ctrl._udp`(포트 9910)** 와 **`_blackmagic._tcp`(TXT class=AtemSwitcher)**. 모든 장비가 광고하는 것은 아니므로 **수동 IP 입력이 필수**. §7.
8. 라이선스: 펌웨어 저장소·ATEMbase·ATEMmin·TallyServer 모두 **GPL-3.0(또는 이후 버전)**. 코드를 이식/번역하면 배포하는 우리 프로그램도 GPL이 된다. MIT인 `sofie-atem-connection`은 이식 가능. §9.

---

## 1. 패킷 기본 구조 (ATEM UDP 9910)

### 1.1 헤더 12바이트 (빅엔디안)

| 오프셋 | 크기 | 이름 | 설명 |
|---|---|---|---|
| 0 | 1 | flags(상위 5비트) + length 상위 3비트 | `b0 & 0xF8` = 플래그, `b0 & 0x07` = 길이 상위 |
| 1 | 1 | length 하위 8비트 | **길이 = ((b0 & 7) << 8) \| b1**, 헤더 포함 UDP 페이로드 전체 길이(11비트, 최대 2047) |
| 2–3 | 2 | session id | Hello 이후 모든 패킷에 같은 값 |
| 4–5 | 2 | acked packet id | `Ack` 플래그일 때 "이 id를 받았다" |
| 6–7 | 2 | retransmit-from id | `재전송 요청` 플래그일 때 |
| 8–9 | 2 | 불명 | 클라이언트 Hello는 b9=0x3a, Hello에 대한 Ack는 b9=0x03, 재전송 요청은 b8=0x01을 관례로 넣는다. [확인] |
| 10–11 | 2 | packet id | `AckRequest`일 때 송신자의 일련번호 |
| 12– | n | 페이로드 | 명령 나열 |

근거: `libraries/ATEMbase/ATEMbase.cpp:349-368`(헤더 생성), `:130-140`(수신 파싱), `libraries/TallyServer/TallyServer.cpp:401-417`, sofie `src/lib/atemSocketChild.ts:197-204,266-275`, LibAtem 문서 `protocol.md:10-28`.

### 1.2 플래그 (b0 원시값 기준)

| 원시 비트 | >>3 값 | 펌웨어 이름 | sofie/LibAtem 이름 | 의미 |
|---|---|---|---|---|
| 0x08 | 0x01 | `AckRequest` | AckRequest | 받으면 Ack 달라 (packet id 유효) |
| 0x10 | 0x02 | `HelloPacket` | NewSessionId | Hello 핸드셰이크 패킷 |
| 0x20 | 0x04 | `Resend` / `RESENT_PACKAGE` | IsRetransmit | 재전송된 패킷 |
| 0x40 | 0x08 | `RequestNextAfter` / `RESEND_REQUEST` | RetransmitRequest | 재전송 요청 |
| 0x80 | 0x10 | `Ack` | AckReply | b4–5 id에 대한 확인 |

근거: `ATEMbase.h:43-47`, `TallyServer.h:31-35`, sofie `atemSocketChild.ts:34-40`, LibAtem `protocol.md:16`. [확인]

### 1.3 명령(command) 프레임 — 페이로드 안

```
오프셋 0-1  명령 길이 (헤더 8바이트 포함, 빅엔디안)
오프셋 2-3  불명. 실 ATEM은 쓰레기 값을 넣음(ff01, ffff, 0000, 7270 …). 읽는 쪽이 무시
오프셋 4-7  명령 이름 4글자 ASCII
오프셋 8-   명령 본문
```

- 실 ATEM 명령 길이는 **4의 배수로 패딩**된다. 패딩 바이트 내용은 임의(실 덤프: `0047`, `ffff`, `001f`, `0100`). [확인: 실 덤프의 `TlIn` 길이 16/20/32/52 = (8+2+N)을 4배수로 올림]
- 펌웨어 클라이언트는 `indexPointer += cmdLength`로 다음 명령으로 넘어간다(`ATEMbase.cpp:417-445`). 길이 ≤ 8이면 그 패킷 나머지를 버린다(`:429-444`). [확인]

---

## 2. 펌웨어 클라이언트(ATEMbase/ATEMmin)가 기대하는 것 — 항목 1

### 2.1 핸드셰이크 (탈리 → 서버)

1. 로컬 UDP 포트 **무작위 50100–65300**로 소켓을 연다(`ATEMbase.cpp:89-91`). 재접속할 때마다 포트가 바뀐다. [확인]
2. Hello 20바이트를 `switcherIP:9910`으로 전송(`:103-108`, `:369-373`): flags=0x10, len=20, **session=0x53AB(임시)**, b9=0x3a, b12=0x01.
3. `HelloPacket` 플래그 패킷을 받으면 **무조건** `_isConnected = true`; 이어서 13번째 바이트(b12)를 읽어 `3`이면 `_isRejected`(`:146-150`). b12 값 의미(코드 주석): 2=수락, 3=만원(거절), 4=재접속 유사 상태. [확인]
   - 거절(3)을 받아도 `isConnected()`는 true라 메인 펌웨어는 RUNNING 상태로 가지만 `TlIn`이 없어 소등 상태이고, 이후 5초간 패킷이 없으면 재접속한다. [확인(코드 읽기)]
4. 곧바로 **Ack 12바이트**(flags=0x80, b9=0x03)를 보낸다(`:153-156`).
5. 이후 받은 모든 패킷 헤더에서 `_sessionID = b2-3`을 덮어쓴다(`:133`) → 서버가 준 session을 그대로 따라 쓴다. [확인]

메인 펌웨어는 `isConnected()`가 참이 되는 즉시 `STATE_RUNNING`으로 넘어간다(`ATEM_tally_light.cpp:374-379`). `hasInitialized()`는 쓰지 않는다(`:751`은 주석). [확인]

### 2.2 "초기 덤프 종료" 판정 — InCm이 아니다

ATEMbase는 **InCm을 보지 않는다.** 대신 **길이가 정확히 12바이트이고 packet id > 1인 패킷**이 오면 초기 페이로드 종료로 간주한다(`ATEMbase.cpp:169-180`, 주석 `:159-168`). 그 뒤 id 1..(종료 id−1) 중 못 받은 것을 재전송 요청한다(`:258-289`).
→ **중계 서버는 TlIn 패킷(id1) 뒤에 12바이트 빈 AckRequest(id2)를 반드시 보내야** 이 단계가 정상 종료된다. TallyServer가 그렇게 한다(`TallyServer.cpp:149-157`). [확인]

### 2.3 수신 패킷 처리 규칙

| 조건 | 클라이언트 동작 | 근거 |
|---|---|---|
| 헤더 길이 필드 ≠ 실제 데이터그램 크기 | 패킷 폐기(버퍼 비움) | `ATEMbase.cpp:142,240-252` |
| `AckRequest` && !`Resend` | **Ack(0x80)** 응답, b4–5 = 받은 packet id | `:182-186` |
| `RequestNextAfter`(재전송 요청) | 빈 AckRequest(0x08, 12B) 응답, b10–11 = 요청의 b6–7 | `:205-214` |
| 패킷 길이 > 12 & Hello 아님 | 명령 파싱 | `:237-239` |
| 5000ms 동안 어떤 패킷도 없음 | `connect()` 재시작(새 랜덤 포트, 새 Hello) | `:294-297` |

- 클라이언트는 **자체 keepalive를 보내지 않는다.** 서버가 5초 안에 뭐라도 보내야 한다. [확인]
- 패킷 id 순서를 검사하지 않는다. 받은 AckRequest마다 그 id로 Ack한다. [확인]

### 2.4 파싱하는 명령 (ATEMmin) — "실제 사용하는 것"

| 명령 | 파싱 | 메인 펌웨어가 사용? |
|---|---|---|
| **TlIn** | 본문 [0–1]=개수(u16), [2..]=항목당 1바이트 플래그. **개수 ≤ 40일 때만 반영**. 배열 크기 41 (`ATEMmin.cpp:314-340`, `ATEMmin.h:85-86`) | **예** (`ATEM_tally_light.cpp:413-417,659-673`) |
| TlSr | 읽기 단위 계산만, 값은 저장 안 함 (`ATEMmin.cpp:62-64`) | 아니오 |
| PrgI / PrvI | `[0]`=M/E(≤1만 저장), `[2-3]`=source (`:117-149`) | 아니오(`ATEM_tally_light.cpp`에 getter 호출 없음) |
| _pin | 모델 코드 계산 (`:70-110`) | 아니오 |
| _ver / _top / InCm | **파싱 코드 없음**. 모르는 명령은 본문을 읽어 버린다 (`ATEMbase.cpp:451-470`) | 아니오 |

TlIn 플래그 의미: **bit0(1)=Program, bit1(2)=Preview, 3=둘 다**(`ATEM_tally_light.cpp:131-133`, `TallyServer/README.md:53-58`). 메인 펌웨어는 Program 비트가 있으면 Program, 없고 Preview 비트가 있으면 Preview로 본다(`:659-673`). [확인]

### 2.5 Tally Light No 인덱싱

- 웹 UI 라벨 "Tally Light number", `min=1 max=41`(`ATEM_tally_light.cpp:772`), 저장 시 `tallyNo = 입력 − 1`(`:904`), 표시 시 `+1`(`:773`).
- 상태 조회: `tallyNo >= getTallyByIndexSources()`이면 OFF, 아니면 `TlIn 플래그[tallyNo]`(`:659-673`).
- 따라서 **UI 번호 N → TlIn 배열 인덱스 N−1**. 인덱스 최대는 39(개수≤40)이므로 UI 41번은 항상 OFF. [확인]

---

## 3. 펌웨어 내장 중계 서버(TallyServer) — 항목 2 / 서버 재현 최소 명세

소스: `libraries/TallyServer/TallyServer.{h,cpp}` (Aron N. Het Lam, 2023, GPL-3.0-or-later). 저장소 커밋 `9aeb2b0`(2025-05-05) 기준.

### 3.1 상수

| 항목 | 값 | 근거 |
|---|---|---|
| 포트 | UDP **9910** (`_udp.begin(9910)`) | `TallyServer.cpp:50` |
| 기본 최대 클라이언트 | 5 (ESP8266 한계로 설명) | `TallyServer.h:46`, 루트 `README.md:27` |
| 최대 탈리 수 | `setTallySources`는 **<41**, 즉 ≤40 | `TallyServer.h:42`, `.cpp:321-324` |
| keepalive 간격 | **1500 ms** | `TallyServer.h:48` |
| 미수신 타임아웃 | **5000 ms** → 클라이언트 리셋 | `.cpp:282,305` |
| 미확인응답 재전송 | 마지막 송신 후 **250 ms**마다 TlIn 재송신 | `.cpp:259-270` |
| Hello 재송신 | 연결됐지만 미초기화일 때 1500 ms마다 | `.cpp:292-304` |

### 3.2 클라이언트 식별·슬롯
- 키 = (원격 IP, 원격 UDP 포트). 슬롯 배열을 돌며 `_isConnected`인 슬롯만 매칭(`.cpp:372-389`).
- 빈 슬롯이 없고 Hello가 오면 **거절 응답**(Hello, b12=3)을 보내고 상태는 저장하지 않는다. Hello가 아니면 무시(`.cpp:199-219`). [확인]

### 3.3 수신 처리 (순서)
1. 데이터그램에서 12바이트를 읽고 `packetLen`이 실제 크기와 다르면 폐기(`.cpp:73-86`). *주의: 펌웨어는 `(b0&7)+b1`로 계산한다(시프트 누락). 길이<256에서만 맞다. 우리는 `((b0&7)<<8)|b1`을 쓴다.* [확인]
2. 슬롯 확보 후 `session = b2-3`, `lastRecv = now`, `b10-11 > 0`이면 원격 packet id 저장(`:90-93`).
3. 상태별 분기:
   - **신규**(`!isConnected`): `HELLO` 플래그면 → Hello 응답 20B(flags=0x10, len=20, session=받은 값, b12=**2**) 송신, `isConnected=true`. 아니면 슬롯 리셋(`:175-198`).
   - **연결됨·미초기화**: `ACK` 플래그가 오면 → ① **TlIn 패킷**(AckRequest 0x08, id=1) 송신 ② **12바이트 빈 AckRequest**(id=2) 송신 → `isInitialized=true`(`:146-164`). ACK가 아니면 아무것도 안 하고, 1500ms마다 Hello 수락을 재송신(`:292-304`).
   - **초기화됨**: `ACK` → `lastAckedID = b4-5` / `AckRequest` → Ack(0x80, 12B, b4-5=받은 id) 응답 / `재전송 요청` → TlIn을 `RESENT|ACK|ACKREQ`(0xA8) 플래그, b10-11 = `요청id(b6-7)+1`로 재송신(`:95-130`). Hello/재전송 패킷은 무시.
4. `+1` 보정 이유: 탈리 클라이언트가 재전송 요청 시 `id-1`을 넣기 때문(`ATEMbase.cpp:271-273`, `TallyServer.cpp:117`). [확인]

### 3.4 송신 처리
- **TlIn 명령**(`.cpp:341-366`): `cmdLen = 10 + N`(N=탈리 수). 본문 `[0-1]=cmdLen, [2-3]=0, [4-7]="TlIn", [8-9]=N(u16), [10..]=N바이트 플래그`. 펌웨어는 **패딩하지 않는다**(실 ATEM은 4배수 패딩). 탈리 클라이언트의 파서는 둘 다 처리한다(`ATEMbase.cpp:386-406,417-445`). [확인(코드 읽기); 실기 검증은 1단계]
- **변경 시 송신**: 플래그가 바뀌면 초기화된 모든 클라이언트에 `TlIn`(AckRequest, id 증가) 송신(`.cpp:233-251`).
- **패킷 id**: AckRequest를 보낼 때마다 클라이언트별 카운터++ → b10-11(`:411-416`). Hello/재전송/재전송요청 패킷은 증가시키지 않는다. (펌웨어는 16비트 그대로 증가; 실 ATEM은 15비트 wrap — §5.1.)
- **유지 루프**(초기화된 클라이언트마다, else-if 체인)(`.cpp:256-290`):
  1. `lastAckedID < localPacketIdCounter` && 마지막 송신 후 ≥250ms → **TlIn 재송신**(새 id)
  2. else 마지막 수신·송신 모두 ≥1500ms → **12바이트 빈 AckRequest**(keepalive)
  3. else 마지막 수신 ≥5000ms → 클라이언트 리셋(연결 해제)
- **업스트림 끊김 시**: 메인 펌웨어가 `resetTallyFlags()`(모두 0)를 호출해 다음 갱신에 소등 상태를 전파한다(`ATEM_tally_light.cpp:433-440`). [확인]
- **재접속**: 탈리가 재접속하면 포트가 바뀌어 **새 슬롯**을 점유한다. 옛 슬롯은 5초 후 정리된다. 같은 (IP,포트)로 초기화된 클라이언트가 Hello를 다시 보내면 펌웨어는 무시한다(`:132-143`). [확인]

### 3.5 펌웨어 서버의 알려진 불완전 지점 (복제하지 말 것) [확인]
- 패킷 길이 상위 3비트 누락(§3.3-1).
- `_resetClient`가 `lastSend`/`lastAckedID`를 초기화하지 않는다(`.cpp:456-463`) → 재사용 슬롯에 오래된 값이 남을 수 있다.
- id 15비트 wrap 없음.
- 최대 5클라이언트(ESP8266 한계). PC는 제한할 이유가 적다.

---

## 4. 바이트 예시 (우리 서버 ↔ 탈리 펌웨어)

session id는 펌웨어 관례대로 `0x53AB`(클라이언트가 보낸 값을 에코)로 가정. 전부 16진. 예시는 이 문서 작성 시 스크립트(스크래치 `scripts/mkpkts.py`)로 생성했고, 필드 위치는 펌웨어 코드와 대조했다. 실기 검증은 1단계 테스트에서 한다.

```
C→S  Hello (20B, 탈리가 보냄)
 10 14 53 ab 00 00 00 00 00 3a 00 00 01 00 00 00 00 00 00 00

S→C  Hello 수락 (20B)                          ← b12 = 02
 10 14 53 ab 00 00 00 00 00 00 00 00 02 00 00 00 00 00 00 00

S→C  Hello 거절 (슬롯 없음)                      ← b12 = 03
 10 14 53 ab 00 00 00 00 00 00 00 00 03 00 00 00 00 00 00 00

C→S  Hello에 대한 Ack (12B)                     ← flags 0x80, b9 = 03
 80 0c 53 ab 00 00 00 00 00 03 00 00

S→C  TlIn, 탈리 4개, 입력1 = PGM+PVW(3), id=1  (권장: 4배수 패딩, 28B)
 08 1c 53 ab 00 00 00 00 00 00 00 01      헤더: flags 0x08(AckRequest), len 0x1c=28, id=1
 00 10 00 00 54 6c 49 6e 00 04            명령: len 16, 'TlIn', N=4
 03 00 00 00 00 00                        플래그 4개 + 패딩 2
   (펌웨어식 무패딩은 26B: 08 1a … 00 0e 00 00 54 6c 49 6e 00 04 03 00 00 00 — 둘 다 탈리가 받아들일 것으로 읽힘)

S→C  빈 AckRequest, 초기화 종료 신호, id=2 (정확히 12B, id>1 필수)
 08 0c 53 ab 00 00 00 00 00 00 00 02

C→S  Ack id=1, id=2
 80 0c 53 ab 00 01 00 00 00 00 00 00
 80 0c 53 ab 00 02 00 00 00 00 00 00

S→C  변경: 입력1 PGM(1), 입력2 PVW(2), id=3
 08 1c 53 ab 00 00 00 00 00 00 00 03 00 10 00 00 54 6c 49 6e 00 04 01 02 00 00 00 00

S→C  keepalive, id=5 (12B)
 08 0c 53 ab 00 00 00 00 00 00 00 05

C→S  재전송 요청 (id 1을 못 받음 → b6-7 = id−1 = 0, b8 = 01)
 40 0c 53 ab 00 00 00 00 01 00 00 00
S→C  재전송 응답 (flags 0xA8 = RESENT|ACK|ACKREQ, b10-11 = 1)
 a8 1c 53 ab 00 00 00 00 00 00 00 01 00 10 00 00 54 6c 49 6e 00 04 03 00 00 00 00 00

S→C  N=20, 입력4=PVW, 입력5=PGM, id=3 (44B)
 08 2c 53 ab 00 00 00 00 00 00 00 03 00 20 00 00 54 6c 49 6e 00 14
 00 00 00 00 02 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
```

TlIn 길이 규칙: `cmdLen = ceil4(10 + N)`, 패킷 길이 = `12 + cmdLen`. N=40이면 cmdLen=52, 패킷 64B. 펌웨어 클라이언트 버퍼는 96B(`ATEMbase.h:50`)라 여유가 있다.


---

## 5. 실제 ATEM 클라이언트 측 — 항목 3

### 5.1 핸드셰이크·ACK·타임아웃 (우리 클라이언트 구현 기준)

권장 구현 모델은 **sofie-atem-connection의 `atemSocketChild.ts`(MIT)** 이다(최근 ATEM 펌웨어 대응, 확인한 커밋 `9c77b69`, 2026-10-01).

| 단계/규칙 | 내용 | 근거 |
|---|---|---|
| 소켓 | 로컬 임의 포트 bind, `ATEM:9910`으로 송신 | `atemSocketChild.ts:240-243,376` |
| Hello | `10 14 53 ab 00 00 00 00 00 3a 00 00 01 00 00 00 00 00 00 00` (펌웨어와 동일) | `:21-24` |
| Hello 응답 | `flags & 0x10`이면 Established, session 채택, **Ack(0x80, b4-5 = 응답의 b10-11)** 전송 | `:276-283,404-411` |
| 이후 수신 | `session = b2-3` 계속 갱신 | `:273` |
| 상태 덤프 | ATEM이 `AckRequest` 패킷(id 1,2,3…)을 연속 전송. **id가 직전+1이면 처리**, 앞서가면(≤256) 버퍼링, 이미 받은 것이면 재-Ack | `:297-343` |
| Ack 전송 | 마지막으로 연속 수신한 id로 Ack. 16패킷마다 또는 5ms 타이머로 일괄 가능, 순서 복구 시 즉시 | `:13,384-411` |
| 재전송 | ATEM이 미확인 패킷을 계속 재전송하므로 **클라이언트가 재전송 요청을 보낼 필요는 없다**(sofie는 보내지 않음) | `:14-19` 주석 |
| 타임아웃 | **5000 ms 무수신** → 소켓 재생성 + Hello 재시도, 점검 주기 1000 ms | `:7-9,104-126,156-180` |
| id 범위 | **15비트**(0–32767)에서 wrap ("Atem expects 15 not 16 bits") | `:12,194-195`, LibAtem `protocol.md:24-25` |
| 완료 | `InCm` 명령 수신 시 초기 덤프 완료 | LibAtem `protocol.md:49`, sofie `InitCompleteCommand.ts:4` |

- ESP 펌웨어는 12바이트 패킷+id>1을 종료로 본다(§2.2). 우리 클라이언트는 `InCm` 기준을 쓴다. 두 기준은 다르며 **`InCm` 기준이 문서화돼 있다**. [확인]
- 우리 PC 클라이언트는 **읽기 전용(명령 미전송)** 이므로 보내는 AckRequest가 없어 재전송 요청이 올 가능성이 낮다. 오면 ESP 방식(요청 id를 b10-11에 넣은 **빈 AckRequest 12B**로 응답)을 따라 하면 안전하다(`ATEMbase.cpp:205-214`, 주석: 일부 모델은 응답이 없으면 죽는다). sofie는 재전송 불가 시 연결을 재시작한다(`atemSocketChild.ts:413-420`). [확인(코드); 장비 동작은 미확인]
- 연결 수 제한(만원): Hello 응답 b12=3. ESP README는 "5–8 동시 클라이언트(모델별)"라고만 말한다(`README.md:23`). 모델별 정확한 수는 **[미확인]**.

### 5.2 ATEM이 보내는 명령 — 우리 클라이언트가 읽을 것

실 ATEM 상태 덤프(§5.4)와 라이브러리 코드로 확인한 레이아웃. 모두 빅엔디안.

| 명령 | 총 길이 | 본문 | 근거 |
|---|---|---|---|
| `_ver` | 12 | u32 프로토콜 버전(예: `00 02 00 1d` = 2.29, `00 02 00 20` = 2.32) | sofie `versionCommand.ts:6-15`, 실 덤프 |
| `_pin` | — | [0–39] 널 종단 모델명, [40] 모델 코드 | `productIdentifierCommand.ts:8-17` |
| `_top` | — | [0]=M/E 수, [1]=소스 수, [2]=DSK, [3]=AUX … | `topologyCommand.ts:8-32` |
| `PrgI` | 12 | `[0]=M/E(0=M/E1)`, `[1]=0`, `[2-3]=source id(u16)` | `ProgramInputCommand.ts:35-41`, 덤프 `00 0c … 50 72 67 49 00 00 00 06` |
| `PrvI` | 16 | 앞 4바이트는 PrgI와 같음 + 추가 4바이트(의미 **[미확인]**, sofie도 안 읽음) | `PreviewInputCommand.ts:38-45` |
| `TlIn` | 4배수 | `[0-1]=N`, 이어 N바이트 플래그(bit0 PGM, bit1 PVW) | LibAtem `TallyByInputCommand.cs:8-30`, PyATEMMax `ATEMCommandHandlers.py:865-875`, 덤프 |
| `TlSr` | 4배수 | `[0-1]=개수`, 이어 **(source id u16, 플래그 u8) × 개수** (3바이트 단위) | sofie `TallyBySourceCommand.ts:11-25`, LibAtem `TallyBySourceCommand.cs` |
| `InCm` | 12 | 본문 없음(덤프의 `01 0c 00 00` 등은 의미 없는 값) | `InitCompleteCommand.ts` |

source id 예(LibAtem `VideoSource.cs`, 실 덤프 `TlSr` 목록으로 교차 확인): 0=Black(`:12`), 1..N=외부 입력, 1000=ColorBars(`:137`), 2001/2002=Color1/2(`:141`), 3010=MediaPlayer1(`:148`), 6000=SuperSource(`:235`), 10010=ME1 Program 출력(`:329`). [확인]

### 5.3 M/E별 PrgI/PrvI vs TlIn — 의미 차이 (실 덤프 검증)

sofie 저장소의 실 ATEM 캡처(`src/__tests__/connection/*.data`, 각 줄 = 한 패킷의 명령 페이로드)를 직접 파싱해 비교했다(분석 스크립트: 스크래치 `scripts/parse_dump.py`).

| 덤프 | 모델 / 펌웨어 | PrgI (M/E→source) | PrvI | TlIn (N, 0이 아닌 인덱스→플래그) |
|---|---|---|---|---|
| `mini-v8.1` | ATEM Mini | M/E1→1 | 1 | N=**4**, idx0=3 |
| `mini-pro-iso-v8.4` | Mini Pro ISO | M/E1→1 | 1 | N=4, idx0=3 |
| `mini-extreme-iso-g2-v10.1.1` | Mini Extreme ISO G2 | M/E1→7 | 1 | N=**8**, idx0=2, idx6=1 |
| `tvs-hd8-v9.0` | Television Studio HD8 | M/E1→7 | 3010(MP1) | N=**8**, idx6=1 (MP1의 Preview는 TlIn에 없고 TlSr에만 있음) |
| `tvshd-v8.2.0` | Television Studio HD | M/E1→0(Black) | 0 | N=8, 전부 0 (Black의 Program/Preview는 TlSr의 source 0에만 있음) |
| `constellation-2me-hd-v9.6.2` | 2 M/E Constellation HD | M/E1→6, **M/E2→4** | M/E1→5, M/E2→5 | N=**20**, idx4=2, idx5=1 (**M/E2 Program=4는 반영 안 됨**) |
| `constellation-2me-hd-v8.7.0` | 2 M/E Constellation HD | M/E1→**6000(SuperSource)**, M/E2→2001 | M/E1→2 | N=20, idx0=1, idx1=2, idx10=1 (SuperSource에 쓰인 입력 1·11이 Program) |
| `2me4k-v8.4` | 2 M/E Production Studio 4K | M/E1→**10020(M/E2 출력)**, M/E2→2 | M/E1→6000 | N=20, idx1=3, idx7=2, idx16=2, idx17=2, idx18=1, idx19=1 (M/E1이 M/E2 출력을 쓰므로 M/E2 소스에 Program) |
| `constellation-4me-4k-v9.1` | 4 M/E Constellation 4K | M/E1→3010 | M/E1→1 | N=**40**, idx0=2 |

관찰된 사실 [확인: 위 실 덤프]:

1. **`TlIn` 개수 N = 외부 입력 수**(Mini 4, Mini Extreme/HD8/TVS 8, 2 M/E Constellation HD 20, 4 M/E 4K 40). `_top`의 "소스 수"(14, 26, 57, 110)와 다르므로 `_top`에서 N을 유도하면 안 된다. 상한은 40.
2. **인덱스 ↔ source id**: `TlIn[i]` = source id `i+1`. (예: `2me4k-v8.4`에서 TlSr의 소스 2·8·17·18·19·20의 플래그 3·2·2·2·1·1이 TlIn idx 1·7·16·17·18·19와 일치. Mini: idx0=3 ↔ TlSr source 1=3.)
3. **`TlIn`/`TlSr`은 M/E 단위가 아니라 "최종 출력 체인 기준"** 이다: M/E1 프로그램이 SuperSource(6000)면 SuperSource 구성 입력들이 Program으로 표시되고, M/E1과 무관한 M/E2의 프로그램(`v9.6.2`의 입력 4)은 표시되지 않는다.
4. 반면 `PrgI`/`PrvI`는 **M/E별 버스 선택값**이며 입력 번호가 아닐 수 있다(3010, 6000, 10020, 0).
5. `TlIn`의 Preview 비트는 외부 입력에만 있고, 내부 소스(MP1 3010 등)의 Preview는 `TlSr`에만 나타난다.

사용자 결정(기본 "M/E 1 Program/Preview", 옵션 "TlIn 전체")의 구현 의미:

| 모드 | 계산 | 특징 |
|---|---|---|
| **기본: M/E1 PGM/PVW** | `flags[i] = (PrgI[M/E1].source == i+1 ? 1 : 0) \| (PrvI[M/E1].source == i+1 ? 2 : 0)`, i=0..N−1 | 입력 번호가 아닌 source(3010, 6000, 10010, 0)는 어떤 탈리도 켜지 않는다. 키어/DSK/SuperSource 경유 소스는 **켜지지 않는다**. M/E2는 무시. [확인(덤프 근거)] |
| **옵션: TlIn 전체** | 업스트림 `TlIn` 플래그를 `& 0x03`으로 그대로 전달 | 스위처가 계산한 송출 체인 기준(키어·SuperSource·다중 M/E 반영). 구현이 가장 단순. [확인] |
| (참고) TlSr | source id 기준 | 내부 소스 탈리가 필요할 때만. 펌웨어는 TlSr을 쓰지 않으므로 중계 서버는 어차피 TlIn으로 변환해야 한다. |

- **[추정]** 전환(믹스/와이프) 중에는 TlIn에서 두 소스가 Program으로 보일 가능성이 있고, `PrgI/PrvI`만 쓰면 전환 완료 시점에 한 번에 바뀐다. 근거로 확인한 것은 정적 덤프뿐이므로 **실기 확인 필요**(U4).
- 사용자가 말한 "Constellation 4K 2 M/E(20 입력)"에 정확히 맞는 덤프는 없다. 가장 가까운 것은 2 M/E Constellation HD(N=20)와 2 M/E Production Studio 4K(N=20). U5 참고.

### 5.4 데이터 크기 참고
- 상태 덤프 패킷 수는 모델별로 `mini-v8.1` 6개, `tvs-hd8-v9.0` 36개, `constellation-2me-hd-v9.6.2` 40개, `constellation-4me-4k-v9.1` 70개. 패킷당 명령 페이로드 최대 1408B. 클라이언트는 길이 필드 최대(2047B)까지 받을 수 있게 둔다. [확인]
- ESP 펌웨어 쪽 `ATEM_maxInitPackageCount 40`(`ATEMbase.h:49`)은 큰 모델에서 초과하지만 재전송 요청 범위를 줄일 뿐이라 탈리 동작과 무관하다(`ATEMbase.cpp:260-282`). [확인]

---

## 6. 중계 서버 구현 명세 (권장 상태 기계)

펌웨어 호환이 최우선이므로 **펌웨어 서버의 검증된 동작을 기본**으로 한다. §6.5의 "개선"은 승인 전 제안이다.

### 6.1 소켓
- `0.0.0.0:UDP 9910` bind, **응답은 같은 소켓에서 송신**(출발 포트 9910 유지). [확인(펌웨어 동작) / 추정(필요성)]
- 윈도우/맥 방화벽에서 인바운드 UDP 9910 허용이 필요하고, 같은 PC에서 9910을 쓰는 다른 프로그램과 충돌할 수 있다. [추정]

### 6.2 클라이언트 상태
```
Client { addr(ip,port), state: Connected|Initialized, session: u16, local_id: u16,
         last_acked: u16, last_recv, last_send }
```

### 6.3 규칙 (펌웨어 재현)

| # | 이벤트 | 동작 |
|---|---|---|
| R1 | 데이터그램 < 12B 또는 `((b0&7)<<8\|b1) != 크기` | 폐기 |
| R2 | 미지의 (ip,port) + `HELLO`(0x10), 슬롯 여유 | 슬롯 생성, session=b2-3, **Hello 수락 20B(b12=2)** 송신, state=Connected |
| R3 | 미지의 + `HELLO`, 슬롯 없음 | **Hello 거절 20B(b12=3)** 송신, 상태 저장 안 함 |
| R4 | 미지의 + HELLO 아님 | 무시 |
| R5 | Connected + `ACK`(0x80) 플래그 | **TlIn(AckRequest, id=1)** → **12B 빈 AckRequest(id=2)** 순서대로 송신, state=Initialized |
| R6 | Connected + 그 외 | 무시(1500ms마다 Hello 수락 재송신) |
| R7 | Initialized + `ACK` | `last_acked = b4-5` |
| R8 | Initialized + `AckRequest` | Ack(0x80, 12B, b4-5=받은 b10-11) 응답 |
| R9 | Initialized + 재전송 요청(0x40) | TlIn을 플래그 0xA8, b10-11 = `b6-7 + 1`로 재송신 |
| R10 | Initialized + Hello/재전송(0x20) 패킷 | 무시 |
| R11 | 모든 유효 수신 | `last_recv = now`, `session = b2-3` 갱신 |
| R12 | 탈리 상태 변화 | 모든 Initialized에 TlIn(AckRequest, id++) |
| R13 | `last_acked < local_id` && `now − last_send ≥ 250ms` | TlIn 재송신(새 id) |
| R14 | R13 아님, `now−last_recv ≥ 1500ms` && `now−last_send ≥ 1500ms` | 12B 빈 AckRequest(id++) keepalive |
| R15 | R13·R14 아님, `now − last_recv ≥ 5000ms` | 클라이언트 삭제 |
| R16 | Connected, 5000ms 무수신 | 삭제 |
| R17 | 업스트림 ATEM 끊김 | 모든 플래그 0으로 TlIn 송신(탈리 소등) |

### 6.4 TlIn 만들기
- **N: 40 고정 권장.** 펌웨어의 자체 테스트 서버도 40개를 쓴다(`ATEM_tally_light.cpp:326-328,401-407`). 이러면 업스트림 상태와 무관하게 N이 변하지 않고, 번호가 실제 입력 수를 넘는 탈리는 꺼진 채로 남는다. 대안은 업스트림 TlIn의 N을 따르는 것인데, ATEM 미연결 구간의 N을 따로 정해야 한다. [확인(펌웨어 근거) / 설계 선택은 총괄 결정]
- 플래그 값은 **0–3만** 사용.
- 패딩: 4배수 패딩 권장(실 ATEM 형식). 펌웨어식 무패딩도 호환될 것으로 읽힌다(U8).
- 패킷 id: 클라이언트별 1부터 증가, **15비트 wrap(32767 다음 1)** 권장. 펌웨어 클라이언트는 id 검증을 하지 않으므로 어느 쪽이든 동작하며, 이는 우리 선택이다. [추정]
- session id: 클라이언트가 보낸 값을 에코(펌웨어 서버와 동일). 클라이언트는 받은 값을 그대로 채택하므로(§2.1-5) 서버가 고유 값을 할당해도 동작할 것으로 읽힌다. [추정]

### 6.5 개선 제안 (미승인 — 총괄/사용자 결정 필요)
- (G1) **같은 IP에서 새 Hello가 오면 그 IP의 기존 슬롯을 즉시 제거.** 탈리는 재접속할 때마다 새 포트를 쓰므로 옛 슬롯이 최대 5초 남는다. 클라이언트 수 상한이 작으면 거절이 날 수 있다.
- (G2) 같은 (IP,포트)의 Initialized 클라이언트가 Hello를 다시 보내면 재핸드셰이크 허용(펌웨어는 무시).
- (G3) 최대 클라이언트 수를 설정으로 노출(펌웨어의 5는 ESP8266 한계였다, `README.md:27`). 기본값은 사용자가 정한다.

---

## 7. ATEM 자동 검색 — 항목 4

> 결론: **Blackmagic 공식 문서로 확인된 검색 사양은 찾지 못했다.** 아래는 오픈소스 코드로 확인된 mDNS 질의 타입, 2차 보고, 그리고 확인 못한 부분이다.

### 7.1 확인된 사실 (소스 코드 직접 확인) [확인]
| 서비스 타입 | 근거 | 의미 |
|---|---|---|
| **`_blackmagic._tcp.local`** (TXT `class=AtemSwitcher`로 필터) | Companion ATEM 모듈 `companion/manifest.json:34-40`; LibAtem `LibAtem.Discovery/AtemDeviceInfo.cs:8` + `AtemDiscoveryService.cs:56-100`(PTR→SRV→A→TXT를 따라 이름·주소·포트 해석) | 코드가 이 타입을 질의함 |
| **`_switcher_ctrl._udp.local`** | Companion `manifest.json:41-45`(`type: "switcher_ctrl", protocol: "udp"`) | 코드가 이 타입을 질의함 |

Companion은 두 질의를 병렬로 돌리고 **수동 IP 입력란을 항상 같이 둔다**(`src/config.ts:38-52`; Companion 문서도 "Bonjour가 안 되는 환경을 위해 수동 입력 필드를 제공하라"고 안내 — companion.free bonjour-device-discovery, 확인일 2026-11-18).

### 7.2 2차 자료 (직접 코드/장비로 검증 못함) [2차]
- ioBroker discovery PR #500: ATEM 스위처는 `_switcher_ctrl._udp.local`에서 **포트 9910**으로 광고, TXT에 `unique id`. ATEM ISO 계열은 `_hyperdeck_ctrl._tcp`도 광고하므로 스위처 구분은 `_switcher_ctrl._udp`로만 가능. https://github.com/ioBroker/ioBroker.discovery/pull/500
- justin-small/Relay PR #439: 2 M/E Constellation HD(펌웨어 9.6.2)는 `_blackmagic._tcp`를 광고하지 **않고**, `_switcher_ctrl._udp`(9910, TXT는 소문자 unique id만), `_videohub._tcp`(9990), `_http._tcp`(80, TXT에 장치명·릴리스 버전·대문자 unique id)를 광고. https://github.com/justin-small/Relay/pull/439
- ATEM Overseer 문서: "Blackmagic은 검색 서비스 타입을 공개하지 않는다", "특히 오래된 ATEM은 아예 광고하지 않는다", "수동 추가가 확실한 방법". https://raw.githubusercontent.com/stoatworks-labs/atem-overseer/HEAD/docs/device-management.md
- webatem(PyPI): Bonjour/mDNS 자동 검색, **링크-로컬이라 라우터/VPN을 넘지 못함**. https://pypi.org/project/webatem/
- 검색 결과 요약에 "Television Studio HD8 ISO 매뉴얼에 스위처가 네트워크에서 검색되도록 하는 옵션을 끌 수 있다"는 내용이 있었으나 원문은 열람하지 못했다. [미확인]

### 7.3 확인하지 못한 것 [미확인]
- ATEM Software Control/ATEM Setup이 **정확히 어떤 방식**(mDNS만인지, UDP 브로드캐스트 병행인지)으로 찾는지. UDP 브로드캐스트 검색의 근거는 어디서도 못 찾았다.
- 대상 장비(Mini 계열, TVS HD8 ISO, Constellation)가 어떤 서비스를 광고하는지. 위 자료는 Constellation HD(9.6.2)만 간접 확인.
- 이 Mac에서 `dns-sd -B _switcher_ctrl._udp local`을 6초간 실행했으나 결과가 없었다(이 네트워크에 ATEM이 없음 → 아무것도 증명하지 않는다).

### 7.4 구현 권고 [추정]
- **수동 IP 입력을 1순위**로 두고, mDNS는 보조("발견되면 후보로 표시")로 `_switcher_ctrl._udp`와 `_blackmagic._tcp`를 **둘 다 질의**한다. 현장 장비에서 `dns-sd -B _switcher_ctrl._udp local`, `dns-sd -B _blackmagic._tcp local`, `dns-sd -L <이름> _switcher_ctrl._udp local`로 먼저 확인하는 것을 권장한다.
- ESP 탈리의 "ATEM switcher IP" 설정에는 **우리 PC의 IP**를 넣어야 하므로 PC에 고정 IP 또는 DHCP 예약이 필요하다.

---

## 8. 미해결 목록 (불명확/검증 필요)

| # | 항목 | 상태 | 확인 방법 |
|---|---|---|---|
| U1 | 실 ATEM의 keepalive(빈 AckRequest) 송신 주기 | [미확인] | 실장비 Wireshark 캡처. (펌웨어 서버는 1.5s, 클라이언트 타임아웃은 5s) |
| U2 | 실 ATEM Hello 응답의 b13–b19 의미, session id 생성 규칙 | [미확인] | 캡처. PyATEMMax는 b12=상태, b15=연결 횟수로 추정만 함(`ATEMConnectionManager.py:398-411` 주석) |
| U3 | 모델별 최대 동시 클라이언트 수 | [미확인] | ESP README의 "5–8"만 존재 |
| U4 | 전환(믹스/와이프/FTB/DSK) 중 `TlIn` 및 `PrgI/PrvI` 변화 순서 | [미확인] | 실기 캡처 |
| U5 | 사용자 장비명 "Constellation 4K 2 M/E(20 입력)"과 덤프 모델 불일치 | [미확인] | 실제 `_pin` 모델명 확인. 20입력 2 M/E 덤프는 Constellation HD와 Production Studio 4K만 있고 둘 다 TlIn N=20 |
| U6 | PrvI 추가 4바이트 의미 | [미확인] | 우리는 안 읽어도 됨 |
| U7 | 펌웨어 7.5.2에서 기본 헤더/타이밍이 바뀌었다는 보고(Blackmagic 포럼). 포럼 원문은 403으로 열람 못했고 검색 요약으로만 확인 | [미확인] | https://forum.blackmagicdesign.com/viewtopic.php?p=473708 직접 열람. 참고: sofie(현재 코드)가 15비트 wrap을 코드로 명시, Companion ATEM 모듈은 7.5.2 이상을 지원 대상으로 명시(`src/config.ts:33`) |
| U8 | 탈리 펌웨어가 우리 서버의 변형(4배수 패딩, 15비트 id, 고유 session id)을 받아들이는지 | [추정: ATEMbase 파서를 읽은 결과 문제 없음] | 1단계 시뮬레이터/실기 |
| U9 | 탈리 펌웨어 버전별 차이(저장소 최신 `master` 기준만 확인) | [미확인] | 실제 장착된 펌웨어 버전 확인(`VERSION` 매크로, `ATEM_tally_light.cpp:23`) |
| U10 | SKAARHOJ `BMDPROTOCOL.html`(404), 포럼 일부(403), web.archive(차단) 열람 불가 | [미확인] | 명령 레이아웃은 sofie/LibAtem/PyATEMMax 코드와 실 덤프로 대체 확인함 |
| U11 | 배포 형태(내부 사용/외부 배포)와 라이선스 선택 | 사용자 결정 | §9 |
| U12 | ESP8266이 큰 N(40)·4배수 패딩 패킷을 실제로 문제없이 처리하는지 | [추정] | 1단계 실기. 펌웨어 자체 테스트 서버가 N=40을 보내는 것은 확인 |

---

## 9. 라이선스 — 항목 5

> 법률 자문이 아니다. 소스의 명시 문구와 일반적 해석을 구분해 적는다.

### 9.1 확인된 사실 [확인]
| 대상 | 라이선스 | 근거 |
|---|---|---|
| 펌웨어 저장소 전체 | GNU GPL **v3** | 저장소 `LICENSE:1-3` |
| `ATEM_tally_light.cpp` | GPL v3 **or any later version**, © 2023 Aron N. Het Lam | `ATEM_tally_light.cpp:1-12` |
| `TallyServer.cpp/.h` | 동일 ("SKAARHOJ의 ATEM 클라이언트 라이브러리용 Tally Server") | `TallyServer.cpp:1-19` |
| `ATEMbase`, `ATEMmin` | GPL v3 or later, © 2012–2014 Kasper Skårhøj, SKAARHOJ K/S. 머리말에 "공정하게 라이선스 규칙을 지켜 달라, http://skaarhoj.com/about/licenses/" | `ATEMbase.cpp:1-23`, `ATEMmin.cpp:1-10`, 각 `license.txt` |
| 라이브러리 README 요약 | "GPL… 다른/상업 프로젝트에도 쓸 수 있다, 단 **그 코드를 쓰는 코드를 공개**하고 고객에게 사본을 전달해야 한다" | `libraries/ATEMmin/README.md:9-13` |
| sofie-atem-connection | **MIT**, © 2023 Norsk rikskringkasting AS | 저장소 `LICENSE:1-3` |
| LibAtem | **LGPL-3.0** | 저장소 `LICENSE:1-2` |
| PyATEMMax | **GPL-3.0** | `LICENSE.md:1-3` |
| Companion ATEM 모듈 | MIT | `LICENSE:1-3` |

### 9.2 해석 [추정/일반 원칙, 법률 검토 권장]
1. **펌웨어 코드를 이식/번역/밀접 참조해 우리 Rust 코드를 쓰면 파생 저작물**이 되어, 프로그램을 **배포(바이너리 제공)** 할 때 GPL-3.0(-or-later) 조건을 따른다: 대응 소스 제공, 저작권·라이선스 고지 유지, 같은 조건으로 라이선스. Tauri 설치본을 고객/현장에 주는 것은 배포로 볼 가능성이 높다.
2. **내부에서만 사용(타인에게 배포하지 않음)** 하면 GPL의 소스 공개 의무는 발생하지 않는다는 것이 일반적 해석이다.
3. **프로토콜 사실**(헤더 필드 위치, 플래그 값, 타이밍 상수)은 기능적 사실이라 별도 저작권 보호 대상이 아니라는 것이 일반적 견해이나, 이 문서의 바이트 레이아웃은 GPL 소스를 읽고 작성했다. 구현자가 C++ 코드를 옮겨 적지 않고 이 명세와 MIT 소스(sofie)만 보고 구현하면 파생 위험이 낮다.
4. **펌웨어와 우리 프로그램은 네트워크 프로토콜로만 통신**하고 펌웨어를 수정·배포하지 않으므로, 펌웨어의 GPL이 우리 프로그램에 전염되지는 않는다.
5. 의존성: **MIT/Apache 라이브러리는 GPLv3 프로그램에 포함 가능**(합성 결과가 GPLv3). 반대로 GPL 코드를 MIT 프로그램에 넣을 수는 없다. LibAtem(LGPL)·PyATEMMax(GPL)는 코드 복사 대신 참고만 권장.
6. GPLv3와 Mac App Store 약관의 충돌 가능성이 널리 논의된다 → 앱스토어 배포 계획이 있으면 별도 검토.
7. "ATEM"은 Blackmagic Design의 제품 상표이므로 제품명에 쓰는 방식은 별도 확인을 권장한다(소스 근거 없음).

### 9.3 권고
- **클라이언트(A) 로직은 sofie(MIT)를 모델로** 한다(필요 시 저작권 고지를 넣고 이식).
- **중계 서버(B) 로직은 §3·§6 명세로 구현**하고 펌웨어의 `TallyServer.cpp`를 옆에 열어 두고 옮겨 적지 않는다.
- 외부 배포 의사가 있으면 **프로그램 전체를 GPL-3.0-or-later로 공개**하는 경로가 가장 안전하다. 결정은 사용자에게(U11).

---

## 10. 구현 체크리스트

### 10.1 서버(B)
- [ ] UDP 9910 bind(0.0.0.0), 같은 소켓으로 응답
- [ ] 길이 필드 11비트 `((b0&7)<<8)|b1` 검증, 불일치 폐기
- [ ] 클라이언트 맵 (ip,port)→상태; 최대 수 설정(초과 시 Hello b12=3 거절)
- [ ] Hello 수락 20B(b12=2, session=에코) → Ack 수신 → **TlIn id1 + 빈 AckRequest id2**
- [ ] TlIn 인코딩: N=40(고정 권장), `cmdLen=ceil4(10+N)`, 플래그 0–3, 패킷 flags=0x08
- [ ] 변경 시 전체 Initialized 클라이언트에 송신, 변경 없으면 보내지 않음
- [ ] ACK 추적(`last_acked`), 250ms 재전송, 1500ms keepalive, 5000ms 타임아웃
- [ ] AckRequest 수신 시 Ack 응답, 재전송 요청(0x40) 수신 시 `id+1`로 TlIn 0xA8 재송신
- [ ] 업스트림 끊김 → 전부 0인 TlIn 송신
- [ ] 패킷 id 클라이언트별 1부터, 15비트 wrap(32767→1)
- [ ] 로그: 클라이언트 연결/해제/거절/타임아웃, 송수신 hex 디버그 옵션
- [ ] 테스트: §4 hex 벡터 비교, ATEMbase 동작을 흉내 낸 가짜 탈리 클라이언트(Hello→Ack→Ack 응답→5s 무응답 재접속)

### 10.2 클라이언트(A)
- [ ] Hello(고정 20B) → 응답(b12: 2수락/3만원/4) 처리 → Ack(0x80, b9=0x03 권장)
- [ ] 임의 로컬 포트, 재접속 시 소켓 재생성
- [ ] 순서 보장 수신(id=직전+1 처리, 선행 버퍼링 ≤256, 재수신 시 재-Ack), 15비트 wrap 처리
- [ ] Ack 일괄(≤16패킷/5ms) 또는 즉시 Ack
- [ ] 5000ms 무수신 → 재접속, 1초 주기 점검
- [ ] 재전송 요청 수신 시 빈 AckRequest 응답(또는 재시작)
- [ ] 명령 파서: 길이(2)·이름(4 @4)·본문, 길이<8 폐기, 4배수 패딩, 모르는 명령 건너뜀
- [ ] 상태: `_pin`, `_ver`, `_top`, `PrgI/PrvI`(M/E별), `TlIn`, 필요 시 `TlSr`, `InCm`=초기화 완료
- [ ] 송출 모드: (기본) M/E1 `PrgI/PrvI`로 계산 / (옵션) `TlIn` 전달
- [ ] 큰 덤프 대응: 70패킷+, 패킷 최대 2047B
- [ ] 수동 IP 입력 + (보조) mDNS `_switcher_ctrl._udp`/`_blackmagic._tcp`

---

## 11. 출처 표 (확인일 2026-11-18)

로컬 클론은 조사용 스크래치 폴더에 있으며(프로젝트 파일 아님) 아래 커밋 기준이다.

| 약칭 | URL | 기준 |
|---|---|---|
| 펌웨어 | https://github.com/aronhetlam/ATEM_tally_light_with_ESP8266 | `9aeb2b0931d7b9a70cce16d6f3318f685799068f` (2025-05-05). 파일: `ATEM_tally_light/ATEM_tally_light.cpp`, `libraries/{ATEMbase,ATEMmin,TallyServer}` |
| sofie | https://github.com/nrkno/sofie-atem-connection | `9c77b69919d10108c92231903023acf4cf1cf7db` (2026-10-01). `src/lib/atemSocketChild.ts`, `src/commands/*`, `src/__tests__/connection/*.data` |
| LibAtem | https://github.com/LibAtem/LibAtem | `dc679b113b1c7be436a88e277ffc7e2f0b80d992` (2025-12-21). `LibAtem/Commands/Tally*Command.cs`, `LibAtem/Common/VideoSource.cs`, `LibAtem.Discovery/*` |
| LibAtem 문서 | https://github.com/LibAtem/LibAtem.github.io | `protocol.md:10-49` (2026-11-18 클론) |
| PyATEMMax | https://github.com/clvlabs/PyATEMMax | `45402a8ef3fa4ffd6f7e4690e4bd533c40bfa9e9` (2022-09-16). `ATEMCommandHandlers.py:865-895`, `ATEMConnectionManager.py:296-301,398-431` |
| Companion ATEM 모듈 | https://github.com/bitfocus/companion-module-atem | `5f7714ef61bf5b3822fe375a6c72ee511af15e1c` (2026-10-30). `companion/manifest.json:32-47`, `src/config.ts:30-52` |
| Companion Bonjour 문서 | https://companion.free/for-developers/module-development/connection-advanced/bonjour-device-discovery | WebFetch 요약 |
| ioBroker PR | https://github.com/ioBroker/ioBroker.discovery/pull/500 | WebFetch 요약 [2차] |
| Relay PR | https://github.com/justin-small/Relay/pull/439 | WebFetch 요약 [2차] |
| ATEM Overseer | https://raw.githubusercontent.com/stoatworks-labs/atem-overseer/HEAD/docs/device-management.md | WebFetch 요약 [2차] |
| webatem | https://pypi.org/project/webatem/ | WebFetch 요약 [2차] |
| 펌웨어 이슈 #81 | https://github.com/AronHetLam/ATEM_tally_light_with_ESP8266/issues/81 | M/E2 질문. 탈리는 입력 단위이며 M/E별 PGM은 `getProgramInputVideoSource(0/1)`로 읽는다는 사용자 코멘트(WebFetch 요약) [2차] |
| SKAARHOJ 프로토콜 문서 | https://www.skaarhoj.com/fileadmin/BMDPROTOCOL.html | **404, 열람 불가** |
| Blackmagic 포럼(7.5.2) | https://forum.blackmagicdesign.com/viewtopic.php?p=473708 | **403, 열람 불가** (검색 요약만) |

분석에 쓴 임시 스크립트(작업 스크래치, 프로젝트 외부): `scripts/parse_dump.py`(sofie 실 덤프 파서), `scripts/mkpkts.py`(§4 바이트 예시 생성).
