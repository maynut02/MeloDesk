import { useRef, type CSSProperties, type KeyboardEvent } from "react";
import styles from "./SegmentedTabs.module.css";

export type TabOption<T extends string> = {
  readonly value: T;
  readonly label: string;
};

type Props<T extends string> = {
  options: readonly TabOption<T>[];
  value: T;
  onChange: (value: T, direction: "forward" | "back") => void;
  label: string;
  /** 탭 버튼 id와 aria-controls 접두사(role="tabpanel"과 연결할 때 쓴다). */
  idPrefix?: string;
  /** 툴바 옆 작은 높이("compact") 또는 기본 높이("default", LyricsDialog와 같다). */
  size?: "default" | "compact";
  /** 배경 위에 떠 있는 탭(재생 화면)은 뒤를 흐린다. */
  blur?: boolean;
  className?: string;
};

/**
 * 가사 추가 창(LyricsDialog)과 같은 슬라이딩 알약 탭 바.
 * 고른 탭 뒤의 밝은 알약(.indicator)이 GPU transform으로 건너가며, 화살표(←·→)·Home·End 키로도 옮길 수 있다.
 */
export function SegmentedTabs<T extends string>({
  options,
  value,
  onChange,
  label,
  idPrefix,
  size = "default",
  blur = false,
  className,
}: Props<T>) {
  const buttonsRef = useRef<(HTMLButtonElement | null)[]>([]);
  const activeIndex = Math.max(
    0,
    options.findIndex((opt) => opt.value === value),
  );

  const selectAt = (index: number, focus = false) => {
    const target = options[index];
    if (!target || target.value === value) return;
    onChange(target.value, index > activeIndex ? "forward" : "back");
    if (focus) buttonsRef.current[index]?.focus();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (options.length < 2) return;
    let next: number | null = null;
    if (event.key === "ArrowRight") next = (activeIndex + 1) % options.length;
    else if (event.key === "ArrowLeft") next = (activeIndex - 1 + options.length) % options.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = options.length - 1;
    if (next === null) return;
    event.preventDefault();
    selectAt(next, true);
  };

  const classes = [
    styles.tabs,
    size === "compact" ? styles.compact : "",
    blur ? styles.blur : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      role="tablist"
      aria-label={label}
      className={classes}
      style={{ "--tab-count": options.length, "--tab-index": activeIndex } as CSSProperties}
      onKeyDown={onKeyDown}
    >
      <span className={styles.indicator} aria-hidden="true" />
      {options.map((option, index) => {
        const selected = option.value === value;
        return (
          <button
            key={option.value}
            ref={(node) => {
              buttonsRef.current[index] = node;
            }}
            type="button"
            role="tab"
            id={idPrefix ? `${idPrefix}-${option.value}` : undefined}
            aria-selected={selected}
            aria-controls={idPrefix ? `${idPrefix}-${option.value}-panel` : undefined}
            tabIndex={selected ? 0 : -1}
            className={styles.tab}
            onClick={() => selectAt(index)}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
