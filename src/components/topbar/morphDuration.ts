import { useLayoutEffect, type RefObject } from "react";

/**
 * 펼침 패널(.morph)의 펼침·접힘 시간을 실제 이동 거리(px)의 제곱근(sub-linear) 곡선으로 보정한다.
 * Material 3 / Apple Fluid Motion 원칙에 따라 짧은 패널은 민첩하게, 긴 패널은 급발진하지 않고
 * 시각적으로 균일한 속도로 펼쳐지고 닫히도록 맞춘다.
 *
 * - 기준 거리(REF_PX): 중간 크기 메뉴(설정 메뉴 등)의 대각 이동 폭.
 * - 열림은 TopBar.module.css의 --spring 곡선(초반 19%에 1.0 도달, ~45%에 안착)에 맞춘 총 전환 시간.
 * - 닫힘은 cubic-bezier(0.2, 0, 0, 1) 감속 곡선으로 열림보다 경쾌하게 접힌다.
 */
const REF_PX = 280;
const BASE_OPEN_MS = 300;
const MIN_OPEN_MS = 220;
const MAX_OPEN_MS = 420;
const BASE_CLOSE_MS = 180;
const MIN_CLOSE_MS = 130;
const MAX_CLOSE_MS = 260;
/** 한 점에서 뜨는 고빈도 컨텍스트 메뉴([data-side])는 커서 원점에서 과도한 바운스 없이 경쾌하게 펼쳐지고 접힌다. */
const DATA_SIDE_OPEN_MS = 210;
const DATA_SIDE_MIN_OPEN_MS = 180;
const DATA_SIDE_MAX_OPEN_MS = 240;
const DATA_SIDE_CLOSE_MS = 150;
const DATA_SIDE_MIN_CLOSE_MS = 130;
const DATA_SIDE_MAX_CLOSE_MS = 170;

/** 가로 펼침 가중치. 드롭다운·팝오버는 세로 펼침 길이가 체감 속도를 주도하되 가로 전개도 함께 반영한다. */
const HORIZONTAL_WEIGHT = 0.6;

type MorphDurations = {
  openMs: number;
  closeMs: number;
};

const reducedMotionQuery = typeof window !== "undefined" ? window.matchMedia("(prefers-reduced-motion: reduce)") : null;

function prefersReducedMotion(): boolean {
  return reducedMotionQuery?.matches ?? false;
}

/**
 * 패널이 트리거(또는 한 점)에서 펼쳐지는 실제 변위(px)로부터 체감 균일 열림·닫힘 시간을 계산한다.
 */
function computeMorphDurations(
  panel: HTMLElement,
  trigger?: HTMLElement | null,
  floating?: HTMLElement | null,
): MorphDurations {
  if (prefersReducedMotion()) return { openMs: 0, closeMs: 0 };

  const popoverRoot = floating ?? panel.closest<HTMLElement>("[popover]");
  const isDataSide = Boolean(popoverRoot?.hasAttribute("data-side"));

  const panelW = panel.offsetWidth;
  const panelH = panel.offsetHeight;
  if (panelW <= 0 && panelH <= 0) {
    return isDataSide
      ? { openMs: DATA_SIDE_OPEN_MS, closeMs: DATA_SIDE_CLOSE_MS }
      : { openMs: BASE_OPEN_MS, closeMs: BASE_CLOSE_MS };
  }

  let triggerW = 0;
  let triggerH = 0;
  if (!isDataSide) {
    if (trigger && trigger.offsetWidth > 0 && trigger.offsetHeight > 0) {
      triggerW = trigger.offsetWidth;
      triggerH = trigger.offsetHeight;
    } else if (popoverRoot && popoverRoot.offsetWidth > 0 && popoverRoot.offsetHeight > 0) {
      triggerW = popoverRoot.offsetWidth;
      triggerH = popoverRoot.offsetHeight;
    }
  }
  const travelX = Math.max(0, panelW - triggerW);
  const travelY = Math.max(0, panelH - triggerH);

  const span = Math.hypot(HORIZONTAL_WEIGHT * travelX, travelY);
  const scale = Math.sqrt(Math.max(1, span) / REF_PX);

  if (isDataSide) {
    return {
      openMs: Math.min(DATA_SIDE_MAX_OPEN_MS, Math.max(DATA_SIDE_MIN_OPEN_MS, Math.round(DATA_SIDE_OPEN_MS * scale))),
      closeMs: Math.min(
        DATA_SIDE_MAX_CLOSE_MS,
        Math.max(DATA_SIDE_MIN_CLOSE_MS, Math.round(DATA_SIDE_CLOSE_MS * scale)),
      ),
    };
  }

  return {
    openMs: Math.min(MAX_OPEN_MS, Math.max(MIN_OPEN_MS, Math.round(BASE_OPEN_MS * scale))),
    closeMs: Math.min(MAX_CLOSE_MS, Math.max(MIN_CLOSE_MS, Math.round(BASE_CLOSE_MS * scale))),
  };
}

/** 계산된 열림·닫힘 시간을 패널(및 최상위 층 popover 루트)의 CSS 변수에 반영한다. */
function applyMorphDurations(
  panel: HTMLElement,
  trigger?: HTMLElement | null,
  floating?: HTMLElement | null,
): MorphDurations {
  const durations = computeMorphDurations(panel, trigger, floating);
  panel.style.setProperty("--morph-open-dur", `${durations.openMs}ms`);
  panel.style.setProperty("--morph-close-dur", `${durations.closeMs}ms`);
  // 최상위 층(.floating)의 overlay·display 닫힘 지연도 패널의 실제 닫힘 시간과 정확히 맞춘다.
  const popoverRoot = floating ?? panel.closest<HTMLElement>("[popover]");
  if (popoverRoot) popoverRoot.style.setProperty("--morph-close-dur", `${durations.closeMs}ms`);
  return durations;
}

export type MorphDurationOptions = {
  /** 패널이 펼쳐져 나오는 트리거(버튼·입력칸). */
  triggerRef?: RefObject<HTMLElement | null>;
  /** 최상위 층(.floating) popover 루트. 닫힐 때 overlay·display 전환 시간을 함께 맞춘다. */
  floatingRef?: RefObject<HTMLElement | null>;
  /** 매 열림마다 패널을 새로 그리는 경우(Floating.session) 새 요소에 맞춰 다시 잰다. */
  session?: number;
};

/**
 * .morph 패널이 열리기 직전(첫 페인트 전) 실제 크기를 재어 --morph-open-dur·--morph-close-dur를 설정하고,
 * 열려 있는 동안 내용이 바뀌어(검색 결과, 비동기 메뉴 항목, 드릴다운 등) 크기가 달라지면 ResizeObserver로 갱신한다.
 *
 * 열림 시 data-morph-measure를 잠깐 붙여 접힌 시작 모양을 transition 없이 확정하고 크기를 잰 뒤 곧바로 제거한다.
 * 이렇게 해야 앞선 레이아웃 읽기(useDrilldown 등)로 기본 전환 시간의 트랜지션이 먼저 시작되는 일을 막고,
 * 첫 프레임부터 정확한 보정 시간으로 clip-path·opacity·.reveal 전환이 매끄럽게 시작된다.
 */
export function useMorphDuration(
  panelRef: RefObject<HTMLElement | null>,
  open: boolean,
  options?: MorphDurationOptions,
): void {
  const triggerRef = options?.triggerRef;
  const floatingRef = options?.floatingRef;
  const session = options?.session ?? 0;

  useLayoutEffect(() => {
    if (!open) return;
    const panel = panelRef.current;
    if (!panel) return;

    const trigger = triggerRef?.current ?? null;
    const floating = floatingRef?.current ?? null;

    if (prefersReducedMotion()) {
      applyMorphDurations(panel, trigger, floating);
      return;
    }

    // 1) 접힌 시작 상태(transition: none)로 동기 스타일을 확정하면서 실제 펼쳐진 크기를 잰다.
    panel.setAttribute("data-morph-measure", "");
    let lastW = panel.offsetWidth;
    let lastH = panel.offsetHeight;
    const initial = applyMorphDurations(panel, trigger, floating);
    let lastOpen = initial.openMs;
    let lastClose = initial.closeMs;
    // 2) 다음 프레임 페인트 직전에 속성을 제거해 방금 계산한 --morph-open-dur로 정확히 전환을 시작한다.
    panel.removeAttribute("data-morph-measure");

    const observer = new ResizeObserver(() => {
      if (panel.hidden) return;
      const w = panel.offsetWidth;
      const h = panel.offsetHeight;
      if (w === lastW && h === lastH) return;
      lastW = w;
      lastH = h;
      const nextFloating = floatingRef?.current ?? null;
      const next = computeMorphDurations(panel, triggerRef?.current ?? null, nextFloating);
      if (next.openMs === lastOpen && next.closeMs === lastClose) return;
      lastOpen = next.openMs;
      lastClose = next.closeMs;
      panel.style.setProperty("--morph-open-dur", `${next.openMs}ms`);
      panel.style.setProperty("--morph-close-dur", `${next.closeMs}ms`);
      const popoverRoot = nextFloating ?? panel.closest<HTMLElement>("[popover]");
      if (popoverRoot) popoverRoot.style.setProperty("--morph-close-dur", `${next.closeMs}ms`);
    });
    observer.observe(panel);
    return () => observer.disconnect();
  }, [panelRef, open, triggerRef, floatingRef, session]);
}
