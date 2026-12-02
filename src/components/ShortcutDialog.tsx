import { lazy, memo, Suspense, useCallback, useEffect, useState } from "react";
import { useDialogMounted } from "@/components/player/useSongWhileOpen";

const ShortcutDialogContent = lazy(() =>
  import("./ShortcutDialogContent").then((mod) => ({ default: mod.ShortcutDialogContent })),
);

const listeners = new Set<() => void>();

/** 설정 메뉴나 전역 '?' 키에서 단축키 안내 대화상자를 연다. */
export function openShortcutsDialog(): void {
  for (const listener of listeners) listener();
}

export const ShortcutDialog = memo(function ShortcutDialog() {
  const [open, setOpen] = useState(false);
  const mounted = useDialogMounted(open);
  const close = useCallback(() => setOpen(false), []);

  useEffect(() => {
    const show = () => setOpen(true);
    listeners.add(show);
    return () => {
      listeners.delete(show);
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey || event.isComposing) return;
      if (event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable]")) return;
      if (document.querySelector("dialog[open]")) return;
      const isQuestion = event.key === "?" || (event.code === "Slash" && event.shiftKey);
      if (!isQuestion) return;
      event.preventDefault();
      setOpen(true);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  if (!mounted) return null;
  return (
    <Suspense fallback={null}>
      <ShortcutDialogContent open={open} onClose={close} />
    </Suspense>
  );
});
