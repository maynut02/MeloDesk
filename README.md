<div align="center">

<a href="https://github.com/maynut02/MeloDesk/releases/latest"><img src="./assets/readme/hero.webp" alt="MeloDesk — 가사·번역·AirPlay 2를 품은 Windows용 경량 YouTube Music 데스크톱 플레이어" width="100%" /></a>

<p>
  <a href="https://github.com/maynut02/MeloDesk/releases/latest"><img src="https://img.shields.io/badge/Release-v0.3.2-242b3d?style=for-the-badge&labelColor=141722&logo=github&logoColor=ffffff" alt="Release v0.3.2" /></a>
  <a href="#다운로드-및-실행"><img src="https://img.shields.io/badge/Platform-Windows_(x64)-242b3d?style=for-the-badge&labelColor=141722&logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAxNiAxNiIgZmlsbD0iIzYwYTVmYSI%2BPHBhdGggZD0iTTAgMGg3LjR2Ny40SDB6bTguNiAwSDE2djcuNEg4LjZ6TTAgOC42aDcuNFYxNkgwem04LjYgMEgxNlYxNkg4LjZ6Ii8%2BPC9zdmc%2B" alt="Windows (x64)" /></a>
  <a href="https://v2.tauri.app/"><img src="https://img.shields.io/badge/Tauri-v2-242b3d?style=for-the-badge&labelColor=141722&logo=tauri&logoColor=ffc131" alt="Tauri v2" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-242b3d?style=for-the-badge&labelColor=141722" alt="MIT License" /></a>
</p>

<p>
  <a href="#미리보기">미리보기</a> ·
  <a href="#다운로드-및-실행">다운로드</a> ·
  <a href="#주요-기능">주요 기능</a> ·
  <a href="#개발-및-기술-문서">개발 및 문서</a>
</p>

</div>

## 미리보기

https://github.com/user-attachments/assets/304a1197-5d94-44df-b583-e2e3bc4fdef5

## 다운로드 및 실행

<a href="https://github.com/maynut02/MeloDesk/releases/latest"><img src="./assets/readme/download-banner.webp" alt="MeloDesk.exe 다운로드 (Windows x64)" width="100%" /></a>

- **배포 파일**: [GitHub Releases](https://github.com/maynut02/MeloDesk/releases/latest)에서 단일 실행 파일(`MeloDesk.exe`)과 체크섬(`SHA256SUMS.txt`)을 제공합니다.
- **요구 사항**: Windows (x64, 10/11) · Microsoft Edge WebView2 Runtime (Windows 11 기본 포함) · AirPlay 2 사용 시 동일 로컬 네트워크(LAN) 연결

> [!NOTE]
> **Windows SmartScreen 안내**: 별도의 상용 코드 서명 인증서 없이 GitHub Actions에서 오픈소스 소스 코드로부터 직접 빌드됩니다. 처음 실행 시 "Windows의 PC 보호" 안내가 표시되면 **추가 정보 → 실행**을 선택해 주세요.

## 주요 기능

#### ⚡ 가볍고 쾌적한 전용 앱
재생 중 창을 닫으면 트레이에서 음악이 계속 재생됩니다. 트레이나 미니 플레이어로 전환하고 4초가 지나면 메인 화면을 메모리에서 내립니다. 다시 열 때 화면이 준비되는 동안에도 재생은 끊기지 않습니다. 작성 중인 내용이나 불러오는 중인 재생목록이 있으면 화면을 유지합니다.

#### 📡 Windows에서 쓰는 AirPlay 2
같은 Wi-Fi의 HomePod·스피커·TV를 자동으로 찾아 무선으로 출력합니다. 지연 조절, 양방향 볼륨 동기화, 기기 터치 조작을 지원합니다.

#### 📝 다중 가사 검색 & AI 줄별 번역
YouTube Music·LRCLIB·NetEase·QQ Music에서 가사를 한 번에 찾고, 어긋난 싱크를 조절하거나 OpenAI·Claude·Gemini·커스텀 AI로 줄별 한국어 번역을 채워 감상할 수 있습니다.

재생 화면이나 **가사가 있는 곡**의 곡 메뉴에서 **가사 내보내기**를 선택하면 번역을 포함해 싱크 가사는 LRC, 일반 가사는 TXT로 저장됩니다. 한 곡에 가사를 불러오려면 **가사 추가·변경 → 직접 입력 → 파일 열기**에서 LRC 또는 TXT를 선택한 뒤 내용을 확인하고 저장하세요.

번역이나 시각처럼 보이는 원문이 있는 TXT에는 `[MeloDesk TXT v1]` 머리말을 붙이고 번역 줄을 `↳ `로 표시합니다. 이 표시가 없는 TXT 파일은 모두 원문으로 읽습니다. 시각 표기를 싱크로 쓰려면 `.lrc`로 열거나 직접 입력란에 붙여 넣으세요.

직접 입력은 20만 자, 일반 가사 5,000줄, LRC는 번역·간주를 포함해 시각 표기 5,000개까지 지원합니다. 시각이 24시간을 넘거나 반복을 풀었을 때 100만 자를 넘는 LRC는 저장하지 않습니다. 기존 번역을 새 가사에 옮길 때도 반복해서 붙는 번역까지 합쳐 100만 자로 제한합니다. LRC는 필요한 경우 밀리초까지 기록합니다. 앱에서 다시 열 수 없는 크기이거나 가사 구조를 그대로 보존하려면 JSON으로 백업하세요.

가사 편집·번역·복원 중 같은 곡의 가사가 변경되면 이전 내용으로 덮어쓰지 않습니다. 최신 내용을 확인하고 다시 시도하세요. 빠른 AI 번역은 생성 중에만 취소할 수 있습니다.

**설정 → 가사 → 전체 백업**은 현재 저장된 가사와 싱크, 번역만 JSON 파일에 담습니다. **백업 복원**에서 새 곡은 자동으로 추가하고, 가사가 다른 곡은 체크한 곡만 덮어씁니다. 출처나 저장 날짜만 다른 곡은 건너뜁니다. 덮어쓰기 전 가사는 이 기기의 버전 기록에 남습니다. 이전 백업에 들어 있는 버전 기록은 가져오지 않습니다. 복원에 실패하면 이전 상태를 유지합니다.

복원할 때는 임시 디스크 공간이 필요합니다. 백업은 최대 10만 곡, 곡당 16만 줄·40MiB까지 지원하며 JSON 중첩은 128단계까지입니다. 한도를 넘는 기존 파일은 열 수 없습니다. 복원한 곡은 **가사가 있는 곡**에서 50곡씩 **더 불러오기**로 확인할 수 있습니다. 제목을 받지 못한 곡은 영상 ID로 표시합니다.

곡 옆의 **비교**를 누르면 현재 가사와 백업 가사에서 원문, 번역, 싱크가 다른 줄만 나란히 표시됩니다. **차이만 보기**를 끄면 전체 가사를 볼 수 있습니다. **현재 유지**는 체크를 해제하고 **백업 선택**은 체크합니다. 실제 가사는 목록에서 **복원**을 누를 때 바뀝니다.

#### 🎵 긴 플레이리스트 재생과 편집
긴 플레이리스트는 상세 화면과 바로 재생 모두 먼저 받은 곡부터 재생합니다. 나머지를 받는 동안에도 곡을 지우거나 순서를 바꿀 수 있습니다. 연결이 끊기면 상세 화면이나 현재 재생목록에서 **다시 시도**하세요. 마지막 곡이 끝났다면 나머지를 받았을 때 다음 곡으로 넘어갑니다.

같은 곡이 여러 번 있어도 선택한 항목만 편집하고, 계정의 플레이리스트에서 항목을 구별할 수 없으면 변경하지 않습니다. 현재 재생목록은 모든 곡을 받은 뒤 최대 500곡까지 새 플레이리스트로 저장할 수 있습니다.

#### 🪟 방해 없는 미니 플레이어
항상 위에 띄워 두는 반투명 미니 플레이어와 분리형 재생목록으로 다른 작업 중에도 실시간 가사와 재생을 손쉽게 다룹니다.

긴 곡명은 포인터를 올리거나 키보드로 초점을 옮기면 한 번 흘러갑니다. Windows에서 애니메이션 효과를 껐다면 미니 창의 긴 제목에 초점을 둔 뒤 좌우 방향키나 Home·End로 읽을 수 있습니다.

#### 🎚️ 취향대로 맞추는 사운드와 Windows 연동
5밴드 곡선 이퀄라이저, 크로스페이드, 음량 평준화에 더해 작업 표시줄 재생 컨트롤과 앱 내 자동 업데이트를 제공합니다.

## 개발 및 기술 문서

**[디자인 시스템](./docs/design-system/DESIGN.md)** · UI 선택 기준, 토큰과 공용 컴포넌트 사용법입니다. [시각 가이드](./docs/design-system/index.html)는 내려받은 `docs/design-system/index.html`을 브라우저에서 직접 열면 됩니다. 설치나 서버가 필요 없으며 앱에는 포함되지 않습니다. 가이드를 갱신할 때만 `npm install` 후 `npm run design`을 실행하세요.

<details>
<summary><strong>🛠️ 개발, 빌드 및 릴리즈 가이드</strong></summary>

**개발·빌드 환경**: Node.js 22 이상 · Rust 안정 버전(MSVC toolchain 및 Visual Studio C++ Build Tools)

```bash
npm install
npm run tauri:dev      # 개발: Vite HMR + Tauri 실행 (F12로 개발자 도구)
npm run build          # 타입 검사(tsc) 후 dist/에 프론트엔드 빌드
npm run tauri:build    # 릴리즈 단일 실행 파일 생성 (src-tauri/target/release/melodesk.exe)
```

개발·테스트 빌드는 Rust 디버그 정보 생성을 끄고 증분 컴파일은 유지합니다. 소스 줄 단위 디버깅이 필요할 때는 PowerShell에서 `$env:CARGO_PROFILE_DEV_DEBUG = "2"`로 설정한 뒤 빌드하세요. 평소에는 캐시를 재사용하도록 `cargo clean`을 피하고, 실행 파일이 필요 없는 검사에는 `cargo check --manifest-path src-tauri/Cargo.toml`을 사용하세요.

**코드 검증**:

```bash
npm run typecheck
npm run lint
npm test
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

**Windows 재생 E2E 테스트**

MeloDesk 앱을 종료한 뒤 실행합니다. Windows 오디오 출력 장치와 PATH에 등록된 FFmpeg가 필요합니다. 테스트 서버는 개발 서버와 별도 포트를 사용합니다.

```bash
npm run test:e2e
npm run test:e2e -- --preview
```

첫 명령은 임시 프로필로 실제 앱을 열어 500곡과 2,123곡 목록의 로딩·실패 복구·저장 제한, 중복 곡과 반복, 재생·일시정지·탐색·자동 전환을 확인합니다. 응답을 기다리는 동안의 편집과 곡 선택, 싱크 초안·가사 재입력·저장 충돌, 번역 취소, 백업 비교·선택 복원, 화면 오류 복구, 미니 창의 가사 갱신과 로그인 실패 안내도 검사합니다.

자동 검사에서는 YouTube Music과 AI 번역 응답을 테스트 데이터로, 음원은 12초 무음 AAC 파일로 대체합니다. 실제 로그인 창은 열지 않으며 파일 선택기 대신 임시 프로필에 만든 백업을 엽니다. WebView, Tauri IPC, 디코더와 오디오 출력은 앱의 경로를 그대로 사용합니다. Google 로그인과 온라인 스트리밍은 별도 검증 대상입니다.

`--preview`로 실행하면 같은 목록을 직접 확인할 수 있습니다. 목록 끝으로 처음 스크롤하면 연결 오류가 한 번 발생합니다. **다시 시도**를 누르면 다음 페이지부터 스크롤에 맞춰 불러오며 재생을 시작하면 남은 곡도 이어서 받습니다. 창을 닫으면 임시 프로필이 정리됩니다.

테스트 앱에서 **가사가 있는 곡**을 처음 열면 화면 복구 검증을 위해 렌더링 오류가 발생합니다. **다시 시도**를 누르면 테스트 가사 8곡이 표시됩니다. 여기서 직접 내보내거나 백업한 파일은 선택한 경로에 남습니다.

**온라인 목록 검증** (PowerShell)

일반 테스트와 분리된 읽기 전용 검사입니다. MeloDesk에 YouTube Music을 이용할 수 있는 계정을 연결한 뒤 실행하세요. 공식 차트 순위, 2,000곡 이상인 공개 플레이리스트의 이어받기, 내 플레이리스트의 곡 순서와 항목 ID를 확인합니다. 계정이나 목록을 변경하지 않으며 음원은 재생하지 않습니다.

```powershell
cargo test --manifest-path src-tauri/Cargo.toml live_official_chart_ranks -- --ignored --nocapture
$env:MELODESK_LIVE_PLAYLIST_ID = "공개 플레이리스트 URL의 list 값"
cargo test --manifest-path src-tauri/Cargo.toml live_large_playlist_pages_keep_order -- --ignored --nocapture
cargo test --manifest-path src-tauri/Cargo.toml live_find_rows_extracts_set_video_ids -- --ignored --nocapture
```

**새 버전 배포**: 5개 버전 매니페스트·락파일(`package.json`, `package-lock.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `src-tauri/tauri.conf.json`)을 검증하거나 한 번에 갱신할 수 있습니다.

```bash
npm run version:bump -- --check       # 5개 파일의 버전 일치 검증
npm run version:bump -- <version>     # 예: npm run version:bump -- 0.2.0
```

버전 변경을 커밋한 뒤 `v<version>` 태그를 푸시하거나 GitHub Releases에서 새 태그를 발행하면 GitHub Actions(`.github/workflows/release.yml`)가 단일 실행 파일(`MeloDesk.exe`)·`SHA256SUMS.txt` 및 자동 분류 변경 사항을 GitHub Releases에 게시합니다. 앱 아이콘의 벡터 원본은 `assets/icon.svg`이며, 실행 파일·트레이 아이콘(`src-tauri/icons/icon.ico`)은 이 파일에서 생성합니다.

</details>

<details>
<summary><strong>🗂️ 프로젝트 구조</strong></summary>

| 위치 | 하는 일 |
| --- | --- |
| `src-tauri/src/lib.rs` | Tauri v2 앱 초기화, 단일 인스턴스 잠금, 커스텀 프레임리스 창(`#12141c`, 최소 480×600), HTTP 보안 리다이렉트 정책, 닫기 시 트레이 전환 |
| `src-tauri/src/ipc.rs` | IPC 디스패처(`ipc_call`) — 곡·가사·YouTube Music·보관함·오디오·AirPlay·계정·업데이트·창 제어 채널의 인자 검증 및 `{ ok, value \| error }` 반환 |
| `src-tauri/src/updater.rs` | GitHub Releases 최신 버전 확인, `SHA256SUMS.txt` 상수 시간 무결성 검증 및 단일 실행 파일 인앱 자동 교체 업데이트 |
| `src-tauri/src/window_mode.rs` | 메인 창 ↔ 플로팅 미니 플레이어(`mini-player`) 전환, 분리형 `mini-queue` 위/아래 자동 배치·동기화, `window_state.json` 좌표·크기 저장 |
| `src-tauri/src/mini_backdrop.rs` | Windows 11 네이티브 `Windows.UI.Composition` + D2D1 Gaussian Blur 배경(미니 플레이어 알약·큐 패널) |
| `src-tauri/src/account.rs` | 격리된 Google 로그인 WebView2 창, Windows DPAPI 암호화 쿠키 영구 저장(`account_cookies.dat`) 및 로그아웃 세션 정리 |
| `src-tauri/src/ai_translate.rs` | 멀티 프로바이더(OpenAI · Claude · Gemini · OpenAI 호환 커스텀) 가사 한국어 AI 번역 클라이언트 및 Windows DPAPI 암호화 API 키 저장(`ai_keys.dat`) |
| `src-tauri/src/tray.rs` | 시스템 트레이 아이콘 및 아이콘에 포인터를 올릴 때 준비하는 팝업 메뉴 |
| `src-tauri/src/taskbar.rs` | Windows 작업 표시줄 썸네일 미리보기·재생 컨트롤 버튼(`ITaskbarList3`) 및 동적 창 제목 |
| `src-tauri/src/suspend.rs` | WebView2 보안 설정, 비활성 시 메모리 절약, 최소화 시 일시 중지 및 트레이·미니 모드의 화면 해제와 복원 |
| `src-tauri/src/background.rs` `src-tauri/src/background_queue.rs` | 메인 화면이 없을 때의 재생목록, 자동 재생·반복, 미디어 키 및 재생 위치 복원 |
| `src-tauri/src/audio/` | 네이티브 Rust 오디오 엔진(`engine.rs`, `eq.rs`, `resolver.rs`, `cipher.rs`, `http_source.rs`, `opus_decoder.rs`, `smtc.rs`, `tracking.rs`) |
| `src-tauri/src/audio/airplay/` | 네이티브 AirPlay 2 스택(DNS-SD 탐색·기기 분류, SRP/HAP 페어링, RTSP, PTP/NTP 클록, RTP 전송, DACP/MediaRemote 원격 제어) |
| `src-tauri/src/innertube.rs` | InnerTube API 클라이언트(`WEB_REMIX` / `WEB`), `SAPISIDHASH` 인증 헤더 및 쿠키 자동 병합 |
| `src-tauri/src/music.rs` | 홈 추천, 둘러보기, 아티스트·앨범·플레이리스트 검색/상세, 플레이리스트 이어받기, 보관함, 재생 기록, 곡 메뉴, 동적 목록(`upNext`) |
| `src-tauri/src/library.rs` | 좋아요·싫어요, 보관함 저장, 구독·피드백, 플레이리스트 생성·수정·삭제·곡 추가/제거/순서 변경 |
| `src-tauri/src/lyrics_providers.rs` | 다중 가사 제공자(YouTube Music, LRCLIB, NetEase Cloud Music, QQ Music) 병렬 검색·조회 및 LRC 정규화 |
| `src-tauri/src/songs.rs` `search.rs` `track_info.rs` `oembed.rs` `lrclib.rs` `music_lyrics.rs` | 곡 검색, 자동 생성 음원 정보(oEmbed + InnerTube), LRCLIB·YouTube Music 가사 조회 |
| `src-tauri/src/db.rs` `lyrics_store.rs` `lyrics.rs` `cache.rs` | SQLite(`rusqlite` WAL 모드): 가사, 번역, 가사 변경 기록, 7일 조회 캐시 |
| `src/lib/` | Tauri IPC 브리지(`bridge.ts`), API 래퍼(`api.ts`), 설정·이퀄라이저(`settings.ts`), AI 번역(`aiTranslate.ts`), AirPlay 상태(`airplay.ts`), 앱 업데이트 상태(`updater.ts`), 큐·플레이어 상태 |
| `src/router.tsx` | History API 기반 단일 문서 라우팅(최근 5개 페이지 상태 유지) 및 재생 패널 경로(`/play/:videoId`) |
| `src/pages/` | 홈, 둘러보기, 검색, 보관함, 앨범·플레이리스트, 아티스트, 재생 기록, 가사가 있는 곡, 재생 화면 |
| `src/components/` | 하단 미니 바, 확장 재생 패널(AirPlay 팝오버·다중 가사 검색·싱크/AI 번역 편집기), 상단 바·설정 드릴다운(`AirPlay 출력`·`재생`·`AI 번역`·`Google 계정`·`단축키`·`정보` 및 자동 업데이트 메뉴), 사이드 패널, 컨텍스트 메뉴 |
| `mini.html` `mini-queue.html` `src/mini/` | 플로팅 항상 위 미니 플레이어 및 분리형 위/아래 자동 배치 재생목록 창 |
| `tray.html` `src/tray/` | 트레이 우클릭 프레임리스 팝업 메뉴 화면 |

</details>

<details>
<summary><strong>🔒 네트워크 통신 및 로컬 데이터 저장 위치</strong></summary>

MeloDesk 자체의 원격 텔레메트리·분석·크래시 리포팅 서버는 존재하지 않으며, 사용자가 기능을 사용할 때 아래의 외부 엔드포인트 또는 로컬 네트워크와만 통신합니다.

| 대상 서비스 | 접속 엔드포인트 | 용도 및 전송 정보 |
| --- | --- | --- |
| **YouTube Music / YouTube / Google** | `music.youtube.com`, `www.youtube.com`, `*.googlevideo.com`, `s.ytimg.com`, `i.ytimg.com`, `*.googleusercontent.com`, `*.ggpht.com`, `accounts.google.com` (로그인 시) | 스트리밍 오디오 재생, InnerTube API(탐색·검색·보관함·플레이리스트·재생 기록/통계), oEmbed 메타데이터, 앨범 아트, 플레이어 스크립트(`base.js`), Google 로그인 세션 |
| **LRCLIB** | `lrclib.net` | 가사 검색 및 조회 시 곡 제목·아티스트·검색어 전송 (`User-Agent: MeloDesk/<버전>`, Google 계정 쿠키 미전송) |
| **NetEase Cloud Music** | `music.163.com` | 가사 검색 창에서 검색 시 병렬 조회(검색어 및 곡 ID 전송, Google 계정 쿠키 미전송) |
| **QQ Music** | `c.y.qq.com` | 가사 검색 창에서 검색 시 병렬 조회(검색어 및 곡 ID 전송, Google 계정 쿠키 미전송) |
| **GitHub Releases (앱 업데이트)** | `api.github.com`, `github.com`, `*.githubusercontent.com` | 앱 실행 시 1회 백그라운드 또는 설정의 `정보` 메뉴에서 최신 릴리즈를 확인하고, 사용자가 업데이트를 요청하면 `SHA256SUMS.txt`와 `MeloDesk.exe`를 다운로드합니다(Google 계정 쿠키 미전송). |
| **AI 가사 번역 (선택)** | `api.openai.com`, `api.anthropic.com`, `generativelanguage.googleapis.com` 또는 사용자가 지정한 커스텀 OpenAI 호환 주소 | 사용자가 API 키를 등록하고 가사 번역 창에서 `AI 번역`·`연결 테스트`·`목록 새로고침`을 직접 실행할 때만 곡 제목·아티스트·가사 줄을 전송합니다(Google 계정 쿠키 미전송, 리다이렉트 차단). |
| **선택적 로컬 `yt-dlp` 폴백** | 사용자 PC에 설치된 `yt-dlp` 실행 파일 (선택) | 내장 스트림 해석이 실패하고 PC에 `yt-dlp`가 설치된 경우에만 보조 실행됩니다. 로그인된 쿠키가 필요하면 `%LOCALAPPDATA%\MeloDesk`에 임시 Netscape 쿠키 파일을 생성해 전달하며, 실행 종료 즉시 자동 삭제합니다. |
| **AirPlay 2 (로컬 LAN)** | 동일 로컬 네트워크(LAN) 내 기기 | mDNS/DNS-SD 탐색, HAP/RTSP, PTP/NTP, 암호화 RTP 오디오 송출, DACP 원격 제어를 로컬 네트워크 내부에서만 수행합니다. |

**로컬 데이터 저장 위치**:

| 무엇 | 어디 |
| --- | --- |
| 암호화된 YouTube Music 로그인 쿠키(Windows DPAPI) | `%APPDATA%\MeloDesk\account_cookies.dat` |
| 암호화된 AI 번역 API 키 및 모델 설정(Windows DPAPI) | `%APPDATA%\MeloDesk\ai_keys.dat` |
| 가사, 번역, 가사 변경 기록, YouTube 조회 캐시(7일) | `%APPDATA%\MeloDesk\lyrics.db` |
| 마지막 메인 창 위치·크기·최대화 상태 및 미니 플레이어 위치·너비 | `%APPDATA%\MeloDesk\window_state.json` |
| 메인 화면을 내린 상태에서 앱을 종료하면 남기는 재생목록·위치·음량(다음 실행 시 복원 후 삭제) | `%APPDATA%\MeloDesk\background_playback.json` |
| 미니 플레이어와 분리형 재생목록 전용 WebView2 프로필 | `%LOCALAPPDATA%\MeloDesk\compact` |
| AirPlay 2 클라이언트 식별자(무작위 생성) | `%APPDATA%\MeloDesk\airplay_device_id.txt` |
| Google 로그인 창 격리 WebView2 프로필 | `%APPDATA%\MeloDesk\Partitions\music-account` |
| AirPlay 2 진단 로그(최대 512 KiB 순환) | `%LOCALAPPDATA%\MeloDesk\airplay.log` 및 `airplay.log.old` |
| YouTube 플레이어 cipher 스크립트 검증 캐시 (`melodesk-basejs-*.js`) | `%LOCALAPPDATA%\MeloDesk\cache\` |
| 앱 내 업데이트 다운로드 및 무결성 검증 임시 폴더(적용 후 자동 정리) | `%LOCALAPPDATA%\MeloDesk\updates\` |
| 검색 기록, 현재 재생목록, 재생 위치, 앱 설정(품질·크로스페이드·EQ·AirPlay 지연), 음량·음소거 | WebView2 `localStorage` (`%LOCALAPPDATA%\com.melodesk.desktop`) |
| 좋아요, 플레이리스트, 보관함, 재생 기록 | 연결한 YouTube Music 계정 |

> [!TIP]
> - **AirPlay 로그 공유 시 주의**: `airplay.log`에는 암호화 키나 계정 쿠키가 기록되지 않지만, 로컬 LAN IP 주소·포트·DACP ID 및 스피커 이름이 포함될 수 있습니다. 이슈 제보 전 민감한 로컬 네트워크 정보를 먼저 마스킹해 주세요.
> - **`localStorage` 키 호환성**: 비민감 UI 및 재생 상태는 하위 호환성을 위해 `lyrics-player:*` 접두사를 유지합니다. 인증 쿠키나 민감한 자격 증명은 `localStorage`에 저장되지 않습니다.

</details>

---

<sub>MeloDesk는 독립적으로 개발된 비공식 서드파티 데스크톱 클라이언트이며, Google / YouTube / YouTube Music, Apple / AirPlay / HomePod, NetEase, Tencent 및 각 권리자와 제휴하거나 공식 보증을 받지 않습니다. 소스 코드는 <a href="./LICENSE">MIT License</a>로 배포되며, 오픈소스 고지는 <a href="./THIRD_PARTY_NOTICES.md">THIRD_PARTY_NOTICES.md</a>를 참고해 주세요.</sub>
