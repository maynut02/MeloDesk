import { memo, useEffect, useMemo, useRef, useState, type CSSProperties, type FocusEvent, type ReactNode } from "react";
import styles from "./MarqueeText.module.css";

/** 반복되는 두 글자 사이 간격(px). */
const GAP_PX = 48;
/** 양 끝을 흐리게 하는 폭(px). */
const FADE_PX = 12;
/** 흘러가는 속도(px/초). */
const SPEED_PX_PER_SEC = 32;
/** 한 바퀴마다 처음 위치에서 멈춰 있는 시간(ms). */
const HOLD_MS = 2500;
/** 마우스·초점이 온 줄만 흐르는 곳(flowing)에서 멈춰 있는 시간(ms). 기다리게 하지 않도록 짧게 둔다. */
const ROW_HOLD_MS = 800;

const BOX_STYLE = { "--fade": `${FADE_PX}px` } as CSSProperties;
const TRACK_STYLE = { "--gap": `${GAP_PX}px` } as CSSProperties;
const reducedMotionQuery = typeof window !== "undefined" ? window.matchMedia("(prefers-reduced-motion: reduce)") : null;

function prefersReducedMotion(): boolean {
  return reducedMotionQuery?.matches ?? false;
}

const resizeHandlers = new WeakMap<Element, (entry: ResizeObserverEntry) => void>();
let sharedResizeObserver: ResizeObserver | null = null;

function observeResize(element: Element, handler: (entry: ResizeObserverEntry) => void): () => void {
  if (!sharedResizeObserver) {
    sharedResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        resizeHandlers.get(entry.target)?.(entry);
      }
    });
  }
  resizeHandlers.set(element, handler);
  sharedResizeObserver.observe(element);
  return () => {
    resizeHandlers.delete(element);
    sharedResizeObserver?.unobserve(element);
  };
}

/**
 * 창이 숨겨지거나(document.hidden) 재생 패널이 접히고 펼쳐져 inert 상태가 바뀔 때
 * 보이지 않는 흐르는 글자(Web Animations)를 일시정지·재개한다.
 */
const visibilitySyncers = new Set<() => void>();
let rootObserver: MutationObserver | null = null;

function notifyVisibilitySyncers(): void {
  for (const sync of visibilitySyncers) sync();
}

function subscribeVisibility(sync: () => void): () => void {
  if (visibilitySyncers.size === 0) {
    document.addEventListener("visibilitychange", notifyVisibilitySyncers);
    rootObserver = new MutationObserver(notifyVisibilitySyncers);
    rootObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-player-expanded", "data-doc-hidden"],
    });
  }
  visibilitySyncers.add(sync);
  return () => {
    visibilitySyncers.delete(sync);
    if (visibilitySyncers.size === 0) {
      document.removeEventListener("visibilitychange", notifyVisibilitySyncers);
      rootObserver?.disconnect();
      rootObserver = null;
    }
  };
}

type Props = {
  text: string;
  /**
   * 줄 높이가 정해진 곳(목록 줄, 미니 플레이어, 메뉴 제목)에 쓴다.
   * 흐르지 않을 때(움직임을 줄이는 설정, flowing이 false)에도 줄바꿈하지 않고 말줄임으로 둔다.
   */
  singleLine?: boolean;
  /**
   * 여럿이 한 화면에 놓이는 목록에서 마우스·초점이 온 줄만 흐르게 할 때 넘긴다(singleLine과 함께).
   * false면 말줄임으로 멈춰 있고, true인 동안만 흐른다. 넘기지 않으면 넘칠 때 늘 흐른다.
   */
  flowing?: boolean;
  /**
   * 글자 대신 그릴 것(이름마다 링크인 아티스트 줄). 넘기면 늘 한 줄이고, 링크에 올렸을 때 뜨는 배경이 잘리지 않게 상자가 조금 넓다.
   * 넘쳐도 말풍선은 띄우지 않는다. 누르려고 올린 링크 위를 말풍선이 덮는다.
   */
  children?: ReactNode;
  /** 흐를 때 뒤에 붙는 둘째 벌에 그릴 것. 넘기지 않으면 children을 한 번 더 그린다. */
  copy?: ReactNode;
};

/**
 * 한 줄에 다 들어가면 그대로, 넘치면 줄바꿈 없이 왼쪽으로 흘려보낸다.
 * 끝과 처음이 이어지도록 글자를 한 벌 더 붙이고, 정확히 한 벌 길이만큼 이동한 뒤 처음으로 돌아간다.
 * 상자는 놓인 자리 폭 안에만 그린다. 왼쪽 페이드는 글자가 움직이는 동안에만 벌어져, 멈춰 있을 때 첫 글자를 가리지 않는다.
 */
export const MarqueeText = memo(function MarqueeText({ text, singleLine = false, flowing, children, copy }: Props) {
  const boxRef = useRef<HTMLSpanElement>(null);
  const trackRef = useRef<HTMLSpanElement>(null);
  const textRef = useRef<HTMLSpanElement>(null);
  const focusPausedRef = useRef(false);
  /** 한 바퀴에 이동할 거리(px). 0이면 넘치지 않는다. */
  const [distance, setDistance] = useState(0);

  const still = flowing === false;
  if (still && distance !== 0) setDistance(0);
  const rich = children !== undefined;
  const oneLine = singleLine || rich;
  const overflowing = distance > 0;

  useEffect(() => {
    const box = boxRef.current;
    const inner = textRef.current;
    if (!box || !inner) return;
    // 한 줄로만 두는 곳은 움직임을 줄이는 설정이면 재지 않는다. 글자를 한 벌 더 붙이지 않고 말줄임으로 남는다.
    if (oneLine && prefersReducedMotion()) return;
    // 놓인 크기로 잰다. 화면에 그려진 크기(getBoundingClientRect)는 접힌 재생 패널처럼 줄여 그린 곳에서 줄어든 값이라,
    // 접혀 있는 동안 바뀐 긴 글자를 넘치지 않는 것으로 본다. 상자는 안쪽 여백(링크가 든 줄은 넓혀 둔다)을 뺀 자리를 본다.
    let textWidth = 0;
    let room = 0;
    let hasText = false;
    let hasRoom = false;
    const update = () => {
      if (!hasText || !hasRoom) return;
      setDistance(textWidth > room + 0.5 ? textWidth + GAP_PX : 0);
    };
    const stopBox = observeResize(box, (entry) => {
      room = entry.contentBoxSize?.[0]?.inlineSize ?? entry.contentRect.width;
      hasRoom = true;
      update();
    });
    const stopInner = observeResize(inner, (entry) => {
      textWidth = entry.borderBoxSize?.[0]?.inlineSize ?? entry.contentRect.width;
      hasText = true;
      update();
    });
    return () => {
      stopBox();
      stopInner();
    };
  }, [oneLine, still]);

  useEffect(() => {
    const box = boxRef.current;
    const track = trackRef.current;
    if (!box || !track || distance === 0 || prefersReducedMotion()) return;
    const holdMs = flowing === undefined ? HOLD_MS : ROW_HOLD_MS;
    const scrollMs = (distance / SPEED_PX_PER_SEC) * 1000;
    const duration = holdMs + scrollMs;
    const hold = holdMs / duration;
    // 글자가 페이드 폭만큼 움직이는 동안 왼쪽 페이드를 벌리고, 다음 바퀴의 첫 글자가 돌아올 때 같은 속도로 닫는다.
    const fadeSpan = ((FADE_PX / SPEED_PX_PER_SEC) * 1000) / duration;
    const timing = { duration, iterations: Infinity };
    // 정지 구간의 길이가 글자 길이마다 달라서 CSS keyframes 대신 Web Animations로 만든다.
    const animations = [
      track.animate(
        [
          { transform: "translate3d(0, 0, 0)", offset: 0 },
          { transform: "translate3d(0, 0, 0)", offset: hold, easing: "linear" },
          { transform: `translate3d(${-distance}px, 0, 0)`, offset: 1 },
        ],
        timing,
      ),
      box.animate(
        [
          { "--fade-start": "0px", offset: 0 },
          { "--fade-start": "0px", offset: hold },
          { "--fade-start": `${FADE_PX}px`, offset: hold + fadeSpan },
          { "--fade-start": `${FADE_PX}px`, offset: 1 - fadeSpan },
          { "--fade-start": "0px", offset: 1 },
        ],
        timing,
      ),
    ];

    const syncPlayState = () => {
      if (focusPausedRef.current) return;
      const hidden = document.hidden || box.closest("[inert], [hidden]") !== null;
      for (const animation of animations) {
        if (hidden) {
          if (animation.playState === "running") animation.pause();
        } else if (animation.playState !== "running") {
          animation.play();
        }
      }
    };

    syncPlayState();
    const unsubscribe = subscribeVisibility(syncPlayState);
    return () => {
      unsubscribe();
      animations.forEach((animation) => animation.cancel());
    };
  }, [distance, flowing]);

  // 가려진 링크가 키보드 초점을 받으면 브라우저가 그 링크를 보이려고 이 상자를 옆으로 스크롤한다. 흐르는 채로 두면 초점 받은 링크가
  // 다시 밀려 나가므로, 초점이 안에 있는 동안은 처음 자리에 세워 두고 스크롤로만 보인다. 초점이 나가면 되돌리고 다시 흐른다.
  // 마우스로 누른 링크는 이미 보이는 것이고, 세우면 누르는 사이 링크가 손 밑에서 달아나므로 건드리지 않는다.
  useEffect(() => {
    const box = boxRef.current;
    const track = trackRef.current;
    if (!box || !track || !rich || !overflowing) return;
    const animations = () => [...box.getAnimations(), ...track.getAnimations()];
    const onFocusIn = (event: globalThis.FocusEvent) => {
      if (!(event.target instanceof Element) || !event.target.matches(":focus-visible")) return;
      focusPausedRef.current = true;
      for (const animation of animations()) {
        animation.pause();
        animation.currentTime = 0;
      }
      event.target.scrollIntoView({ block: "nearest", inline: "nearest" });
    };
    const onFocusOut = () => {
      focusPausedRef.current = false;
      box.scrollLeft = 0;
      if (document.hidden || box.closest("[inert], [hidden]") !== null) return;
      for (const animation of animations()) animation.play();
    };
    box.addEventListener("focusin", onFocusIn);
    box.addEventListener("focusout", onFocusOut);
    return () => {
      focusPausedRef.current = false;
      box.removeEventListener("focusin", onFocusIn);
      box.removeEventListener("focusout", onFocusOut);
    };
  }, [rich, overflowing]);

  if (still) return <span className={`${styles.box} ${styles.still}`}>{text}</span>;

  return (
    <span
      ref={boxRef}
      className={[styles.box, oneLine ? styles.singleLine : "", rich ? styles.rich : ""].filter(Boolean).join(" ")}
      style={BOX_STYLE}
      data-overflow={overflowing || undefined}
      // 마우스를 올린 줄이 흐르는 곳은 흐르는 것으로 전체를 보이므로 말풍선을 띄우지 않는다.
      data-tooltip={overflowing && flowing === undefined && !rich ? text : undefined}
    >
      <span ref={trackRef} className={styles.track} style={TRACK_STYLE}>
        <span ref={textRef}>{children ?? text}</span>
        {overflowing ? <span aria-hidden="true">{copy ?? children ?? text}</span> : null}
      </span>
    </span>
  );
});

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
