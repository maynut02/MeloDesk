import { Icon, SPEAKER_PATH, type IconProps } from "./iconsBase";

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

/** 이전 곡 (solid). NextIcon의 정확한 좌우 반전(x → 16 - x)으로 20px에서도 막대와 세모 사이 간격을 확보한다. */
export function PreviousIcon(props: IconProps) {
  return (
    <Icon solid {...props}>
      <path
        d="M11.65 3.728 L6.26 7.156 C5.64 7.549 5.64 8.451 6.26 8.844 L11.65 12.272 C12.31 12.696 13.18 12.217 13.18 11.428 V4.572 C13.18 3.783 12.31 3.304 11.65 3.728 Z"
        fill="currentColor"
      />
      <rect x="2.8" y="3.5" width="1.5" height="9" rx="0.75" fill="currentColor" />
    </Icon>
  );
}

/** 다음 곡 (solid). 재생 아이콘의 세모 뒤에 막대를 세우고 20px에서도 여백이 분리되도록 배치했다. */
export function NextIcon(props: IconProps) {
  return (
    <Icon solid {...props}>
      <path
        d="M4.35 3.728 L9.74 7.156 C10.36 7.549 10.36 8.451 9.74 8.844 L4.35 12.272 C3.69 12.696 2.82 12.217 2.82 11.428 V4.572 C2.82 3.783 3.69 3.304 4.35 3.728 Z"
        fill="currentColor"
      />
      <rect x="11.7" y="3.5" width="1.5" height="9" rx="0.75" fill="currentColor" />
    </Icon>
  );
}

/** 현재 재생목록 (outline). 줄 셋과 둥근 채움 재생 세모(stroke="none"으로 1.75px 외곽선 비대를 막는다). */
export function QueueIcon(props: IconProps) {
  return (
    <Icon {...props}>
      <line x1="2.25" y1="3.75" x2="13.75" y2="3.75" />
      <line x1="2.25" y1="8" x2="7.5" y2="8" />
      <line x1="2.25" y1="12.25" x2="7.5" y2="12.25" />
      <path
        d="M11.1 7.4 L14.0 9.45 C14.48 9.79 14.48 10.46 14.0 10.8 L11.1 12.85 C10.6 13.2 9.95 12.84 9.95 12.2 V8.05 C9.95 7.41 10.6 7.05 11.1 7.4 Z"
        fill="currentColor"
        stroke="none"
      />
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
