import { Backdrop } from "@/components/player/Backdrop";
import { api } from "@/lib/api";
import { useLoaded } from "@/lib/useLoaded";
import { NotFoundPage } from "../NotFoundPage";

/**
 * 재생 화면 주소(/play/영상ID)에서 화면을 다시 불러왔을 때 재생 패널 아래에 깔리는 페이지.
 * 앱 안에서는 패널이 지금 페이지 위에 펼쳐지므로 이 페이지로 옮겨 오지 않는다.
 * 곡은 재생 패널이 주소를 읽어 스스로 받아 띄운다(NowPlaying). 이 페이지는 그런 영상이 없을 때 안내만 보인다.
 */
export function PlayPage({ videoId }: { videoId: string }) {
  const song = useLoaded(api.song, videoId);
  const missing = song.state === "failed" || (song.state === "ready" && song.value === null);
  return missing ? <NotFoundPage message="곡을 찾을 수 없습니다." /> : <Backdrop />;
}
