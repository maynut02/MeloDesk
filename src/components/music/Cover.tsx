import { memo, useState } from "react";
import { PlaylistIcon, UserIcon } from "@/components/icons";
import styles from "./Cover.module.css";

type Props = {
  /** YouTube Music이 준 그림 주소. 없으면 아이콘을 보인다. */
  src: string | null;
  /** 아티스트는 동그랗게 보인다. */
  round?: boolean;
  /** 크기와 모서리 반지름은 쓰는 쪽에서 정한다. */
  className: string;
};

/** 앨범·플레이리스트·아티스트의 그림(정사각형). 그림이 없거나 불러오지 못하면 아이콘이다. */
export const Cover = memo(function Cover({ src, round = false, className }: Props) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  return (
    <span className={`${styles.cover} ${className}`} data-round={round || undefined} aria-hidden="true">
      {src && src !== failedSrc ? (
        <img src={src} alt="" loading="lazy" decoding="async" referrerPolicy="no-referrer" draggable={false} onError={() => setFailedSrc(src)} />
      ) : round ? (
        <UserIcon />
      ) : (
        <PlaylistIcon />
      )}
    </span>
  );
});
