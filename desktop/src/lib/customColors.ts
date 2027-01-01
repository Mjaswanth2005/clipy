import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { isHexColor } from "./color";

/**
 * The colours someone picked themselves, newest first. One list for the whole
 * app (`custom_colors.rs`): a brand colour picked for the camera background is
 * there for the camera frame and the pen too.
 */
export const getCustomColors = () => invoke<string[]>("get_custom_colors");
export const rememberCustomColor = (color: string) => invoke<void>("remember_custom_color", { color });

const known = (colors: unknown) => (Array.isArray(colors) ? colors.filter(isHexColor) : []);

export function useCustomColors(): string[] {
  const [colors, setColors] = useState<string[]>([]);
  useEffect(() => {
    let disposed = false;
    let changed = false;
    let off: (() => void) | undefined;
    void listen<string[]>("custom-colors", ({ payload }) => {
      changed = true;
      setColors(known(payload));
    }).then((stop) => {
      if (disposed) stop();
      else off = stop;
    }).catch(() => {});
    getCustomColors()
      .then((value) => {
        if (!disposed && !changed) setColors(known(value));
      })
      .catch(() => {});
    return () => {
      disposed = true;
      off?.();
    };
  }, []);
  return colors;
}

/** What to offer: the saved colours, led by the one in use when it is not saved yet. */
export function offeredColors(saved: string[], current: string | null, builtIn: readonly string[]): string[] {
  const own = saved.filter((color) => !builtIn.includes(color));
  if (!current || builtIn.includes(current) || own.includes(current)) return own;
  return [current, ...own];
}
