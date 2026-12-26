import button from "@/components/Button.module.css";
import { PauseIcon, PlayIcon } from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";
import { playbackMessages, recoveryLabel } from "@/lib/player";
import type { Player } from "./usePlayer";
import styles from "./PlaybackButton.module.css";

export function PlaybackButton({ player, className, nativeTooltip = false }: {
  player: Player;
  className: string;
  nativeTooltip?: boolean;
}) {
  const { error, playing, togglePlay } = player;
  if (error) {
    const hint = error === "account" ? playbackMessages.account : undefined;
    return (
      <button
        type="button"
        data-recovery=""
        className={`${button.pill} ${styles.recovery}`}
        aria-description={hint}
        data-tooltip={nativeTooltip ? undefined : hint}
        title={nativeTooltip ? hint : undefined}
        onClick={togglePlay}
      >
        {recoveryLabel(error)}
      </button>
    );
  }
  return (
    <button
      type="button"
      className={`${button.icon} ${className}`}
      aria-label={playing ? "일시정지" : "재생"}
      data-tooltip=""
      data-shortcut="Space"
      onClick={togglePlay}
    >
      <IconSwap active={playing} on={<PauseIcon />} off={<PlayIcon />} />
    </button>
  );
}
