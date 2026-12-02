import { useEffect, type CSSProperties, type KeyboardEvent, type MouseEvent, type RefObject } from "react";
import button from "@/components/Button.module.css";
import {
  AirPlayDeviceIcon,
  AirPlayIcon,
  AudioWaveIcon,
  CheckIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  ComputerIcon,
  CrossfadeIcon,
  KeyboardIcon,
  MixIcon,
  MoonIcon,
  NormalizeIcon,
  RefreshIcon,
  SlidersIcon,
  UserIcon,
} from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import { openShortcutsDialog } from "@/components/ShortcutDialog";
import { useAccountStatus } from "@/lib/account";
import {
  changeAirPlayLatency,
  connectAirPlay,
  describeAirPlaySpeaker,
  disconnectAirPlay,
  refreshAirPlay,
  useAirPlayState,
} from "@/lib/airplay";
import { api, apiErrorMessage } from "@/lib/api";
import {
  AIRPLAY_LATENCY_OPTIONS,
  DEFAULT_EQ_BANDS,
  EQ_BAND_LABELS,
  EQ_PRESETS,
  matchEqPreset,
  setAudioQuality,
  setCrossfadeSeconds,
  setEqBands,
  setNormalize,
  toggleUpNext,
  useAirPlayLatencyMs,
  useAudioQuality,
  useCrossfadeSeconds,
  useEqBands,
  useNormalize,
  useUpNext,
  type AirPlayLatencyMs,
  type AudioQuality,
  type CrossfadeSeconds,
  type EqBands,
} from "@/lib/settings";
import {
  formatSleepRemaining,
  setSleepTimer,
  useSleepTimer,
  type SleepTimerPreset,
} from "@/lib/sleepTimer";
import { showToast } from "@/lib/toast";
import { revealOrder } from "./reveal";
import type { Drilldown } from "./useDrilldown";
import styles from "./TopBar.module.css";

/** 하위 화면에 보일 것 */
export type SettingsSub = "airplay" | "quality" | "eq" | "crossfade" | "sleep" | "account";

const SUB_TITLES: Record<SettingsSub, string> = {
  airplay: "AirPlay 출력",
  quality: "오디오 품질",
  eq: "이퀄라이저",
  crossfade: "크로스페이드",
  sleep: "취침 타이머",
  account: "YouTube Music 계정",
};

const SLEEP_OPTIONS: readonly { value: SleepTimerPreset; label: string }[] = [
  { value: "off", label: "끄기" },
  { value: 15, label: "15분 후" },
  { value: 30, label: "30분 후" },
  { value: 45, label: "45분 후" },
  { value: 60, label: "60분 후" },
  { value: "track", label: "현재 곡 끝나면 정지" },
];

function formatDb(value: number): string {
  const sign = value > 0 ? "+" : "";
  return `${sign}${value.toFixed(1)}dB`;
}

const AUDIO_QUALITY_OPTIONS: readonly {
  value: AudioQuality;
  label: string;
  description: string;
  toastParticle: "로" | "으로";
}[] = [
  { value: "high", label: "높게", description: "최고 음질 (256 kbps, Premium)", toastParticle: "로" },
  { value: "normal", label: "보통", description: "표준 음질 (128~160 kbps)", toastParticle: "으로" },
  { value: "low", label: "낮게", description: "데이터 절약 (48~70 kbps)", toastParticle: "로" },
];

const AUDIO_QUALITY_LABELS: Record<AudioQuality, string> = {
  high: "높게",
  normal: "보통",
  low: "낮게",
};

const CROSSFADE_OPTIONS: readonly {
  value: CrossfadeSeconds;
  label: string;
}[] = [
  { value: 0, label: "끄기" },
  { value: 2, label: "2초" },
  { value: 4, label: "4초" },
  { value: 6, label: "6초" },
  { value: 8, label: "8초" },
  { value: 10, label: "10초" },
  { value: 12, label: "12초" },
];

function formatCrossfadeLabel(seconds: CrossfadeSeconds): string {
  return seconds === 0 ? "끄기" : `${seconds}초`;
}

function AirPlayMenuIcon() {
  const airplay = useAirPlayState();
  if (airplay.status === "connected" && airplay.activeSpeaker) {
    return <AirPlayDeviceIcon kind={airplay.activeSpeaker.deviceKind} className={styles.itemIcon} />;
  }
  return <AirPlayIcon className={styles.itemIcon} />;
}

function AirPlaySummary() {
  const airplay = useAirPlayState();
  const latencyMs = useAirPlayLatencyMs();
  let text = "이 PC";
  if (airplay.status === "connected" && airplay.activeSpeaker) {
    const lead = airplay.effectiveLeadMs ?? latencyMs;
    text = `${airplay.activeSpeaker.name} · ${lead}ms`;
  } else if ((airplay.status === "connecting" || airplay.status === "reconnecting") && airplay.activeSpeaker) {
    text = `${airplay.activeSpeaker.name} 연결 중…`;
  }
  return <span className={`${styles.itemDescription} ${styles.airplayMeta}`}>{text}</span>;
}

function AirPlaySubView() {
  const airplay = useAirPlayState();
  const latencyMs = useAirPlayLatencyMs();

  useEffect(() => {
    void refreshAirPlay();
  }, []);

  const isConnected = airplay.status === "connected";
  const isBusy = airplay.status === "connecting" || airplay.status === "reconnecting";
  const isLocal = !isConnected && !isBusy;

  const selectLatency = (next: AirPlayLatencyMs) => {
    if (next === latencyMs) return;
    void changeAirPlayLatency(next);
  };

  return (
    <div className={styles.airplayPanel}>
      <div className={styles.airplayGroup}>
        <div className={styles.airplaySectionHead}>
          <span className={styles.airplaySectionTitle}>출력 장치</span>
          <button
            type="button"
            className={`${button.icon} ${button.muted} ${styles.airplayRefresh}`}
            aria-label="AirPlay 장치 다시 찾기"
            data-tooltip=""
            onClick={() => void refreshAirPlay()}
          >
            <RefreshIcon />
          </button>
        </div>

        <div className={styles.airplayList}>
          <button
            type="button"
            role="menuitemradio"
            aria-checked={isLocal}
            tabIndex={-1}
            className={styles.airplayDevice}
            onClick={() => {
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
            airplay.speakers.map((speaker) => {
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
                  className={styles.airplayDevice}
                  onClick={() => {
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
        </div>

        {airplay.error ? (
          <p role="alert" className={styles.airplayError}>
            {airplay.error}
          </p>
        ) : null}
      </div>

      <div className={styles.airplayDivider} role="separator" />

      <div className={styles.airplayLatency}>
        <div className={styles.airplayLatencyHead}>
          <span className={styles.airplaySectionTitle}>재생 지연</span>
          <span className={styles.airplayLatencyValue}>
            <span className={styles.airplayLatencyCurrent}>{latencyMs}ms</span>
            {airplay.status === "connected" && airplay.timing === "NTP" ? " · NTP 최소 250ms" : ""}
          </span>
        </div>
        <div className={styles.airplayLatencyGrid} role="group" aria-label="재생 지연">
          {AIRPLAY_LATENCY_OPTIONS.map((ms) => {
            const active = latencyMs === ms;
            return (
              <button
                key={ms}
                type="button"
                aria-pressed={active}
                className={
                  active
                    ? `${styles.airplayLatencyOption} ${styles.airplayLatencyOptionActive}`
                    : styles.airplayLatencyOption
                }
                onClick={() => selectLatency(ms)}
              >
                {ms}ms
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}

function QualitySummary() {
  const audioQuality = useAudioQuality();
  return <span className={styles.itemDescription}>{AUDIO_QUALITY_LABELS[audioQuality]}</span>;
}

function NormalizeRow() {
  const normalize = useNormalize();
  const toggleNormalize = () => {
    const next = !normalize;
    setNormalize(next);
    api.setNormalize(next).then(
      () => showToast(next ? "볼륨 평준화가 켜졌습니다" : "볼륨 평준화가 꺼졌습니다"),
      (error: unknown) => {
        setNormalize(!next);
        showToast(apiErrorMessage(error, "볼륨 평준화 설정을 변경하지 못했습니다"));
      },
    );
  };
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={normalize}
      tabIndex={-1}
      className={`${styles.item} ${styles.reveal}`}
      style={revealOrder(2)}
      onClick={toggleNormalize}
    >
      <NormalizeIcon className={styles.itemIcon} />
      <span className={styles.itemText}>
        <span className={styles.itemLabel}>볼륨 평준화</span>
        <span className={styles.itemDescription}>곡마다 다른 음량을 일정하게 맞춥니다.</span>
      </span>
      <span className={`${styles.switch} ${styles.itemEnd}`} aria-hidden="true" />
    </button>
  );
}

function EqSummary() {
  const eqBands = useEqBands();
  const activeEqPreset = matchEqPreset(eqBands);
  return <span className={styles.itemDescription}>{activeEqPreset ? activeEqPreset.label : "사용자 지정"}</span>;
}

function CrossfadeSummary() {
  const crossfadeSeconds = useCrossfadeSeconds();
  return <span className={styles.itemDescription}>{formatCrossfadeLabel(crossfadeSeconds)}</span>;
}

function SleepSummary() {
  const sleep = useSleepTimer();
  const summary =
    sleep.mode === "off"
      ? "꺼짐"
      : sleep.mode === "track"
        ? "현재 곡 끝나면"
        : `${formatSleepRemaining(sleep.remainingSec)} 남음`;
  return <span className={styles.itemDescription}>{summary}</span>;
}

function UpNextRow() {
  const upNext = useUpNext();
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={upNext}
      tabIndex={-1}
      className={`${styles.item} ${styles.reveal}`}
      style={revealOrder(5)}
      onClick={toggleUpNext}
    >
      <MixIcon className={styles.itemIcon} />
      <span className={styles.itemText}>
        <span className={styles.itemLabel}>동적 목록</span>
        <span className={styles.itemDescription}>듣기 동작을 기준으로 목록 및 뮤직 스테이션 업데이트를 받습니다.</span>
      </span>
      <span className={`${styles.switch} ${styles.itemEnd}`} aria-hidden="true" />
    </button>
  );
}

function AccountSummary() {
  const account = useAccountStatus();
  return (
    <span className={styles.itemDescription}>
      {account === null ? "확인 중" : account.connected ? "연결됨" : "연결되지 않음"}
    </span>
  );
}

function QualitySubView() {
  const audioQuality = useAudioQuality();
  const selectQuality = (option: (typeof AUDIO_QUALITY_OPTIONS)[number]) => {
    if (option.value === audioQuality) return;
    const previous = audioQuality;
    setAudioQuality(option.value);
    api.setQuality(option.value).then(
      () => showToast(`오디오 품질이 ‘${option.label}’${option.toastParticle} 변경되었습니다`),
      (error: unknown) => {
        setAudioQuality(previous);
        showToast(apiErrorMessage(error, "오디오 품질을 변경하지 못했습니다"));
      },
    );
  };
  return AUDIO_QUALITY_OPTIONS.map((option) => {
    const selected = audioQuality === option.value;
    return (
      <button
        key={option.value}
        type="button"
        role="menuitemradio"
        aria-checked={selected}
        tabIndex={-1}
        className={styles.item}
        onClick={() => selectQuality(option)}
      >
        <span className={styles.itemText}>
          <span className={styles.itemLabel}>{option.label}</span>
          <span className={styles.itemDescription}>{option.description}</span>
        </span>
        {selected ? <CheckIcon className={`${styles.itemEnd} ${styles.itemCheck}`} /> : null}
      </button>
    );
  });
}

function EqSubView() {
  const eqBands = useEqBands();
  const activeEqPreset = matchEqPreset(eqBands);
  const applyEq = (bands: EqBands, toastLabel?: string) => {
    setEqBands(bands);
    api.setEq(bands).then(
      () => {
        if (toastLabel) showToast(toastLabel);
      },
      (error: unknown) => showToast(apiErrorMessage(error, "이퀄라이저 설정을 변경하지 못했습니다")),
    );
  };
  const setBandGain = (index: number, db: number) => {
    const next: [number, number, number, number, number] = [eqBands[0], eqBands[1], eqBands[2], eqBands[3], eqBands[4]];
    next[index] = db;
    setEqBands(next);
    void api.setEq(next).catch(() => {});
  };
  return (
    <div className={styles.eqPanel}>
      <p className={`${styles.itemDescription} ${styles.menuHelper}`}>5개 대역의 음색을 실시간으로 조절합니다.</p>
      <div className={styles.eqPresets}>
        {EQ_PRESETS.map((preset) => {
          const active = activeEqPreset?.id === preset.id;
          return (
            <button
              key={preset.id}
              type="button"
              aria-pressed={active}
              className={active ? `${styles.eqPreset} ${styles.eqPresetActive}` : styles.eqPreset}
              onClick={() => applyEq(preset.bands, `이퀄라이저가 ‘${preset.label}’ 프리셋으로 설정되었습니다`)}
            >
              {preset.label}
            </button>
          );
        })}
      </div>
      <div className={styles.eqBands}>
        {EQ_BAND_LABELS.map((label, index) => {
          const gain = eqBands[index];
          const ratio = gain / 12;
          const startPct = ratio >= 0 ? 50 : 50 + ratio * 50;
          const widthPct = Math.abs(ratio) * 50;
          return (
            <div key={label} className={styles.eqBand}>
              <span className={styles.eqFreq}>{label}</span>
              <div className={styles.eqSlider} onDoubleClick={() => setBandGain(index, 0)}>
                <div className={styles.eqTrack} aria-hidden="true">
                  <span className={styles.eqCenter} />
                  <span
                    className={styles.eqFill}
                    data-zero={gain === 0 ? "" : undefined}
                    style={
                      {
                        "--eq-start": `${startPct}%`,
                        "--eq-width": `${widthPct}%`,
                      } as CSSProperties
                    }
                  />
                </div>
                <input
                  type="range"
                  min={-12}
                  max={12}
                  step={0.5}
                  value={gain}
                  aria-label={`${label} 대역`}
                  aria-valuetext={formatDb(gain)}
                  className={styles.eqRange}
                  onChange={(event) => setBandGain(index, Number(event.target.value))}
                  onKeyDown={(event) => {
                    if (event.key !== "Escape" && event.key !== "Tab") event.stopPropagation();
                  }}
                />
              </div>
              <button
                type="button"
                className={styles.eqValue}
                data-active={gain !== 0 ? "" : undefined}
                aria-label={`${label} 대역 ${formatDb(gain)} (누르면 0dB로 초기화)`}
                onClick={() => {
                  if (gain !== 0) setBandGain(index, 0);
                }}
              >
                {formatDb(gain)}
              </button>
            </div>
          );
        })}
      </div>
      {activeEqPreset?.id !== "flat" ? (
        <button
          type="button"
          className={`${button.pill} ${button.quiet} ${styles.eqReset}`}
          onClick={() => applyEq(DEFAULT_EQ_BANDS, "이퀄라이저가 초기화되었습니다")}
        >
          평탄으로 초기화
        </button>
      ) : null}
    </div>
  );
}

function CrossfadeSubView() {
  const crossfadeSeconds = useCrossfadeSeconds();
  const selectCrossfade = (option: (typeof CROSSFADE_OPTIONS)[number]) => {
    if (option.value === crossfadeSeconds) return;
    const previous = crossfadeSeconds;
    setCrossfadeSeconds(option.value);
    api.setCrossfade(option.value).then(
      () =>
        showToast(
          option.value === 0 ? "크로스페이드가 꺼졌습니다" : `크로스페이드가 ${option.label}로 설정되었습니다`,
        ),
      (error: unknown) => {
        setCrossfadeSeconds(previous);
        showToast(apiErrorMessage(error, "크로스페이드 설정을 변경하지 못했습니다"));
      },
    );
  };
  return (
    <>
      <p className={`${styles.itemDescription} ${styles.menuHelper}`}>
        곡이 끝날 때 다음 곡으로 자연스럽게 페이드 전환합니다.
      </p>
      {CROSSFADE_OPTIONS.map((option) => {
        const selected = crossfadeSeconds === option.value;
        return (
          <button
            key={option.value}
            type="button"
            role="menuitemradio"
            aria-checked={selected}
            tabIndex={-1}
            className={styles.item}
            onClick={() => selectCrossfade(option)}
          >
            <span className={styles.itemText}>
              <span className={styles.itemLabel}>{option.label}</span>
            </span>
            {selected ? <CheckIcon className={`${styles.itemEnd} ${styles.itemCheck}`} /> : null}
          </button>
        );
      })}
    </>
  );
}

function SleepSubView() {
  const sleep = useSleepTimer();
  return (
    <>
      <p className={`${styles.itemDescription} ${styles.menuHelper}`}>
        {sleep.mode === "timer"
          ? `남은 시간 ${formatSleepRemaining(sleep.remainingSec)} · 시간이 되면 재생을 자동으로 멈춥니다.`
          : sleep.mode === "track"
            ? "현재 재생 중인 곡이 끝나면 자동으로 멈춥니다."
            : "설정한 시간이 지나면 재생을 자동으로 멈춥니다."}
      </p>
      {SLEEP_OPTIONS.map((option) => {
        const selected = sleep.preset === option.value;
        return (
          <button
            key={String(option.value)}
            type="button"
            role="menuitemradio"
            aria-checked={selected}
            tabIndex={-1}
            className={styles.item}
            onClick={() => setSleepTimer(option.value)}
          >
            <span className={styles.itemText}>
              <span className={styles.itemLabel}>{option.label}</span>
            </span>
            {selected ? <CheckIcon className={`${styles.itemEnd} ${styles.itemCheck}`} /> : null}
          </button>
        );
      })}
    </>
  );
}

function AccountSubView({ onClose }: { onClose: () => void }) {
  const account = useAccountStatus();
  // 로그인은 따로 뜨는 창에서 한다. 메뉴가 그 창 뒤에 펼쳐진 채 남지 않게 닫는다.
  const openLogin = () => {
    onClose();
    api.openLogin().catch((error: unknown) => showToast(apiErrorMessage(error, "로그인 창을 열 수 없습니다")));
  };
  const disconnect = () => {
    onClose();
    api.disconnectAccount().then(
      () => showToast("계정 연결이 해제되었습니다"),
      (error: unknown) => showToast(apiErrorMessage(error, "계정 연결을 해제하지 못했습니다")),
    );
  };
  return (
    <>
      <button type="button" role="menuitem" tabIndex={-1} className={styles.item} onClick={openLogin}>
        <span className={styles.itemText}>
          <span className={styles.itemLabel}>{account?.connected ? "계정 창 열기" : "Google 계정으로 로그인"}</span>
          <span className={styles.itemDescription}>
            {account?.connected
              ? "연결된 계정을 확인하거나 다른 계정으로 바꿉니다."
              : "로그인 창이 열립니다. 비밀번호는 Google에만 입력됩니다."}
          </span>
        </span>
      </button>
      {account?.connected ? (
        <button
          type="button"
          role="menuitem"
          tabIndex={-1}
          className={`${styles.item} ${styles.itemDanger}`}
          onClick={disconnect}
        >
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>연결 해제</span>
            <span className={styles.itemDescription}>이 앱에 저장된 로그인 정보를 삭제합니다.</span>
          </span>
        </button>
      ) : null}
    </>
  );
}

export type SettingsMenuViewsProps = {
  viewportRef: RefObject<HTMLDivElement | null>;
  drill: Drilldown;
  sub: SettingsSub;
  setSub: (sub: SettingsSub) => void;
  onClose: () => void;
};

export function SettingsMenuViews({ viewportRef, drill, sub, setSub, onClose }: SettingsMenuViewsProps) {
  const enter = drill.enterProps(1);
  const enterSub = (which: SettingsSub) => ({
    onClick: (event: MouseEvent<HTMLElement>) => {
      setSub(which);
      enter.onClick(event);
    },
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      if (event.key === "ArrowRight") setSub(which);
      enter.onKeyDown(event);
    },
  });

  const openShortcuts = () => {
    onClose();
    openShortcutsDialog();
  };

  return (
    /* 두 화면을 같은 자리에 겹쳐 두고, 보이지 않는 쪽은 옆으로 밀어 두고 inert로 막는다(useDrilldown). */
    <div ref={viewportRef} className={styles.menuViewport}>
      <div className={`${styles.menuView} ${scrollFade.fade}`} {...drill.view(0)}>
        <p className={`${styles.menuTitle} ${styles.reveal}`} style={revealOrder(0)} aria-hidden="true">
          설정
        </p>
        <button
          {...enterSub("airplay")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(1)}
        >
          <AirPlayMenuIcon />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>AirPlay 출력</span>
            <AirPlaySummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <button
          {...enterSub("quality")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(1)}
        >
          <AudioWaveIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>오디오 품질</span>
            <QualitySummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <NormalizeRow />
        <button
          {...enterSub("eq")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(3)}
        >
          <SlidersIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>이퀄라이저</span>
            <EqSummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <button
          {...enterSub("crossfade")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(4)}
        >
          <CrossfadeIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>크로스페이드</span>
            <CrossfadeSummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <button
          {...enterSub("sleep")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(5)}
        >
          <MoonIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>취침 타이머</span>
            <SleepSummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <UpNextRow />
        <button
          {...enterSub("account")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(5)}
        >
          <UserIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>YouTube Music 계정</span>
            <AccountSummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <div className={styles.menuDivider} role="separator" />
        <button
          type="button"
          role="menuitem"
          tabIndex={-1}
          className={`${styles.item} ${styles.reveal}`}
          style={revealOrder(5)}
          onClick={openShortcuts}
        >
          <KeyboardIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>키보드 단축키</span>
            <span className={styles.itemDescription}>재생·탐색 단축키 안내 보기</span>
          </span>
          <kbd className={`${styles.enterHint} ${styles.itemEnd}`}>?</kbd>
        </button>
      </div>

      <div role="group" aria-label={SUB_TITLES[sub]} className={`${styles.menuView} ${scrollFade.fade}`} {...drill.view(1)}>
        <div className={styles.menuBackRow}>
          <button type="button" role="menuitem" tabIndex={-1} className={styles.menuBack} onClick={drill.back}>
            <ChevronLeftIcon />
            <span className={styles.menuTitleText}>{SUB_TITLES[sub]}</span>
          </button>
        </div>
        {sub === "airplay" ? (
          <AirPlaySubView />
        ) : sub === "quality" ? (
          <QualitySubView />
        ) : sub === "eq" ? (
          <EqSubView />
        ) : sub === "crossfade" ? (
          <CrossfadeSubView />
        ) : sub === "sleep" ? (
          <SleepSubView />
        ) : (
          <AccountSubView onClose={onClose} />
        )}
      </div>
    </div>
  );
}
