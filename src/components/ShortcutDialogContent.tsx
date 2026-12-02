import { Dialog } from "@/components/Dialog";
import scrollFade from "@/components/ScrollFade.module.css";
import styles from "./ShortcutDialog.module.css";

type ShortcutRow = { keys: readonly string[]; label: string };
type ShortcutGroup = { title: string; items: readonly ShortcutRow[] };

const GROUPS: readonly ShortcutGroup[] = [
  {
    title: "재생",
    items: [
      { keys: ["Space", "K"], label: "재생 / 일시정지" },
      { keys: ["←", "→"], label: "10초 뒤로 / 앞으로" },
      { keys: ["Shift+P", "Shift+N"], label: "이전 곡 / 다음 곡" },
      { keys: ["↑", "↓"], label: "볼륨 ±5% (재생 화면)" },
      { keys: ["M"], label: "음소거 전환" },
      { keys: ["L"], label: "좋아요 전환" },
      { keys: ["R"], label: "반복 모드 전환" },
      { keys: ["T"], label: "가사 번역 표시 전환" },
    ],
  },
  {
    title: "탐색",
    items: [
      { keys: ["/", "Ctrl+K"], label: "검색창 포커스" },
      { keys: ["Q"], label: "현재 재생목록 열기 / 닫기" },
      { keys: ["Alt+M"], label: "미니 플레이어 전환" },
      { keys: ["Alt+←", "Alt+→"], label: "이전 / 다음 페이지" },
      { keys: ["F5", "Ctrl+R"], label: "현재 페이지 새로고침" },
      { keys: ["?"], label: "단축키 안내 열기" },
    ],
  },
];

export function ShortcutDialogContent({ open, onClose }: { open: boolean; onClose: () => void }) {
  return (
    <Dialog open={open} onClose={onClose} title="키보드 단축키">
      <div className={`${styles.groups} ${scrollFade.fade}`}>
        {GROUPS.map((group) => (
          <section key={group.title} className={styles.group}>
            <h3 className={styles.groupTitle}>{group.title}</h3>
            <ul className={styles.list}>
              {group.items.map((item) => (
                <li key={item.label} className={styles.row}>
                  <span className={styles.label}>{item.label}</span>
                  <span className={styles.keys}>
                    {item.keys.map((key) => (
                      <kbd key={key} className={styles.key}>
                        {key}
                      </kbd>
                    ))}
                  </span>
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>
    </Dialog>
  );
}
