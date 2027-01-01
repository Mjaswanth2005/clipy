import { beforeAll, describe, expect, it } from "vitest";
import matteUrl from "../src/assets/camera-matte/matte.wasm?url&inline";
import { CameraMatte, MASK_SIZE, type Region } from "../src/lib/cameraMatte";

const WIDTH = 320;
const HEIGHT = 180;
const SKIN = [200, 150, 120];
const ROOM = [40, 60, 90];

/** A person as a disc at `x`, in front of a plain room. */
const inside = (x: number, y: number, centre: number) => Math.hypot(x - centre, y - 100) < 45;

function frameWith(...people: number[]): Uint8ClampedArray {
  const frame = new Uint8ClampedArray(WIDTH * HEIGHT * 4);
  for (let i = 0; i < WIDTH * HEIGHT; i++) {
    const person = people.some((centre) => inside(i % WIDTH, Math.floor(i / WIDTH), centre));
    frame.set([...(person ? SKIN : ROOM), 255], i * 4);
  }
  return frame;
}

function maskOf(region: Region, mask: Uint8Array, people: number[]) {
  for (let i = 0; i < mask.length; i++) {
    const x = region.x + ((i % MASK_SIZE) + 0.5) * (region.width / MASK_SIZE);
    const y = region.y + (Math.floor(i / MASK_SIZE) + 0.5) * (region.height / MASK_SIZE);
    mask[i] = people.some((centre) => inside(x, y, centre)) ? 255 : 0;
  }
}

describe("camera matte module", () => {
  let bytes: BufferSource;
  beforeAll(async () => {
    bytes = await (await fetch(matteUrl)).arrayBuffer();
  });

  it("cuts the person out, with the room transparent or blurred", async () => {
    const matte = await CameraMatte.fromBytes(bytes);
    const at = (pixels: Uint8ClampedArray, x: number, y: number) => [...pixels.subarray((y * WIDTH + x) * 4, (y * WIDTH + x) * 4 + 4)];
    for (let i = 0; i < 4; i++) {
      const cut = matte.composite(frameWith(160), WIDTH, HEIGHT, i * 33, 0, (region, mask) => maskOf(region, mask, [160]));
      expect(at(cut, 160, 100)).toEqual([...SKIN, 255]);
      expect(at(cut, 20, 20)).toEqual([0, 0, 0, 0]);
    }
    const blurred = matte.composite(frameWith(160), WIDTH, HEIGHT, 150, 0.05, (region, mask) => maskOf(region, mask, [160]));
    expect(at(blurred, 160, 100)).toEqual([...SKIN, 255]);
    const room = at(blurred, 20, 20);
    ROOM.forEach((value, channel) => expect(Math.abs(room[channel] - value)).toBeLessThanOrEqual(2));
    matte.close();
  });

  it("points the model at the person and still notices someone joining in", async () => {
    const matte = await CameraMatte.fromBytes(bytes);
    const looks: Region[] = [];
    const run = (index: number, people: number[]) =>
      matte.composite(frameWith(...people), WIDTH, HEIGHT, index * 33, 0, (region, mask) => {
        looks.push(region);
        maskOf(region, mask, people);
      });
    run(0, [80]);
    run(1, [80]);
    expect(looks[0]).toEqual({ x: 0, y: 0, width: WIDTH, height: HEIGHT });
    expect(looks[1].width).toBeLessThan(200);
    let last = run(2, [80, 250]);
    for (let i = 3; i < 45; i++) last = run(i, [80, 250]);
    expect(last[(100 * WIDTH + 250) * 4 + 3]).toBe(255);
    matte.close();
  });

  it("takes a new frame size in its stride", async () => {
    const matte = await CameraMatte.fromBytes(bytes);
    matte.composite(frameWith(160), WIDTH, HEIGHT, 0, 0, (region, mask) => maskOf(region, mask, [160]));
    const large = new Uint8ClampedArray(960 * 540 * 4).fill(120);
    const cut = matte.composite(large, 960, 540, 33, 0, (_, mask) => mask.fill(0));
    expect(cut.length).toBe(large.length);
    expect(cut.every((value) => value === 0)).toBe(true);
    matte.close();
  });
});
