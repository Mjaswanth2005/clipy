import { createHash } from "node:crypto";
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";

/** SHA-256 of the Rust source that `camera-matte/matte.wasm` is built from. */
export function cameraMatteSourceHash(desktop) {
  const crate = path.join(desktop, "src-tauri", "crates", "clipy-camera-matte");
  const hash = createHash("sha256");
  for (const folder of ["src", "wasm/src"]) {
    for (const file of readdirSync(path.join(crate, folder)).sort()) {
      if (file === "tests.rs") continue;
      hash.update(`${folder}/${file}\n`);
      hash.update(readFileSync(path.join(crate, folder, file), "utf8").replaceAll("\r\n", "\n"));
    }
  }
  return hash.digest("hex");
}
