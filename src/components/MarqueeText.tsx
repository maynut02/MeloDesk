import { memo, useEffect, useMemo, useRef, useState, type CSSProperties, type FocusEvent, type KeyboardEvent, type ReactNode } from "react";
import { prefersReducedMotion } from "@/lib/motion";
import styles from "./MarqueeText.module.css";

const GAP_PX = 48;
const SPEED_PX_PER_SEC = 32;
const FADE_PX = 12;
const FADE_MS = (FADE_PX / SPEED_PX_PER_SEC) * 1000;
const HOLD_MS = 2500;
const ROW_HOLD_MS = 800;

type Props = {
  text: string;
  /** 줄 높이가 정해진 곳(목록 줄, 미니 플레이어, 메뉴 제목)은 움직임을 줄여도 줄바꿈하지 않는다. */
  singleLine?: boolean;
  /** 목록은 마우스·초점이 온 줄만 흐른다. 생략하면 넘칠 때마다 흐른다. */
  flowing?: boolean;
  /** 재생 화면은 호버·키보드 초점에 한 번만 흐른다. expand는 알약 펼침 버튼이 초점을 받는다. */
  reveal?: "self" | "expand";
  /** 아티스트 링크 한 줄. 둘째 벌은 누를 수 있지만 Tab은 서지 않는다. */
  children?: ReactNode;
  copy?: ReactNode;
};

/** 목록에서 가만히 있는 줄은 측정도, 구독도 하지 않는다. */
export const MarqueeText = memo(function MarqueeText(props: Props) {
  return props.flowing === false ? <span className={styles.still}>{props.text}</span> : <MeasuredLine {...props} />;
});

/** 움직임을 줄인 미니 창은 한 줄 높이가 고정되어 있다. 키보드로 제목을 직접 넘겨 읽는다. */
function readTitle(event: KeyboardEvent<HTMLSpanElement>) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || !prefersReducedMotion()) return;
  const box = event.currentTarget;
  if (event.key === "ArrowLeft") box.scrollLeft -= box.clientWidth / 2;
  else if (event.key === "ArrowRight") box.scrollLeft += box.clientWidth / 2;
  else if (event.key === "Home") box.scrollLeft = 0;
  else if (event.key === "End") box.scrollLeft = box.scrollWidth;
  else return;
  event.preventDefault();
}

function focusLink(event: FocusEvent<HTMLSpanElement>) {
  if (event.target.matches(":focus-visible")) {
    event.target.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
}

function resetScroll(event: FocusEvent<HTMLSpanElement>) {
  event.currentTarget.scrollLeft = 0;
}

function MeasuredLine({ text, singleLine, flowing, reveal, children, copy }: Props) {
  const boxRef = useRef<HTMLSpanElement>(null);
  const trackRef = useRef<HTMLSpanElement>(null);
  const [distance, setDistance] = useState(0);
  const rich = children !== undefined;
  const overflow = distance > 0;
  const focusable = reveal === "self" && overflow && !rich;

  useEffect(() => {
    const box = boxRef.current!;
    const track = trackRef.current!;
    // 접힌 재생 화면의 transform과 링크 알약의 바깥 여백을 제외한 실제 배치 폭을 비교한다.
    // 둘째 벌은 absolute라 첫 벌의 폭과 관찰 결과에 영향을 주지 않는다.
    let room = 0;
    let width = 0;
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.target === box) room = entry.contentRect.width;
        else width = entry.contentRect.width;
      }
      setDistance(room > 0 && width > room + 0.5 ? width + GAP_PX : 0);
    });
    observer.observe(box);
    observer.observe(track);
    return () => observer.disconnect();
  }, []);

  const hold = flowing || reveal ? ROW_HOLD_MS : HOLD_MS;
  const duration = hold + (distance / SPEED_PX_PER_SEC) * 1000;
  const timing = overflow ? ({
    "--gap": `${GAP_PX}px`,
    "--duration": `${duration}ms`,
    "--hold": `${(hold / duration) * 100}%`,
    "--marquee-edge": `${FADE_PX}px`,
    "--edge-span": `${(FADE_MS / duration) * 100}%`,
  } as CSSProperties) : undefined;

  return (
    <span
      ref={boxRef}
      className={`${styles.box}${singleLine || rich ? ` ${styles.singleLine}` : ""}${rich ? ` ${styles.rich}` : ""}`}
      data-overflow={overflow || undefined}
      data-reveal={reveal}
      style={timing}
      tabIndex={focusable ? 0 : undefined}
      data-tooltip={overflow && flowing === undefined && !rich && !(reveal && singleLine) ? text : undefined}
      onKeyDown={focusable && singleLine ? readTitle : undefined}
      onFocus={rich ? focusLink : undefined}
      onBlur={rich || focusable ? resetScroll : undefined}
    >
      <span ref={trackRef} className={styles.track}>
        {children ?? text}
        {overflow ? <span className={styles.copy} aria-hidden="true">{copy ?? text}</span> : null}
      </span>
    </span>
  );
}

/**
 * 목록 줄에 마우스가 올라와 있거나 키보드 초점이 와 있는지. 돌려준 handlers를 그 줄에 달고, flowing을 MarqueeText에 넘긴다.
 * 마우스로 눌러 생긴 초점은 치지 않는다. 마우스가 떠난 뒤에도 계속 흐르게 되기 때문이다.
 */
export function useRowFlow() {
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const handlers = useMemo(
    () => ({
      onPointerEnter: () => setHovered(true),
      onPointerLeave: () => setHovered(false),
      onFocus: (event: FocusEvent<HTMLElement>) => setFocused(event.currentTarget.matches(":focus-visible")),
      onBlur: () => setFocused(false),
    }),
    [],
  );
  return {
    flowing: hovered || focused,
    handlers,
  };
}
