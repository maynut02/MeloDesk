import { memo, useLayoutEffect, useRef } from "react";
import { HeartIcon } from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";
import { toggleLike, useLiked } from "@/lib/library";
import { prefersReducedMotion } from "@/lib/motion";
import type { Track } from "@/lib/song";

const HEART_ON = <HeartIcon solid />;
const HEART_OFF = <HeartIcon />;
const POP_EASE = "cubic-bezier(0.23, 1, 0.32, 1)";

/** 좋아요 버튼. 누른 곡은 하트가 채워진다. 연결한 YouTube Music 계정의 좋아요다(lib/library). 크기와 바탕은 쓰는 쪽이 className으로 정한다. */
export const LikeButton = memo(function LikeButton({
  track,
  className,
  shortcut,
}: {
  track: Track;
  className: string;
  shortcut?: string;
}) {
  const liked = useLiked(track.videoId);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const prevRef = useRef({ videoId: track.videoId, liked });
  const animRef = useRef<Animation | null>(null);

  // 같은 곡에서 좋아요 상태가 바뀔 때만 비대칭 마이크로 애니메이션을 실행한다(곡 전환 시에는 튀지 않는다).
  // 좋아요 추가: 탄력 있는 280ms 팝 / 좋아요 취소: 과장 없는 조용한 140ms 안착.
  useLayoutEffect(() => {
    const prev = prevRef.current;
    prevRef.current = { videoId: track.videoId, liked };
    if (prev.videoId !== track.videoId || prev.liked === liked) return;
    if (prefersReducedMotion()) return;
    const swap = buttonRef.current?.querySelector<HTMLElement>("[data-icon-swap]");
    if (!swap || typeof swap.animate !== "function") return;
    animRef.current?.cancel();
    animRef.current = liked
      ? swap.animate(
          [
            { transform: "scale(0.84)", offset: 0 },
            { transform: "scale(1.22)", offset: 0.42 },
            { transform: "scale(0.96)", offset: 0.74 },
            { transform: "scale(1)", offset: 1 },
          ],
          { duration: 280, easing: POP_EASE },
        )
      : swap.animate(
          [
            { transform: "scale(0.92)", offset: 0 },
            { transform: "scale(1)", offset: 1 },
          ],
          { duration: 140, easing: POP_EASE },
        );
    return () => {
      animRef.current?.cancel();
      animRef.current = null;
    };
  }, [track.videoId, liked]);

  return (
    <button
      ref={buttonRef}
      type="button"
      className={className}
      aria-label="좋아요"
      aria-pressed={liked}
      data-tooltip={liked ? "좋아요 취소" : "좋아요"}
      data-shortcut={shortcut}
      onClick={() => toggleLike(track)}
    >
      <IconSwap active={liked} on={HEART_ON} off={HEART_OFF} />
    </button>
  );
});
