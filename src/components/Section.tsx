import { memo, type ReactNode } from "react";
import pillLink from "@/components/PillLink.module.css";
import { Link } from "@/router";
import styles from "./Section.module.css";

/** 묶음이 앞부분만 보일 때의 줄 수. 나머지는 "모두 보기"로 간다. */
export const SECTION_ROWS = 5;

type Props = {
  /** 묶음의 이름. 이름 없는 묶음(둘러보기 맨 위의 버튼들)은 빈 글자이고, 버튼도 없으면 윗줄을 그리지 않는다. */
  title: string;
  /** 윗줄 오른쪽에 놓는 것("모두 보기" 링크, 카드를 넘기는 버튼) */
  action?: ReactNode;
  children: ReactNode;
};

/** 화면 안의 묶음 하나: 이름과 그 옆의 버튼, 그 아래 내용. */
export function Section({ title, action, children }: Props) {
  return (
    <section className={styles.section} aria-label={title || undefined}>
      {title || action ? (
        <div className={styles.top}>
          <h2 className={styles.title}>{title}</h2>
          {action}
        </div>
      ) : null}
      {children}
    </section>
  );
}

/** 묶음의 목록 전체를 보는 화면으로 가는 "모두 보기" 링크. `title`은 묶음의 이름이다. */
export const SectionMore = memo(function SectionMore({ title, href }: { title: string; href: string }) {
  return (
    <Link href={href} className={`${pillLink.link} ${styles.more}`} aria-label={`${title} 모두 보기`}>
      모두 보기
    </Link>
  );
});
