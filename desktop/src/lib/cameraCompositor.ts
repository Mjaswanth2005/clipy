import { ImageSegmenter } from "@mediapipe/tasks-vision";
import { convertFileSrc } from "@tauri-apps/api/core";
import { resolveResource } from "@tauri-apps/api/path";
import { auroraBackground, dunesBackground, studioBackground } from "../assets/backgrounds";
import { readCameraBackground, type CameraEffects } from "./cameraEffects";
import { CameraMatte, MASK_SIZE } from "./cameraMatte";

/**
 * Windows counterpart of camera_effects.m. The camera bubble has no native
 * pipeline there, so MediaPipe finds the person in the webview and the camera
 * matte cuts them out, with the same geometry and colours as on macOS.
 */

// The macOS preview's limit too: more pixels than the bubble ever shows.
const COMPOSITE_MAX = 960;
// The model looks at a copy at least this large, however small the bubble is.
const CAPTURE_MIN = 640;
const BLUR_SHARE = 0.035;
const INK = "rgb(10, 13, 22)";
const CREAM = "rgb(250, 246, 240)";
const IMAGES: Partial<Record<CameraEffects["canvas"], string>> = {
  aurora: auroraBackground,
  dunes: dunesBackground,
  studio: studioBackground,
};

export class CameraCompositor {
  readonly #capture = canvas();
  readonly #model = canvas();
  readonly #frame = canvas();
  readonly #output = document.createElement("canvas");
  #lastTimestamp = 0;
  #effects: CameraEffects | null = null;
  #image: CanvasImageSource | null = null;
  #prepareToken = 0;

  private constructor(
    private readonly segmenter: ImageSegmenter,
    private readonly matte: CameraMatte,
  ) {}

  static async create(): Promise<CameraCompositor> {
    const [wasmLoaderPath, wasmBinaryPath, modelAssetPath] = await Promise.all(
      ["vision_wasm_internal.js", "vision_wasm_internal.wasm", "selfie_segmenter.tflite"].map((file) =>
        resolveResource(`segmentation/${file}`).then((path) => convertFileSrc(path)),
      ),
    );
    const matte = await CameraMatte.load();
    const segmenter = await ImageSegmenter.createFromOptions(
      { wasmLoaderPath, wasmBinaryPath },
      {
        baseOptions: { modelAssetPath, delegate: "CPU" },
        runningMode: "VIDEO",
        outputConfidenceMasks: true,
        outputCategoryMask: false,
      },
    );
    return new CameraCompositor(segmenter, matte);
  }

  /** Loads the canvas image for `effects`; the latest call wins. */
  async prepare(effects: CameraEffects): Promise<void> {
    const token = ++this.#prepareToken;
    const image = effects.background === "remove" ? await loadCanvasImage(effects.canvas) : null;
    if (token !== this.#prepareToken) return;
    this.#effects = effects;
    this.#image = image;
  }

  /**
   * Composites the current camera frame for a `width` × `height` view, the
   * video scaled uniformly. The result may be smaller, so use its own size.
   */
  render(video: HTMLVideoElement, width: number, height: number): HTMLCanvasElement {
    const effects = this.#effects;
    if (!effects) throw new Error("Camera compositor is not ready");

    // The video is read once. Read again, it may already show a later frame,
    // and the mask would be that much out of step with the picture.
    const longest = Math.max(video.videoWidth, video.videoHeight);
    const wanted = Math.min(COMPOSITE_MAX, Math.max(width, height));
    const captured = Math.min(1, Math.max(CAPTURE_MIN, wanted) / longest);
    const capture = sized(this.#capture, Math.round(video.videoWidth * captured), Math.round(video.videoHeight * captured));
    context2d(capture).drawImage(video, 0, 0, capture.width, capture.height);

    const scale = Math.min(1, wanted / Math.max(width, height));
    const frame = sized(this.#frame, Math.max(16, Math.round(width * scale)), Math.max(16, Math.round(height * scale)));
    const frameContext = context2d(frame);
    frameContext.drawImage(capture, 0, 0, frame.width, frame.height);

    // VIDEO mode requires strictly increasing timestamps.
    const now = Math.max(performance.now(), this.#lastTimestamp + 1);
    this.#lastTimestamp = now;
    const pixels = this.matte.composite(
      frameContext.getImageData(0, 0, frame.width, frame.height).data,
      frame.width,
      frame.height,
      now,
      effects.background === "blur" ? BLUR_SHARE : 0,
      (region, mask) => {
        const [across, down] = [capture.width / frame.width, capture.height / frame.height];
        this.#segment(capture, region.x * across, region.y * down, region.width * across, region.height * down, mask);
      },
    );
    frameContext.putImageData(new ImageData(pixels, frame.width, frame.height), 0, 0);
    if (effects.background === "blur") return frame;

    const output = sized(this.#output, frame.width, frame.height);
    const context = output.getContext("2d")!;
    context.clearRect(0, 0, output.width, output.height);
    this.#drawCanvas(context, output.width, output.height, effects);
    context.drawImage(frame, 0, 0);
    return output;
  }

  close() {
    this.segmenter.close();
    this.matte.close();
  }

  /** Fills `out` with the person mask of a part of `source`. */
  #segment(source: HTMLCanvasElement, x: number, y: number, width: number, height: number, out: Uint8Array) {
    const model = sized(this.#model, MASK_SIZE, MASK_SIZE);
    context2d(model).drawImage(source, x, y, width, height, 0, 0, MASK_SIZE, MASK_SIZE);
    this.#lastTimestamp += 1;
    const result = this.segmenter.segmentForVideo(model, this.#lastTimestamp);
    try {
      const confidence = result.confidenceMasks?.[0];
      if (!confidence || confidence.width !== MASK_SIZE || confidence.height !== MASK_SIZE) {
        throw new Error("Segmentation returned no mask");
      }
      const values = confidence.getAsFloat32Array();
      for (let i = 0; i < values.length; i++) out[i] = values[i] * 255 + 0.5;
    } finally {
      result.close();
    }
  }

  #drawCanvas(context: CanvasRenderingContext2D, width: number, height: number, effects: CameraEffects) {
    switch (effects.canvas) {
      case "transparent":
        return;
      case "cream":
        context.fillStyle = CREAM;
        break;
      case "solid": {
        const [r, g, b] = effects.canvasRgb ?? [0, 0, 0];
        context.fillStyle = `rgb(${r}, ${g}, ${b})`;
        break;
      }
      case "sunset": {
        // Core Image's origin is bottom-left, so (0,0)→(w,h) runs bottom-left to top-right.
        const gradient = context.createLinearGradient(0, height, width, 0);
        gradient.addColorStop(0, "rgb(255, 77, 41)");
        gradient.addColorStop(1, "rgb(255, 176, 33)");
        context.fillStyle = gradient;
        break;
      }
      default:
        context.fillStyle = INK;
    }
    context.fillRect(0, 0, width, height);
    const image = this.#image;
    if (!image || effects.canvas === "ink" || effects.canvas === "cream" || effects.canvas === "solid" || effects.canvas === "sunset") return;
    const [imageWidth, imageHeight] = image instanceof HTMLImageElement
      ? [image.naturalWidth, image.naturalHeight]
      : [(image as ImageBitmap).width, (image as ImageBitmap).height];
    const factor = Math.max(width / imageWidth, height / imageHeight);
    const drawWidth = imageWidth * factor;
    const drawHeight = imageHeight * factor;
    context.drawImage(image, (width - drawWidth) / 2, (height - drawHeight) / 2, drawWidth, drawHeight);
  }
}

async function loadCanvasImage(canvas: CameraEffects["canvas"]): Promise<CanvasImageSource | null> {
  if (canvas === "custom") {
    return createImageBitmap(new Blob([await readCameraBackground()], { type: "image/png" }));
  }
  const url = IMAGES[canvas];
  if (!url) return null;
  const image = new Image();
  image.src = url;
  await image.decode();
  return image;
}

/** A canvas whose pixels are read back every frame. */
function canvas(): HTMLCanvasElement {
  const element = document.createElement("canvas");
  element.getContext("2d", { willReadFrequently: true });
  return element;
}

function context2d(element: HTMLCanvasElement): CanvasRenderingContext2D {
  const context = element.getContext("2d");
  if (!context) throw new Error("Camera compositor has no canvas");
  return context;
}

function sized(canvas: HTMLCanvasElement, width: number, height: number): HTMLCanvasElement {
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  return canvas;
}
