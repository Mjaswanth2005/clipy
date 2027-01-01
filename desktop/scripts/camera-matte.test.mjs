import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { cameraMatteSourceHash } from "./camera-matte-source.mjs";

const desktop = path.join(path.dirname(fileURLToPath(import.meta.url)), "..");

test("the camera matte module was built from its crate as it stands", () => {
  const { source } = JSON.parse(readFileSync(path.join(desktop, "src/assets/camera-matte/source.json"), "utf8"));
  assert.equal(source, cameraMatteSourceHash(desktop), "run node scripts/build-camera-matte.mjs and commit src/assets/camera-matte");
});
