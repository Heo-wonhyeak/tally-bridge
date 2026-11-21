# TallyBridge

ATEM 스위처의 송출(빨강)·프리뷰(초록) 상태를 받아 무선 탈리 라이트에 전달하는 데스크톱 앱입니다.
탈리 라이트에게는 이 PC가 ATEM처럼 보입니다(UDP 9910). 탈리 장소 이동·복구·탈리 찾기 도구도 함께 들어 있습니다.
ATEM이 다른 건물(다른 네트워크)에 있으면 TallyBridge 두 대를 Tailscale로 이어 받을 수 있습니다(앱의 'PC 두 대 연결' 화면, UDP 9911).

- 맥(macOS 11 이상, Apple 실리콘·인텔 공용)과 윈도우(10/11, x64)를 지원합니다.
- 서명·공증하지 않은 빌드입니다. 처음 열 때 운영체제 경고가 뜹니다(아래 '처음 실행').

## 다운로드

| 운영체제 | 받는 곳 | 파일 |
|---|---|---|
| 윈도우 | GitHub **Actions → build → 최근 성공한 실행 → Artifacts → `TallyBridge-windows-x64`** (30일 보관) | `TallyBridge_<버전>_x64-setup.exe`(설치형), `TallyBridge.exe`(포터블), `SHA256SUMS.txt` |
| 맥 | 로컬에서 빌드해 전달합니다(아래 '빌드'). 필요하면 Actions에서 build를 수동 실행할 때 `build_macos`를 켜면 `TallyBridge-macos-universal` 산출물이 생깁니다(macOS 실행 시간 비용이 커서 기본은 꺼짐) | `TallyBridge_<버전>_universal.dmg`, `.app` |

윈도우 빌드는 Actions 화면에서 **Run workflow**(수동 실행)나 `v*` 태그를 올릴 때 돕니다.

## 처음 실행

**맥**
1. `.dmg`를 열고 `TallyBridge`를 **응용 프로그램** 폴더로 끌어 옮깁니다.
2. 응용 프로그램 폴더에서 `TallyBridge`를 **우클릭 → 열기 → 열기**를 누릅니다(서명이 없어 처음 한 번만 필요). 그래도 막히면 시스템 설정 → 개인정보 보호 및 보안 아래 '그래도 열기'를 누릅니다.
3. "로컬 네트워크의 기기를 찾으려고 합니다" 창에서 **허용**을 누릅니다. 놓쳤다면 시스템 설정 → 개인정보 보호 및 보안 → 로컬 네트워크에서 TallyBridge를 켭니다.

**윈도우**
1. SmartScreen의 "Windows의 PC 보호" 창이 뜨면 **추가 정보 → 실행**을 누릅니다.
2. 방화벽 창이 뜨면 **개인 네트워크**를 허용합니다(탈리가 UDP 9910으로 접속합니다. 두 대 연결의 보내는 PC는 UDP 9911도 받습니다).
3. 설치형(`*-setup.exe`)은 시작 메뉴·제거 목록에 등록되고, WebView2가 없으면 함께 설치합니다. 포터블(`TallyBridge.exe`)은 설치 없이 바로 실행하지만 WebView2 런타임이 있어야 합니다(윈도우 10/11 대부분 기본 설치). 설정은 둘 다 같은 사용자 데이터 폴더(`%APPDATA%\TallyBridge`)에 저장합니다.

첫 실행 뒤 메인 화면의 **처음 시작하기** 안내(또는 사이드바 아래 **도움말 → 처음 시작하기**)를 따라 ATEM 연결 → 탈리 접속 확인 순서로 진행합니다.

## 빌드

필요한 것: Rust 1.99.0(`rust-toolchain.toml`이 지정), Node.js 22.18 이상.

```bash
cd app
npm ci
npx tauri build --target universal-apple-darwin --bundles app,dmg   # 맥(universal). rustup target add x86_64-apple-darwin 필요
npx tauri build --bundles nsis                                      # 윈도우(설치형). 포터블은 target/release/TallyBridge.exe
cargo test --workspace                                              # 저장소 루트에서 전체 시험
```

## 구성

| 경로 | 내용 |
|---|---|
| `crates/atem-proto` | ATEM UDP 프로토콜 |
| `crates/engine` | 중계 엔진(ATEM 접속, 탈리 서버, 검색, 신호 세기) — `docs/engine-notes.md` |
| `crates/tally-config` | 탈리 설정 읽기·쓰기, 장소 이동·복구·탈리 찾기 — `crates/tally-config/README.md` |
| `crates/tally-lock` | 탈리 설정 요청 잠금 |
| `crates/sim` | 시뮬레이터(가짜 ATEM·탈리) `tallysim` |
| `app/` | Tauri v2 + Svelte 5 데스크톱 앱 — `app/README.md` |
| `.github/workflows/build.yml` | 윈도우 빌드(시험 + NSIS + 포터블), 맥 빌드는 수동 선택 시에만 |
