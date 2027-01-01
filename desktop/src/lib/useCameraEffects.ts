import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslations } from "use-intl";
import { hexToRgb, rgbToHex } from "./color";
import {
  DEFAULT_CAMERA_EFFECTS,
  MAX_BACKGROUND_MB,
  READY_BACKGROUND_COLORS,
  READY_FRAME_COLORS,
  getCameraEffects,
  importCameraBackground,
  onCameraEffectsChanged,
  onCameraEffectsError,
  setCameraEffects,
  type CameraEffects,
} from "./cameraEffects";
import { rememberCustomColor } from "./customColors";

/** The colour behind the person when it is a flat one, ready-made or their own. */
export const backgroundColorOf = (effects: CameraEffects) =>
  effects.background === "remove" && effects.canvas === "solid" ? rgbToHex(effects.canvasRgb ?? [0, 0, 0]) : null;
/** The frame's colour when the person picked it themselves. */
export const frameColorOf = (effects: CameraEffects) =>
  effects.frame === "solid" ? rgbToHex(effects.frameRgb ?? [0, 0, 0]) : null;

/** `picking`: the picker is open. `unlessPicked`: only if no colour is in use by then. */
export type PickOptions = { picking?: boolean; unlessPicked?: boolean };

/** The colours in `effects` that no ready-made swatch would bring back. */
function ownColors(effects: CameraEffects): string[] {
  const background = backgroundColorOf(effects);
  const frame = frameColorOf(effects);
  return [
    ...(background && !READY_BACKGROUND_COLORS.includes(background) ? [background] : []),
    ...(frame && !READY_FRAME_COLORS.includes(frame) ? [frame] : []),
  ];
}

/**
 * The camera background and frame, read from and saved to Rust. The recorder's
 * Effects and Settings, Enhance both use it, so a change in either shows in
 * both, on the bubble and in the recording.
 */
export function useCameraEffects() {
  const t = useTranslations("desktop.effects");
  const [effects, setEffects] = useState<CameraEffects>(DEFAULT_CAMERA_EFFECTS);
  const [importing, setImporting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Changes are saved one after the other. Dropping one while another is
  // being saved would lose the last colour of a quick drag.
  const queue = useRef<Promise<void>>(Promise.resolve());

  useEffect(() => {
    let disposed = false;
    const offs: Array<() => void> = [];
    const keep = (off: () => void) => (disposed ? off() : offs.push(off));
    getCameraEffects()
      .then((value) => {
        if (!disposed) setEffects(value);
      })
      .catch((err) => {
        if (!disposed) setError(String(err));
      });
    onCameraEffectsChanged(setEffects).then(keep);
    onCameraEffectsError(setError).then(keep);
    return () => {
      disposed = true;
      offs.forEach((off) => off());
    };
  }, []);

  /**
   * Saves a change. A colour of the person's own that it replaces joins their
   * saved colours, unless they are still `picking`: then the one they stop at
   * is the one to keep.
   *
   * With `unlessPicked` it does nothing when a colour is in use by then. The
   * colours picked just before are saved first, so this sees the last one.
   */
  const apply = useCallback((patch: Partial<CameraEffects>, { picking = false, unlessPicked }: { picking?: boolean; unlessPicked?: (effects: CameraEffects) => string | null } = {}) => {
    const run = async () => {
      setError(null);
      try {
        const current = await getCameraEffects().catch(() => DEFAULT_CAMERA_EFFECTS);
        if (unlessPicked?.(current)) return;
        const next = { ...current, ...patch };
        // No background means no frame either.
        if (next.background === "original") next.frame = "none";
        await setCameraEffects(next);
        setEffects(next);
        if (picking) return;
        const kept = ownColors(next);
        for (const color of ownColors(current)) {
          if (!kept.includes(color)) await rememberCustomColor(color);
        }
      } catch (err) {
        setError(String(err));
      }
    };
    queue.current = queue.current.then(run);
    return queue.current;
  }, []);

  /** Keeps the colours in use now: the picker closed on them. */
  const rememberColors = useCallback(() => {
    queue.current = queue.current.then(async () => {
      try {
        for (const color of ownColors(await getCameraEffects())) await rememberCustomColor(color);
      } catch {
        // The colour itself is saved with the effects; only the list misses it.
      }
    });
  }, []);

  const importImage = useCallback(
    async (file: File) => {
      setImporting(true);
      setError(null);
      try {
        if (file.size > MAX_BACKGROUND_MB * 1024 * 1024 || !["image/png", "image/jpeg"].includes(file.type)) {
          throw new Error(t("imageTooLarge", { mb: MAX_BACKGROUND_MB }));
        }
        await importCameraBackground(Array.from(new Uint8Array(await file.arrayBuffer())));
        await apply({ background: "remove", canvas: "custom" });
      } catch (err) {
        setError(String(err));
      } finally {
        setImporting(false);
      }
    },
    [apply, t],
  );

  const pickBackgroundColor = useCallback(
    (hex: string, { picking, unlessPicked }: PickOptions = {}) =>
      apply({ background: "remove", canvas: "solid", canvasRgb: hexToRgb(hex) }, { picking, unlessPicked: unlessPicked ? backgroundColorOf : undefined }),
    [apply],
  );
  const pickFrameColor = useCallback(
    (hex: string, { picking, unlessPicked }: PickOptions = {}) =>
      apply({ frame: "solid", frameRgb: hexToRgb(hex) }, { picking, unlessPicked: unlessPicked ? frameColorOf : undefined }),
    [apply],
  );

  return { effects, importing, error, apply, importImage, pickBackgroundColor, pickFrameColor, rememberColors };
}

export type CameraEffectsControl = ReturnType<typeof useCameraEffects>;
