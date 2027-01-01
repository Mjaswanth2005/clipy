import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { useTranslations } from "use-intl";
import { hexToHsv, hsvToHex, parseHex, type Hsv } from "../lib/color";

const clamp = (value: number) => Math.max(0, Math.min(1, value));
/** How far one arrow key press moves, and with Shift held. */
const STEP = 0.02;
const BIG_STEP = 0.1;
/** How long a picked colour may take to be saved and come back as `value`. */
const ECHO_MS = 1500;

/**
 * Picks any colour, drawn by the page rather than by the system.
 *
 * `<input type="color">` opens the system's own window: over a live recording
 * it would be in the video, and the recording dock cannot take the focus it
 * needs. This one is the same on Mac, Windows and Linux.
 *
 * `onPick` runs when a drag ends, on each arrow key, and for a typed code:
 * once per choice, not per pixel.
 */
export function ColorPicker({ value, onPick, hexField = true }: { value: string; onPick: (hex: string) => void; hexField?: boolean }) {
  const t = useTranslations("desktop.effects.picker");
  const [hsv, setHsv] = useState<Hsv>(() => hexToHsv(value));
  const [typed, setTyped] = useState<string | null>(null);
  // The latest colour, for a release that comes before the next render.
  const latest = useRef(hsv);
  const dragging = useRef(false);
  const sent = useRef(new Map<string, number>());
  const hex = hsvToHex(hsv);

  // A colour set elsewhere. Our own come back too, and are skipped: grey has
  // no hue, so reading it back would send the hue slider to red, and with a
  // key held down each one arrives after the next has been picked.
  useEffect(() => {
    if (hsvToHex(latest.current) === value) return;
    if (performance.now() - (sent.current.get(value) ?? -ECHO_MS) < ECHO_MS) return;
    latest.current = hexToHsv(value);
    setHsv(latest.current);
  }, [value]);

  const show = (next: Partial<Hsv>) => {
    latest.current = { ...latest.current, ...next };
    setHsv(latest.current);
    setTyped(null);
  };
  const pick = () => {
    const now = performance.now();
    for (const [color, at] of sent.current) if (now - at >= ECHO_MS) sent.current.delete(color);
    const color = hsvToHex(latest.current);
    sent.current.set(color, now);
    onPick(color);
  };

  const drag = (move: (x: number, y: number) => void) => {
    const to = (event: PointerEvent<HTMLElement>) => {
      const box = event.currentTarget.getBoundingClientRect();
      if (!dragging.current) return;
      move(clamp((event.clientX - box.left) / (box.width || 1)), clamp((event.clientY - box.top) / (box.height || 1)));
    };
    return {
      onPointerDown: (event: PointerEvent<HTMLElement>) => {
        if (event.button !== 0) return;
        event.currentTarget.setPointerCapture?.(event.pointerId);
        dragging.current = true;
        to(event);
      },
      onPointerMove: to,
      // A press that began somewhere else, such as a selection dragged out of
      // the code field, ends here without having picked anything.
      onPointerUp: drop,
      onPointerCancel: drop,
    };
  };
  const drop = () => {
    if (!dragging.current) return;
    dragging.current = false;
    pick();
  };

  const arrows = (move: (x: number, y: number) => void) => (event: KeyboardEvent<HTMLElement>) => {
    const by = event.shiftKey ? BIG_STEP : STEP;
    const [x, y] =
      event.key === "ArrowLeft" ? [-by, 0]
      : event.key === "ArrowRight" ? [by, 0]
      : event.key === "ArrowUp" ? [0, by]
      : event.key === "ArrowDown" ? [0, -by]
      : [0, 0];
    if (x === 0 && y === 0) return;
    event.preventDefault();
    move(x, y);
    pick();
  };

  const pure = hsvToHex({ h: hsv.h, s: 1, v: 1 });
  const invalid = typed !== null && parseHex(typed) === null;

  return (
    <div className="flex w-full flex-col gap-2.5">
      <div
        role="slider"
        tabIndex={0}
        aria-label={t("shade")}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={Math.round(hsv.v * 100)}
        aria-valuetext={hex}
        className={`relative w-full cursor-crosshair touch-none select-none rounded-xl ${hexField ? "h-[132px]" : "h-[70px]"}`}
        style={{ background: `linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, ${pure})` }}
        {...drag((x, y) => show({ s: x, v: 1 - y }))}
        onKeyDown={arrows((x, y) => show({ s: clamp(latest.current.s + x), v: clamp(latest.current.v + y) }))}
      >
        <Knob x={hsv.s} y={1 - hsv.v} color={hex} />
      </div>
      <div
        role="slider"
        tabIndex={0}
        aria-label={t("hue")}
        aria-valuemin={0}
        aria-valuemax={360}
        aria-valuenow={Math.round(hsv.h)}
        className="relative h-3.5 w-full cursor-pointer touch-none select-none rounded-full"
        style={{ background: "linear-gradient(to right, #f00, #ff0, #0f0, #0ff, #00f, #f0f, #f00)" }}
        // Just short of 360, which is red again and would jump back to the start.
        {...drag((x) => show({ h: Math.min(359, x * 360) }))}
        onKeyDown={arrows((x, y) => show({ h: Math.max(0, Math.min(359, latest.current.h + (x + y) * 180)) }))}
      >
        <Knob x={hsv.h / 360} y={0.5} color={pure} />
      </div>
      {hexField && (
        <div className="flex items-center gap-2">
          <span aria-hidden className="h-8 w-8 shrink-0 rounded-full border border-strong" style={{ background: hex }} />
          <input
            type="text"
            value={typed ?? hex}
            aria-label={t("hex")}
            aria-invalid={invalid || undefined}
            maxLength={9}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => {
              const text = event.target.value;
              const next = parseHex(text);
              // `#abc` is a colour already, but may be on its way to `#abcdef`.
              if (next && text.replace(/^#/, "").trim().length === 6) {
                show(hexToHsv(next));
                pick();
              }
              setTyped(text);
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") event.currentTarget.blur();
            }}
            onBlur={() => {
              const next = typed === null ? null : parseHex(typed);
              if (next && next !== hex) {
                show(hexToHsv(next));
                pick();
              }
              setTyped(null);
            }}
            className={`h-8 w-[104px] select-text rounded-lg border bg-surface px-2.5 text-[13px] text-ink-text ${invalid ? "border-flash-500" : "border-strong"}`}
          />
        </div>
      )}
    </div>
  );
}

function Knob({ x, y, color }: { x: number; y: number; color: string }) {
  return (
    <span
      aria-hidden
      className="pointer-events-none absolute h-[18px] w-[18px] -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-white shadow-[0_0_0_1px_rgba(0,0,0,0.35),0_1px_3px_rgba(0,0,0,0.4)]"
      style={{ left: `${x * 100}%`, top: `${y * 100}%`, background: color }}
    />
  );
}
