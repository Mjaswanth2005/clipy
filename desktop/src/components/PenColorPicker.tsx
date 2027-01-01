import { useEffect, useRef } from "react";
import { useTranslations } from "use-intl";
import { ANNOTATION_COLORS } from "../lib/annotation";
import { offeredColors, rememberCustomColor, useCustomColors } from "../lib/customColors";
import { ColorPicker } from "./ColorPicker";

export const READY_PEN_COLORS: readonly string[] = ANNOTATION_COLORS.map(({ value }) => value);

/**
 * The pen palette's own-colour picker, narrow enough to open inside it. No
 * code field: the recording dock never takes the keyboard from the app that
 * is being recorded.
 */
export function PenColorPicker({ value, onChoose }: { value: string; onChoose: (hex: string) => void }) {
  const t = useTranslations("desktop.effects");
  const saved = useCustomColors();
  const picked = useRef<string | null>(null);
  // The colour the drag stopped at is the one to keep, so it is saved when
  // the picker goes away: closed, the pen put down, or the recording over.
  useEffect(() => () => {
    if (picked.current) void rememberCustomColor(picked.current).catch(() => {});
  }, []);
  const own = offeredColors(saved, null, READY_PEN_COLORS);
  return (
    <div role="group" aria-label={t("pickColor")} className="flex w-full flex-col items-center gap-2">
      <ColorPicker
        value={value}
        hexField={false}
        onPick={(hex) => {
          picked.current = READY_PEN_COLORS.includes(hex) ? null : hex;
          onChoose(hex);
        }}
      />
      {own.length > 0 && (
        <div className="grid grid-cols-3 gap-2" role="radiogroup" aria-label={t("pickColor")}>
          {own.map((hex) => (
            <button
              key={hex}
              type="button"
              role="radio"
              aria-checked={value === hex}
              aria-label={t("ownColor", { color: hex })}
              onClick={() => onChoose(hex)}
              className={`hud-swatch h-5 w-5 rounded-full ${value === hex ? "hud-swatch-active" : ""}`}
              style={{ backgroundColor: hex }}
            />
          ))}
        </div>
      )}
    </div>
  );
}
