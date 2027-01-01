import { useId, useState } from "react";
import { useTranslations } from "use-intl";
import { cameraBackgroundsSupported } from "../../lib/cameraEffects";
import { deviceName } from "../../lib/platform";
import { useCameraEffects } from "../../lib/useCameraEffects";
import type { CameraLookDto, WebcamLayoutDto, WebcamShapeDto, WebcamSizeDto } from "../../lib/bridge";
import { CameraBackgrounds, CameraFrames } from "./CameraEffectsControls";
import { CameraLookRows } from "./CameraLookRows";
import { CameraViewRows } from "./CameraViewRows";
import { Notice, ScreenHeader, SettingRow, Switch, Tabs } from "./ui";

type EffectsTab = "backgrounds" | "frames" | "camera";

/** The recorder's Effects sheet: the camera's background, frame and view. */
export function EffectsSheet({
  onBack,
  cameraOn,
  layout,
  shape,
  size,
  mirrored,
  look,
  onLayout,
  onShape,
  onSize,
  onMirror,
  onLook,
}: {
  onBack: () => void;
  cameraOn: boolean;
  layout: WebcamLayoutDto;
  shape: WebcamShapeDto;
  size: WebcamSizeDto;
  mirrored: boolean;
  look: CameraLookDto;
  onLayout: (layout: WebcamLayoutDto) => void;
  onShape: (shape: WebcamShapeDto) => void;
  onSize: (size: WebcamSizeDto) => void;
  onMirror: (mirrored: boolean) => void;
  onLook: (look: CameraLookDto) => void;
}) {
  const t = useTranslations("desktop.effects");
  const tSettings = useTranslations("desktop.settings");
  const panelId = useId();
  // Without backgrounds there are no frames either, so only the view is left.
  const [tab, setTab] = useState<EffectsTab>(cameraBackgroundsSupported ? "backgrounds" : "camera");
  const control = useCameraEffects();
  const { effects, error } = control;

  return (
    <div className="clipy-sheet">
      <ScreenHeader title={t("title")} onBack={onBack} />
      {cameraBackgroundsSupported && (
        <Tabs
          panelId={panelId}
          label={t("title")}
          tabs={[
            { value: "backgrounds", label: t("tabs.backgrounds") },
            { value: "frames", label: t("tabs.frames") },
            { value: "camera", label: t("tabs.camera") },
          ]}
          value={tab}
          onChange={setTab}
        />
      )}
      <div
        id={panelId}
        {...(cameraBackgroundsSupported ? { role: "tabpanel", "aria-labelledby": `${panelId}-${tab}` } : {})}
        className="clipy-scroll"
      >
        {!cameraOn && tab !== "camera" && (
          <p className="px-5 pt-3 text-[12px] leading-snug text-ink-secondary">
            {t("cameraOff")}
          </p>
        )}
        {error && (
          <div className="px-5 pt-3">
            <Notice tone="error">{error}</Notice>
          </div>
        )}

        {tab === "backgrounds" && (
          <div key="backgrounds" className="clipy-fade-in px-5 pb-5">
            <CameraBackgrounds control={control} />
            <p className="mt-3 text-[11px] leading-snug text-ink-secondary">
              {t("cutOutNote", { device: deviceName })}
            </p>
          </div>
        )}

        {tab === "frames" && (
          <div key="frames" className="clipy-fade-in px-5 pb-5">
            {effects.background === "original" && (
              <p className="mb-2 mt-3 rounded-xl bg-row px-3 py-2 text-[12px] text-ink-secondary">
                {t("pickBackgroundFirst")}
              </p>
            )}
            <CameraFrames control={control} />
          </div>
        )}

        {tab === "camera" && (
          <div key="camera" className="clipy-fade-in pb-4">
            <CameraViewRows layout={layout} shape={shape} size={size} onLayout={onLayout} onShape={onShape} onSize={onSize} />
            <CameraLookRows look={look} onChange={onLook} />
            <SettingRow
              title={tSettings("flip.title")}
              subtitle={tSettings("flip.subtitle")}
              trailing={<Switch checked={mirrored} onChange={onMirror} label={tSettings("flip.title")} />}
            />
          </div>
        )}
      </div>
    </div>
  );
}
