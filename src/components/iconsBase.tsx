import type { SVGProps } from "react";

export type IconProps = SVGProps<SVGSVGElement>;

/** IconMCP stroke 1.75(24px에서 1.75px)를 16단위 격자로 옮긴 값. */
export const OUTLINE_STROKE = (1.75 * 16) / 24;
/** IconMCP stroke 1.25를 16단위 격자로 옮긴 값. 채운 아이콘의 모서리를 둥글린다. */
export const SOLID_STROKE = (1.25 * 16) / 24;

/** IconMCP volume 아이콘의 스피커 본체 경로. 음량 아이콘(iconsCore)과 음량 평준화 아이콘(iconsApp)이 공유한다. */
export const SPEAKER_PATH =
  "M3.05 6 L4.75 6 L6.657 4.239 C7.17 3.766 8 4.13 8 4.827 L8 11.173 C8 11.87 7.17 12.234 6.657 11.761 L4.75 10 L3.05 10 C2.608 10 2.25 9.642 2.25 9.2 L2.25 6.8 C2.25 6.358 2.608 6 3.05 6 Z";

export function Icon({ solid = false, children, ...props }: IconProps & { solid?: boolean }) {
  return (
    <svg
      viewBox="0 0 16 16"
      width="1em"
      height="1em"
      fill="none"
      stroke="currentColor"
      strokeWidth={solid ? SOLID_STROKE : OUTLINE_STROKE}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      data-outline={solid ? undefined : ""}
      {...props}
    >
      {children}
    </svg>
  );
}
