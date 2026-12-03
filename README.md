<div align="center">

<a href="https://github.com/maynut02/MeloDesk/releases/latest">
  <img src="./assets/readme/hero.webp" alt="MeloDesk — 가사·번역·AirPlay 2를 품은 Windows용 경량 YouTube Music 데스크톱 플레이어" width="100%" />
</a>

<br />
<br />

<p>
  <a href="https://github.com/maynut02/MeloDesk/actions/workflows/ci.yml">
    <img src="https://github.com/maynut02/MeloDesk/actions/workflows/ci.yml/badge.svg" alt="CI" />
  </a>
  <a href="https://github.com/maynut02/MeloDesk/releases/latest">
    <img src="https://img.shields.io/github/v/release/maynut02/MeloDesk?label=release&color=ef4da8" alt="Latest Release" />
  </a>
  <a href="#download">
    <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20(x64)-0078D4" alt="Windows x64" />
  </a>
  <a href="./LICENSE">
    <img src="https://img.shields.io/badge/license-MIT-8b5cf6" alt="MIT License" />
  </a>
</p>

<p>
  <a href="#preview">미리보기</a>
  &nbsp;·&nbsp;
  <a href="#features">주요 기능</a>
  &nbsp;·&nbsp;
  <a href="#download">다운로드</a>
  &nbsp;·&nbsp;
  <a href="#docs">개발 및 문서</a>
</p>

</div>

<br />

<a id="preview"></a>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/section-preview-dark.webp" />
  <source media="(prefers-color-scheme: light)" srcset="./assets/readme/section-preview-light.webp" />
  <img alt="01 미리보기" src="./assets/readme/section-preview-dark.webp" width="100%" />
</picture>

<br />

<div align="center">
  <img src="./assets/screenshots/home.webp" alt="MeloDesk 메인 화면 — 홈 추천, 고정형 재생목록, 실시간 가사 미니 바" width="100%" />
  <p><sub><strong>메인 화면</strong> · 홈 추천 · 사이드바 &amp; 현재 재생목록 · 실시간 가사 미니 바</sub></p>
</div>

<br />

<div align="center">
  <img src="./assets/screenshots/player-lyrics.webp" alt="MeloDesk 확장 재생 및 실시간 싱크 가사 화면" width="100%" />
  <p><sub><strong>확장 재생 &amp; 싱크 가사</strong> · 앨범 아트 기반 배경색 · 실시간 싱크 가사·번역 · AirPlay 출력 전환</sub></p>
</div>

<br />

<div align="center">
  <img src="./assets/screenshots/mini-player.webp" alt="MeloDesk 플로팅 미니 플레이어 및 분리형 재생목록" width="520" />
  <p><sub><strong>플로팅 미니 플레이어 (<code>Alt+M</code>)</strong> · Windows 11 네이티브 Gaussian Blur · 위/아래 자동 배치 분리형 재생목록 (<code>Q</code>)</sub></p>
</div>

<br />

<a id="features"></a>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/section-features-dark.webp" />
  <source media="(prefers-color-scheme: light)" srcset="./assets/readme/section-features-light.webp" />
  <img alt="02 주요 기능" src="./assets/readme/section-features-dark.webp" width="100%" />
</picture>

<br />

- **🎵 YouTube Music 네이티브 탐색 및 보관함 관리**
  연결한 Google 계정의 홈 추천, 둘러보기, 검색(자동완성·검색 기록), 보관함, 좋아요·싫어요, 플레이리스트 생성·편집·순서 변경, 아티스트·앨범, 재생 기록, 동적 목록(`upNext`)을 앱 안에서 바로 다룹니다.

- **⚡ 네이티브 Rust 오디오 엔진**
  숨겨진 브라우저 없이 Rust에서 직접 스트림을 해석(QuickJS 샌드박스 cipher + 선택적 로컬 `yt-dlp` 폴백)하고 디코딩(`Symphonia` + `opus-pure`, 256kbps Premium Opus 774 / AAC 141 포함)해 WASAPI로 출력합니다. 오디오 품질 3단계, 듀얼 덱 크로스페이드, `loudnessDb` 음량 평준화, 5밴드 그래픽 EQ, Windows SMTC 연동을 지원합니다.

- **📡 네이티브 AirPlay 2 무선 출력**
  Windows DNS-SD 자동 탐색 및 9종 기기 아이콘 표시, HAP 암호화 RTSP + ChaCha20-Poly1305 RTP 스트리밍, PTP(IEEE 1588) 클록 동기화 및 8단계 지연 설정, 앱 ↔ 기기 양방향 볼륨 동기화와 HomePod 터치·원격 제어를 제공합니다.

- **🪟 플로팅 미니 플레이어 & 분리형 재생목록 (`Alt+M`)**
  Windows 11 네이티브 Gaussian Blur(`Windows.UI.Composition`)가 적용된 항상 위 알약 플레이어(좌우 리사이즈 360~720px, 실시간 싱크 가사, 호버 재생·모핑 볼륨바)와 화면 여유 공간에 따라 위/아래로 자동 배치되는 분리형 재생목록(`Q`)을 지원합니다.

- **📝 다중 가사 제공자 & 인터랙티브 싱크 편집기**
  YouTube Music · LRCLIB · NetEase · QQ Music 병렬 검색과 로컬 SQLite 캐싱을 제공하며, LRC/일반 가사 편집, 실시간 탭 싱크 입력, 전체 오프셋 보정, 줄별 번역(`T`), 변경 기록 조회·복원을 지원합니다.

- **🪶 저메모리 트레이 & 인앱 자동 업데이트**
  최소화·트레이 숨김 시 WebView2 `TrySuspend()` 저메모리 모드로 백그라운드 재생을 유지하며, Windows DPAPI 암호화 쿠키 영구 저장, 앱 시작 시 자동 업데이트 감지·`SHA256SUMS.txt` 상수 시간 무결성 검증·단일 실행 파일 자동 교체를 지원합니다.

<br />

<a id="download"></a>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/section-download-dark.webp" />
  <source media="(prefers-color-scheme: light)" srcset="./assets/readme/section-download-light.webp" />
  <img alt="03 다운로드 및 실행" src="./assets/readme/section-download-dark.webp" width="100%" />
</picture>

<br />

<a href="https://github.com/maynut02/MeloDesk/releases/latest">
  <img src="./assets/readme/download-banner.webp" alt="MeloDesk.exe 최신 버전 다운로드" width="100%" />
</a>

<br />
<br />

- **배포 파일**: [GitHub Releases](https://github.com/maynut02/MeloDesk/releases/latest)에서 단일 실행 파일(`MeloDesk.exe`)과 체크섬(`SHA256SUMS.txt`)을 제공합니다.
- **요구 사항**: Windows 10 / 11 (64-bit) · Microsoft Edge WebView2 Runtime (Windows 11 기본 포함) · AirPlay 2 사용 시 동일 로컬 네트워크(LAN) 연결

> [!NOTE]
> **Windows SmartScreen 안내**: 별도의 상용 코드 서명 인증서 없이 GitHub Actions에서 오픈소스 소스 코드로부터 직접 빌드됩니다. 처음 실행 시 "Windows의 PC 보호" 안내가 표시되면 **추가 정보 → 실행**을 선택해 주세요.

<br />

<a id="docs"></a>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/section-docs-dark.webp" />
  <source media="(prefers-color-scheme: light)" srcset="./assets/readme/section-docs-light.webp" />
  <img alt="04 개발 및 기술 문서" src="./assets/readme/section-docs-dark.webp" width="100%" />
</picture>

<br />

<details>
<summary><strong>🛠️ 개발, 빌드 및 릴리즈 가이드</strong></summary>

<br />

**개발·빌드 환경**: Node.js 22 이상 · Rust 안정 버전(MSVC toolchain 및 Visual Studio C++ Build Tools)

```bash
npm install
npm run tauri:dev      # 개발: Vite HMR + Tauri 실행 (F12로 개발자 도구)
npm run build          # 타입 검사(tsc) 후 dist/에 프론트엔드 빌드
npm run tauri:build    # 릴리즈 단일 실행 파일 생성 (src-tauri/target/release/melodesk.exe)
```

**코드 검증**:

```bash
npm run typecheck
npm run lint
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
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

<br />

| 위치 | 하는 일 |
| --- | --- |
| `src-tauri/src/lib.rs` | Tauri v2 앱 초기화, 단일 인스턴스 잠금, 커스텀 프레임리스 창(`#12141c`, 최소 480×600), HTTP 보안 리다이렉트 정책, 닫기 시 트레이 전환 |
| `src-tauri/src/ipc.rs` | IPC 디스패처(`ipc_call`) — 곡·가사·YouTube Music·보관함·오디오·AirPlay·계정·업데이트·창 제어 채널의 인자 검증 및 `{ ok, value \| error }` 반환 |
| `src-tauri/src/updater.rs` | GitHub Releases 최신 버전 확인, `SHA256SUMS.txt` 상수 시간 무결성 검증 및 단일 실행 파일 인앱 자동 교체 업데이트 |
| `src-tauri/src/window_mode.rs` | 메인 창 ↔ 플로팅 미니 플레이어(`mini-player`) 전환, 분리형 `mini-queue` 위/아래 자동 배치·동기화, `window_state.json` 좌표·크기 저장 |
| `src-tauri/src/mini_backdrop.rs` | Windows 11 네이티브 `Windows.UI.Composition` + D2D1 Gaussian Blur 배경(미니 플레이어 알약·큐 패널) |
| `src-tauri/src/account.rs` | 격리된 Google 로그인 WebView2 창, Windows DPAPI 암호화 쿠키 영구 저장(`account_cookies.dat`) 및 로그아웃 세션 정리 |
| `src-tauri/src/tray.rs` | 시스템 트레이 아이콘 및 사전 예열(pre-warmed) 프레임리스 트레이 팝업 메뉴 |
| `src-tauri/src/suspend.rs` | WebView2 보안 설정(권한 차단, 외부 링크 허용 목록, 다운로드 차단) 및 최소화/트레이 시 `TrySuspend()` 저메모리 모드 |
| `src-tauri/src/audio/` | 네이티브 Rust 오디오 엔진(`engine.rs`, `eq.rs`, `resolver.rs`, `cipher.rs`, `http_source.rs`, `opus_decoder.rs`, `smtc.rs`, `tracking.rs`) |
| `src-tauri/src/audio/airplay/` | 네이티브 AirPlay 2 스택(DNS-SD 탐색·기기 분류, SRP/HAP 페어링, RTSP, PTP/NTP 클록, RTP 전송, DACP/MediaRemote 원격 제어) |
| `src-tauri/src/innertube.rs` | InnerTube API 클라이언트(`WEB_REMIX` / `WEB`), `SAPISIDHASH` 인증 헤더 및 쿠키 자동 병합 |
| `src-tauri/src/music.rs` | 홈 추천, 둘러보기, 아티스트·앨범·플레이리스트 검색/상세(최대 2,000곡), 보관함, 재생 기록, 곡 메뉴, 동적 목록(`upNext`) |
| `src-tauri/src/library.rs` | 좋아요·싫어요, 보관함 저장, 구독·피드백, 플레이리스트 생성·수정·삭제·곡 추가/제거/순서 변경 |
| `src-tauri/src/lyrics_providers.rs` | 다중 가사 제공자(YouTube Music, LRCLIB, NetEase Cloud Music, QQ Music) 병렬 검색·조회 및 LRC 정규화 |
| `src-tauri/src/songs.rs` `search.rs` `track_info.rs` `oembed.rs` `lrclib.rs` `music_lyrics.rs` | 곡 검색, 자동 생성 음원 정보(oEmbed + InnerTube), LRCLIB·YouTube Music 가사 조회 |
| `src-tauri/src/db.rs` `lyrics_store.rs` `lyrics.rs` `cache.rs` | SQLite(`rusqlite` WAL 모드): 가사, 번역, 가사 변경 기록, 7일 조회 캐시 |
| `src/lib/` | Tauri IPC 브리지(`bridge.ts`), API 래퍼(`api.ts`), 설정·이퀄라이저(`settings.ts`), AirPlay 상태(`airplay.ts`), 앱 업데이트 상태(`updater.ts`), 큐·플레이어 상태 |
| `src/router.tsx` | History API 기반 단일 문서 라우팅(최근 5개 페이지 상태 유지) 및 재생 패널 경로(`/play/:videoId`) |
| `src/pages/` | 홈, 둘러보기, 검색, 보관함, 앨범·플레이리스트, 아티스트, 재생 기록, 가사가 있는 곡, 재생 화면 |
| `src/components/` | 하단 미니 바, 확장 재생 패널(AirPlay 팝오버·다중 가사 검색·싱크/번역 편집기), 상단 바·설정 드릴다운(`AirPlay 출력`·`재생`·`Google 계정`·`단축키`·`정보` 및 자동 업데이트 메뉴), 사이드 패널, 컨텍스트 메뉴 |
| `mini.html` `mini-queue.html` `src/mini/` | 플로팅 항상 위 미니 플레이어 및 분리형 위/아래 자동 배치 재생목록 창 |
| `tray.html` `src/tray/` | 트레이 우클릭 프레임리스 팝업 메뉴 화면 |

</details>

<details>
<summary><strong>🔒 네트워크 통신 및 로컬 데이터 저장 위치</strong></summary>

<br />

MeloDesk 자체의 원격 텔레메트리·분석·크래시 리포팅 서버는 존재하지 않으며, 사용자가 기능을 사용할 때 아래의 외부 엔드포인트 또는 로컬 네트워크와만 통신합니다.

| 대상 서비스 | 접속 엔드포인트 | 용도 및 전송 정보 |
| --- | --- | --- |
| **YouTube Music / YouTube / Google** | `music.youtube.com`, `www.youtube.com`, `*.googlevideo.com`, `s.ytimg.com`, `i.ytimg.com`, `*.googleusercontent.com`, `*.ggpht.com`, `accounts.google.com` (로그인 시) | 스트리밍 오디오 재생, InnerTube API(탐색·검색·보관함·플레이리스트·재생 기록/통계), oEmbed 메타데이터, 앨범 아트, 플레이어 스크립트(`base.js`), Google 로그인 세션 |
| **LRCLIB** | `lrclib.net` | 가사 검색 및 조회 시 곡 제목·아티스트·검색어 전송 (`User-Agent: MeloDesk/0.1.0`, Google 계정 쿠키 미전송) |
| **NetEase Cloud Music** | `music.163.com` | 가사 검색 창에서 검색 시 병렬 조회(검색어 및 곡 ID 전송, Google 계정 쿠키 미전송) |
| **QQ Music** | `c.y.qq.com` | 가사 검색 창에서 검색 시 병렬 조회(검색어 및 곡 ID 전송, Google 계정 쿠키 미전송) |
| **GitHub Releases (앱 업데이트)** | `api.github.com`, `github.com`, `*.githubusercontent.com` | 앱 실행 시 1회 백그라운드 또는 설정의 `정보` 메뉴에서 최신 릴리즈를 확인하고, 사용자가 업데이트를 요청하면 `SHA256SUMS.txt`와 `MeloDesk.exe`를 다운로드합니다(Google 계정 쿠키 미전송). |
| **선택적 로컬 `yt-dlp` 폴백** | 사용자 PC에 설치된 `yt-dlp` 실행 파일 (선택) | 내장 스트림 해석이 실패하고 PC에 `yt-dlp`가 설치된 경우에만 보조 실행됩니다. 로그인된 쿠키가 필요하면 `%LOCALAPPDATA%\MeloDesk`에 임시 Netscape 쿠키 파일을 생성해 전달하며, 실행 종료 즉시 자동 삭제합니다. |
| **AirPlay 2 (로컬 LAN)** | 동일 로컬 네트워크(LAN) 내 기기 | mDNS/DNS-SD 탐색, HAP/RTSP, PTP/NTP, 암호화 RTP 오디오 송출, DACP 원격 제어를 로컬 네트워크 내부에서만 수행합니다. |

**로컬 데이터 저장 위치**:

| 무엇 | 어디 |
| --- | --- |
| 암호화된 YouTube Music 로그인 쿠키(Windows DPAPI) | `%APPDATA%\MeloDesk\account_cookies.dat` |
| 가사, 번역, 가사 변경 기록, YouTube 조회 캐시(7일) | `%APPDATA%\MeloDesk\lyrics.db` |
| 마지막 메인 창 위치·크기·최대화 상태 및 미니 플레이어 위치·너비 | `%APPDATA%\MeloDesk\window_state.json` |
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
