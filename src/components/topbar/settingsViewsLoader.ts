import { useCallback, useState, type ComponentType } from "react";
import { loadAppInfo } from "@/lib/updater";
import type { SettingsDrilldownViewsProps, SettingsMenuViewsProps } from "./SettingsMenuViews";

export type SettingsViewsModule = {
  Menu: ComponentType<SettingsMenuViewsProps>;
  Drilldown: ComponentType<SettingsDrilldownViewsProps>;
};

let cachedViews: SettingsViewsModule | null = null;
let loadingViews: Promise<SettingsViewsModule> | null = null;

export function getCachedSettingsViews(): SettingsViewsModule | null {
  return cachedViews;
}

export function loadSettingsViews(): Promise<SettingsViewsModule> {
  if (cachedViews) return Promise.resolve(cachedViews);
  if (!loadingViews) {
    loadingViews = import("./SettingsMenuViews")
      .then((mod) => {
        cachedViews = {
          Menu: mod.SettingsMenuViews,
          Drilldown: mod.SettingsDrilldownViews,
        };
        return cachedViews;
      })
      .catch((error: unknown) => {
        loadingViews = null;
        throw error;
      });
  }
  return loadingViews;
}

/** 설정 하위 뷰 청크를 호버/포커스 시 미리 불러오고 열 때 준비된 모듈을 상태에 반영한다. */
export function useLazySettingsViews(enabled = true) {
  const [views, setViews] = useState<SettingsViewsModule | null>(() => getCachedSettingsViews());

  const prefetch = useCallback(() => {
    if (!enabled) return;
    void loadSettingsViews().catch(() => {});
    void loadAppInfo();
  }, [enabled]);

  const ensureLoaded = useCallback((onReady: () => void, openOnError = false) => {
    void loadAppInfo();
    const loaded = getCachedSettingsViews();
    if (loaded) {
      setViews((current) => current ?? loaded);
      onReady();
      return;
    }
    void loadSettingsViews()
      .then((mod) => {
        setViews(mod);
        onReady();
      })
      .catch(() => {
        if (openOnError) onReady();
      });
  }, []);

  return { views, prefetch, ensureLoaded };
}
