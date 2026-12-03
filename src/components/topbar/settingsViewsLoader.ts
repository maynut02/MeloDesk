import type { ComponentType } from "react";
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
