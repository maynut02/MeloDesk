/**
 * Navigation API 중 이 앱이 쓰는 부분(TypeScript 기본 DOM 타입에 아직 없다).
 * Chrome·Edge·Safari 등에서 지원하고, 없는 브라우저도 있어 선택 속성으로 둔다.
 * https://developer.mozilla.org/docs/Web/API/Navigation_API
 */
interface NavigationHistoryEntryKey {
  /** 기록 항목마다 고유하고, 뒤로·앞으로 가기로 돌아와도 같다. */
  readonly key: string;
  readonly url: string | null;
  readonly index: number;
}

interface Window {
  readonly navigation?: {
    readonly currentEntry: NavigationHistoryEntryKey | null;
    entries(): NavigationHistoryEntryKey[];
    traverseTo(key: string): { finished: Promise<NavigationHistoryEntryKey> };
  };
}
