import { StrictMode, useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable.css";
import "@/globals.css";
import button from "@/components/Button.module.css";
import * as icons from "@/components/icons";
import { IconSwap } from "@/components/IconSwap";
import { MarqueeText } from "@/components/MarqueeText";
import { Cover } from "@/components/music/Cover";
import { Backdrop } from "@/components/player/Backdrop";
import { PlayingBars } from "@/components/player/PlayingBars";
import { usePlaybackClock, useProgressBarAnimation } from "@/components/player/usePlaybackClock";
import { SegmentedTabs } from "@/components/SegmentedTabs";
import { ToastLayer } from "@/components/Toast";
import { TooltipLayer } from "@/components/Tooltip";
import { NewPlaylistForm } from "@/components/tracks/NewPlaylistForm";
import { SkeletonRows } from "@/components/tracks/SkeletonRows";
import track from "@/components/tracks/TrackList.module.css";
import { copyText } from "@/lib/clipboard";
import { extractSwatches, toBackdropColors, type BackdropColors } from "@/lib/palette";
import { showToast } from "@/lib/toast";
import guide from "./DESIGN.md?raw";
import logo from "../../assets/icon.svg";
import blueHour from "./blue-hour.svg";
import forest from "./forest.svg";
import orbit from "./orbit.svg";
import styles from "./Design.module.css";

const albums = [
  { title: "Blue Hour", artist: "윤슬", cover: blueHour },
  { title: "안개 숲", artist: "여울", cover: forest },
  { title: "Orbit", artist: "모노", cover: orbit },
];

const colors = [
  ["--surface", "메뉴와 대화상자"], ["--surface-raised", "토스트와 말풍선"],
  ["--fg", "기본 글자"], ["--fg-muted", "보조 글자"],
  ["--glass", "유리 바탕"], ["--glass-hover", "호버"],
  ["--glass-active", "누름과 선택"], ["--divider", "구분선"],
  ["--control-off", "꺼진 스위치"], ["--control-on", "켜짐과 주 버튼"],
  ["--control-hole", "주 버튼 위 글자"], ["--danger", "되돌릴 수 없는 동작"],
];

const typography = [
  ["--text-lyric", "저녁빛이 물드는 시간", "가사", 700],
  ["--text-display", "Blue Hour", "곡·앨범 제목", 700],
  ["--text-heading", "최근 재생한 음악", "화면 제목", 700],
  ["--text-title", "안개 숲", "곡 목록 제목", 600],
  ["--text-body", "플레이리스트에 추가", "메뉴·버튼", 600],
  ["--text-meta", "여울 · 싱글", "부제·안내", 400],
  ["--text-caption", "1:24 / 3:48", "시간·단축키", 500],
] as const;

const dimensions = [
  ["--control-size", "버튼 높이"], ["--icon-md", "원형 버튼 아이콘"], ["--icon-sm", "메뉴 아이콘"],
  ["--thumb-radius", "썸네일 반지름"], ["--row-pad", "곡 줄 여백"], ["--panel-pad", "패널 여백"],
  ["--row-gap", "곡 줄 사이"],
];

const durations = [
  ["--dur-xs", "눌림"], ["--dur-sm", "호버"], ["--dur-md", "목록 배경"], ["--dur-lg", "토스트 진입"],
  ["--dur-xl", "드릴다운"], ["--dur-2xl", "대화상자 열기"], ["--dur-3xl", "재생 서랍"],
];

const listStates = [
  { value: "ready", label: "기본" },
  { value: "loading", label: "로딩" },
  { value: "missing", label: "표지 없음" },
] as const;

const rootStyle = getComputedStyle(document.documentElement);
const tokenValue = (name: string) => rootStyle.getPropertyValue(name).trim();

async function copy(text: string, label = text) {
  if (await copyText(text)) showToast(`${label} 복사 완료`, "success");
  else showToast("복사하지 못했습니다. 브라우저의 클립보드 권한을 확인하세요.", "error");
}

function Token({ name, className, children }: { name: string; className?: string; children: ReactNode }) {
  const variable = `var(${name})`;
  return (
    <button type="button" className={`${styles.token} ${className ?? ""}`} aria-description="CSS 변수 복사" data-tooltip={`${variable} 복사`}
      onClick={() => copy(variable)}>
      {children}
    </button>
  );
}

function Masthead() {
  return (
    <header className={styles.header}>
      <h1><img src={logo} alt="" />MeloDesk <span>디자인 시스템</span></h1>
      <nav aria-label="디자인 시스템 목차">
        <a href="#colors">색상</a>
        <a href="#type">글자</a>
        <a href="#components">컴포넌트</a>
        <a href="#geometry">규격</a>
        <a href="#motion">모션</a>
        <a href="#icons">아이콘</a>
      </nav>
      <button type="button" className={button.pill} onClick={() => copy(guide, "DESIGN.md")}>
        DESIGN.md 복사
      </button>
    </header>
  );
}

function Album({ index, select }: { index: number; select: (index: number) => void }) {
  const [liked, setLiked] = useState<boolean[]>([]);
  const album = albums[index];
  return (
    <div className={styles.album}>
      <Cover className={styles.art} src={album.cover} />
      <div>
        <h3 aria-live="polite">{album.title}</h3>
        <p>{album.artist} · 싱글</p>
        <div className={styles.buttons}>
          <button type="button" className={button.icon} aria-label="이전 앨범" data-tooltip=""
            onClick={() => select((index + albums.length - 1) % albums.length)}><icons.PreviousIcon /></button>
          <button type="button" className={`${button.icon} ${button.filled}`} aria-label="좋아요" data-tooltip=""
            aria-pressed={!!liked[index]} onClick={() => setLiked(albums.map((_, i) => i === index ? !liked[i] : liked[i]))}>
            <IconSwap active={!!liked[index]} on={<icons.HeartIcon solid />} off={<icons.HeartIcon />} />
          </button>
          <button type="button" className={button.icon} aria-label="다음 앨범" data-tooltip=""
            onClick={() => select((index + 1) % albums.length)}><icons.NextIcon /></button>
        </div>
      </div>
    </div>
  );
}

function Typography() {
  return (
    <section id="type">
      <h2>타이포그래피</h2>
      <p>Pretendard Variable · 일반 UI 6단계와 가사 전용 1단계</p>
      <div className={styles.table}>
        {typography.map(([name, example, role, weight]) => (
          <Token key={name} name={name} className={styles.typeRow}>
            <span style={{ fontSize: `var(${name})`, fontWeight: weight }}>{example}</span>
            <span>{role}</span><code>{name}</code><code>{tokenValue(name)}</code>
          </Token>
        ))}
      </div>
    </section>
  );
}

function Components({ index, select }: { index: number; select: (index: number) => void }) {
  const [state, setState] = useState<(typeof listStates)[number]["value"]>("ready");
  const [title, setTitle] = useState("저녁의 플레이리스트");
  return (
    <section id="components">
      <h2>컴포넌트</h2>
      <div className={styles.columns}>
        <div className={styles.examples}>
          <h3>버튼</h3>
          <p>버튼을 누르면 CSS Module의 className을 복사합니다.</p>
          <div className={styles.buttons}>
            {[["primary", "주요 동작"], ["", "기본"], ["quiet", "보조"], ["danger", "삭제"]].map(([variant, label]) => {
              const code = variant ? `className={\`\${button.pill} \${button.${variant}}\`}` : "className={button.pill}";
              return (
                <button type="button" key={label} className={`${button.pill} ${variant ? button[variant] : ""}`}
                  data-tooltip={code} onClick={() => copy(code, label + " 버튼")}>
                  {label}
                </button>
              );
            })}
            <button type="button" className={button.pill} disabled>비활성</button>
          </div>
          <h3>플레이리스트 입력 폼</h3>
          <p>예시 목록의 이름을 바꿉니다. 새로고침하면 초기화됩니다.</p>
          <NewPlaylistForm submitLabel="이름 적용" onCreate={(name) => {
            setTitle(name.trim() || "저녁의 플레이리스트");
            showToast("예시 목록에 적용했습니다.");
          }} />
        </div>
        <div className={styles.list}>
          <h3>{title}</h3>
          <SegmentedTabs options={listStates} value={state} onChange={setState} label="곡 목록 상태" idPrefix="tracks" />
          {listStates.map(({ value }) => (
            <div key={value} role="tabpanel" id={`tracks-${value}-panel`} aria-labelledby={`tracks-${value}`} hidden={value !== state}>
              {value !== state ? null : value === "loading" ? <SkeletonRows count={albums.length} /> : (
                <ul className={track.list}>
                  {albums.map((album, i) => (
                    <li key={album.title} className={track.row} aria-current={index === i || undefined}>
                      <button type="button" className={track.main} onClick={() => select(i)} aria-pressed={index === i}>
                        <Cover src={value === "missing" ? null : album.cover} className={styles.thumb} />
                        <span className={track.text}>
                          <span className={track.title}>{album.title}</span>
                          <span className={track.meta}>{album.artist} · 싱글</span>
                        </span>
                        {index === i && <icons.CheckIcon />}
                      </button>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}

const previewMs = 30_000;

function PlaybackMotion() {
  const [start, setStart] = useState<number | null>(null);
  const fill = useRef<HTMLSpanElement>(null);
  const playing = start !== null;
  const readMs = useCallback(() => start === null ? 0 : performance.now() - start, [start]);
  const clock = usePlaybackClock(readMs, playing, start ?? 0);
  useProgressBarAnimation(fill, clock, { active: playing, durationMs: previewMs, scrubbing: false });
  useEffect(() => {
    if (!playing) return;
    return clock.subscribeCue(ms => ms < previewMs ? previewMs : null, ms => {
      if (ms >= previewMs) setStart(null);
    });
  }, [clock, playing]);

  return (
    <>
      <div className={styles.playback}>
        <span className={styles.thumb}>
          <Cover src={blueHour} className={styles.thumb} />
          <PlayingBars playing={playing} />
        </span>
        <div>
          <MarqueeText text="Blue Hour — 해가 지고 첫 별이 뜰 때까지, 바닷가의 저녁 산책 (라이브 버전)" reveal="self" singleLine />
          <div className={styles.rail}><span ref={fill} /></div>
        </div>
        <button type="button" className={button.pill} onClick={() => setStart(playing ? null : performance.now())}>
          {playing ? "멈추기" : "동작 보기"}
        </button>
      </div>
      <p>재생 표시는 시작할 때만 움직입니다. 제목에 포인터를 올리거나 키보드로 초점을 옮겨 보세요. 글자가 흐르는 동안에만 왼쪽 끝도 흐려집니다.</p>
    </>
  );
}

function Measurements() {
  const [moved, setMoved] = useState(false);
  return (
    <div className={styles.columns}>
      <section id="geometry">
        <h2>크기와 간격</h2>
        <p>4px 격자 · 바깥 반지름은 안쪽 반지름과 여백의 합입니다.</p>
        <div className={styles.table}>
          {dimensions.map(([name, label]) => (
            <Token key={name} name={name} className={styles.measure}>
              <i style={{ width: `var(${name})` }} /><span>{label}</span><code>{name}</code><code>{tokenValue(name)}</code>
            </Token>
          ))}
        </div>
      </section>
      <section id="motion">
        <div className={styles.heading}>
          <h2>모션</h2>
          <button type="button" className={button.pill} onClick={() => setMoved(!moved)}>속도 비교</button>
        </div>
        <p>같은 거리와 감속 곡선에서 전환 시간을 비교합니다.</p>
        <div className={styles.table} data-moved={moved || undefined}>
          {durations.map(([name, label]) => (
            <Token key={name} name={name} className={styles.duration}>
              <code>{name}</code><span>{label}</span><span className={styles.rail}><i style={{ transitionDuration: `var(${name})` }} /></span>
              <code>{tokenValue(name)}</code>
            </Token>
          ))}
        </div>
        <PlaybackMotion />
      </section>
    </div>
  );
}

function Guide() {
  const [index, select] = useState(0);
  const [tinted, setTinted] = useState(true);
  const [palette, setPalette] = useState<BackdropColors>();
  const cover = albums[index].cover;
  useEffect(() => {
    let active = true;
    extractSwatches([cover]).then((swatches) => {
      if (active) setPalette(toBackdropColors(swatches));
    }, () => {
      if (!active) return;
      setPalette(undefined);
      showToast("표지 색상을 읽지 못해 앱 기본색을 사용합니다.", "error");
    });
    return () => { active = false; };
  }, [cover]);

  const theme = tinted ? palette : undefined;
  const variables = theme && {
    "--surface": theme.surface, "--c0": theme.base,
    "--c1": theme.blobs[0], "--c2": theme.blobs[1], "--c3": theme.blobs[2], "--c4": theme.blobs[3],
  } as CSSProperties;
  return (
    <div className={styles.page} data-surface="" style={variables}>
      <Backdrop colors={theme} />
      <div className={styles.sheet}>
        <Masthead />
        <main>
          <section id="colors">
            <div className={styles.heading}>
              <h2>색상과 표면</h2>
              <label><input type="checkbox" checked={tinted} onChange={(e) => setTinted(e.target.checked)} />앨범 색상 적용</label>
            </div>
            <p>앨범을 바꿔 배경과 조작 요소의 색을 비교하세요. 토큰을 누르면 CSS 변수가 복사됩니다.</p>
            <div className={styles.stage}>
              <Album index={index} select={select} />
              <div className={styles.palette}>
                {["--c0", "--c1", "--c2", "--c3", "--c4"].map((name) => (
                  <Token key={name} name={name} className={styles.band}>
                    <span style={{ backgroundColor: `var(${name})` }} /><code>{name}</code>
                  </Token>
                ))}
              </div>
            </div>
            <div className={styles.colors}>
              {colors.map(([name, role]) => (
                <Token key={name} name={name} className={styles.color}>
                  <i style={{ backgroundColor: `var(${name})` }} />
                  <span>{role}<code>{name}</code></span>
                </Token>
              ))}
            </div>
          </section>
          <Typography />
          <Components index={index} select={select} />
          <Measurements />
          <section id="icons">
            <h2>아이콘</h2>
            <p>16단위 격자 · 아이콘을 누르면 컴포넌트 이름이 복사됩니다.</p>
            <div className={styles.icons}>
              {Object.entries(icons).map(([name, Icon]) => (
                <button type="button" className={button.icon} key={name} aria-label={name} aria-description="컴포넌트 이름 복사"
                  data-tooltip="" onClick={() => copy(name)}>
                  <Icon />
                </button>
              ))}
            </div>
          </section>
        </main>
      </div>
      <ToastLayer />
      <TooltipLayer />
    </div>
  );
}

const syncHidden = () => document.documentElement.toggleAttribute("data-doc-hidden", document.hidden);
syncHidden();
document.addEventListener("visibilitychange", syncHidden);
createRoot(document.getElementById("root")!).render(<StrictMode><Guide /></StrictMode>);
