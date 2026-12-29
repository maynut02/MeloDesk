# MeloDesk Design System (`DESIGN.md`)

**AI 작업 순서**: 아래 표에서 작업에 맞는 원본을 먼저 열고, 관련 절과 공통 접근성 규칙(§7)을 읽습니다. 변경 후 §10을 확인합니다. 이 문서는 **선택 기준**, [globals.css](../../src/globals.css)는 **전역 토큰 값**, 각 TSX와 CSS Module은 **API·상태·예외**의 기준입니다. 값이 다르면 현재 구현을 확인하고 문서를 맞춥니다. 예외가 필요하면 사용처에 이유를 남깁니다.

**시각 가이드**: 같은 폴더의 [index.html](index.html)을 브라우저에서 직접 엽니다. 앱과 별개로 동작하며 인터넷 연결이나 개발 서버가 필요 없습니다. [예시 원본](main.tsx)은 앱의 CSS와 컴포넌트를 가져옵니다. 반대로 앱에서 가이드를 가져오거나 예시 앨범의 색을 상수로 옮기지 않습니다.

**갱신**: 아래 코드 경로는 저장소 루트 기준입니다. 이 문서, 예시, 공용 UI 또는 토큰을 바꾼 뒤 루트에서 `npm run design`을 실행해 `docs/design-system/index.html`을 다시 생성합니다. 생성된 파일은 직접 편집하지 않습니다.

### 작업별 진입점

| 만들려는 UI | 먼저 재사용할 원본 | 선택 기준 |
|---|---|---|
| 버튼·입력 줄 | [Button.module.css](../../src/components/Button.module.css), [ButtonGroup.module.css](../../src/components/ButtonGroup.module.css), [NewPlaylistForm](../../src/components/tracks/NewPlaylistForm.tsx) | 텍스트는 `.pill`, 그 자리의 주 동작 하나만 `.primary`, 보조는 `.quiet`, 되돌릴 수 없는 동작은 `.danger`. 붙는 요소는 `.group` 안에 한 줄로 배치 (§2) |
| 아이콘·토글 | [icons](../../src/components/icons.tsx), [IconSwap](../../src/components/IconSwap.tsx), [PlaybackButton](../../src/components/player/PlaybackButton.tsx) | `.icon` + `aria-label`. 단독이면 `.filled`, 보조면 `.muted`. 켜짐은 `aria-pressed`, 패널 열림은 `aria-expanded`. 말풍선은 `data-tooltip=""` (§3·6) |
| 탭 전환 | [SegmentedTabs](../../src/components/SegmentedTabs.tsx) | `options`, `value`, `onChange`, `label` 전달. `idPrefix` 사용 시 패널은 `id="{접두사}-{값}-panel"`과 `aria-labelledby="{접두사}-{값}"`로 연결. 방향키·Home·End는 컴포넌트가 처리 |
| 곡 목록·로딩 | [TrackList](../../src/components/tracks/TrackList.tsx), [SkeletonRows](../../src/components/tracks/SkeletonRows.tsx), [Cover](../../src/components/music/Cover.tsx) | 일반 목록은 기본 크기, 큐는 `compact`. 재생 중인 줄은 `aria-current`. 줄 전체와 끝 동작은 **형제 버튼**. 로딩·표지 실패에도 줄 높이 유지 (§2·5·8) |
| 메뉴·팝오버 | [useMenu](../../src/components/topbar/useMenu.ts), [useFloating](../../src/components/topbar/useFloating.ts), [TopBar.module.css](../../src/components/topbar/TopBar.module.css) | 메뉴 키보드 이동은 `useMenu`, 최상위 층 위치·닫힘은 `useFloating`과 [placeMenu](../../src/components/topbar/floatingPlace.ts). 닫을 때 트리거에 초점 복귀 (§4·6·9) |
| 편집·확인 창 | [Dialog / DialogFooter](../../src/components/Dialog.tsx), [Dialog.module.css](../../src/components/Dialog.module.css) | `title` 또는 `song` 중 하나. 긴 내용은 `DialogList` / `DialogTextarea`. `unsaved`는 닫기 전, `confirm`은 저장 전 확인 (§7·9) |
| 결과 안내·오류 | [showToast](../../src/lib/toast.ts), [ToastLayer](../../src/components/Toast.tsx), [TooltipLayer](../../src/components/Tooltip.tsx) | 일시적 결과는 `showToast(message, { tone: "error" })` 등으로 알림. 입력을 고쳐야 하는 오류는 폼 안에도 표시. 루트 레이어를 화면마다 중복 생성하지 않음 (§7) |
| 배경·재생 화면 | [palette](../../src/lib/palette.ts), [Backdrop](../../src/components/player/Backdrop.tsx), [NowPlayingSheet](../../src/components/player/NowPlayingSheet.tsx), [usePlaybackClock](../../src/components/player/usePlaybackClock.ts) | 배경색과 패널색을 구분. 재생 위치는 필요한 주기의 구독만 사용 (§4·5) |
| 창 크기·도킹 | [sidePanels](../../src/lib/sidePanels.ts), [PageScroll](../../src/components/PageScroll.tsx), [SidePanel.module.css](../../src/components/side/SidePanel.module.css) | 기존 미디어 쿼리와 `--page-*` 사용. 별도 창은 [미니](../../src/mini/MiniApp.tsx)·[트레이](../../src/tray/TrayMenu.tsx) 진입점도 확인 (§9) |

### 최소 구현 예시

```tsx
import button from "@/components/Button.module.css";
import { HeartIcon } from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";

function LikeToggle({ liked, onToggle }: { liked: boolean; onToggle: () => void }) {
  return (
    <button type="button" className={`${button.icon} ${button.muted}`}
      aria-label="좋아요" aria-pressed={liked} data-tooltip="" onClick={onToggle}>
      <IconSwap active={liked} on={<HeartIcon solid />} off={<HeartIcon />} />
    </button>
  );
}
```

- 배치·크기만 사용처 CSS에서 조절합니다(`--button-size`, `--button-icon`, `--button-pad`). 공용 버튼의 호버·눌림·고대비 스타일을 복제하지 않습니다.
- 조작 불가는 보통 `disabled`로 표시합니다. 화살표로 지나갈 메뉴 항목 등 `aria-disabled`만 쓰는 경우에는 실행도 직접 막습니다.
- 새 전역 토큰은 기존 역할로 표현할 수 없고 여러 사용처가 공유할 때만 추가합니다. 한 화면만의 값은 해당 모듈에 둡니다. 공용 계약을 바꾸면 관련 예시와 §10 검증 범위도 함께 갱신합니다.

---

## 1. 핵심 철학

- **경량 네이티브 감각**: 외부 UI 프레임워크 없이 순수 CSS Modules + 네이티브 `<dialog>` / `popover="manual"` / `<input type="range">` / Web Animations API(WAAPI)로 구축합니다.
- **테두리 없는 유리(Borderless Glass) + 고대비 경계 분리**: 일반 다크 화면에서는 1px 테두리 대신 OKLCH 반투명 표면과 하향 그림자로 층위를 표현하고, `prefers-contrast: more` 및 Windows 고대비(`forced-colors: active`)에서만 명시적 경계와 시스템 색상을 세웁니다.
- **감각적 미디어 모션 + 키보드 즉각성**: 음악 플레이어 특유의 생동감 있는 공간 모션(스프링 펼침 메뉴 `.morph`, 블러-포커스 `.reveal`, `IconSwap` 모핑, 미니 플레이어 `shape()` 시크바/음량바 모핑, 가사 깊이감 블러 및 상시 간주 `...`, 시트 펼침/접힘, FLIP 재배치)을 살리되, 키보드 목록 탐색(`aria-selected="true"`)과 `<Activity>` 캐시 라우트 전환은 `0ms` 즉각 응답으로 마찰을 없앱니다.

---

## 2. 동심원 반지름 & 기하 규칙 (Concentric Radii)

둥근 요소 안에 또 다른 둥근 요소가 중첩될 때는 모서리 간격이 일정하게 유지되도록 **항상 동심원 공식**을 적용합니다.

```text
R_outer = R_inner + padding
```

| 토큰 / 규칙 | 값 | 용도 |
|---|---|---|
| `--control-size` | `2.5rem` (40px) | 원형 버튼, 알약 버튼, 검색칸, 입력칸 표준 높이 |
| `--control-radius` | `calc(var(--control-size) / 2)` (`1.25rem`) | 조작 요소 기본 반지름 |
| `--panel-pad` | `0.375rem` (6px) | 펼침 메뉴·검색 패널·옆 패널 내부 여백 (패널 반지름 = `--control-radius + --panel-pad`) |
| `--thumb-radius` | `0.75rem` (12px) | 썸네일·대화상자 내부 카드 반지름 |
| `--row-pad` | `0.5rem` (8px) | 트랙 줄 안쪽 여백 |
| `--row-radius` | `calc(var(--thumb-radius) + var(--row-pad))` (`1.25rem`) | 트랙 줄 반지름 (`--control-radius`와 일치) |
| `Dialog` 반지름 | `calc(var(--inner-radius) + var(--pad))` | `--inner-radius: var(--thumb-radius)`, `--pad: 1rem` |

- **`ButtonGroup` 모서리 규칙 (`ButtonGroup.module.css`)**: 이어진 버튼 묶음의 바깥 모서리는 `999px` 대신 실제 값 `--outer: var(--control-radius)`를, 맞닿는 안쪽 모서리는 `--inner: calc(var(--outer) / 3)`를 명시합니다. (`999px`을 섞으면 브라우저 반지름 축소 비율 계산으로 안쪽 모서리가 `0`에 가깝게 뭉개집니다.)
- **1px 줄 간격 DPI 규칙 (`--row-gap: 1px`)**: 인접한 목록 줄·메뉴 항목 사이는 아래 줄의 투명 상단 테두리(`border-top: var(--row-gap) solid transparent`) + `background-clip: padding-box`로 벌립니다. 125%·150% Windows 배율에서도 균일한 1 물리 픽셀을 유지하며, 포인터가 줄 사이를 지날 때 호버가 끊기지 않습니다.

---

## 3. 4px 간격 격자, 타이포그래피 & 아이콘

### 간격 격자 (`globals.css`)
- 기본 단위는 **`0.25rem` (4px) 배수**: `0.25`, `0.5`, `0.75`, `1`, `1.25`, `1.5`, `2`, `2.5rem`.
- `1rem` 미만의 밀집 구간에 한해 **2px 보조 단계**(`0.125`, `0.375`, `0.625rem`)를 허용합니다. `1rem` 이상에는 사용하지 않습니다.
- 동심원 모서리를 이루는 컨테이너의 바깥 여백은 상하·좌우를 동일하게 맞춥니다.

### 일반 6단계 + 가사 전용 1단계 (`globals.css`)
모든 창은 `globals.css`의 글꼴 순서를 상속합니다. 기본은 `Pretendard Variable`이고, `足立レイ`의 `足`처럼 기본 글꼴에 없는 문자는 `Pretendard JP Variable`로 표시합니다. 두 글꼴 모두 앱에 포함된 가변 다이나믹 서브셋을 사용합니다.

임의의 중간 크기(`14px`, `17px` 등)를 섞지 않고 같은 묶음 안의 위계는 `font-weight`와 `--fg-muted`로 구분합니다. 표의 px는 루트 글자 크기 16px 기준이며 구현에서는 토큰을 씁니다.

| 토큰 | 크기 | 용도 |
|---|---:|---|
| `--text-caption` | `0.75rem` (12px) | 시각·단축키 배지·섹션 소제목 |
| `--text-meta` | `0.8125rem` (13px) | 트랙 부제·설명·안내 문구·토스트·툴팁 |
| `--text-body` | `0.9375rem` (15px) | 메뉴 항목·버튼·입력칸·사이드 패널 트랙 제목 |
| `--text-title` | `1rem` (16px) | 곡 줄 제목·패널/대화상자 제목 |
| `--text-heading` | `1.25rem` (20px) | 화면 제목 |
| `--text-display` | `1.5rem` (24px) | 플레이리스트/아티스트 주인공 제목·재생 화면 곡 제목 |
| `--text-lyric` | `1.75rem` (기본 28px) | 가사 본문 전용. [설정의 `LYRIC_SIZES`](../../src/lib/settings.ts) 24 / 28 / 34px을 [SongPlayer](../../src/components/player/SongPlayer.tsx)가 가사 영역에 rem으로 적용 |

- **숫자 정렬**: 재생 시간, 남은 시간, 트랙 번호, 카운터에는 반드시 `font-variant-numeric: tabular-nums`를 적용합니다.
- **시각 포맷 가드 (`src/lib/lyrics.ts`)**:
  - `formatTime(ms)`: `NaN`·`Infinity`·음수는 `"0:00"`으로 방어하고, `≥ 3600s`는 `h:mm:ss`, 미만은 `m:ss`로 표시합니다.
  - `formatStamp(ms)`: `NaN`·`Infinity`·음수는 `"0:00.00"`으로 방어하고, LRC 왕복 호환성(`formatLrc` ↔ `parseLrc`)을 위해 `m:ss.xx` 형식을 유지합니다.
- **호버/선택 시 굵기 고정**: `:hover`·`:active`·`[aria-selected="true"]`에서 `font-weight`를 바꾸지 않습니다(가로 글자 폭 점프 방지).

### 아이콘 규칙 (`src/components/icons*.tsx`)
- 모든 SVG는 **16단위 격자**(`viewBox="0 0 16 16"`)를 사용합니다.
- 크기 토큰: `--icon-sm: 1.25rem` (목록·메뉴·알약 내부), `--icon-md: 1.5rem` (원형 버튼 내부).
- 선 아이콘(`svg[data-outline] > *`)은 `stroke-width: var(--icon-stroke, 1.75px)` + `vector-effect: non-scaling-stroke`로 크기가 달라도 동일한 시각 굵기를 유지합니다.
- 반투명 흐림이 필요한 아이콘 버튼(`.muted`)은 SVG 색에 알파를 직접 주지 않고, 불투명 `--fg`를 유지한 채 자식 SVG/IconSwap의 `opacity`만 낮춰 `fill`+`stroke` 이중 합성을 방지합니다.

---

## 4. OKLCH 표면 시스템 & 동적 앨범 팔레트

| 필요한 역할 | 사용할 토큰 | 주의점 |
|---|---|---|
| 기본 배경·번지는 빛 | `--c0` / `--c1` … `--c4` | `@property`의 초깃값이 앱 기본색. 앨범 색은 `Backdrop` 내부에 적용되므로 형제 패널의 색으로 직접 쓰지 않음 |
| 글자 | `--fg`, `--fg-muted`, `--fg-placeholder` | 제목·본문 / 부제·설명 / 비어 있는 입력칸 안내 순서. 흐린 글씨를 비활성 상태의 유일한 단서로 쓰지 않음 |
| 배경 위 조작 요소 | `--glass`, `--glass-hover`, `--glass-active` | 투명도 단계. 버튼 종류별 실제 배경은 `Button.module.css`에 위임 |
| 메뉴·창 / 작은 알림 | `--surface` / `--surface-raised` | 바탕 위 흐림은 `--surface-filter`. 덮개는 사진에 `--cover-scrim`, 모달 뒤에 `--scrim` |
| 스위치·주 버튼 | `--control-off`, `--control-on`, `--control-hole` | 꺼짐 / 켜짐 바탕 / 켜진 바탕 위의 글자·손잡이. `--control-on` 위에 흰 글자를 올리지 않음 |
| 파괴적 동작 | `--danger`, `--danger-glass`, `--danger-glass-hover` | 앨범 색과 무관. 일반 강조나 좋아요 표시에는 사용하지 않음 |
| 경계·깊이 | `--divider-line`, `--focus-ring`, `--focus-inset`, `--shadow-sm` … `--shadow-xl` | 구분선 / 키보드 초점 / 입력칸 내부 초점. 그림자는 말풍선 → 토스트·표지 → 펼침 패널 → 모달 순 |

- **색상 추출 (`src/lib/palette.ts`)**: 앨범아트 중앙 정사각형(`48×48` 캔버스)에서 우세 색상을 추출해 OKLCH 공간으로 변환하고, 흰 텍스트 가독성과 비형광 톤을 위해 밝기·채도를 제한합니다(`BASE_L: 0.22`, `SURFACE_LIFT: 0.12`, `SURFACE_ALPHA: 0.82`, `MAX_C: 0.14`, `SURFACE_MAX_C: 0.05`).
- **파생 표면 토큰 (`:root, [data-surface]`)**: `--surface`로부터 상대 색 문법(`oklch(from var(--surface) ...)`)으로 `--control-off`, `--control-on`, `--control-hole`, `--divider`, `--surface-raised`, `--focus-ring`, 색조를 맞춘 다층 `--shadow-sm`~`--shadow-xl`을 계산합니다.
  - 자체 `--surface`를 지정하는 영역(`NowPlayingSheet`, `TooltipLayer` 등)은 반드시 `data-surface=""` 속성을 함께 부여해 파생 토큰이 해당 바탕색에서 다시 계산되도록 합니다.
- **중첩 `backdrop-filter` 금지**: `backdrop-filter`가 걸린 부모 안에 또 다른 블러 오버레이(메뉴·되묻기 패널·음량바)가 들어가면 Chromium 합성기에서 안쪽 블러가 뒤 배경을 보지 못합니다. 바탕과 `--surface-filter`는 본체가 아닌 `::before` 의사 요소에 분리해 칠합니다(`Dialog.module.css`, `MiniPlayer.module.css`).
- **상속 변수 전환 범위 분리**: 문서 전체의 스타일 재계산을 막기 위해 `:root`의 `--page-left`·`--page-right`는 즉시 바꾸고, `:root[data-player-expanded]`의 `--surface`는 시트가 덮은 뒤 한 번만 바꿉니다(`0s step-end var(--player-expand)`). 도킹 시 각 요소가 `--side-slide` / `--side-ease`에 맞춰 자기 위치를 전환합니다(토스트는 `translate`, 미니 플레이어는 `left`·`right`). 반면 `NowPlayingSheet` 내부의 `--surface`는 곡 변경 시 `Backdrop`과 함께 `--ambient-surface-dur`(`1.4s`, 움직임 줄이기에서는 `0ms`) 동안 색을 전환합니다.
- **투명도 축소 대응 (`prefers-reduced-transparency: reduce`)**: `--surface-filter`·`--glass-blur`를 `none`으로 끄고 불투명 `--surface` / `--surface-raised`로 전환합니다.

---

## 5. 적응형 재생 시계와 GPU 성능 예산

- **[재생 시계](../../src/components/player/usePlaybackClock.ts)**: 진행 막대가 다음 물리 픽셀로 넘어가는 순간, 정수 초(`subscribeSecond`), 다음 가사 줄(`subscribeCue`) 중 가장 이른 시각만 예약합니다. 가려진 패널이나 숨긴 창에서는 예약을 멈춥니다.
  - 짧은 곡에서 갱신이 촘촘하거나 간주처럼 매 프레임 보간이 필요한 동안만 `requestAnimationFrame`을 공유합니다. 직접 끌 때는 포인터가 막대를 제어하고, 탐색·창 복귀 시에는 현재 시각으로 즉시 맞춥니다.
- **재생 상태와 제목**: [재생 표시](../../src/components/player/PlayingBars.tsx)와 [표지색 배경](../../src/components/player/Backdrop.tsx)은 시작 효과가 끝나면 멈춥니다. 막대 높이로 재생·일시정지를 구분하고, 미니 가사는 줄이 바뀌면 바로 교체합니다.
  - [긴 제목](../../src/components/MarqueeText.tsx)은 플레이어에서 호버·키보드 초점 시 한 번만 흘립니다. 모션 감소 시에는 줄바꿈을 허용하고, 한 줄로 고정된 미니 창에서는 제목에 초점을 두고 좌우 방향키·Home·End로 읽습니다.
  - 마키는 대기 중 오른쪽 끝만, 흐르는 동안 양쪽 끝을 `12px`씩 흐립니다. 이동을 시작하거나 첫 글자로 돌아올 때 왼쪽 페이드를 글자 이동 속도에 맞춰 열고 닫습니다.
- **비유전 `@property`**: 매 프레임 바뀌는 애니메이션 변수(`--fold`, `--sheet-fold`, `--grow` 등)는 반드시 `inherits: false`로 등록해 하위 수백 개 노드의 스타일 재계산을 차단합니다.
- **비활성 시 애니메이션 정지**: `:root[data-doc-hidden]`, `:is([inert], [hidden])`에서는 스피너·간주 호흡·마키 등 연속 애니메이션을 멈춥니다. 일시정지한 상태에서도 긴 제목은 요청하면 읽을 수 있어야 합니다.
- **합성기 전용 속성 원칙**:
  - `transition: all` **금지**.
  - 고빈도 인터랙션에서 `width`·`height`·`top`·`left`·`right`·`bottom`·`margin`·`padding` 전환을 피하고 `transform`·`translate`·`opacity`·`clip-path`를 사용합니다.
  - [가사 비활성 줄](../../src/components/player/LyricsView.module.css)의 블러는 `data-distance="1"`~`"4"`에 따라 `0.55px`~`2.2px`로 **고정**하고 글자 요소(`:is(.text, .translation)`)에만 적용합니다. `filter`를 보간하지 않고 `opacity`로 강조합니다.
  - 간주 슬롯(`.interlude`, `LyricsView.module.css`)은 `ResizeObserver` 스래싱을 막기 위해 고정 높이(`1.2em`)를 유지하되, 비활성 상태에서도 빈 구멍으로 숨기지 않고 은은한 `...` 마커를 거리 기반 블러와 함께 상시 표시하며, 활성(`data-open`) 시 선명하게 밝아지며 호흡·진행률 채움을 재생합니다. `[data-browsing]`, `prefers-reduced-motion`, `forced-colors: active`에서는 블러를 즉시 해제합니다.
- **미니 플레이어 `shape()` 시크바/음량바 모핑**: [MiniPillShared](../../src/components/player/MiniPillShared.tsx)와 [MiniPillProgress.module.css](../../src/components/player/MiniPillProgress.module.css)가 공통 구현입니다. `MiniPlayer.module.css`와 `MiniPill.module.css`는 각각 앱 내부와 별도 창의 배치를 담당합니다.
  - 등록 `@property` (`--mini-rise`, `--mini-vol`, `--mini-bar`, `inherits: true`)와 `clip-path: shape(...)` 윤곽선 오려내기, `color-mix(in oklch, ...)` 색 혼합으로 알약 위로 부드럽게 솟아오르고 두께(`0.5rem ↔ 0.75rem`)가 변하는 시그니처 모핑을 유지합니다. 터치/거친 포인터(`hover: none`, `pointer: coarse`) 조작과 `pointercancel` / 비정상 `lostpointercapture` 시 `seek` 미확정 복구, `forced-colors`·`reduced-motion` 가드를 함께 보장합니다.
- **차분한 단색 펄스 스켈레톤 (`Skeleton.module.css`, `globals.css`)**:
  - 모든 로딩 스켈레톤은 과한 유리 광택이나 빛줄기 쉬머 없이 공용 `Skeleton.module.css`의 차분한 단색 `opacity` 펄스(`1.5s ease-in-out infinite alternate`, `opacity: 0.55`)와 낮은 명도의 2단 톤(`--skeleton: rgb(255 255 255 / 0.07)`, `--skeleton-subtle: rgb(255 255 255 / 0.045)`)을 공유합니다.
  - 실제 콘텐츠의 헤더·칩·버튼·2줄 카드 텍스트 기하 구조에 정확히 맞춰 CLS 0을 유지하며, 숨김/비활성(`:root[data-doc-hidden]`, `:is([inert], [hidden])`)에서는 정지하고 `prefers-reduced-motion`·`forced-colors: active`에서는 애니메이션 없이 정적 표시(`1px solid GrayText`)로 전환합니다.

---

## 6. 모션 예산 & 이징 규칙

### 지속 시간 토큰 (`globals.css`)
| 토큰 | 시간 | 용도 |
|---|---:|---|
| `--dur-xs` | `100ms` | `:active` 눌림 피드백, 말풍선 페이드 |
| `--dur-sm` | `150ms` | 호버·초점 색/투명도, 빠른 닫힘 |
| `--dur-md` | `200ms` | 목록/메뉴 배경, 오버레이 페이드 |
| `--dur-lg` | `250ms` | 스포트라이트 검색·대화상자 닫힘·토스트 진입 |
| `--dur-xl` | `300ms` | 드릴다운 등 패널 안 화면 전환. 메뉴의 실제 펼침 시간은 별도 계산 |
| `--dur-2xl` | `400ms` | 대화상자 열림, 검색 결과 캐스케이드 등장 |
| `--dur-3xl` | `500ms` | 재생 서랍·가사 탭 슬라이드 전환 |
| `--side-slide` | `420ms` | 고정 옆 패널·페이지·미니 플레이어·토스트 동기 수평 이동 |
| `--player-expand` / `--player-collapse` | `500ms` / `620ms` | 전체 화면 재생 시트 펼침(`cubic-bezier(0.3, 0, 0, 1)`)·접힘(`cubic-bezier(0.4, 0, 0.2, 1)`), 드래그 릴리즈 시에도 `--fold`를 자연스럽게 보간 |

[useMorphDuration](../../src/components/topbar/morphDuration.ts)이 이동 거리에 따라 `--morph-open-dur` / `--morph-close-dur`를 정합니다. 일반 메뉴는 열기 220~420ms·닫기 130~260ms, `data-side`는 180~240ms·130~170ms, 움직임 줄이기는 모두 0ms입니다.

### 이징 곡선
- **기본 진입·상호작용·퇴장**: `--ease-out: cubic-bezier(0.23, 1, 0.32, 1)` (Emil Kowalski 강감속 커브).
- **탄성 스냅 & 스프링 펼침**: `--ease-spring: cubic-bezier(0.2, 0, 0, 1)` 및 상단 메뉴 `.morph`의 CSS `linear(...)` 오버슈트 스프링(`TopBar.module.css`). 우클릭 컨텍스트 메뉴(`.floating[data-side]`)는 커서 원점에서 과도한 바운스 없이 `--ease-out`으로 경쾌하게 엽니다.
- **`ease-in` 금지**: 인터랙티브 UI 시작이 굼뜨게 느껴지므로 사용하지 않습니다.
- **`linear` 제한**: 마키, 진행 막대 등 등속 진행 요소에만 사용합니다.

### 인터랙션 규약
- **키보드 탐색 즉각성 (`0ms`)**: 검색 자동완성 `aria-selected="true"` 이동과 `<Activity>` 캐시 기반 라우트 전환은 지연 없이 즉시 반영합니다.
- **Warm-Window 말풍선 (`Tooltip.tsx`)**: 최초 호버 `500ms` 지연 후 표시, 닫힌 뒤 `400ms` 이내 연속 호버는 `0ms`(`data-instant`)로 즉시 스냅합니다. 텍스트는 `max-width` 내 단일 줄 말줄임(`ellipsis`)하고, 가로·세로 모두 뷰포트 `8px` 안전 여백 안으로 뒤집기 및 클램핑합니다.
- **아이콘 전환 (`IconSwap`)**: `scale(0.25)` + `blur(4px)` + `opacity`, `240~300ms var(--ease-spring)` 교차 모핑(`prefers-reduced-motion`에서는 무블러 `120ms` 페이드).
- **드릴다운 순차 크로스페이드**: `300ms` 수평 이동 중 나가는 뷰(`100ms`)와 들어오는 뷰(`60ms` 지연 + `180ms`)를 분리해 텍스트 겹침을 방지합니다.
- **촉각 `:active` 피드백**: 버튼(`.pill`, `.icon`), 링크 알약(`.link`), 비활성 탭(`.tab`), 카드·트랙 줄에 미세 축소(`scale(0.965)`~`scale(0.985)`, `--dur-xs var(--ease-out)`)를 적용합니다.
- **호버 가드 & 제스처 취소 안전**: 모든 `:hover` 규칙은 `@media (hover: hover) and (pointer: fine)` 안에 두고, 터치/조작 불가 환경용 대안을 보장합니다. 스크럽·드래그는 `pointercancel` 또는 비정상 `lostpointercapture` 시 절대 `seek`·파괴적 동작을 확정하지 않고 원상 복구합니다.
- **저장 중 피드백**: 대화상자 저장 버튼은 `aria-busy="true"`와 함께 글자 물결(`save-letter`)로 상태를 전달하며, 비활성 탭·`prefers-reduced-motion`에서는 자동 정지합니다.

---

## 7. 접근성 계약 (`forced-colors`, `reduced-motion`, Live Regions)

### Windows 고대비 (`@media (forced-colors: active)`)
배경색·투명도·그림자만으로는 고대비 테마에서 요소가 완전히 사라집니다. 모든 UI 모듈은 아래 계약을 지킵니다.
1. **경계 명시**: 대화상자·메뉴·팝오버·토스트·툴팁은 `Canvas` 바탕 + `CanvasText` 1px 외곽선(또는 오류 2px `Highlight`), 버튼·입력칸·탭 컨테이너는 `ButtonBorder` 경계를 가집니다.
2. **선택/활성 상태**: 활성 탭(`[aria-selected="true"]`), 주 버튼(`.primary`), 눌린 토글(`[aria-pressed="true"]`, `[aria-expanded="true"]`), 슬라이더 채움 바, EQ 막대는 `forced-color-adjust: none`과 함께 **`Highlight` 바탕 + `HighlightText` 글자** 쌍을 명시합니다.
3. **비활성 상태**: `opacity` 축소 대신 `opacity: 1` + `GrayText` 글자/테두리를 사용합니다.
4. **링크 & 포커스**: `PillLink`는 `LinkText` + 밑줄을 활성화하고, 모든 `:focus-visible`은 `2px solid Highlight` 고리를 유지합니다(이미 `Highlight`로 칠해진 활성 탭 내부 포커스는 `CanvasText` 고리로 대비 확보).
5. **사진 외곽선**: `--photo-outline`이 `1px solid CanvasText`로 자동 활성화되어 어두운 앨범아트 경계가 배경에 묻히지 않습니다.

### 움직임 줄이기 (`@media (prefers-reduced-motion: reduce)`)
- 모든 이동(`translate`)·확대/축소(`scale`)·회전·스태거를 제거하고, `opacity` 페이드(`≤ 150ms`) 또는 즉시 전환(`transition: none`)만 남깁니다.
- `globals.css`에서 `--side-slide: 0s`, `--player-expand: 0ms`, `--player-collapse: 0ms`로 일괄 무력화합니다.
- `ToastLayer` 재진입 WAAPI 펄스 등 JS 애니메이션도 `matchMedia("(prefers-reduced-motion: reduce)")`를 확인합니다.

### 토스트·라이브 영역 (`Toast.tsx`, `src/lib/toast.ts`)
- **간결한 텍스트 전용 알약**: 불필요한 아이콘과 닫기 버튼 없이 대칭 여백(`0.625rem 1rem`)의 텍스트 전용 알약으로 표시합니다. 오류 알림(`data-tone="error"`)은 절제된 붉은 테두리(`rgb(255 104 92 / 0.32)`), 더 긴 노출 시간(`5000ms`), `assertive` 라이브 영역으로 구분하며 `showToast(message, options?)`는 기존 단일 문자열 호출과 100% 호환됩니다(`tone`, `durationMs`, `dismissible` 지원).
- `display: none`에서 막 열린 `popover`는 스크린리더가 놓칠 수 있으므로, 항상 마운트된 `.srOnly` 라이브 영역(`role="status" aria-live="polite"` 및 `role="alert" aria-live="assertive"`)을 별도로 유지합니다.
- 도킹 상태에서도 토스트 최대 너비를 `min(34rem, calc(100vw - var(--toast-inset-x) - 2rem))`로 제한해 좌우 클램핑을 보장하며, 가로 이동(`translate`)은 `--side-slide`/`--side-ease`와 동기화합니다.
- 연속 알림 시 `200ms` WAAPI 재진입 펄스(`prefers-reduced-motion` 가드), 포인터 호버 일시정지, 아래로 스와이프 닫기를 제공합니다.

---

## 8. 앨범아트·커버 폴백 & 미디어 무결성

- **목록·카드 커버 (`src/components/music/Cover.tsx`)**:
  - `loading="lazy"`, `decoding="async"`, `referrerPolicy="no-referrer"`, `draggable={false}`를 기본 적용합니다.
  - URL이 없거나 로드 실패 시 아티스트 원형(`round`)은 `UserIcon`, 앨범/플레이리스트 사각형은 `PlaylistIcon`으로 즉시 대체합니다.
- **재생 화면 커버 (`src/components/player/PlayerCover.tsx`, `src/lib/youtube.ts`)**:
  - `maxresdefault.jpg` → `hqdefault.jpg` 순서로 폴백하며, YouTube 404 대체 회색 이미지(`naturalWidth === 120`)는 실패로 간주하고 다음 후보로 넘어갑니다.
  - `hqdefault`(4:3 레터박스) 비율을 감지해 `data-letterboxed`로 상하 검은 띠를 제거하고, `artTrack` 여부가 확정될 때까지 이미지를 드러내지 않아 16:9↔1:1 깜빡임을 막습니다.
  - 곡 전환 시 이전 커버를 최대 `300ms`(`HOLD_MS`) 유지한 뒤 스켈레톤으로 전환해 빠른 캐시 히트에서 번쩍임 없는 크로스페이드를 제공합니다.

---

## 9. Windows Tauri v2 데스크톱 인체공학

| 기준 | 레이아웃 결정 |
|---|---|
| `≤ 640px` | `useCompactTopBar()`로 검색을 단일 버튼으로 축소. `Dialog`는 하단 시트로 전환 |
| `≤ 860px` | `useNarrowPlayer()`로 재생 화면을 한 열로 전환 |
| `≥ 76rem` | `useDockable()`일 때만 좌우 패널 고정 가능. `useDockMark()`가 루트의 `data-nav-docked` / `data-queue-docked`와 여백을 동기화 |

- **커스텀 타이틀바 Pointer Events 드래그 (`src/lib/bridge.ts`)**:
  - `mousedown` 대신 `pointerdown` / `pointermove` / `pointerup` / `pointercancel`을 `window` 캡처 단계에서 처리해 마우스·Windows 2-in-1 터치스크린·스타일러스를 모두 지원합니다.
  - `4px` 이동 임계값 이후에 `plugin:window|start_dragging`을 호출해 더블클릭·더블탭 최대화(`450ms`, 마우스 `6px` / 터치 `24px` 허용 오차)가 Win32 모달 드래그 루프에 삼켜지지 않게 합니다.
  - `NO_DRAG_SELECTOR`에 대화형 요소·팝오버·재정렬 핸들(`[data-reorder]`)·`[data-no-window-drag]`를 포함해 시트 드래그 및 컨트롤 조작과 경합하지 않습니다.
- **스크롤바 정책**: 모든 스크롤 컨테이너는 `scrollbar-width: none`으로 숨기고, 스크롤 가능 여부는 가장자리 페이드 마스크(`ScrollFade.module.css`)와 `overscroll-behavior: contain`으로 전달합니다.
- **텍스트 선택 화이트리스트 (`globals.css`)**: 네이티브 데스크톱 감각을 지키기 위해 `html` 전역에 `user-select: none`·`cursor: default`와 `img { -webkit-user-drag: none; }`를 적용합니다. 텍스트 입력/편집 칸(`<input>`, `<textarea>`, `[contenteditable]`)과 복사가 필요한 읽기 전용 정보(곡 정보 값, 아티스트·컬렉션 소개, 번역 원문, 설정의 버전·이메일·릴리즈 노트, 오류 메시지)에만 `user-select: text`를 허용하며, 선택 하이라이트(`::selection`)는 `--surface` 색조의 차분한 반투명(`forced-colors`에서는 `Highlight`/`HighlightText`)으로 통일합니다.
- **최상위 층 스택**: 모달은 `<dialog>.showModal()`, 메뉴·말풍선·알림은 `popover="manual"`로 브라우저 Top Layer를 사용해 `z-index` 전쟁을 피합니다. `Escape`를 소비한 최상위 오버레이는 반드시 `event.preventDefault()`로 하위 레이어 동시 닫힘을 차단합니다.
- **도킹 및 레이아웃 안정성(CLS 0)**: 좌우 고정 패널(`min-width: 76rem`)과 초기 큐 상태는 첫 페인트 전에 동기화해 기동 직후 밀림을 막고, 검색 상위 결과·홈 칩 바·좁은 헤더 스켈레톤은 실제 콘텐츠와 동일한 높이를 예약합니다.

---

## 10. UI 변경 전 검증 체크리스트

- [ ] **재사용**: 새 색·크기·모션 값보다 기존 토큰과 컴포넌트를 먼저 확인합니다. `--panel-pad` 변경 시 `PANEL_PAD_REM`, 줄 높이 변경 시 `TrackList`의 `estimateRowStride`와 `SkeletonRows`도 대조합니다.
- [ ] **글꼴**: 한글·영문은 기본 글꼴, `足`은 JP로 표시되는지 확인합니다. 아티스트명이 `Mi7s3`에서 `Mi7s3, 足立レイ`로 바뀌어도 재생 화면의 앨범아트와 진행 막대가 움직이지 않아야 합니다.
- [ ] **상태**: 해당하는 기본·호버·키보드 초점·눌림·선택·비활성, 로딩·빈 결과·오류를 확인합니다. 긴 제목은 이동 중 양끝 페이드와 복귀 후 첫 글자를 확인합니다. 탭 순서, 방향키, Escape 한 번에 한 층 닫기와 포커스 복귀도 확인합니다.
- [ ] **환경**: Edge DevTools에서 `forced-colors: active`, `prefers-contrast: more`, `prefers-reduced-motion: reduce`, `prefers-reduced-transparency: reduce`를 각각 확인합니다. 스크럽·재정렬은 포인터 취소도 확인합니다.
- [ ] **크기**: `480×600`·`480×860` 좁은 창, `1216×800` 우측 큐만 고정한 창, 125%·150% 배율에서 잘림·줄 간격·토스트와 미니 플레이어 위치를 확인합니다.
- [ ] **실행**: `npm run lint`, `npm run build`(타입 검사 포함). 공용 스타일은 `npm run design`으로 갱신한 [index.html](index.html)에서 비교하고, 실제 창 동작·재생·도킹은 `npm run tauri:dev`에서 확인합니다. 시각 가이드는 네이티브 앱 테스트를 대신하지 않습니다.
