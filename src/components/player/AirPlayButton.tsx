import { memo, useCallback, useRef, useState } from "react";
import button from "@/components/Button.module.css";
import { AirPlayDeviceIcon, AirPlayIcon, RefreshIcon } from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";
import scrollFade from "@/components/ScrollFade.module.css";
import { AirPlayDeviceList } from "@/components/topbar/AirPlayDeviceList";
import { menuPlaceProps, placeMenu, type MenuPlace } from "@/components/topbar/floatingPlace";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import { useFloating } from "@/components/topbar/useFloating";
import { useMenu } from "@/components/topbar/useMenu";
import { refreshAirPlay, useAirPlayState, type AirPlayDeviceKind } from "@/lib/airplay";
import { CloseOnPathnameChange } from "@/router";

type Props = {
  className?: string;
};

/**
 * 확장 재생 패널 하단(음소거 버튼 왼쪽)의 AirPlay 출력 버튼과 장치 선택 팝오버.
 * SongMenu와 동일한 최상위 popover("manual")·useFloating·useMorphDuration 패턴을 써
 * .side/.root 경계에 잘리지 않고 버튼 위로 자연스럽게 펼쳐진다.
 */
export const AirPlayButton = memo(function AirPlayButton({ className }: Props) {
  const airplay = useAirPlayState();
  const menu = useMenu();
  const { open, setOpen, rootRef, buttonRef, menuId, onMenuKeyDown } = menu;
  const floating = useFloating(menu, true);
  const panelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(panelRef, open, { triggerRef: buttonRef, floatingRef: rootRef, session: floating.session });
  const [place, setPlace] = useState<MenuPlace | null>(null);

  const close = useCallback(() => setOpen(false), [setOpen]);

  const isConnected = airplay.status === "connected";
  const isBusy = airplay.status === "connecting" || airplay.status === "reconnecting";
  const connectedSpeaker = isConnected ? airplay.activeSpeaker : null;
  const [lastDeviceKind, setLastDeviceKind] = useState<AirPlayDeviceKind | undefined>(undefined);
  if (connectedSpeaker?.deviceKind !== undefined && connectedSpeaker.deviceKind !== lastDeviceKind) {
    setLastDeviceKind(connectedSpeaker.deviceKind);
  }
  const label = connectedSpeaker
    ? `AirPlay · ${connectedSpeaker.name}`
    : isBusy && airplay.activeSpeaker
      ? `AirPlay · ${airplay.activeSpeaker.name} 연결 중`
      : "AirPlay 출력";

  return (
    <>
      {open ? <CloseOnPathnameChange onClose={close} /> : null}
      <button
        type="button"
        className={`${button.icon} ${button.muted} ${className ?? ""}`}
        aria-label={label}
        aria-pressed={isConnected || isBusy}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={menuId}
        data-tooltip=""
        data-airplay-button=""
        onClick={(event) => {
          const trigger = event.currentTarget;
          if (open) {
            close();
            return;
          }
          void refreshAirPlay();
          setPlace(placeMenu(trigger, { align: "start" }));
          floating.show(trigger, trigger);
        }}
      >
        <IconSwap
          active={connectedSpeaker !== null}
          on={<AirPlayDeviceIcon kind={connectedSpeaker?.deviceKind ?? lastDeviceKind} />}
          off={<AirPlayIcon />}
        />
      </button>

      <div
        ref={rootRef}
        popover="manual"
        className={`${topbar.menuAnchor} ${topbar.floating}`}
        {...(place ? menuPlaceProps(place) : null)}
      >
        {place ? (
          <div
            key={floating.session}
            ref={panelRef}
            id={menuId}
            role="menu"
            aria-label="오디오 출력"
            className={`${topbar.morph} ${topbar.menu}`}
            hidden={!open}
            onKeyDown={onMenuKeyDown}
          >
            <div className={topbar.menuViewport}>
              <div className={`${topbar.menuView} ${scrollFade.fade}`}>
                <div className={`${topbar.airplayHeader} ${topbar.reveal}`} style={revealOrder(0)}>
                  <p className={topbar.airplayHeaderTitle} aria-hidden="true">
                    오디오 출력
                  </p>
                  <button
                    type="button"
                    className={`${button.icon} ${button.muted} ${topbar.airplayRefresh}`}
                    aria-label="AirPlay 장치 다시 찾기"
                    data-tooltip=""
                    onClick={() => void refreshAirPlay()}
                  >
                    <RefreshIcon />
                  </button>
                </div>

                <div className={`${topbar.menuItems} ${topbar.airplayList} ${scrollFade.fade}`}>
                  <AirPlayDeviceList airplay={airplay} reveal onSelect={close} />
                </div>
              </div>
            </div>
          </div>
        ) : null}
      </div>
    </>
  );
});
