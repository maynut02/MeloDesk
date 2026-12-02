import { useState } from "react";
import { ChevronLeftIcon, ChevronRightIcon, PlaylistIcon, PlusIcon } from "@/components/icons";
import scrollFade from "@/components/ScrollFade.module.css";
import topbar from "@/components/topbar/TopBar.module.css";
import type { Drilldown } from "@/components/topbar/useDrilldown";
import { api } from "@/lib/api";
import { addToPlaylist, createPlaylist, useLibraryRevision } from "@/lib/library";
import type { EditablePlaylist } from "@/lib/music";
import type { Track } from "@/lib/song";
import { showToast } from "@/lib/toast";
import { useLoaded, type Loaded } from "@/lib/useLoaded";
import { NewPlaylistForm } from "./NewPlaylistForm";
import styles from "./PlaylistPicker.module.css";

type Props = {
  /** 담을 곡 */
  track: Track;
  /** 이 화면들이 들어가는 메뉴의 드릴다운. 깊이 1과 2를 쓴다. */
  drill: Drilldown;
  /** 담을 곳 목록에서 뺄 플레이리스트(그 플레이리스트의 줄에서 연 메뉴) */
  exceptId?: string;
  /** 곡을 담았다. 메뉴를 닫는 데 쓴다. */
  onDone: () => void;
};

const loadPlaylists = (videoId: string) => api.editablePlaylists(videoId);

/**
 * 메뉴의 "플레이리스트에 담기" 하위 화면들(곡 줄의 메뉴, 재생 화면의 곡 메뉴). 드릴다운(useDrilldown) 칸 바로 아래에 넣는다.
 * 담는 곳은 연결한 YouTube Music 계정의 내 플레이리스트다.
 * - 깊이 1: 플레이리스트를 누르면 그 맨 뒤에 담고 메뉴를 닫는다. 맨 아래 "새 플레이리스트"가 다음 화면을 연다.
 * - 깊이 2: 새 플레이리스트의 이름을 받아 만들어 담는다.
 */
export function PlaylistPicker({ track, drill, exceptId, onDone }: Props) {
  /** 이 화면에 들어온 적이 있는지. 메뉴를 열 때마다 계정에 묻지 않고, 들어올 때 처음 묻는다. 뒤로 가는 동안에도 목록은 남는다. */
  const [entered, setEntered] = useState(false);
  if (drill.depth >= 1 && !entered) setEntered(true);

  return (
    <>
      <div
        role="group"
        aria-label="플레이리스트에 담기"
        className={`${topbar.menuView} ${topbar.menuListView}`}
        {...drill.view(1)}
      >
        <div className={topbar.menuBackRow}>
          <button type="button" role="menuitem" tabIndex={-1} className={topbar.menuBack} onClick={drill.back}>
            <ChevronLeftIcon />
            <span className={topbar.menuTitleText}>플레이리스트에 담기</span>
          </button>
        </div>
        {entered ? <Choices track={track} exceptId={exceptId} onDone={onDone} /> : <div className={LIST} aria-busy="true" />}
        <button
          {...drill.enterProps(2)}
          type="button"
          role="menuitem"
          aria-haspopup="menu"
          tabIndex={-1}
          className={topbar.item}
        >
          <PlusIcon className={topbar.itemIcon} />
          <span className={topbar.itemLabel}>새 플레이리스트</span>
          <ChevronRightIcon className={topbar.itemEnd} />
        </button>
      </div>

      <div role="group" aria-label="새 플레이리스트" className={`${topbar.menuView} ${scrollFade.fade}`} {...drill.view(2)}>
        <div className={topbar.menuBackRow}>
          <button type="button" role="menuitem" tabIndex={-1} className={topbar.menuBack} onClick={drill.back}>
            <ChevronLeftIcon />
            <span className={topbar.menuTitleText}>새 플레이리스트</span>
          </button>
        </div>
        <div
          className={topbar.menuBox}
          onKeyDown={(event) => {
            // Tab은 메뉴로 올려 보내 다른 항목에서처럼 메뉴를 닫는다. 나머지 키는 이름을 치는 데 쓰므로 메뉴(화살표로 항목 옮기기,
            // ←로 뒤로 가기)로 올려 보내지 않는다.
            if (event.key === "Tab") return;
            event.stopPropagation();
            // Esc는 목록으로 돌아간다(메뉴는 preventDefault한 Esc를 지나친다). 한글 조합을 취소하는 Esc는 건드리지 않는다.
            if (event.key !== "Escape" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            drill.back();
          }}
        >
          {/* 이 화면을 떠나면 새로 그려, 치다 만 이름이 다음에 남아 있지 않게 한다. */}
          <NewPlaylistForm
            key={drill.depth === 2 ? "shown" : "away"}
            onCreate={(name) => {
              onDone();
              void createPlaylist(name, [track]).then((created) => {
                if (created) showToast(`‘${created.title}’에 담았습니다`);
              });
            }}
          />
        </div>
      </div>
    </>
  );
}

/** 플레이리스트 줄들이 놓이는 칸. 많으면 이 칸만 스크롤하고 위아래 끝이 흐려진다. */
const LIST = `${topbar.menuList} ${scrollFade.fade} ${styles.list}`;

/** 담을 수 있는 내 플레이리스트들. 받는 동안과 받지 못했을 때는 그 자리에 한 줄로 알린다. */
function Choices({ track, exceptId, onDone }: Pick<Props, "track" | "exceptId" | "onDone">) {
  const loaded = useLoaded(loadPlaylists, track.videoId, useLibraryRevision());
  return (
    <div className={LIST} aria-busy={loaded.state === "loading"}>
      <ChoiceRows loaded={loaded} track={track} exceptId={exceptId} onDone={onDone} />
    </div>
  );
}

function ChoiceRows({
  loaded,
  track,
  exceptId,
  onDone,
}: Pick<Props, "track" | "exceptId" | "onDone"> & { loaded: Loaded<EditablePlaylist[]> }) {
  if (loaded.state === "loading") return <p className={styles.note}>불러오는 중…</p>;
  if (loaded.state === "failed") return <p className={styles.note}>플레이리스트를 불러올 수 없습니다. 계정 연결을 확인해 주세요.</p>;
  const playlists = loaded.value.filter((playlist) => playlist.id !== exceptId);
  if (playlists.length === 0) return <p className={styles.note}>담을 수 있는 플레이리스트가 없습니다.</p>;
  return playlists.map((playlist: EditablePlaylist) => (
    <button
      key={playlist.id}
      type="button"
      role="menuitem"
      tabIndex={-1}
      className={topbar.item}
      onClick={() => {
        onDone();
        void addToPlaylist(playlist, track);
      }}
    >
      <PlaylistIcon className={topbar.itemIcon} />
      <span className={`${topbar.itemLabel} ${styles.name}`}>{playlist.title}</span>
    </button>
  ));
}
