import { PageScroll } from "@/components/PageScroll";
import pillLink from "@/components/PillLink.module.css";
import { Backdrop } from "@/components/player/Backdrop";
import { usePageTitle } from "@/lib/title";
import { Link } from "@/router";
import styles from "./search/search.module.css";

/** 없는 화면 주소, 없는 영상의 재생 화면에 보이는 안내 */
export function NotFoundPage({ message = "페이지를 찾을 수 없습니다." }: { message?: string }) {
  usePageTitle(message.replace(/\.$/, ""));
  return (
    <>
      <Backdrop />
      <PageScroll>
        <main className={styles.main}>
          <p className={styles.message}>
            {message}{" "}
            <Link href="/" className={pillLink.link}>
              홈으로
            </Link>
          </p>
        </main>
      </PageScroll>
    </>
  );
}
