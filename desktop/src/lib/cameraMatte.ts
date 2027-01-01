import matteUrl from "../assets/camera-matte/matte.wasm?url";

/**
 * The camera matte (src-tauri/crates/clipy-camera-matte) in the web view: the
 * same cut-out clean-up the macOS app and Windows recordings use, built to
 * WebAssembly by scripts/build-camera-matte.mjs.
 */

/** Side of the mask, and of the picture the segmentation model sees. */
export const MASK_SIZE = 256;

type Exports = {
  memory: WebAssembly.Memory;
  stage_new(): number;
  stage_free(stage: number): void;
  stage_resize(stage: number, width: number, height: number, maskWidth: number, maskHeight: number): void;
  stage_frame(stage: number): number;
  stage_mask(stage: number): number;
  stage_wants_survey(stage: number): number;
  stage_survey(stage: number): void;
  stage_region(stage: number): number;
  stage_composite(stage: number, blur: number, atMs: number): number;
};

export type Region = { x: number; y: number; width: number; height: number };
/** Fills `mask` (MASK_SIZE × MASK_SIZE, 255 for person) from a part of the frame. */
export type Segment = (region: Region, mask: Uint8Array) => void;

export class CameraMatte {
  readonly #wasm: Exports;
  readonly #stage: number;
  #width = 0;
  #height = 0;

  private constructor(wasm: Exports) {
    this.#wasm = wasm;
    this.#stage = wasm.stage_new();
  }

  static async load(): Promise<CameraMatte> {
    const response = await fetch(matteUrl);
    if (!response.ok) throw new Error(`Camera matte failed to load (${response.status})`);
    return CameraMatte.fromBytes(await response.arrayBuffer());
  }

  static async fromBytes(bytes: BufferSource): Promise<CameraMatte> {
    const { instance } = await WebAssembly.instantiate(bytes);
    return new CameraMatte(instance.exports as Exports);
  }

  /**
   * Cuts the person out of `frame` (RGBA). `blur` above zero blurs the room by
   * that share of the frame's longest side; otherwise the room comes out
   * transparent. The result is only valid until the next call.
   */
  composite(
    frame: Uint8ClampedArray,
    width: number,
    height: number,
    atMs: number,
    blur: number,
    segment: Segment,
  ) {
    const wasm = this.#wasm;
    const stage = this.#stage;
    if (width !== this.#width || height !== this.#height) {
      wasm.stage_resize(stage, width, height, MASK_SIZE, MASK_SIZE);
      this.#width = width;
      this.#height = height;
    }
    // Views are made fresh each time: the module's memory moves when it grows.
    const view = <T>(make: (buffer: ArrayBuffer) => T) => make(wasm.memory.buffer as ArrayBuffer);
    const length = width * height * 4;
    const pixels = () => view((buffer) => new Uint8ClampedArray(buffer, wasm.stage_frame(stage), length));
    const mask = () => view((buffer) => new Uint8Array(buffer, wasm.stage_mask(stage), MASK_SIZE * MASK_SIZE));

    pixels().set(frame.length === length ? frame : frame.subarray(0, length));
    if (wasm.stage_wants_survey(stage)) {
      segment({ x: 0, y: 0, width, height }, mask());
      wasm.stage_survey(stage);
    }
    const at = wasm.stage_region(stage);
    const [x, y, regionWidth, regionHeight] = view((buffer) => new Uint32Array(buffer, at, 4));
    segment({ x, y, width: regionWidth, height: regionHeight }, mask());
    if (!wasm.stage_composite(stage, blur, atMs)) throw new Error("Camera matte refused the frame");
    return pixels();
  }

  close() {
    this.#wasm.stage_free(this.#stage);
  }
}
