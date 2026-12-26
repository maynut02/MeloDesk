import {
  createContext,
  Fragment,
  useCallback,
  useContext,
  useEffect,
  useId,
  useRef,
  useState,
  type ComponentProps,
  type CSSProperties,
  type ReactNode,
} from "react";
import { ArtistLine } from "@/components/ArtistLinks";
import { CloseIcon } from "@/components/icons";
import { MarqueeText } from "@/components/MarqueeText";
import { useMorphDuration } from "@/components/topbar/morphDuration";
import { revealOrder } from "@/components/topbar/reveal";
import topbar from "@/components/topbar/TopBar.module.css";
import type { Song } from "@/lib/song";
import { smallThumbnailUrl } from "@/lib/youtube";
import button from "./Button.module.css";
import group from "./ButtonGroup.module.css";
import scrollFade from "./ScrollFade.module.css";
import styles from "./Dialog.module.css";

/** 머리줄에 보일 것: 곡(앨범아트·제목·아티스트)이거나, 곡 하나에 대한 창이 아니면 제목. */
type Head =
  | {
      /** 머리줄에 보일 곡. 아티스트 이름(artists)은 그 아티스트의 화면(곡 정보에 있을 때)이나 검색으로 이어진다. */
      song: Pick<Song, "videoId" | "title" | "artist" | "artists" | "info">;
      title?: undefined;
    }
  | { song?: undefined; title: string };

type Props = Head & {
  open: boolean;
  onClose: () => void;
  /** 화면을 읽는 프로그램이 읽는 창 이름. 머리줄의 제목과 다를 때 쓴다. */
  label?: string;
  wide?: boolean | "fit";
  /** 좌측 사이드바 + 우측 본문 2단 설정 창(닫기 버튼만 오른쪽 위에 겹쳐 둔다). */
  split?: boolean;
  children: ReactNode;
};

/** 되묻기를 연 뒤 이 시간 안에 온 같은 동작은 확인으로 치지 않는다(더블 클릭). */
const CONFIRM_GUARD_MS = 400;

/**
 * 저장하지 않은 것이 있는지 창에 알리는 길. 맨 아래 줄(DialogFooter)이 그것을 알리는 말을 넘기고(없으면 null),
 * 창(Dialog)은 그동안 닫으려는 것을 붙잡아 닫기 버튼에서 펼쳐지는 칸으로 묻는다.
 */
const UnsavedContext = createContext<((message: string | null) => void) | null>(null);

/**
 * 대화상자. 머리줄에 곡(앨범아트·제목·아티스트)이나 창 제목, 닫기 버튼이 있고 그 아래에 내용이 온다.
 * 넓은 화면에서는 가운데 뜨는 창, 좁은 화면에서는 아래에서 올라오는 시트다.
 * 브라우저 기본 <dialog>(showModal)로 열어 Escape·초점 가두기·뒤 화면 막기를 그대로 쓴다.
 *
 * 저장하지 않은 것이 있으면(DialogFooter의 unsaved) 닫기 버튼·Esc·바깥 누르기·안쪽 링크로 닫으려 할 때 바로 닫지 않고,
 * 설정 메뉴처럼 닫기 버튼이 그대로 커진 칸에서 되묻는다(TopBar.module.css의 .morph). 묻는 동안 같은 동작을 한 번 더 하면 버리고 닫는다.
 * 창 안의 다른 곳을 누르거나 계속 고치면 묻던 것을 거둔다.
 */
export function Dialog({ open, onClose, song, title, label, wide = false, split = false, children }: Props) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  /** 저장하지 않은 것을 알리는 말. 없으면 null이다. */
  const unsavedRef = useRef<string | null>(null);
  const [closeAsking, setCloseAsking] = useState(false);
  /** 묻는 말. 줄어드는 칸에 글이 남도록 묻던 것을 거둔 뒤에도 둔다. */
  const [closeMessage, setCloseMessage] = useState("");
  /** 닫으려는 것을 붙잡은 시각(event.timeStamp) */
  const closeAskedAtRef = useRef(0);
  const closeAnchorRef = useRef<HTMLDivElement>(null);
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const closePanelRef = useRef<HTMLDivElement>(null);
  const keepRef = useRef<HTMLButtonElement>(null);
  useMorphDuration(closePanelRef, closeAsking, { triggerRef: closeButtonRef });
  /** 닫을지 묻기 직전에 초점이 있던 곳. 계속 고치기로 하면 돌려준다. */
  const returnFocusRef = useRef<Element | null>(null);
  const titleId = useId();
  // 열 때마다 내용을 새로 그려 처음 상태로 시작한다. 닫히는 동안에는 사라지는 애니메이션이 보이도록 내용을 남겨 두고,
  // 한 번도 열지 않았으면 그리지 않는다(내용이 열리자마자 무언가를 불러올 수 있어서).
  const [session, setSession] = useState(open ? 1 : 0);
  const [wasOpen, setWasOpen] = useState(open);
  if (open !== wasOpen) {
    setWasOpen(open);
    setCloseAsking(false);
    if (open) setSession(session + 1);
  }

  /** 닫으려는 동작을 받는다. 저장하지 않은 것이 있으면 처음에는 묻기만 하고, 묻는 동안 다시 오면 닫는다. */
  const requestClose = (timeStamp: number) => {
    if (unsavedRef.current !== null && !closeAsking) {
      closeAskedAtRef.current = timeStamp;
      setCloseMessage(unsavedRef.current);
      setCloseAsking(true);
      return;
    }
    // 되묻기를 연 더블 클릭의 둘째 클릭이 그대로 닫기가 되지 않게 한다.
    if (closeAsking && timeStamp - closeAskedAtRef.current < CONFIRM_GUARD_MS) return;
    dialogRef.current?.close();
  };

  const setUnsaved = useCallback((message: string | null) => {
    unsavedRef.current = message;
    // 묻는 사이 저장하지 않은 것이 없어지면(입력을 되돌림 등) 묻던 것을 거둔다.
    if (message === null) setCloseAsking(false);
  }, []);

  // 닫을지 물을 때는 초점을 "계속 고치기"로 옮긴다. Esc나 바깥을 눌러 물었어도 Enter로 바로 돌아간다.
  useEffect(() => {
    if (!closeAsking) return;
    returnFocusRef.current = document.activeElement;
    keepRef.current?.focus();
  }, [closeAsking]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open && !dialog.open) dialog.showModal();
    else if (!open && dialog.open) dialog.close();
  }, [open]);

  // 페이지 안에서 연 창은 그 페이지가 숨겨질 때(다른 페이지로 감. Activity가 effect를 정리한다) 닫는다.
  // 열린 채 숨겨지면 돌아왔을 때 뒤 화면을 막지 않는 반쯤 열린 창으로 남는다. 닫히면 onClose가 불려 부르는 쪽 상태도 맞춰진다.
  useEffect(() => {
    const dialog = dialogRef.current;
    return () => dialog?.close();
  }, []);

  const dialogClass = split
    ? `${styles.dialog} ${styles.split}`
    : wide
      ? `${styles.dialog} ${wide === "fit" ? styles.wideFit : styles.wide}`
      : styles.dialog;

  const closeControl = (
    <div ref={closeAnchorRef} className={`${topbar.menuAnchor} ${styles.closeAnchor}`}>
      <button
        ref={closeButtonRef}
        type="button"
        className={`${button.icon} ${button.filled} ${button.muted} ${styles.close}`}
        aria-label="닫기"
        data-tooltip=""
        data-shortcut="Esc"
        onClick={(event) => requestClose(event.timeStamp)}
      >
        <CloseIcon />
      </button>
      {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. */}
      <div ref={closePanelRef} className={`${topbar.morph} ${topbar.menu} ${styles.closePanel}`} hidden={!closeAsking}>
        <p className={`${topbar.menuTitle} ${topbar.reveal}`} style={revealOrder(0)} aria-hidden="true">
          닫기
        </p>
        <div className={`${topbar.menuBox} ${topbar.menuConfirm} ${topbar.reveal}`} style={revealOrder(1)}>
          <p className={styles.askText} role="alert">
            {closeMessage} 닫으면 변경 내용이 사라집니다.
          </p>
          <div className={group.group}>
            <button
              type="button"
              className={`${button.pill} ${button.danger}`}
              onClick={() => dialogRef.current?.close()}
            >
              저장하지 않고 닫기
            </button>
            {/* 잘못 눌러도 잃는 것이 없는 쪽을 밝은 버튼으로 둔다. */}
            <button
              ref={keepRef}
              type="button"
              className={`${button.pill} ${button.primary}`}
              onClick={() => {
                setCloseAsking(false);
                if (returnFocusRef.current instanceof HTMLElement) returnFocusRef.current.focus();
              }}
            >
              계속 수정
            </button>
          </div>
        </div>
      </div>
    </div>
  );

  return (
    <dialog
      ref={dialogRef}
      className={dialogClass}
      aria-label={label}
      aria-labelledby={label ? undefined : titleId}
      // 닫혔다는 알림은 닫힌 뒤에 따로 온다. 그사이 다시 열렸으면 닫힌 것이 아니다. 개발 모드(StrictMode)는 처음 그릴 때
      // effect를 정리했다가 곧바로 다시 돌려서, 열린 채로 처음 그린 창은 위의 정리가 닫았다가 바로 다시 연다.
      onClose={() => {
        if (!dialogRef.current?.open) onClose();
      }}
      // Esc가 아닌 닫기 요청(휴대폰 뒤로 가기 등). 안쪽 입력 요소의 cancel은 지나친다.
      onCancel={(event) => {
        if (event.target !== event.currentTarget || unsavedRef.current === null) return;
        event.preventDefault();
        requestClose(event.timeStamp);
      }}
      // Esc는 브라우저 CloseWatcher 묶임(중첩 대화상자 동시 닫힘)과 연타 무시를 막기 위해 각 대화상자가 직접 받는다.
      // 누르고 있어 되풀이되는 입력은 한 번으로 친다. 한글 조합을 취소하는 Esc는 건드리지 않는다.
      onKeyDown={(event) => {
        if (event.key !== "Escape" || event.defaultPrevented || event.nativeEvent.isComposing) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) requestClose(event.timeStamp);
      }}
      // 닫지 않고 계속 고치면 묻던 것을 거둔다.
      onInput={() => setCloseAsking(false)}
      // 묻는 칸 밖의 창 안쪽을 눌러도 계속 고치려는 것이다. 바깥 어두운 막과 안쪽 링크는 닫으려는 동작이라 아래(onClickCapture)에 맡긴다.
      onPointerDownCapture={(event) => {
        const target = event.target;
        if (!closeAsking || !(target instanceof Element) || target === event.currentTarget) return;
        if (target.closest("a[href^='/']") || closeAnchorRef.current?.contains(target)) return;
        setCloseAsking(false);
      }}
      // 안쪽 내용이 창 전체를 채우므로, 대화상자 자신이 눌렸다면 바깥 어두운 막을 누른 것이다.
      // 안의 링크(아티스트·앨범 검색)로 다른 화면에 갈 때도 닫는다. 떠난 화면은 숨겨질 뿐 남아 있어서,
      // 닫지 않으면 뒤로 돌아왔을 때 창이 그대로 열려 있다. 링크가 화면을 옮기기 전에 붙잡을 수 있도록 capture 단계에서 받는다.
      onClickCapture={(event) => {
        const target = event.target;
        const link = target instanceof Element && target.closest("a[href^='/']") !== null;
        if (target !== event.currentTarget && !link) return;
        requestClose(event.timeStamp);
        // 닫지 않고 붙잡았으면 링크도 따라가지 않는다.
        if (link && event.currentTarget.open) event.preventDefault();
      }}
    >
      <div className={styles.body}>
        {session > 0 ? (
          <>
            {split ? (
              <>
                <h2 id={titleId} className={styles.srOnly}>
                  {song ? song.title : title}
                </h2>
                <div className={styles.splitClose}>{closeControl}</div>
              </>
            ) : (
              <header className={styles.header}>
                {song ? (
                  // 자동 생성 음원 썸네일은 16:9 가운데에 정사각형 앨범아트가 있다. 가운데 정사각형만 보인다.
                  <img className={styles.thumb} src={smallThumbnailUrl(song.videoId)} width={56} height={56} decoding="async" alt="" />
                ) : null}
                <div className={styles.heading}>
                  <h2 id={titleId} className={styles.title}>
                    <MarqueeText text={song ? song.title : title} />
                  </h2>
                  {song ? (
                    <p className={styles.artist}>
                      <ArtistLine names={song.artists} ids={song.info?.artistIds} fallback={song.artist} />
                    </p>
                  ) : null}
                </div>
                {closeControl}
              </header>
            )}
            <UnsavedContext.Provider value={setUnsaved}>
              <Fragment key={session}>{children}</Fragment>
            </UnsavedContext.Provider>
          </>
        ) : null}
      </div>
    </dialog>
  );
}

/** 창 안의 긴 목록. 남은 높이를 채워 스크롤하고, 넘길 것이 남은 쪽 끝이 흐려진다. */
export function DialogList({ children, ...rest }: ComponentProps<"div">) {
  return (
    <div {...rest} className={`${styles.list} ${scrollFade.fade}`}>
      {children}
    </div>
  );
}

/**
 * 창 안에서 긴 글을 적는 칸. 남은 높이를 채우고, 글이 넘치면 목록처럼 넘길 것이 남은 쪽 끝이 흐려진다.
 * 바탕은 바깥 칸이 갖는다(흐리는 마스크가 글 칸의 바탕까지 흐리므로).
 */
export function DialogTextarea(props: Omit<ComponentProps<"textarea">, "className">) {
  return (
    <div className={styles.textareaBox}>
      <textarea {...props} className={`${styles.textarea} ${scrollFade.fade}`} />
    </div>
  );
}

type FooterProps = {
  /** 저장에 실패했을 때 알릴 말 */
  error: string | null;
  /** 실패가 없을 때 왼쪽에 흐리게 보일 말(번역한 줄 수 등) */
  status?: ReactNode;
  saving: boolean;
  /** 저장할 것이 없으면 버튼을 끈다. */
  disabled: boolean;
  onSave: () => void;
  /** 버튼 글자와 저장하는 동안의 글자 */
  label?: string;
  savingLabel?: string;
  /**
   * 있으면 버튼을 눌러도 바로 저장하지 않고, 버튼에서 펼쳐지는 칸에 이 말(message)을 보이며 한 번 더 묻는다.
   * 묻는 동안 버튼 글자는 label이 되고 그 옆에 취소 버튼이 생긴다.
   */
  confirm?: { message: string; label: string };
  /**
   * 저장하지 않은 것이 있으면 그것을 알리는 말("고친 번역을 저장하지 않았습니다." 등).
   * 있는 동안 창을 닫으려 하면 닫지 않고 이 말을 보이며 계속 고칠지 버리고 닫을지 묻는다(Dialog).
   */
  unsaved?: string;
};

/**
 * 저장 버튼 글자. 저장하는 동안 글자 물결이 글자마다 차례로 움직이도록 한 글자씩 나눠 순서(--i)를 붙인다.
 * 줄바꿈 없는 인라인 조각이라 화면 읽기 프로그램은 이어진 한 낱말로 읽는다.
 * 버튼(Button.module.css의 .pill)은 안의 것을 간격을 두고 늘어놓으므로, 글자들을 한 덩어리로 감싸 글자 사이가 벌어지지 않게 한다.
 */
function SaveLabel({ text }: { text: string }) {
  return (
    <span>
      {[...text].map((char, index) => (
        <span key={index} className={styles.saveChar} style={{ "--i": index } as CSSProperties}>
          {char}
        </span>
      ))}
    </span>
  );
}

/**
 * 창 맨 아래 줄: 왼쪽에 저장 실패 알림(없으면 상태), 오른쪽에 저장 버튼.
 * confirm이 있으면 저장 전에 한 번 더 묻는다. 설정 메뉴처럼 저장 버튼이 그대로 커져 위로 펼쳐진 칸에 묻는 말이 뜨고
 * (TopBar.module.css의 .morph), 버튼은 제자리에서 확인 버튼이 되며 그 옆에 취소가 생긴다. 이 줄의 다른 것은 움직이지 않는다.
 * 취소·Esc·칸 바깥 누르기로 거둔다.
 */
export function DialogFooter({
  error,
  status,
  saving,
  disabled,
  onSave,
  label = "저장",
  savingLabel = "저장 중…",
  confirm,
  unsaved,
}: FooterProps) {
  const setUnsaved = useContext(UnsavedContext);
  const [confirming, setConfirming] = useState(false);
  // 되묻는 사이 저장할 것이 없어지면(입력을 지움 등) 되묻던 것을 거둔다. 다시 생겨도 처음부터 묻는다.
  if (confirming && disabled) setConfirming(false);
  const asking = confirming && confirm !== undefined && !disabled && !saving;
  /** 되묻기를 연 클릭의 시각(event.timeStamp) */
  const askedAtRef = useRef(0);
  const anchorRef = useRef<HTMLDivElement>(null);
  const saveRef = useRef<HTMLButtonElement>(null);
  const savePanelRef = useRef<HTMLDivElement>(null);
  useMorphDuration(savePanelRef, asking, { triggerRef: saveRef });

  // 저장하는 동안에는 닫아도 잃을 것이 없으므로 붙잡지 않는다.
  const guarded = saving ? null : (unsaved ?? null);
  useEffect(() => {
    setUnsaved?.(guarded);
    return () => setUnsaved?.(null);
  }, [setUnsaved, guarded]);

  // 묻는 칸은 메뉴처럼 Esc나 칸 바깥을 누르면 거둔다. Esc가 창까지 닫지 않도록 창보다 먼저(capture) 받아 막는다.
  useEffect(() => {
    const dialog = anchorRef.current?.closest("dialog");
    if (!asking || !dialog) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing) return;
      event.preventDefault();
      setConfirming(false);
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && !anchorRef.current?.contains(event.target)) setConfirming(false);
    };
    dialog.addEventListener("keydown", onKeyDown, true);
    dialog.addEventListener("pointerdown", onPointerDown, true);
    return () => {
      dialog.removeEventListener("keydown", onKeyDown, true);
      dialog.removeEventListener("pointerdown", onPointerDown, true);
    };
  }, [asking]);

  return (
    <footer className={styles.footer}>
      <div className={styles.footerText}>
        {/* 알림 칸은 늘 두어야 화면을 읽는 프로그램이 새로 생긴 실패 알림을 읽는다. */}
        <p className={styles.saveError} role="alert">
          {error}
        </p>
        {error || !status ? null : <p className={styles.status} style={asking ? { visibility: "hidden" } : undefined}>{status}</p>}
      </div>
      <div ref={anchorRef} className={`${topbar.menuAnchor} ${styles.saveAnchor}`}>
        <div className={`${styles.actions} ${group.group}`}>
          {asking ? (
            <button
              type="button"
              className={`${button.pill} ${styles.cancel}`}
              onClick={() => {
                setConfirming(false);
                saveRef.current?.focus();
              }}
            >
              취소
            </button>
          ) : null}
          <button
            ref={saveRef}
            type="button"
            className={`${button.pill} ${button.primary} ${styles.save}`}
            aria-disabled={disabled || saving || undefined}
            aria-busy={saving || undefined}
            data-saving={saving || undefined}
            onClick={(event) => {
              if (disabled || saving) return;
              if (confirm && !asking) {
                askedAtRef.current = event.timeStamp;
                setConfirming(true);
                return;
              }
              // 되묻기를 연 더블 클릭의 둘째 클릭이 그대로 확인이 되지 않게 한다.
              if (asking && event.timeStamp - askedAtRef.current < CONFIRM_GUARD_MS) return;
              setConfirming(false);
              onSave();
            }}
          >
            <SaveLabel text={saving ? savingLabel : asking ? confirm.label : label} />
          </button>
        </div>
        {/* 닫힐 때도 사라지는 애니메이션을 보이도록 늘 그려 두고 hidden으로 숨긴다. 버튼들은 이 칸 위에 그대로 놓인다. */}
        <div ref={savePanelRef} className={`${topbar.morph} ${styles.savePanel}`} hidden={!asking}>
          <p className={`${styles.askText} ${topbar.reveal}`} style={revealOrder(0)} role="alert">
            {confirm?.message}
          </p>
        </div>
      </div>
    </footer>
  );
}
