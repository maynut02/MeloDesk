import { memo } from "react";
import { HeartIcon } from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";
import { toggleLike, useLiked } from "@/lib/library";
import type { Track } from "@/lib/song";

const HEART_ON = <HeartIcon solid />;
const HEART_OFF = <HeartIcon />;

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
  return (
    <button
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
