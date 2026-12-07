import { lazy, memo, Suspense, useCallback, useEffect, useState } from "react";
import { useDialogMounted } from "@/components/player/useSongWhileOpen";

const AiSettingsDialogContent = lazy(() =>
  import("./AiSettingsDialogContent").then((mod) => ({ default: mod.AiSettingsDialogContent })),
);

const listeners = new Set<() => void>();

/** 설정 메뉴나 가사 번역 창에서 AI 번역 설정 대화상자를 연다. */
export function openAiSettingsDialog(): void {
  for (const listener of listeners) listener();
}

export const AiSettingsDialog = memo(function AiSettingsDialog() {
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

  if (!mounted) return null;
  return (
    <Suspense fallback={null}>
      <AiSettingsDialogContent open={open} onClose={close} />
    </Suspense>
  );
});
