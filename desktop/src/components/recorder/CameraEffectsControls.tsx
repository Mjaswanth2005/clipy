import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { useTranslations } from "use-intl";
import { auroraBackground, dunesBackground, studioBackground } from "../../assets/backgrounds";
import { MAX_BACKGROUND_MB, READY_BACKGROUND_COLORS, READY_FRAME_COLORS, SOLID_COLORS, cameraFrameColor, type CameraEffects } from "../../lib/cameraEffects";
import { hexToRgb } from "../../lib/color";
import { offeredColors, useCustomColors } from "../../lib/customColors";
import { backgroundColorOf, frameColorOf, type CameraEffectsControl, type PickOptions } from "../../lib/useCameraEffects";
import { ColorPicker } from "../ColorPicker";
import { Icon } from "./ui";

/**
 * The camera background and frame choices. One set of controls in two places:
 * the recorder's Effects sheet and Settings, Enhance. They used to be in
 * Effects alone, and Enhance only said so, which sent people back and forth.
 *
 * Backgrounds map onto the native camera pipeline: "None" is the original
 * feed, "Blur" blurs what is behind you, "Clear" cuts you out over the
 * screen, and every colour or picture is a cut-out over that canvas. Frames
 * decorate the bubble. Clearing the background clears the frame with it:
 * a frame sits on the cut-out, so it has nothing to sit on once that is gone.
 */

/** Where the picker starts for someone who has no colour of their own yet. */
const FIRST_COLOR = "#2f6bd0";
const SELECTED = "ring-[3px] ring-[#2f5fd0] ring-offset-2 ring-offset-surface";
const RAINBOW = "conic-gradient(#ff3b30, #ffcc00, #34c759, #0a84ff, #af52de, #ff3b30)";

export function CameraBackgrounds({ control, wide = false }: { control: CameraEffectsControl; wide?: boolean }) {
  const t = useTranslations("desktop.effects");
  const { effects, importing, apply } = control;
  const uploadRef = useRef<HTMLInputElement | null>(null);
  const color = backgroundColorOf(effects);
  const own = useOwnColors(control, color, READY_BACKGROUND_COLORS);

  const selected: string =
    effects.background === "original"
      ? "none"
      : effects.background === "blur"
        ? "blur"
        : effects.canvas === "transparent"
          ? "clear"
          : color ?? effects.canvas;

  const topPicks: Array<{ value: string; label: string; style?: CSSProperties; text?: string; patch: Partial<CameraEffects> }> = [
    { value: "none", label: t("backgrounds.none"), text: t("backgrounds.none"), patch: { background: "original", canvas: "transparent" } },
    { value: "blur", label: t("backgrounds.blur"), text: t("backgrounds.blur"), style: { background: "radial-gradient(circle at 35% 35%, #7b8192, #2b2f3a)" }, patch: { background: "blur" } },
    { value: "clear", label: t("backgrounds.clear"), text: t("backgrounds.clear"), style: { background: "repeating-conic-gradient(#e6e2da 0 25%, #ffffff 0 50%) 50% / 14px 14px" }, patch: { background: "remove", canvas: "transparent" } },
    { value: "sunset", label: t("backgrounds.sunset"), style: { background: "linear-gradient(135deg,#2e8bd6 0%,#f2a541 55%,#f25c54 100%)" }, patch: { background: "remove", canvas: "sunset" } },
    { value: "aurora", label: t("backgrounds.aurora"), style: { backgroundImage: `url(${auroraBackground})`, backgroundSize: "cover" }, patch: { background: "remove", canvas: "aurora" } },
    { value: "dunes", label: t("backgrounds.dunes"), style: { backgroundImage: `url(${dunesBackground})`, backgroundSize: "cover" }, patch: { background: "remove", canvas: "dunes" } },
    { value: "studio", label: t("backgrounds.studio"), style: { backgroundImage: `url(${studioBackground})`, backgroundSize: "cover" }, patch: { background: "remove", canvas: "studio" } },
  ];
  const colors: Array<{ value: string; label: string; style: CSSProperties; patch: Partial<CameraEffects> }> = [
    { value: "ink", label: t("backgrounds.ink"), style: { background: "#25262b" }, patch: { background: "remove", canvas: "ink" } },
    { value: "cream", label: t("backgrounds.cream"), style: { background: "#f3ede3" }, patch: { background: "remove", canvas: "cream" } },
    ...SOLID_COLORS.map((hex) => ({
      value: hex,
      label: hex,
      style: { background: hex },
      patch: { background: "remove" as const, canvas: "solid" as const, canvasRgb: hexToRgb(hex) },
    })),
  ];

  return (
    <>
      <GroupTitle wide={wide}>{t("topPicks")}</GroupTitle>
      <SwatchGrid wide={wide}>
        {topPicks.map((pick) => (
          <Swatch
            key={pick.value}
            label={pick.label}
            selected={selected === pick.value}
            disabled={importing}
            onClick={() => void apply(pick.patch)}
            style={pick.style}
            text={pick.text}
          />
        ))}
        <button
          type="button"
          disabled={importing}
          onClick={() => uploadRef.current?.click()}
          aria-label={t("addImage")}
          title={t("addImageHint", { mb: MAX_BACKGROUND_MB })}
          className={`mx-auto flex h-[58px] w-[58px] items-center justify-center rounded-full border-2 border-dashed border-strong text-ink-secondary transition hover:border-ink-secondary hover:text-ink-text disabled:opacity-40 ${
            effects.background === "remove" && effects.canvas === "custom" ? SELECTED : ""
          }`}
        >
          <Icon name="close" size={22} className="rotate-45" />
        </button>
        <input
          ref={uploadRef}
          type="file"
          accept="image/png,image/jpeg"
          className="hidden"
          aria-label={t("customImage")}
          onChange={(event) => {
            const file = event.target.files?.[0];
            // Cleared, so choosing the same file again counts as a change.
            event.target.value = "";
            if (file) void control.importImage(file);
          }}
        />
      </SwatchGrid>
      <GroupTitle wide={wide}>{t("colors")}</GroupTitle>
      <SwatchGrid wide={wide}>
        {colors.map((c) => (
          <Swatch key={c.value} label={c.label} selected={selected === c.value} disabled={importing} onClick={() => void apply(c.patch)} style={c.style} />
        ))}
        {own.colors.map((hex) => (
          <Swatch
            key={own.keyOf(hex)}
            label={t("ownColor", { color: hex })}
            selected={selected === hex}
            disabled={importing}
            onClick={() => void control.pickBackgroundColor(hex)}
            style={{ background: hex }}
          />
        ))}
        <PickColorSwatch own={own} disabled={importing} />
      </SwatchGrid>
      <OwnColorPicker own={own} current={color} onPick={(hex, options) => void control.pickBackgroundColor(hex, options)} />
    </>
  );
}

export function CameraFrames({ control, wide = false }: { control: CameraEffectsControl; wide?: boolean }) {
  const t = useTranslations("desktop.effects");
  const { effects, importing, apply } = control;
  const hasBackground = effects.background !== "original";
  const color = frameColorOf(effects);
  const own = useOwnColors(control, color, READY_FRAME_COLORS);
  const locked = importing || !hasBackground;
  const { leave } = own;
  useEffect(() => {
    if (!hasBackground) leave();
  }, [hasBackground, leave]);

  const ready = (frame: Exclude<CameraEffects["frame"], "solid">) => (
    <FrameSwatch
      key={frame}
      frame={frame}
      color={frame === "none" ? "#d0cabe" : cameraFrameColor({ frame })}
      label={t(`frames.${frame}`)}
      // Coral's own code, typed into the picker, is Coral.
      selected={effects.frame === frame || (color !== null && color === cameraFrameColor({ frame }).toLowerCase())}
      disabled={importing || (!hasBackground && frame !== "none")}
      onClick={() => void apply({ frame })}
    />
  );

  return (
    <>
      <GroupTitle wide={wide}>{t("topPicks")}</GroupTitle>
      <SwatchGrid wide={wide}>
        {(["none", "coral", "white", "amber"] as const).map(ready)}
        {own.colors.map((hex) => (
          <FrameSwatch
            key={own.keyOf(hex)}
            frame="solid"
            color={hex}
            label={t("ownColor", { color: hex })}
            caption={hex}
            selected={color === hex}
            disabled={locked}
            onClick={() => void control.pickFrameColor(hex)}
          />
        ))}
        <PickColorSwatch own={own} disabled={locked} caption />
      </SwatchGrid>
      <OwnColorPicker own={own} current={color} onPick={(hex, options) => void control.pickFrameColor(hex, options)} />
      <GroupTitle wide={wide}>{t("popularAtWork")}</GroupTitle>
      <SwatchGrid wide={wide}>{(["geometric", "confetti", "botanical"] as const).map(ready)}</SwatchGrid>
    </>
  );
}

/** The person's own colours and whether the picker is open, for one group of swatches. */
function useOwnColors(control: CameraEffectsControl, current: string | null, ready: readonly string[]) {
  const saved = useCustomColors();
  const colors = offeredColors(saved, current, ready);
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement | null>(null);
  const { rememberColors } = control;
  const close = () => {
    setOpen(false);
    rememberColors();
    // The picker held the focus and is about to go.
    button.current?.focus();
  };
  const leave = useCallback(() => setOpen(false), []);
  // Left with the picker open (another tab, the window closed): keep the colour.
  const openRef = useRef(open);
  openRef.current = open;
  useEffect(() => () => {
    if (openRef.current) rememberColors();
  }, [rememberColors]);
  return {
    colors,
    button,
    leave,
    open,
    value: current ?? colors[0] ?? FIRST_COLOR,
    toggle: () => (open ? close() : setOpen(true)),
    close,
    // One swatch follows the picker until its colour is saved, instead of a
    // new one for every colour on the way.
    keyOf: (hex: string) => (saved.includes(hex) ? hex : "picking"),
  };
}

type OwnColors = ReturnType<typeof useOwnColors>;

function PickColorSwatch({ own, disabled, caption = false }: { own: OwnColors; disabled: boolean; caption?: boolean }) {
  const t = useTranslations("desktop.effects");
  return (
    <div className="flex flex-col items-center gap-1">
      <button
        ref={own.button}
        type="button"
        aria-label={t("pickColor")}
        title={t("pickColor")}
        aria-expanded={own.open}
        disabled={disabled}
        onClick={own.toggle}
        className={`relative flex h-[58px] w-[58px] items-center justify-center rounded-full transition-all duration-150 disabled:opacity-40 ${own.open ? "scale-105" : disabled ? "" : "hover:scale-105"}`}
        style={{ background: RAINBOW }}
      >
        <span className="flex h-[42px] w-[42px] items-center justify-center rounded-full bg-surface text-ink-text">
          <Icon name="close" size={20} className={own.open ? "" : "rotate-45"} />
        </span>
      </button>
      {caption && <span className={`text-[12px] text-ink-text ${disabled ? "opacity-40" : ""}`}>{t("customColor")}</span>}
    </div>
  );
}

function OwnColorPicker({ own, current, onPick }: { own: OwnColors; current: string | null; onPick: (hex: string, options: PickOptions) => void }) {
  const t = useTranslations("desktop.effects");
  const box = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (own.open) box.current?.scrollIntoView?.({ block: "nearest", behavior: "smooth" });
    // The first colour picked adds a swatch, which can push the picker down a row.
  }, [own.open, own.colors.length]);
  if (!own.open) return null;
  return (
    <div ref={box} role="group" aria-label={t("pickColor")} className="clipy-fade-in relative mt-3 max-w-[340px] rounded-2xl border border-subtle bg-row p-3">
      <ColorPicker value={own.value} onPick={(hex) => onPick(hex, { picking: true })} />
      <button
        type="button"
        onClick={() => {
          // Opened and accepted as it stood: that is the colour they want. One
          // picked just before may still be on its way to `current`, and wins.
          if (current === null) onPick(own.value, { picking: true, unlessPicked: true });
          own.close();
        }}
        className="absolute bottom-3 right-3 h-8 rounded-full bg-flash-500 px-4 text-[13px] font-semibold text-white hover:bg-flash-600"
      >
        {t("picker.done")}
      </button>
    </div>
  );
}

/** In Settings the row above already has a title, so these are smaller. */
function GroupTitle({ wide, children }: { wide: boolean; children: ReactNode }) {
  return <div className={wide ? "pb-2.5 pt-3 text-[13px] font-semibold text-ink-secondary" : "pb-2 pt-3 text-[17px] font-bold text-ink-text"}>{children}</div>;
}

/** Four across in the recorder; as many as fit in the Settings window. */
function SwatchGrid({ wide, children }: { wide: boolean; children: ReactNode }) {
  return <div className={`grid gap-x-2 gap-y-3 ${wide ? "grid-cols-[repeat(auto-fill,minmax(64px,1fr))]" : "grid-cols-4"}`}>{children}</div>;
}

function Swatch({
  label,
  selected,
  disabled,
  onClick,
  style,
  text,
}: {
  label: string;
  selected: boolean;
  disabled?: boolean;
  onClick: () => void;
  style?: CSSProperties;
  text?: string;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      aria-pressed={selected}
      title={label}
      disabled={disabled}
      onClick={onClick}
      className={`mx-auto flex h-[58px] w-[58px] items-center justify-center rounded-full text-[13px] font-medium text-ink-text transition-all duration-150 disabled:opacity-40 ${
        selected ? `scale-105 ${SELECTED}` : "hover:scale-105"
      } ${text && !style ? "bg-row" : ""}`}
      style={style}
    >
      {text}
    </button>
  );
}

function FrameSwatch({
  frame,
  color,
  label,
  caption = label,
  selected,
  disabled,
  onClick,
}: {
  frame: CameraEffects["frame"];
  color: string;
  label: string;
  caption?: string;
  selected: boolean;
  disabled: boolean;
  onClick: () => void;
}) {
  const line = frame === "confetti" ? "dotted" : frame === "geometric" ? "dashed" : "solid";
  return (
    <button
      type="button"
      aria-label={label}
      aria-pressed={selected}
      disabled={disabled}
      onClick={onClick}
      className={`flex flex-col items-center gap-1 transition-all duration-150 disabled:opacity-40 ${disabled ? "" : "hover:scale-105"}`}
    >
      <span
        className={`flex h-[58px] w-[58px] items-center justify-center rounded-full bg-row text-ink-secondary ${selected ? SELECTED : ""}`}
        style={{ border: `3px ${line} ${color}` }}
      >
        {frame === "none" ? <span className="text-[13px] font-medium text-ink-text">{label}</span> : frame === "botanical" ? <span className="text-[20px]">❧</span> : <Icon name="smile" size={26} />}
      </span>
      {frame !== "none" && <span className="text-[12px] text-ink-text">{caption}</span>}
    </button>
  );
}
