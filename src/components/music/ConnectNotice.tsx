import button from "@/components/Button.module.css";
import { api, apiErrorMessage } from "@/lib/api";
import { showToast } from "@/lib/toast";
import page from "@/pages/page.module.css";
import styles from "./ConnectNotice.module.css";

/**
 * 계정을 연결하지 않았을 때 계정의 것(홈 추천, 보관함, 재생 기록)을 그리는 자리에 보이는 안내와 연결 버튼.
 * 버튼은 설정의 "YouTube Music 계정"과 같은 Google 로그인 창을 연다. 로그인하면 화면이 연결 상태를 받아 스스로 바뀐다.
 */
export function ConnectNotice({ children }: { children: string }) {
  return (
    <div className={styles.notice}>
      <p className={page.message}>{children}</p>
      <button
        type="button"
        className={`${button.pill} ${button.primary}`}
        onClick={() => {
          api.openLogin().catch((error: unknown) => showToast(apiErrorMessage(error, "로그인 창을 열 수 없습니다.")));
        }}
      >
        계정 연결
      </button>
    </div>
  );
}
