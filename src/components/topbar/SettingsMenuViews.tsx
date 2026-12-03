import { useEffect, useState, type CSSProperties, type KeyboardEvent, type MouseEvent, type RefObject } from "react";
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
  DownloadIcon,
  ExternalLinkIcon,
  InfoIcon,
  KeyboardIcon,
  MixIcon,
  NormalizeIcon,
  PlaybackIcon,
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
import { showToast } from "@/lib/toast";
import {
  checkForUpdates,
  checkForUpdatesOnAboutOpen,
  FALLBACK_RELEASES_URL,
  FALLBACK_REPOSITORY_URL,
  formatBytesMb,
  formatPublishedDate,
  formatReleaseNotes,
  getTransferDisplay,
  installAvailableUpdate,
  openExternalUrl,
  useUpdaterState,
} from "@/lib/updater";
import { revealOrder } from "./reveal";
import type { Drilldown } from "./useDrilldown";
import styles from "./TopBar.module.css";

/** 1단계 하위 화면에 보일 항목 */
export type SettingsSub = "airplay" | "playback" | "account" | "about";

/** 재생(1단계) 안의 2단계 하위 화면 */
type PlaybackSub = "quality" | "eq" | "crossfade";

const SUB_TITLES: Record<SettingsSub, string> = {
  airplay: "AirPlay 출력",
  playback: "재생",
  account: "Google 계정",
  about: "정보",
};

const PLAYBACK_SUB_TITLES: Record<PlaybackSub, string> = {
  quality: "오디오 품질",
  eq: "이퀄라이저",
  crossfade: "크로스페이드",
};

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

function formatEqSummaryLabel(bands: EqBands): string {
  const activeEqPreset = matchEqPreset(bands);
  if (!activeEqPreset) return "사용자 지정";
  return activeEqPreset.id === "flat" ? "평탄" : activeEqPreset.label;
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

function PlaybackSummary() {
  const audioQuality = useAudioQuality();
  const eqBands = useEqBands();
  const crossfadeSeconds = useCrossfadeSeconds();
  const normalize = useNormalize();
  const activeEqPreset = matchEqPreset(eqBands);
  const parts: string[] = [AUDIO_QUALITY_LABELS[audioQuality]];
  if (!activeEqPreset) {
    parts.push("EQ 사용자 지정");
  } else if (activeEqPreset.id !== "flat") {
    parts.push(activeEqPreset.label);
  }
  if (crossfadeSeconds > 0) {
    parts.push(`크로스페이드 ${crossfadeSeconds}초`);
  }
  if (normalize) {
    parts.push("평준화");
  }
  return <span className={`${styles.itemDescription} ${styles.metaNumeric}`}>{parts.join(" · ")}</span>;
}

function AboutSummary() {
  const { appInfo, status, updateInfo } = useUpdaterState();
  const versionLabel = appInfo ? `v${appInfo.version}` : updateInfo ? `v${updateInfo.currentVersion}` : null;
  let text: string;
  if (status === "available" && updateInfo) {
    text = versionLabel
      ? `${versionLabel} · v${updateInfo.latestVersion} 업데이트 가능`
      : `v${updateInfo.latestVersion} 업데이트 가능`;
  } else if (status === "downloading" || status === "verifying" || status === "installing") {
    text = "업데이트 진행 중…";
  } else {
    text = versionLabel ?? "버전 및 업데이트";
  }
  return <span className={`${styles.itemDescription} ${styles.metaNumeric}`}>{text}</span>;
}

function AboutRowEnd() {
  const { status } = useUpdaterState();
  const hasNotice =
    status === "available" || status === "downloading" || status === "verifying" || status === "installing";
  if (!hasNotice) {
    return <ChevronRightIcon className={styles.itemEnd} />;
  }
  return (
    <span className={`${styles.itemEnd} ${styles.itemEndGroup}`}>
      <span className={styles.aboutDot} aria-hidden="true" />
      <ChevronRightIcon className={styles.itemChevron} />
    </span>
  );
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
      () => showToast(next ? "음량 평준화가 켜졌습니다" : "음량 평준화가 꺼졌습니다"),
      (error: unknown) => {
        setNormalize(!next);
        showToast(apiErrorMessage(error, "음량 평준화 설정을 변경하지 못했습니다"));
      },
    );
  };
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={normalize}
      tabIndex={-1}
      className={styles.item}
      onClick={toggleNormalize}
    >
      <NormalizeIcon className={styles.itemIcon} />
      <span className={styles.itemText}>
        <span className={styles.itemLabel}>음량 평준화</span>
        <span className={styles.itemDescription}>곡마다 다른 음량을 일정하게 맞춥니다.</span>
      </span>
      <span className={`${styles.switch} ${styles.itemEnd}`} aria-hidden="true" />
    </button>
  );
}

function EqSummary() {
  const eqBands = useEqBands();
  return <span className={styles.itemDescription}>{formatEqSummaryLabel(eqBands)}</span>;
}

function CrossfadeSummary() {
  const crossfadeSeconds = useCrossfadeSeconds();
  return <span className={`${styles.itemDescription} ${styles.metaNumeric}`}>{formatCrossfadeLabel(crossfadeSeconds)}</span>;
}

function UpNextRow() {
  const upNext = useUpNext();
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={upNext}
      tabIndex={-1}
      className={styles.item}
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

function PlaybackSubView({
  enterPlaybackSub,
}: {
  enterPlaybackSub: (which: PlaybackSub) => {
    onClick: (event: MouseEvent<HTMLElement>) => void;
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => void;
  };
}) {
  return (
    <>
      <button
        {...enterPlaybackSub("quality")}
        type="button"
        role="menuitem"
        aria-haspopup="menu"
        tabIndex={-1}
        className={styles.item}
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
        {...enterPlaybackSub("eq")}
        type="button"
        role="menuitem"
        aria-haspopup="menu"
        tabIndex={-1}
        className={styles.item}
      >
        <SlidersIcon className={styles.itemIcon} />
        <span className={styles.itemText}>
          <span className={styles.itemLabel}>이퀄라이저</span>
          <EqSummary />
        </span>
        <ChevronRightIcon className={styles.itemEnd} />
      </button>
      <button
        {...enterPlaybackSub("crossfade")}
        type="button"
        role="menuitem"
        aria-haspopup="menu"
        tabIndex={-1}
        className={styles.item}
      >
        <CrossfadeIcon className={styles.itemIcon} />
        <span className={styles.itemText}>
          <span className={styles.itemLabel}>크로스페이드</span>
          <CrossfadeSummary />
        </span>
        <ChevronRightIcon className={styles.itemEnd} />
      </button>
      <UpNextRow />
    </>
  );
}

function AccountSummary() {
  const account = useAccountStatus();
  const text =
    account === null ? "확인 중" : account.connected ? (account.email ?? "연결됨") : "연결되지 않음";
  return <span className={`${styles.itemDescription} ${styles.accountSummary}`}>{text}</span>;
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
              <span className={`${styles.itemLabel} ${styles.metaNumeric}`}>{option.label}</span>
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
      {account?.connected ? (
        <div className={styles.accountCard}>
          <div className={styles.aboutHead}>
            <span className={styles.accountName}>{account.name ?? "Google 계정"}</span>
            <span className={styles.accountBadge}>
              <span className={styles.aboutStatusDot} data-status="ok" aria-hidden="true" />
              <span>연결됨</span>
            </span>
          </div>
          {account.email ? <p className={styles.accountEmail}>{account.email}</p> : null}
        </div>
      ) : null}
      <button type="button" role="menuitem" tabIndex={-1} className={styles.item} onClick={openLogin}>
        <span className={styles.itemText}>
          <span className={styles.itemLabel}>{account?.connected ? "계정 창 열기" : "Google 계정으로 로그인"}</span>
          {!account?.connected ? (
            <span className={styles.itemDescription}>
              로그인 창이 열립니다. 비밀번호는 Google에만 입력됩니다.
            </span>
          ) : null}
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
            <span className={styles.itemLabel}>계정 연결 해제</span>
          </span>
        </button>
      ) : null}
    </>
  );
}

function AboutSubView() {
  const { appInfo, status, updateInfo, progress, error } = useUpdaterState();
  const versionText = appInfo
    ? `v${appInfo.version}`
    : updateInfo
      ? `v${updateInfo.currentVersion}`
      : "버전 확인 중";
  const repoUrl = appInfo?.repositoryUrl ?? FALLBACK_REPOSITORY_URL;
  const releasesUrl = appInfo?.releasesUrl ?? FALLBACK_RELEASES_URL;

  const isChecking = status === "checking";
  const transfer = getTransferDisplay(status, progress);

  const releaseDate = updateInfo ? formatPublishedDate(updateInfo.publishedAt) : null;
  const releaseSize = updateInfo?.assetSize && updateInfo.assetSize > 0 ? `${formatBytesMb(updateInfo.assetSize)} MB` : null;
  const releaseMetaParts = [releaseDate, releaseSize].filter((part): part is string => part !== null);
  const releaseNotes = formatReleaseNotes(updateInfo?.releaseNotes);

  return (
    <div className={styles.aboutPanel}>
      <div className={styles.aboutCard}>
        <div className={styles.aboutHead}>
          <div className={styles.aboutIdentity}>
            <span className={styles.aboutAppName}>MeloDesk</span>
            <span className={styles.aboutVersion}>{versionText}</span>
          </div>
        </div>
      </div>

      <div className={styles.aboutUpdate}>
        {transfer.isTransferring ? (
          <>
            <div className={styles.aboutProgressBlock} aria-live="polite">
              <div className={styles.aboutProgressHead}>
                <span className={styles.aboutStatusText}>{transfer.label}</span>
                {transfer.counter ? <span className={styles.aboutProgressMetric}>{transfer.counter}</span> : null}
              </div>
              <div
                className={styles.aboutProgressTrack}
                role="progressbar"
                aria-label={transfer.label}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={transfer.rawPercent !== null ? Math.round(transfer.rawPercent) : undefined}
              >
                <span
                  className={styles.aboutProgressFill}
                  data-indeterminate={transfer.rawPercent === null ? "" : undefined}
                  style={{ "--about-progress": transfer.progressRatio } as CSSProperties}
                />
              </div>
            </div>
            <button type="button" disabled className={`${button.pill} ${button.quiet} ${styles.aboutAction}`}>
              <span>업데이트 확인</span>
            </button>
          </>
        ) : status === "available" && updateInfo ? (
          <>
            <div className={styles.aboutReleaseHead}>
              <span className={styles.aboutReleaseVersions}>
                <span className={styles.aboutVersionCurrent}>v{appInfo?.version ?? updateInfo.currentVersion}</span>
                <span className={styles.aboutVersionArrow} aria-hidden="true">
                  →
                </span>
                <span className={styles.aboutVersionPill}>v{updateInfo.latestVersion}</span>
              </span>
              {releaseMetaParts.length > 0 ? (
                <span className={styles.aboutReleaseMeta}>{releaseMetaParts.join(" · ")}</span>
              ) : null}
            </div>
            {releaseNotes ? (
              <div
                className={`${styles.aboutNotes} ${scrollFade.fade}`}
                tabIndex={0}
                aria-label="릴리즈 노트 미리보기"
                onKeyDown={(event) => {
                  if (
                    event.key === "ArrowDown" ||
                    event.key === "ArrowUp" ||
                    event.key === "PageDown" ||
                    event.key === "PageUp"
                  ) {
                    event.stopPropagation();
                  }
                }}
              >
                <p className={styles.aboutNotesText}>{releaseNotes}</p>
              </div>
            ) : null}
            <div className={styles.aboutActions}>
              {updateInfo.canInstall ? (
                <button
                  type="button"
                  className={`${button.pill} ${button.primary} ${styles.aboutAction}`}
                  onClick={() => void installAvailableUpdate()}
                >
                  <DownloadIcon />
                  <span>업데이트 설치</span>
                </button>
              ) : (
                <p className={styles.aboutHint}>자동 설치 파일이 없어 GitHub에서 직접 내려받을 수 있습니다.</p>
              )}
              <div className={styles.aboutActionRow}>
                <button
                  type="button"
                  className={`${button.pill} ${updateInfo.canInstall ? button.quiet : button.primary} ${styles.aboutActionCompact}`}
                  onClick={() => void openExternalUrl(updateInfo.releaseUrl, "릴리즈 페이지를 열지 못했습니다")}
                >
                  <ExternalLinkIcon />
                  <span>GitHub에서 보기</span>
                </button>
                <button
                  type="button"
                  className={`${button.pill} ${button.quiet} ${styles.aboutActionCompact}`}
                  onClick={() => void checkForUpdates()}
                >
                  <span>업데이트 확인</span>
                </button>
              </div>
            </div>
          </>
        ) : (
          <>
            {status === "error" ? (
              <p role="alert" className={styles.aboutError}>
                {error ?? "업데이트를 확인하지 못했습니다."}
              </p>
            ) : status === "up-to-date" ? (
              <p className={styles.aboutStatusRow} aria-live="polite">
                <span className={styles.aboutStatusDot} data-status="ok" aria-hidden="true" />
                <span className={styles.aboutStatusText}>최신 버전을 사용 중입니다</span>
              </p>
            ) : isChecking ? (
              <p className={styles.aboutStatusRow} aria-live="polite">
                <span className={styles.aboutStatusDot} data-status="busy" aria-hidden="true" />
                <span className={styles.aboutStatusText}>새 버전을 확인하는 중…</span>
              </p>
            ) : null}
            <div className={styles.aboutActions}>
              <button
                type="button"
                disabled={isChecking}
                className={`${button.pill} ${styles.aboutAction}`}
                onClick={() => void checkForUpdates()}
              >
                <span>업데이트 확인</span>
              </button>
              {status === "error" && updateInfo?.releaseUrl ? (
                <button
                  type="button"
                  className={`${button.pill} ${button.quiet} ${styles.aboutAction}`}
                  onClick={() => void openExternalUrl(updateInfo.releaseUrl, "릴리즈 페이지를 열지 못했습니다")}
                >
                  <ExternalLinkIcon />
                  <span>GitHub에서 보기</span>
                </button>
              ) : null}
            </div>
          </>
        )}
      </div>

      <div className={styles.airplayDivider} role="separator" />

      <div className={styles.aboutLinks}>
        <button
          type="button"
          role="menuitem"
          tabIndex={-1}
          className={styles.item}
          onClick={() => void openExternalUrl(repoUrl, "GitHub 저장소를 열지 못했습니다")}
        >
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>GitHub 저장소</span>
          </span>
          <ExternalLinkIcon className={styles.itemEnd} />
        </button>
        <button
          type="button"
          role="menuitem"
          tabIndex={-1}
          className={styles.item}
          onClick={() => void openExternalUrl(releasesUrl, "릴리즈 페이지를 열지 못했습니다")}
        >
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>릴리즈 노트</span>
          </span>
          <ExternalLinkIcon className={styles.itemEnd} />
        </button>
      </div>
    </div>
  );
}

export type SettingsDrilldownViewsProps = {
  drill: Drilldown;
  sub: SettingsSub;
  setSub: (sub: SettingsSub) => void;
  onClose: () => void;
  /** 시작 깊이. 단독 SettingsMenu는 0, NavMenu 안의 하위 화면으로 들어갈 때는 1이다. */
  baseDepth?: number;
};

export type SettingsMenuViewsProps = Omit<SettingsDrilldownViewsProps, "baseDepth"> & {
  viewportRef: RefObject<HTMLDivElement | null>;
};

export function SettingsDrilldownViews({
  drill,
  sub,
  setSub,
  onClose,
  baseDepth = 0,
}: SettingsDrilldownViewsProps) {
  const [playbackSub, setPlaybackSub] = useState<PlaybackSub>("quality");
  const enter1 = drill.enterProps(baseDepth + 1);
  const enter2 = drill.enterProps(baseDepth + 2);
  const embedded = baseDepth > 0;
  const itemClass = embedded ? styles.item : `${styles.item} ${styles.reveal}`;
  const order = (index: number) => (embedded ? undefined : revealOrder(index));

  const enterSub = (which: SettingsSub) => ({
    onClick: (event: MouseEvent<HTMLElement>) => {
      setSub(which);
      if (which === "about") void checkForUpdatesOnAboutOpen();
      enter1.onClick(event);
    },
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      if (event.key === "ArrowRight") {
        setSub(which);
        if (which === "about") void checkForUpdatesOnAboutOpen();
      }
      enter1.onKeyDown(event);
    },
  });

  const enterPlaybackSub = (which: PlaybackSub) => ({
    onClick: (event: MouseEvent<HTMLElement>) => {
      setPlaybackSub(which);
      enter2.onClick(event);
    },
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      if (event.key === "ArrowRight") setPlaybackSub(which);
      enter2.onKeyDown(event);
    },
  });

  const openShortcuts = () => {
    onClose();
    openShortcutsDialog();
  };

  return (
    <>
      <div
        role={embedded ? "group" : undefined}
        aria-label={embedded ? "설정" : undefined}
        className={`${styles.menuView} ${scrollFade.fade}`}
        {...drill.view(baseDepth)}
      >
        {embedded ? (
          <div className={styles.menuBackRow}>
            <button type="button" role="menuitem" tabIndex={-1} className={styles.menuBack} onClick={drill.back}>
              <ChevronLeftIcon />
              <span className={styles.menuTitleText}>설정</span>
            </button>
          </div>
        ) : (
          <p className={`${styles.menuTitle} ${styles.reveal}`} style={revealOrder(0)} aria-hidden="true">
            설정
          </p>
        )}
        <button
          {...enterSub("airplay")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={itemClass}
          style={order(1)}
        >
          <AirPlayMenuIcon />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>AirPlay 출력</span>
            <AirPlaySummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <button
          {...enterSub("playback")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={itemClass}
          style={order(2)}
        >
          <PlaybackIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>재생</span>
            <PlaybackSummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <button
          {...enterSub("account")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={itemClass}
          style={order(3)}
        >
          <UserIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>Google 계정</span>
            <AccountSummary />
          </span>
          <ChevronRightIcon className={styles.itemEnd} />
        </button>
        <div className={styles.menuDivider} role="separator" />
        <button
          type="button"
          role="menuitem"
          tabIndex={-1}
          className={itemClass}
          style={order(4)}
          onClick={openShortcuts}
        >
          <KeyboardIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>키보드 단축키</span>
          </span>
          <kbd className={`${styles.enterHint} ${styles.itemEnd}`}>?</kbd>
        </button>
        <button
          {...enterSub("about")}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={itemClass}
          style={order(5)}
        >
          <InfoIcon className={styles.itemIcon} />
          <span className={styles.itemText}>
            <span className={styles.itemLabel}>정보</span>
            <AboutSummary />
          </span>
          <AboutRowEnd />
        </button>
      </div>

      <div
        role="group"
        aria-label={SUB_TITLES[sub]}
        className={`${styles.menuView} ${scrollFade.fade}`}
        {...drill.view(baseDepth + 1)}
      >
        <div className={styles.menuBackRow}>
          <button type="button" role="menuitem" tabIndex={-1} className={styles.menuBack} onClick={drill.back}>
            <ChevronLeftIcon />
            <span className={styles.menuTitleText}>{SUB_TITLES[sub]}</span>
          </button>
        </div>
        {sub === "airplay" ? (
          <AirPlaySubView />
        ) : sub === "playback" ? (
          <PlaybackSubView enterPlaybackSub={enterPlaybackSub} />
        ) : sub === "account" ? (
          <AccountSubView onClose={onClose} />
        ) : (
          <AboutSubView />
        )}
      </div>

      <div
        role="group"
        aria-label={PLAYBACK_SUB_TITLES[playbackSub]}
        className={`${styles.menuView} ${scrollFade.fade}`}
        {...drill.view(baseDepth + 2)}
      >
        <div className={styles.menuBackRow}>
          <button type="button" role="menuitem" tabIndex={-1} className={styles.menuBack} onClick={drill.back}>
            <ChevronLeftIcon />
            <span className={styles.menuTitleText}>{PLAYBACK_SUB_TITLES[playbackSub]}</span>
          </button>
        </div>
        {playbackSub === "quality" ? (
          <QualitySubView />
        ) : playbackSub === "eq" ? (
          <EqSubView />
        ) : (
          <CrossfadeSubView />
        )}
      </div>
    </>
  );
}

export function SettingsMenuViews({ viewportRef, drill, sub, setSub, onClose }: SettingsMenuViewsProps) {
  return (
    /* 세 단계 화면을 같은 자리에 겹쳐 두고, 보이지 않는 쪽은 옆으로 밀어 두고 inert로 막는다(useDrilldown). */
    <div ref={viewportRef} className={styles.menuViewport}>
      <SettingsDrilldownViews drill={drill} sub={sub} setSub={setSub} onClose={onClose} baseDepth={0} />
    </div>
  );
}
