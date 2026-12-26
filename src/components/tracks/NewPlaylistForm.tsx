import { useState } from "react";
import button from "@/components/Button.module.css";
import group from "@/components/ButtonGroup.module.css";
import { MAX_PLAYLIST_NAME_LENGTH, PLAYLIST_PRIVACY_OPTIONS, type PlaylistPrivacy } from "@/lib/music";
import controls from "./controls.module.css";

type Props = {
  /** 이름과 공개 범위를 받아 플레이리스트를 만든다. 이름을 비워 두면 빈 글자가 온다(기본 이름이 붙는다). */
  onCreate: (name: string, privacy: PlaylistPrivacy) => void;
  /** 만들기 버튼의 글자 */
  submitLabel?: string;
  disabled?: boolean;
  /** 있으면 취소 버튼이 생긴다. */
  onCancel?: () => void;
  /** 공개 범위 선택 버튼을 표시한다. */
  showPrivacy?: boolean;
  autoFocus?: boolean;
};

/** 새 플레이리스트의 이름(및 선택적 공개 범위)을 받는 양식. 이름을 비워 둔 채 만들어도 된다. */
export function NewPlaylistForm({
  onCreate,
  submitLabel = "만들기",
  disabled = false,
  onCancel,
  showPrivacy = false,
  autoFocus = false,
}: Props) {
  const [name, setName] = useState("");
  const [privacy, setPrivacy] = useState<PlaylistPrivacy>("private");

  return (
    <form
      className={showPrivacy ? controls.stackForm : `${controls.form} ${group.group}`}
      onSubmit={(event) => {
        event.preventDefault();
        if (disabled) return;
        onCreate(name, privacy);
        setName("");
      }}
      onKeyDown={(event) => {
        if (!onCancel || event.key !== "Escape" || event.nativeEvent.isComposing) return;
        event.preventDefault();
        onCancel();
      }}
    >
      <div className={showPrivacy ? `${controls.form} ${group.group}` : controls.inlineContents}>
        <input
          className={controls.input}
          value={name}
          maxLength={MAX_PLAYLIST_NAME_LENGTH}
          placeholder="플레이리스트 이름"
          aria-label="플레이리스트 이름"
          autoComplete="off"
          autoFocus={autoFocus}
          onChange={(event) => setName(event.target.value)}
        />
        {onCancel ? (
          <button type="button" className={button.pill} onClick={onCancel}>
            취소
          </button>
        ) : null}
        <button type="submit" className={`${button.pill} ${button.primary}`} disabled={disabled}>
          {submitLabel}
        </button>
      </div>
      {showPrivacy ? (
        <div className={controls.privacyRow} role="radiogroup" aria-label="공개 범위">
          {PLAYLIST_PRIVACY_OPTIONS.map((opt) => (
            <button
              key={opt.value}
              type="button"
              role="radio"
              aria-checked={privacy === opt.value}
              className={
                privacy === opt.value
                  ? `${controls.privacyOption} ${controls.privacyActive}`
                  : controls.privacyOption
              }
              onClick={() => setPrivacy(opt.value)}
            >
              {opt.label}
            </button>
          ))}
        </div>
      ) : null}
    </form>
  );
}
