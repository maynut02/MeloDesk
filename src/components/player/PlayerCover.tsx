import { memo, useCallback, useEffect, useMemo, useState, type SyntheticEvent, type TransitionEvent } from "react";
import { thumbnailUrls } from "@/lib/youtube";
import styles from "./PlayerCover.module.css";

type Props = {
  videoId: string;
  /** 자동 생성 음원이면 썸네일 가운데 정사각형(앨범아트)만 보여 준다. 아직 모르면(null) 알 때까지 그림을 보이지 않는다. */
  artTrack: boolean | null;
  onToggle: () => void;
  ariaLabel?: string;
  tooltip?: string;
};

/** maxresdefault가 없는 영상은 404와 함께 120×90 회색 그림을 돌려준다. */
const MISSING_THUMBNAIL_WIDTH = 120;

/**
 * 곡이 바뀐 뒤 새 그림을 이만큼 기다려도 보이지 않으면, 앞 곡의 그림을 걷어 스켈레톤을 보인다(ms).
 * 그 안에 보이면 앞 곡의 그림 위로 바로 겹쳐 바뀐다.
 */
const HOLD_MS = 300;

/** 그림 한 장. 곡이 바뀔 때마다 key를 새로 받아, 같은 곡으로 돌아와도 썸네일 후보를 처음부터 다시 시도한다. */
type Layer = { key: number; videoId: string; artTrack: boolean | null };

/**
 * 재생 패널의 앨범아트. 소리는 재생 엔진이 내고 화면에는 이 그림만 둔다. 클릭은 재생/일시정지로 받고,
 * 마우스를 올리면 살짝 어두워진다. 누른 뒤 뜨는 재생/일시정지 효과는 SongPlayer가 그린다.
 *
 * 그림은 쓸 수 있는 썸네일을 다 받고 어떻게 채울지(앨범아트만인지 영상 화면 전체인지) 정해진 뒤에 서서히 보인다.
 * 그 전에 보이면 없는 썸네일의 회색 그림이나, 음원 영상의 16:9 썸네일이 위아래 띠와 함께 잠깐 보였다가 바뀐다.
 * 그 전까지는 맨 아래의 스켈레톤이 깜빡인다.
 *
 * 곡이 바뀌면 앞 곡의 그림을 새 그림 밑에 깔아 둔다. 새 그림이 HOLD_MS 안에 보이면 그 위로 겹쳐 바뀌고(앨범아트 → 앨범아트),
 * 늦으면 앞 곡의 그림이 서서히 걷혀 스켈레톤이 드러난 뒤 새 그림이 그 위로 나타난다(앨범아트 → 스켈레톤 → 앨범아트).
 * 앞 곡의 그림은 새 그림이 다 나타나거나 자신이 다 걷히면 치운다.
 */
export const PlayerCover = memo(function PlayerCover({
  videoId,
  artTrack,
  onToggle,
  ariaLabel = "재생 또는 일시정지",
  tooltip,
}: Props) {
  const [current, setCurrent] = useState<Layer>({ key: 0, videoId, artTrack });
  /** 지금 곡의 그림 밑에 깔린 앞 곡의 그림. 바뀌는 동안만 있다. */
  const [previous, setPrevious] = useState<Layer | null>(null);
  /** 앞 곡의 그림을 걷기 시작했다(HOLD_MS가 지나도록 새 그림이 보이지 않았다). */
  const [leaving, setLeaving] = useState(false);
  /** 썸네일을 다 받은 그림, 마지막 후보까지 받지 못한 그림(Layer의 key) */
  const [loadedKey, setLoadedKey] = useState<number | null>(null);
  const [failedKey, setFailedKey] = useState<number | null>(null);
  const shown = loadedKey === current.key && current.artTrack !== null;

  if (videoId !== current.videoId) {
    // 지금 보이는 것을 밑에 깐다. 지금 곡의 그림이 아직 보이지 않으면 깔려 있던 앞 곡의 그림이 보이는 것이고, 그것마저 걷혔으면 스켈레톤이다.
    setPrevious(shown ? current : leaving ? null : previous);
    setCurrent({ key: current.key + 1, videoId, artTrack });
    setLeaving(false);
  } else if (artTrack !== current.artTrack) {
    setCurrent({ ...current, artTrack });
  }

  useEffect(() => {
    if (previous === null || shown) return;
    const timer = window.setTimeout(() => setLeaving(true), HOLD_MS);
    return () => window.clearTimeout(timer);
  }, [previous, current.key, shown]);

  const dropPrevious = useCallback(() => setPrevious(null), []);
  const handleLoaded = useCallback((key: number) => setLoadedKey(key), []);
  const handleFailed = useCallback((key: number) => setFailedKey(key), []);

  return (
    // 키보드로는 아래 재생 버튼을 쓰므로 Tab 순서에서는 뺀다.
    <button
      type="button"
      tabIndex={-1}
      aria-label={ariaLabel}
      data-tooltip={tooltip}
      className={styles.shield}
      data-loading={(!shown && failedKey !== current.key) || undefined}
      onClick={onToggle}
    >
      {previous ? (
        // 다 걷히면 치운다.
        <CoverImage key={previous.key} layer={previous} shown leaving={leaving} onFaded={leaving ? dropPrevious : undefined} />
      ) : null}
      <CoverImage
        key={current.key}
        layer={current}
        shown={shown}
        onLoaded={handleLoaded}
        onFailed={handleFailed}
        // 다 나타나면 밑에 깔린 앞 곡의 그림은 가려져 보이지 않으니 치운다.
        onFaded={shown ? dropPrevious : undefined}
      />
    </button>
  );
});

type CoverImageProps = {
  layer: Layer;
  /** 썸네일을 다 받고 채우는 방식이 정해졌다. 서서히 나타난다. */
  shown: boolean;
  /** 앞 곡의 그림을 걷는다. 서서히 사라진다. */
  leaving?: boolean;
  onLoaded?: (key: number) => void;
  onFailed?: (key: number) => void;
  /** 나타나거나 사라지는 것이 끝났다. */
  onFaded?: () => void;
};

const CoverImage = memo(function CoverImage({ layer, shown, leaving = false, onLoaded, onFailed, onFaded }: CoverImageProps) {
  const sources = useMemo(() => thumbnailUrls(layer.videoId), [layer.videoId]);
  const [sourceIndex, setSourceIndex] = useState(0);
  const [letterboxed, setLetterboxed] = useState(false);

  const tryNext = () => {
    if (sourceIndex === sources.length - 1) onFailed?.(layer.key);
    else setSourceIndex(sourceIndex + 1);
  };

  const onLoad = (event: SyntheticEvent<HTMLImageElement>) => {
    const { naturalWidth, naturalHeight } = event.currentTarget;
    if (naturalWidth === MISSING_THUMBNAIL_WIDTH) return tryNext();
    // hqdefault는 16:9 화면 위아래에 검은 띠를 붙인 4:3 그림이다.
    setLetterboxed(Math.abs(naturalWidth / naturalHeight - 4 / 3) < 0.01);
    onLoaded?.(layer.key);
  };

  const onTransitionEnd = (event: TransitionEvent<HTMLImageElement>) => {
    if (event.propertyName === "opacity") onFaded?.();
  };

  return (
    <img
      src={sources[sourceIndex]}
      alt=""
      decoding="async"
      draggable={false}
      className={styles.cover}
      data-fit={layer.artTrack ? "art" : "video"}
      data-letterboxed={letterboxed || undefined}
      data-shown={shown || undefined}
      data-leaving={leaving || undefined}
      onLoad={onLoad}
      onError={tryNext}
      onTransitionEnd={onTransitionEnd}
    />
  );
});
