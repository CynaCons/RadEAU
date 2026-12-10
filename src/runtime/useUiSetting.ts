/** A saved setting as component state (VU-039): `[value, set]`, like useState. */

import { useCallback, useSyncExternalStore } from "react";

import type { UiSetting } from "./uiSettings";

export type UiSettingUpdate<T> = T | ((prev: T) => T);

export function useUiSetting<T>(setting: UiSetting<T>): [T, (value: UiSettingUpdate<T>) => void] {
  const value = useSyncExternalStore(setting.subscribe, setting.getSnapshot, setting.getSnapshot);
  const set = useCallback(
    (v: UiSettingUpdate<T>) =>
      setting.set(typeof v === "function" ? (v as (prev: T) => T)(setting.getSnapshot()) : v),
    [setting],
  );
  return [value, set];
}
