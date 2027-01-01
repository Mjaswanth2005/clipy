/**
 * Builds the camera matte (src-tauri/crates/clipy-camera-matte) for the
 * Windows camera bubble, which composites in its web view.
 *
 * The result is committed, so app builds need no WebAssembly toolchain. Run
 * this after any change to the crate; `scripts/camera-matte.test.mjs` fails while
 * the committed file is older than the source.
 *
 *   rustup target add wasm32-unknown-unknown
 *   node scripts/build-camera-matte.mjs
 */

import { execFileSync } from "node:child_process";
import { copyFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { cameraMatteSourceHash } from "./camera-matte-source.mjs";

const DESKTOP = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");
const CRATE = path.join(DESKTOP, "src-tauri", "crates", "clipy-camera-matte", "wasm");
const OUT = path.join(DESKTOP, "src", "assets", "camera-matte");

execFileSync("cargo", ["build", "--release", "--target", "wasm32-unknown-unknown"], {
  cwd: CRATE,
  stdio: "inherit",
  env: {
    ...process.env,
    // Every WebView2 has SIMD. The remaps keep this computer's paths out.
    RUSTFLAGS: `-C target-feature=+simd128 --remap-path-prefix=${path.join(CRATE, "..")}=matte --remap-path-prefix=${process.env.HOME ?? "/nowhere"}=home`,
  },
});
copyFileSync(
  path.join(CRATE, "target", "wasm32-unknown-unknown", "release", "clipy_camera_matte_wasm.wasm"),
  path.join(OUT, "matte.wasm"),
);
writeFileSync(path.join(OUT, "source.json"), `${JSON.stringify({ source: cameraMatteSourceHash(DESKTOP) })}\n`);
console.log("[build-camera-matte] wrote src/assets/camera-matte/matte.wasm");
