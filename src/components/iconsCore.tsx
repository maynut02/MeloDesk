import { Icon, type IconProps } from "./iconsBase";

const SPEAKER_PATH =
  "M3.05 6 L4.75 6 L6.657 4.239 C7.17 3.766 8 4.13 8 4.827 L8 11.173 C8 11.87 7.17 12.234 6.657 11.761 L4.75 10 L3.05 10 C2.608 10 2.25 9.642 2.25 9.2 L2.25 6.8 C2.25 6.358 2.608 6 3.05 6 Z";

/** play (solid). 삼각형 무게중심을 x = 8.0에 맞추기 위해 오른쪽으로 +0.5 단위 광학 보정했다. */
export function PlayIcon(props: IconProps) {
  return (
    <Icon solid {...props}>
      <path
        d="M7.037 3.728 L12.424 7.156 C13.042 7.549 13.042 8.451 12.424 8.844 L7.037 12.272 C6.371 12.696 5.5 12.217 5.5 11.428 L5.5 4.572 C5.5 3.783 6.371 3.304 7.037 3.728 Z"
        fill="currentColor"
      />
    </Icon>
  );
}

/** pause (solid) */
export function PauseIcon(props: IconProps) {
  return (
    <Icon solid {...props}>
      <rect x="3.5" y="2.75" width="3" height="10.5" rx="0.8" fill="currentColor" />
      <rect x="9.5" y="2.75" width="3" height="10.5" rx="0.8" fill="currentColor" />
    </Icon>
  );
}

/** volume (outline) */
export function VolumeIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d={SPEAKER_PATH} />
      <path d="M10.5 5.75 A3.25 3.25 0 0 1 10.5 10.25" />
      <path d="M12.25 3.75 A6 6 0 0 1 12.25 12.25" />
    </Icon>
  );
}

/** volume-low (outline) */
export function VolumeLowIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d={SPEAKER_PATH} />
      <path d="M10.5 5.75 A3.25 3.25 0 0 1 10.5 10.25" />
    </Icon>
  );
}

/** volume-off (outline) */
export function VolumeOffIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d={SPEAKER_PATH} />
      <line x1="10.5" y1="6.25" x2="14" y2="9.75" />
      <line x1="14" y1="6.25" x2="10.5" y2="9.75" />
    </Icon>
  );
}

/** 이전 곡 (solid). 재생 아이콘의 세모를 왼쪽으로 뒤집고 앞에 막대를 세웠다. */
export function PreviousIcon(props: IconProps) {
  return (
    <Icon solid {...props}>
      <path
        d="M11.213 3.728 L5.826 7.156 C5.208 7.549 5.208 8.451 5.826 8.844 L11.213 12.272 C11.879 12.696 12.75 12.217 12.75 11.428 L12.75 4.572 C12.75 3.783 11.879 3.304 11.213 3.728 Z"
        fill="currentColor"
      />
      <rect x="3.25" y="3.5" width="1.5" height="9" rx="0.75" fill="currentColor" />
    </Icon>
  );
}

/** 다음 곡 (solid). 재생 아이콘의 세모 뒤에 막대를 세웠다. */
export function NextIcon(props: IconProps) {
  return (
    <Icon solid {...props}>
      <path
        d="M4.787 3.728 L10.174 7.156 C10.792 7.549 10.792 8.451 10.174 8.844 L4.787 12.272 C4.121 12.696 3.25 12.217 3.25 11.428 L3.25 4.572 C3.25 3.783 4.121 3.304 4.787 3.728 Z"
        fill="currentColor"
      />
      <rect x="11.25" y="3.5" width="1.5" height="9" rx="0.75" fill="currentColor" />
    </Icon>
  );
}

/** 현재 재생목록 (outline). 줄 셋과 재생 세모. */
export function QueueIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="2.25" y1="3.5" x2="13.75" y2="3.5" />
      <line x1="2.25" y1="8" x2="7.75" y2="8" />
      <line x1="2.25" y1="12.5" x2="7.75" y2="12.5" />
      <path d="M10.75 7.75 L13.75 10.125 L10.75 12.5 Z" fill="currentColor" />
    </Icon>
  );
}

/** 음반 (outline). 앨범으로 가는 메뉴 항목에 쓴다. */
export function DiscIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <circle cx="8" cy="8" r="6" />
      <circle cx="8" cy="8" r="1.75" />
    </Icon>
  );
}

/** 앱 창 (outline). 알림 영역 메뉴의 "앱 열기"에 쓴다. */
export function AppWindowIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <rect x="2.25" y="3" width="11.5" height="10" rx="2" />
      <line x1="2.25" y1="6.25" x2="13.75" y2="6.25" />
    </Icon>
  );
}

/** 전원 (outline). 알림 영역 메뉴의 "종료"에 쓴다. */
export function PowerIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="8" y1="2.5" x2="8" y2="7.25" />
      <path d="M4.6 4.75 A5.25 5.25 0 1 0 11.4 4.75" />
    </Icon>
  );
}

/** 미니 플레이어에서 원래 창 크기로 복원 (outline). 왼쪽 위로 펼쳐지는 대각선 화살표. */
export function ExitMiniPlayerIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <path d="M9.5 3 H13 V6.5" />
      <path d="M6.5 13 H3 V9.5" />
      <line x1="13" y1="3" x2="9.25" y2="6.75" />
      <line x1="3" y1="13" x2="6.75" y2="9.25" />
    </Icon>
  );
}
