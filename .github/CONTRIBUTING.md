# MeloDesk 기여 가이드

MeloDesk에 관심을 가져 주셔서 감사합니다! 버그 제보, 기능 제안, Pull Request 모두 환영합니다.

## 개발 환경

- Windows 10 / 11 (x64)
- Node.js 22 이상
- Rust 안정 버전 (MSVC toolchain 및 Visual Studio C++ Build Tools)
- Microsoft Edge WebView2 Runtime

## 로컬 실행

```bash
npm install
npm run tauri:dev
```

## PR 제출 전 검증

변경 사항을 제출하기 전에 아래 명령이 모두 오류·경고 없이 통과하는지 확인해 주세요.

```bash
npm run typecheck
npm run lint
npm run build
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

## 기여 원칙

- 큰 구조 변경이나 새 기능은 먼저 Issue로 방향을 공유해 주세요.
- 불필요한 포맷팅 변경이나 무관한 파일 수정은 분리해 주세요.
- 보안과 직결되는 영역(인증 쿠키, WebView2 네비게이션/권한, AirPlay 파서, 외부 URL 요청)을 수정할 경우 반드시 단위 테스트를 함께 추가해 주세요.
- 이 저장소에 제출된 기여는 프로젝트의 [MIT License](../LICENSE)에 따라 배포되는 것에 동의하는 것으로 간주합니다.
