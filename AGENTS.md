# MeloDesk UI 작업

- 화면·스타일·상호작용을 변경하기 전에 [디자인 시스템](docs/design-system/DESIGN.md)의 **작업별 진입점**에서 관련 구현과 규칙을 확인한다. 전역 토큰은 [src/globals.css](src/globals.css), 공용 UI는 [src/components](src/components/)를 재사용한다.
- 공용 디자인 계약을 바꾸면 `docs/design-system/`의 `DESIGN.md`와 해당 시각 예시를 함께 갱신한다. `npm run design`으로 `index.html`을 다시 생성하고 브라우저에서 직접 연다. 생성된 HTML 대신 Markdown과 [예시 원본](docs/design-system/main.tsx)을 편집한다. 변경한 실제 앱 화면은 별도로 확인한다.
