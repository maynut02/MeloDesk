import type { SVGProps } from "react";

export type IconProps = SVGProps<SVGSVGElement>;

/** IconMCP stroke 1.75(24px에서 1.75px)를 16단위 격자로 옮긴 값. */
export const OUTLINE_STROKE = (1.75 * 16) / 24;
/** IconMCP stroke 1.25를 16단위 격자로 옮긴 값. 채운 아이콘의 모서리를 둥글린다. */
export const SOLID_STROKE = (1.25 * 16) / 24;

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
