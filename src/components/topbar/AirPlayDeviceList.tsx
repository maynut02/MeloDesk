import { AirPlayDeviceIcon, CheckIcon, ComputerIcon } from "@/components/icons";
import { connectAirPlay, describeAirPlaySpeaker, disconnectAirPlay } from "@/lib/airplay";
import type { AirPlayState } from "@/lib/bridge";
import { revealOrder } from "./reveal";
import styles from "./TopBar.module.css";

type Props = {
  airplay: AirPlayState;
  /** 팝오버(AirPlayButton)에서는 항목을 차례로 드러내고 선택 즉시 팝오버를 닫는다. */
  reveal?: boolean;
  onSelect?: () => void;
};

/** "이 PC" 기본 출력과 탐색된 AirPlay 스피커 라디오 목록 + 오류 배너. SettingsMenuViews와 AirPlayButton이 공유한다. */
export function AirPlayDeviceList({ airplay, reveal = false, onSelect }: Props) {
  const isConnected = airplay.status === "connected";
  const isBusy = airplay.status === "connecting" || airplay.status === "reconnecting";
  const isLocal = !isConnected && !isBusy;
  const deviceClass = reveal ? `${styles.airplayDevice} ${styles.reveal}` : styles.airplayDevice;

  return (
    <>
      <button
        type="button"
        role="menuitemradio"
        aria-checked={isLocal}
        tabIndex={-1}
        className={deviceClass}
        style={reveal ? revealOrder(1) : undefined}
        onClick={() => {
          onSelect?.();
          if (!isLocal) void disconnectAirPlay();
        }}
      >
        <span className={styles.airplayBadge} aria-hidden="true">
          <ComputerIcon />
        </span>
        <span className={styles.airplayDeviceText}>
          <span className={styles.airplayDeviceName}>이 PC</span>
          <span className={styles.airplayDeviceMeta}>Windows 기본 출력</span>
        </span>
        {isLocal ? <CheckIcon className={`${styles.itemEnd} ${styles.itemCheck}`} /> : null}
      </button>

      {airplay.speakers.length === 0 ? (
        <p className={styles.airplayEmpty}>같은 네트워크의 AirPlay 장치를 찾는 중…</p>
      ) : (
        airplay.speakers.map((speaker, idx) => {
          const selected = airplay.activeSpeaker?.id === speaker.id;
          const active = selected && (isConnected || isBusy);
          const statusKind = selected && isConnected ? "connected" : selected && isBusy ? "busy" : undefined;
          return (
            <button
              key={speaker.id}
              type="button"
              role="menuitemradio"
              aria-checked={active}
              data-state={statusKind}
              data-tooltip={speaker.address}
              tabIndex={-1}
              className={deviceClass}
              style={reveal ? revealOrder(Math.min(5, idx + 2)) : undefined}
              onClick={() => {
                onSelect?.();
                if (!active) void connectAirPlay(speaker);
              }}
            >
              <span className={styles.airplayBadge} aria-hidden="true">
                <AirPlayDeviceIcon kind={speaker.deviceKind} />
              </span>
              <span className={styles.airplayDeviceText}>
                <span className={styles.airplayDeviceName}>{speaker.name}</span>
                <span className={styles.airplayDeviceMeta}>
                  {statusKind ? <span className={styles.airplayDot} data-status={statusKind} aria-hidden="true" /> : null}
                  <span className={styles.airplayMetaText}>{describeAirPlaySpeaker(speaker, airplay)}</span>
                </span>
              </span>
              {active ? <CheckIcon className={`${styles.itemEnd} ${styles.itemCheck}`} /> : null}
            </button>
          );
        })
      )}

      {airplay.error ? (
        <p role="alert" className={styles.airplayError}>
          {airplay.error}
        </p>
      ) : null}
    </>
  );
}
