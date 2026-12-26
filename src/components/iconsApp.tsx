import type { AirPlayDeviceKind } from "@/lib/bridge";
import { Icon, SPEAKER_PATH, type IconProps } from "./iconsBase";

/** repeat-one (outline) */
export function RepeatOneIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.75 7.5 V5.75 A2.25 2.25 0 0 1 5 3.5 H13.25" />
      <path d="M11.25 1.5 L13.25 3.5 L11.25 5.5" />
      <path d="M13.25 8.5 V10.25 A2.25 2.25 0 0 1 11 12.5 H2.75" />
      <path d="M4.75 10.5 L2.75 12.5 L4.75 14.5" />
      <path d="M6.75 7 L8 6 L8 10" />
    </Icon>
  );
}

/** translation (outline, solid). solid는 'A' 상자를 채운 모양이다. */
export function TranslationIcon({ solid = false, ...props }: IconProps & { solid?: boolean }) {
  return (
    <Icon {...props}>
      <line x1="5" y1="2" x2="5" y2="3.5" />
      <line x1="2" y1="3.5" x2="8" y2="3.5" />
      <line x1="2.5" y1="9" x2="6.5" y2="5.25" />
      <line x1="3.25" y1="5.75" x2="5" y2="7.5" />
      {solid ? (
        <>
          <path
            d="M8.75 6.75 L12.25 6.75 A2 2 0 0 1 14.25 8.75 L14.25 12.25 A2 2 0 0 1 12.25 14.25 L8.75 14.25 A2 2 0 0 1 6.75 12.25 L6.75 8.75 A2 2 0 0 1 8.75 6.75 Z M11.295 11.583 L11.724 12.503 L11.886 12.706 L12.12 12.819 L12.38 12.819 L12.614 12.706 L12.776 12.503 L12.833 12.25 L12.779 12.003 L11.026 8.247 L10.864 8.044 L10.63 7.931 L10.37 7.931 L10.136 8.044 L9.974 8.247 L8.221 12.003 L8.167 12.25 L8.224 12.503 L8.386 12.706 L8.62 12.819 L8.88 12.819 L9.114 12.706 L9.276 12.503 L9.705 11.583 Z M10.5 9.879 L10.249 10.417 L10.751 10.417 Z"
            fill="currentColor"
            fillRule="evenodd"
            stroke="none"
          />
          <rect x="6.75" y="6.75" width="7.5" height="7.5" rx="2" fill="none" />
        </>
      ) : (
        <>
          <rect x="6.75" y="6.75" width="7.5" height="7.5" rx="2" />
          <path d="M8.75 12.25 L10.5 8.5 L12.25 12.25" />
          <line x1="9.375" y1="11" x2="11.625" y2="11" />
        </>
      )}
    </Icon>
  );
}

/** settings (outline) */
export function SettingsIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M6.663 3.269 L6.631 2.646 C6.611 2.246 6.93 1.91 7.33 1.91 L8.67 1.91 C9.07 1.91 9.389 2.246 9.369 2.646 L9.337 3.269 C9.324 3.532 9.459 3.779 9.686 3.911 L10.698 4.495 C10.926 4.626 11.208 4.619 11.428 4.476 L11.953 4.137 C12.289 3.92 12.739 4.028 12.939 4.375 L13.609 5.535 C13.809 5.882 13.678 6.326 13.322 6.508 L12.766 6.793 C12.532 6.912 12.385 7.153 12.385 7.416 L12.385 8.584 C12.385 8.847 12.532 9.088 12.766 9.207 L13.322 9.492 C13.678 9.674 13.809 10.118 13.609 10.465 L12.939 11.625 C12.739 11.972 12.289 12.08 11.953 11.863 L11.428 11.524 C11.208 11.381 10.926 11.374 10.698 11.505 L9.686 12.089 C9.459 12.221 9.324 12.468 9.337 12.731 L9.369 13.354 C9.389 13.754 9.07 14.09 8.67 14.09 L7.33 14.09 C6.93 14.09 6.611 13.754 6.631 13.354 L6.663 12.731 C6.676 12.468 6.541 12.221 6.314 12.089 L5.302 11.505 C5.074 11.374 4.792 11.381 4.572 11.524 L4.047 11.863 C3.711 12.08 3.261 11.972 3.061 11.625 L2.391 10.465 C2.191 10.118 2.322 9.674 2.678 9.492 L3.234 9.207 C3.468 9.088 3.615 8.847 3.615 8.584 L3.615 7.416 C3.615 7.153 3.468 6.912 3.234 6.793 L2.678 6.508 C2.322 6.326 2.191 5.882 2.391 5.535 L3.061 4.375 C3.261 4.028 3.711 3.92 4.047 4.137 L4.572 4.476 C4.792 4.619 5.074 4.626 5.302 4.495 L6.314 3.911 C6.541 3.779 6.676 3.532 6.663 3.269 Z" />
      <circle cx="8" cy="8" r="2" />
    </Icon>
  );
}

/** more-horizontal (outline, stroke 3). 점 세 개는 선이 아니라 채운 원이라 stroke 값만큼 점이 커진다. */
export function MoreHorizontalIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="3.25" cy="8" r="1.32" fill="currentColor" stroke="none" />
      <circle cx="8" cy="8" r="1.32" fill="currentColor" stroke="none" />
      <circle cx="12.75" cy="8" r="1.32" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** lyrics (outline) */
export function LyricsIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="2.25" y1="3" x2="13.75" y2="3" />
      <line x1="2.25" y1="6.5" x2="8.5" y2="6.5" />
      <line x1="2.25" y1="10" x2="6.5" y2="10" />
      <circle cx="9.75" cy="12" r="1.5" />
      <path d="M11.25 12 L11.25 7.636 C11.25 7.212 11.679 6.921 12.073 7.079 L13.75 7.75" />
    </Icon>
  );
}

/** info (outline) */
export function InfoIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="8" r="6" />
      <line x1="8" y1="7.25" x2="8" y2="11" />
      <circle cx="8" cy="4.85" r="0.77" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** 시계 (outline). 재생 기록으로 가는 메뉴 항목에 쓴다. */
export function HistoryIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="8" r="6" />
      <path d="M8 4.75 V8 L10.25 9.5" />
    </Icon>
  );
}

/** close (outline) */
export function CloseIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="3.75" y1="3.75" x2="12.25" y2="12.25" />
      <line x1="12.25" y1="3.75" x2="3.75" y2="12.25" />
    </Icon>
  );
}

/** 창 최소화 (outline). 가운데 가로줄. */
export function MinimizeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="3.75" y1="8" x2="12.25" y2="8" />
    </Icon>
  );
}

/** 창 최대화 (outline). 네모 하나. */
export function MaximizeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="3.75" y="3.75" width="8.5" height="8.5" rx="2" />
    </Icon>
  );
}

/** 최대화한 창을 이전 크기로 (outline). 겹친 네모 둘. */
export function RestoreIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="2.75" y="5.5" width="7.5" height="7.5" rx="1.75" />
      <path d="M5.5 3 H11.25 A2 2 0 0 1 13.25 5 V10.75" />
    </Icon>
  );
}

/** chevron-right (outline). 하위 메뉴가 있는 항목 끝에 붙는다. */
export function ChevronRightIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M5.875 3.75 L10.125 8 L5.875 12.25" />
    </Icon>
  );
}

/** chevron-left (outline). IconMCP가 chevron-right를 180° 돌려 준 그림을 좌표로 풀어 둔 것이다. 하위 메뉴의 뒤로 버튼에 쓴다. */
export function ChevronLeftIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M10.125 3.75 L5.875 8 L10.125 12.25" />
    </Icon>
  );
}

/** chevron-down (outline). IconMCP가 chevron-right를 90° 돌려 준 그림을 좌표로 풀어 둔 것이다. 재생 패널 접기 버튼에 쓴다. */
export function ChevronDownIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M12.25 5.875 L8 10.125 L3.75 5.875" />
    </Icon>
  );
}

/** 반복 (outline). repeat-one에서 가운데 "1"을 뺀 모양이다. */
export function RepeatIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.75 7.5 V5.75 A2.25 2.25 0 0 1 5 3.5 H13.25" />
      <path d="M11.25 1.5 L13.25 3.5 L11.25 5.5" />
      <path d="M13.25 8.5 V10.25 A2.25 2.25 0 0 1 11 12.5 H2.75" />
      <path d="M4.75 10.5 L2.75 12.5 L4.75 14.5" />
    </Icon>
  );
}

/** 플레이리스트 (outline). 겹쳐 쌓은 카드. */
export function PlaylistIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="2.25" y="6.75" width="11.5" height="7" rx="2" />
      <line x1="4" y1="4.25" x2="12" y2="4.25" />
      <line x1="5.75" y1="1.9" x2="10.25" y2="1.9" />
    </Icon>
  );
}

/** 섞기 (outline). 엇갈리는 두 화살표. */
export function ShuffleIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.25 4.5 H4.1 C5.1 4.5 5.95 5.0 6.5 5.85 L9.5 10.15 C10.05 11.0 10.9 11.5 11.9 11.5 H13.5" />
      <path d="M2.25 11.5 H4.1 C5.1 11.5 5.95 11.0 6.5 10.15 L6.75 9.8" />
      <path d="M9.25 6.2 L9.5 5.85 C10.05 5.0 10.9 4.5 11.9 4.5 H13.5" />
      <path d="M11.5 2.5 L13.5 4.5 L11.5 6.5" />
      <path d="M11.5 9.5 L13.5 11.5 L11.5 13.5" />
    </Icon>
  );
}

/** 더하기 (outline) */
export function PlusIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="8" y1="3.25" x2="8" y2="12.75" />
      <line x1="3.25" y1="8" x2="12.75" y2="8" />
    </Icon>
  );
}

/** 체크 (outline) */
export function CheckIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M3.25 8.5 L6.5 11.75 L12.75 4.75" />
    </Icon>
  );
}

/** 연필 (outline). 이름 바꾸기에 쓴다. */
export function PencilIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.75 13.25 L3.35 10.55 L10.55 3.35 C11.1 2.8 12 2.8 12.55 3.35 L12.65 3.45 C13.2 4 13.2 4.9 12.65 5.45 L5.45 12.65 Z" />
      <line x1="9.3" y1="4.6" x2="11.4" y2="6.7" />
    </Icon>
  );
}

/** 휴지통 (outline) */
export function TrashIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="2.75" y1="4.25" x2="13.25" y2="4.25" />
      <path d="M6 4.25 V3.25 C6 2.7 6.45 2.25 7 2.25 H9 C9.55 2.25 10 2.7 10 3.25 V4.25" />
      <path d="M4 4.25 L4.5 12.37 C4.55 13.15 5.2 13.75 5.98 13.75 H10.02 C10.8 13.75 11.45 13.15 11.5 12.37 L12 4.25" />
      <line x1="6.75" y1="7" x2="6.75" y2="11" />
      <line x1="9.25" y1="7" x2="9.25" y2="11" />
    </Icon>
  );
}

/** 돋보기 (outline). 검색에 쓴다. */
export function SearchIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="7" cy="7" r="4.5" />
      <line x1="10.25" y1="10.25" x2="13.5" y2="13.5" />
    </Icon>
  );
}

/**
 * 링크 (outline). 맞물린 고리 둘을 비스듬히 눕혔다. 선 굵기 규칙(svg[data-outline] > *)이 바로 아래 자식에만 닿으므로
 * 묶어서 돌리지 않고 선마다 돌린다.
 */
export function LinkIcon(props: IconProps) {
  const tilt = "rotate(-45 8 8)";
  return (
    <Icon {...props}>
      <path d="M6.5 5 H4.5 A3 3 0 0 0 4.5 11 H6.5" transform={tilt} />
      <path d="M9.5 5 H11.5 A3 3 0 0 1 11.5 11 H9.5" transform={tilt} />
      <line x1="5.5" y1="8" x2="10.5" y2="8" transform={tilt} />
    </Icon>
  );
}

/** 메뉴 (outline). 줄 셋. 위쪽 막대의 메뉴 버튼에 쓴다. */
export function MenuIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="2.75" y1="4" x2="13.25" y2="4" />
      <line x1="2.75" y1="8" x2="13.25" y2="8" />
      <line x1="2.75" y1="12" x2="13.25" y2="12" />
    </Icon>
  );
}

/** 집 (outline). 첫 화면으로 가는 메뉴 항목에 쓴다. */
export function HomeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.75 7.2 L8 2.6 L13.25 7.2 V11.75 A1.75 1.75 0 0 1 11.5 13.5 H4.5 A1.75 1.75 0 0 1 2.75 11.75 Z" />
      <path d="M6.4 13.5 V10.4 A1.6 1.6 0 0 1 9.6 10.4 V13.5" />
    </Icon>
  );
}

/** 나침반 (outline). 둘러보기로 가는 메뉴 항목에 쓴다. */
export function CompassIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="8" r="5.75" />
      <path d="M10.5 5.5 L9.2 9.2 L5.5 10.5 L6.8 6.8 Z" />
    </Icon>
  );
}

/** 사람 (outline). 설정의 계정 항목에 쓴다. */
export function UserIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="5.5" r="2.75" />
      <path d="M2.75 13.25 C2.75 11.1 5.1 9.75 8 9.75 C10.9 9.75 13.25 11.1 13.25 13.25" />
    </Icon>
  );
}

/** 하트 (outline, solid). 좋아요에 쓴다. solid는 속을 채운 모양이다(좋아요를 누른 곡). */
export function HeartIcon({ solid = false, ...props }: IconProps & { solid?: boolean }) {
  return (
    <Icon {...props}>
      <path
        d="M8 13.4 C8 13.4 2.25 10 2.25 6.15 C2.25 4.3 3.65 2.9 5.4 2.9 C6.45 2.9 7.4 3.45 8 4.35 C8.6 3.45 9.55 2.9 10.6 2.9 C12.35 2.9 13.75 4.3 13.75 6.15 C13.75 10 8 13.4 8 13.4 Z"
        fill={solid ? "currentColor" : "none"}
      />
    </Icon>
  );
}

/** 엄지 내림 (outline, solid). 싫어요에 쓴다. solid는 소매와 손등 사이에 선명한 여백을 둔 채움 모양이다. */
export function ThumbDownIcon({ solid = false, ...props }: IconProps & { solid?: boolean }) {
  if (solid) {
    return (
      <Icon solid {...props}>
        <rect x="1.85" y="2.8" width="2.55" height="6.5" rx="1.1" fill="currentColor" stroke="none" />
        <path
          d="M5.75 3.65 A0.85 0.85 0 0 1 6.6 2.8 H11.55 C12.75 2.8 13.7 3.65 13.9 4.85 L14.4 7.85 C14.62 9.15 13.62 10.35 12.3 10.35 H9.55 L9.92 12.1 C10.15 13.15 9.35 14.15 8.28 14.15 C7.68 14.15 7.13 13.82 6.86 13.28 L5.92 11.25 C5.8 11.0 5.75 10.72 5.75 10.45 Z"
          fill="currentColor"
          stroke="none"
        />
      </Icon>
    );
  }
  return (
    <Icon {...props}>
      <path d="M5.25 3.15 H3.45 A1.2 1.2 0 0 0 2.25 4.35 V8.05 A1.2 1.2 0 0 0 3.45 9.25 H5.25" />
      <path d="M5.25 3.15 H11.15 C12.1 3.15 12.9 3.82 13.06 4.75 L13.55 7.65 C13.73 8.7 12.92 9.65 11.85 9.65 H9.05 L9.42 11.75 C9.58 12.6 8.92 13.4 8.05 13.4 C7.58 13.4 7.15 13.14 6.94 12.72 L5.25 9.25 V3.15 Z" />
    </Icon>
  );
}

/** 책갈피 (outline, solid). 보관함에 저장에 쓴다. solid는 속을 채운 모양이다(보관함에 저장한 것). */
export function BookmarkIcon({ solid = false, ...props }: IconProps & { solid?: boolean }) {
  return (
    <Icon {...props}>
      <path
        d="M4.75 2.5 H11.25 A1.25 1.25 0 0 1 12.5 3.75 V13.25 L8 10.25 L3.5 13.25 V3.75 A1.25 1.25 0 0 1 4.75 2.5 Z"
        fill={solid ? "currentColor" : "none"}
      />
    </Icon>
  );
}

/** 믹스 (outline). 가운데 점에서 양옆으로 퍼지는 전파. 그 곡에서 시작하는 믹스와 설정의 동적 목록에 쓴다. */
export function MixIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="8" r="1.25" fill="currentColor" stroke="none" />
      <path d="M5.49 5.49 A3.55 3.55 0 0 0 5.49 10.51" />
      <path d="M10.51 5.49 A3.55 3.55 0 0 1 10.51 10.51" />
      <path d="M3.99 3.54 A6 6 0 0 0 3.99 12.46" />
      <path d="M12.01 3.54 A6 6 0 0 1 12.01 12.46" />
    </Icon>
  );
}

/** 압정 (outline). 45° 기울인 둥근 압정 실루엣. 다시 듣기에 고정에 쓴다. */
export function PinIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="9.5" y1="2.5" x2="13.5" y2="6.5" />
      <path d="M10.25 3.25 L7.5 6.0 C6.2 5.7 5.0 6.0 4.25 6.75 L9.25 11.75 C10.0 11.0 10.3 9.8 10.0 8.5 L12.75 5.75" />
      <line x1="6.75" y1="9.25" x2="2.75" y2="13.25" />
    </Icon>
  );
}

/** 스톱워치 (outline). 가사의 싱크를 맞추거나 조절하는 메뉴 항목에 쓴다. */
export function TimerIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="9" r="5" />
      <line x1="6.5" y1="1.75" x2="9.5" y2="1.75" />
      <line x1="8" y1="1.75" x2="8" y2="4" />
      <line x1="8" y1="9" x2="10" y2="7" />
    </Icon>
  );
}

/** 오디오 파형 (outline). 설정의 오디오 품질 항목에 쓴다. */
export function AudioWaveIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="2.75" y1="6.25" x2="2.75" y2="9.75" />
      <line x1="6.25" y1="3" x2="6.25" y2="13" />
      <line x1="9.75" y1="4.75" x2="9.75" y2="11.25" />
      <line x1="13.25" y1="6.25" x2="13.25" y2="9.75" />
    </Icon>
  );
}

/** 크로스페이드 (outline). 서로 부드럽게 교차하는 페이드 아웃·인 곡선. 설정의 크로스페이드 항목에 쓴다. */
export function CrossfadeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.25 4.25 H4.5 C6.75 4.25 9.25 11.75 11.5 11.75 H13.75" />
      <path d="M2.25 11.75 H4.5 C6.75 11.75 9.25 4.25 11.5 4.25 H13.75" />
    </Icon>
  );
}

/** 새로고침 (outline). 둥근 화살표. 상단 새로고침과 오류 다시 시도 버튼에 쓴다. */
export function RefreshIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M13 8 A5 5 0 1 1 11.5 4.45" />
      <path d="M11.75 2.25 V5.25 H8.75" />
    </Icon>
  );
}

/** 이퀄라이저 슬라이더 (outline). 빈 원형 노브와 끊어진 트랙선으로 20px 가독성을 확보한다. */
export function SlidersIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="3.5" y1="2.5" x2="3.5" y2="4.15" />
      <circle cx="3.5" cy="5.75" r="1.6" />
      <line x1="3.5" y1="7.35" x2="3.5" y2="13.5" />
      <line x1="8" y1="2.5" x2="8" y2="8.4" />
      <circle cx="8" cy="10" r="1.6" />
      <line x1="8" y1="11.6" x2="8" y2="13.5" />
      <line x1="12.5" y1="2.5" x2="12.5" y2="5.15" />
      <circle cx="12.5" cy="6.75" r="1.6" />
      <line x1="12.5" y1="8.35" x2="12.5" y2="13.5" />
    </Icon>
  );
}

/** 음량 평준화 (outline). IconMCP 스피커 본체와 균일 음량(=) 표식. */
export function NormalizeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d={SPEAKER_PATH} />
      <line x1="10.5" y1="6.35" x2="13.75" y2="6.35" />
      <line x1="10.5" y1="9.65" x2="13.75" y2="9.65" />
    </Icon>
  );
}

/** 재생 원형 (outline). 설정의 재생 카테고리 항목에 쓴다. */
export function PlaybackIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="8" r="6" />
      <path d="M6.75 5.6 L10.75 8 L6.75 10.4 Z" />
    </Icon>
  );
}

export function UploadIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M8 2.75 V10.5" />
      <path d="M5 5.5 L8 2.5 L11 5.5" />
      <path d="M2.75 11.25 V12 A1.5 1.5 0 0 0 4.25 13.5 H11.75 A1.5 1.5 0 0 0 13.25 12 V11.25" />
    </Icon>
  );
}

/** 다운로드 (outline) */
export function DownloadIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M8 2.5 V10.25" />
      <path d="M5 7.5 L8 10.5 L11 7.5" />
      <path d="M2.75 11.25 V12 A1.5 1.5 0 0 0 4.25 13.5 H11.75 A1.5 1.5 0 0 0 13.25 12 V11.25" />
    </Icon>
  );
}

/** 외부 링크 (outline). GitHub 저장소·릴리즈 노트 항목에 쓴다. */
export function ExternalLinkIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M12.75 8.75 V12 A1.5 1.5 0 0 1 11.25 13.5 H4 A1.5 1.5 0 0 1 2.5 12 V4.75 A1.5 1.5 0 0 1 4 3.25 H7.25" />
      <path d="M9.75 2.5 H13.5 V6.25" />
      <line x1="7.5" y1="8.5" x2="13.5" y2="2.5" />
    </Icon>
  );
}

/** 키보드 (outline). 단축키 안내 대화상자 항목에 쓴다. */
export function KeyboardIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="1.75" y="3.75" width="12.5" height="8.5" rx="2" />
      <circle cx="4.5" cy="6.6" r="0.72" fill="currentColor" stroke="none" />
      <circle cx="6.85" cy="6.6" r="0.72" fill="currentColor" stroke="none" />
      <circle cx="9.15" cy="6.6" r="0.72" fill="currentColor" stroke="none" />
      <circle cx="11.5" cy="6.6" r="0.72" fill="currentColor" stroke="none" />
      <line x1="5.25" y1="9.6" x2="10.75" y2="9.6" />
    </Icon>
  );
}

/** 종 (outline, solid). 아티스트 구독·구독 중 버튼에 쓴다. */
export function BellIcon({ solid = false, ...props }: IconProps & { solid?: boolean }) {
  return (
    <Icon {...props}>
      <path
        d="M8 2.25 C5.75 2.25 4.35 3.85 4.35 6.1 V8.2 C4.35 9.05 3.9 9.75 3.25 10.25 C2.85 10.55 3.05 11.15 3.55 11.15 H12.45 C12.95 11.15 13.15 10.55 12.75 10.25 C12.1 9.75 11.65 9.05 11.65 8.2 V6.1 C11.65 3.85 10.25 2.25 8 2.25 Z"
        fill={solid ? "currentColor" : "none"}
      />
      <path d="M6.5 13.2 A1.7 1.7 0 0 0 9.5 13.2" />
    </Icon>
  );
}

/** AirPlay 오디오 출력 (outline). 동심원 음파와 하단 둥근 채움 삼각형(stroke="none"으로 CSS 외곽선 덮어쓰기를 피한다). */
export function AirPlayIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M4.1 11.15 A5.25 5.25 0 1 1 11.9 11.15" />
      <path d="M5.9 9.55 A2.85 2.85 0 1 1 10.1 9.55" />
      <circle cx="8" cy="7.6" r="0.95" fill="currentColor" stroke="none" />
      <path
        d="M7.58 10.65 Q8 10.15 8.42 10.65 L10.92 13.52 Q11.32 13.98 10.7 13.98 H5.3 Q4.68 13.98 5.08 13.52 Z"
        fill="currentColor"
        stroke="none"
      />
    </Icon>
  );
}

/** 스마트 스피커 / AirPlay 장치 (outline). 출력 장치 목록 항목에 쓴다. */
function SpeakerDeviceIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="4" y="2.5" width="8" height="11" rx="2.5" />
      <circle cx="8" cy="9.25" r="1.85" />
      <circle cx="8" cy="5.25" r="0.7" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** PC 모니터 (outline). 로컬 Windows 오디오 출력 항목에 쓴다. */
export function ComputerIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="2.25" y="3" width="11.5" height="7.75" rx="1.5" />
      <line x1="5.75" y1="13.25" x2="10.25" y2="13.25" />
      <line x1="8" y1="10.75" x2="8" y2="13.25" />
    </Icon>
  );
}

/** HomePod mini (outline). 상단 평면 터치 캡이 있는 콤팩트한 구형 실루엣. */
function HomePodMiniIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <ellipse cx="8" cy="4.4" rx="3.1" ry="1.05" />
      <path d="M4.9 4.4 C2.3 5.8 2.2 10.0 4.55 12.05 C5.0 12.45 5.55 12.65 6.2 12.65 H9.8 C10.45 12.65 11.0 12.45 11.45 12.05 C13.8 10.0 13.7 5.8 11.1 4.4" />
    </Icon>
  );
}

/** HomePod (outline). 상단 평면 터치 캡과 세로로 긴 둥근 원통형 실루엣. */
function HomePodIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <ellipse cx="8" cy="3.5" rx="3.15" ry="1.15" />
      <path d="M4.85 3.5 C4.1 4.4 3.9 5.5 3.9 7.2 V9.8 C3.9 11.8 4.4 12.95 5.3 13.45 C5.8 13.7 6.5 13.8 8 13.8 C9.5 13.8 10.2 13.7 10.7 13.45 C11.6 12.95 12.1 11.8 12.1 9.8 V7.2 C12.1 5.5 11.9 4.4 11.15 3.5" />
    </Icon>
  );
}

/** Apple TV (outline). 와이드 TV 화면 아래에 놓인 낮은 Apple TV 셋톱박스. */
function AppleTvIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="1.75" y="2.15" width="12.5" height="7.35" rx="1.5" />
      <rect x="4.25" y="11.65" width="7.5" height="2.2" rx="0.8" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** 스마트 TV (outline). 양쪽 받침 다리가 있는 와이드스크린 TV. */
function TvDeviceIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="1.75" y="3" width="12.5" height="7.75" rx="1.5" />
      <line x1="4.75" y1="10.75" x2="3.75" y2="13.25" />
      <line x1="11.25" y1="10.75" x2="12.25" y2="13.25" />
    </Icon>
  );
}

/** 사운드바 (outline). 양옆 드라이버 점과 가운데 그릴 포인트가 있는 가로형 사운드바. */
function SoundbarIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="1.5" y="5.5" width="13" height="5" rx="2.5" />
      <circle cx="4.35" cy="8" r="0.85" fill="currentColor" stroke="none" />
      <rect x="6.75" y="7.45" width="2.5" height="1.1" rx="0.55" fill="currentColor" stroke="none" />
      <circle cx="11.65" cy="8" r="0.85" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** Mac / MacBook (outline). 화면과 얇은 받침이 이어진 노트북 실루엣. */
function MacDeviceIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M3 12.5 V4.75 A1.25 1.25 0 0 1 4.25 3.5 H11.75 A1.25 1.25 0 0 1 13 4.75 V12.5" />
      <line x1="1.75" y1="12.5" x2="14.25" y2="12.5" />
    </Icon>
  );
}

/** iPhone (outline). 상단 다이내믹 아일랜드 바가 있는 슬림한 스마트폰. */
function PhoneDeviceIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="4.5" y="1.75" width="7" height="12.5" rx="1.75" />
      <rect x="6.75" y="3.5" width="2.5" height="0.95" rx="0.475" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** iPad (outline). 하단 홈 인디케이터가 있는 태블릿. */
function TabletDeviceIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="3" y="2" width="10" height="12" rx="1.75" />
      <rect x="6.5" y="11.55" width="3" height="0.9" rx="0.45" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** AI 반짝임 (outline). 4각 별과 보조 별이 어우러진 AI 번역 아이콘. */
export function SparklesIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M6.75 2.5 L8 6.5 L12 7.75 L8 9 L6.75 13 L5.5 9 L1.5 7.75 L5.5 6.5 Z" />
      <path d="M12.5 1.75 L13.1 3.4 L14.75 4 L13.1 4.6 L12.5 6.25 L11.9 4.6 L10.25 4 L11.9 3.4 Z" />
    </Icon>
  );
}

/** 보기 (outline). API 키 표시 전환에 쓴다. */
export function EyeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M1.75 8 C3.25 4.75 5.4 3.5 8 3.5 C10.6 3.5 12.75 4.75 14.25 8 C12.75 11.25 10.6 12.5 8 12.5 C5.4 12.5 3.25 11.25 1.75 8 Z" />
      <circle cx="8" cy="8" r="1.85" />
    </Icon>
  );
}

/** 숨기기 (outline). API 키 마스킹 전환에 쓴다. */
export function EyeOffIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M2.25 2.25 L13.75 13.75" />
      <path d="M6.65 3.75 C7.1 3.58 7.54 3.5 8 3.5 C10.6 3.5 12.75 4.75 14.25 8 C13.7 9.18 12.96 10.12 12.06 10.8" />
      <path d="M9.65 12.18 C9.12 12.39 8.57 12.5 8 12.5 C5.4 12.5 3.25 11.25 1.75 8 C2.4 6.62 3.3 5.56 4.4 4.82" />
    </Icon>
  );
}

/** 미니 플레이어 전환 (outline). 창 프레임 오른쪽 아래에 작은 미니 창이 떠 있는 Picture-in-Picture 형태. */
export function MiniPlayerIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M13.5 7.25 V4.5 A1.5 1.5 0 0 0 12 3 H3.5 A1.5 1.5 0 0 0 2 4.5 V11 A1.5 1.5 0 0 0 3.5 12.5 H6.75" />
      <rect x="8.5" y="8.75" width="5.5" height="4.25" rx="1" fill="currentColor" stroke="none" />
    </Icon>
  );
}

/** AirPlay 장치 유형에 맞는 아이콘을 돌려준다. 알 수 없는 장치는 기본 스피커 아이콘을 쓴다. */
export function AirPlayDeviceIcon({ kind, ...props }: IconProps & { kind?: AirPlayDeviceKind }) {
  switch (kind) {
    case "homepod-mini":
      return <HomePodMiniIcon {...props} />;
    case "homepod":
      return <HomePodIcon {...props} />;
    case "apple-tv":
      return <AppleTvIcon {...props} />;
    case "tv":
      return <TvDeviceIcon {...props} />;
    case "soundbar":
      return <SoundbarIcon {...props} />;
    case "mac":
      return <MacDeviceIcon {...props} />;
    case "iphone":
      return <PhoneDeviceIcon {...props} />;
    case "ipad":
      return <TabletDeviceIcon {...props} />;
    case "speaker":
    default:
      return <SpeakerDeviceIcon {...props} />;
  }
}
