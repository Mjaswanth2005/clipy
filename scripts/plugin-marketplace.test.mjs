#!/usr/bin/env node
// Keep the marketplace install paths and plugin metadata in sync.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const marketplace = JSON.parse(readFileSync(join(root, ".claude-plugin/marketplace.json"), "utf8"));

for (const plugin of marketplace.plugins) {
  test(`marketplace plugin ${plugin.name} has matching files and metadata`, () => {
    assert.equal(typeof plugin.source, "string", `${plugin.name}: expected a local source folder`);
    const source = resolve(root, plugin.source);
    assert.ok(statSync(source).isDirectory(), `${plugin.name}: source is not a directory`);
    const manifestPath = join(source, ".claude-plugin/plugin.json");
    const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
    assert.equal(manifest.name, plugin.name, `${plugin.source}: marketplace and manifest names differ`);
    assert.ok(statSync(join(source, "README.md")).isFile(), `${plugin.source}: README.md is not a file`);
    for (const metadata of [plugin, manifest]) {
      if (metadata.icon !== undefined) {
        assert.equal(typeof metadata.icon, "string", `${plugin.source}: icon must be a local path`);
        assert.ok(statSync(resolve(source, metadata.icon)).isFile(), `${plugin.source}: icon is not a file`);
      }
    }
  });
}

test("every Claude plugin folder is listed exactly once in the marketplace", () => {
  const sources = marketplace.plugins.map((plugin) => resolve(root, plugin.source));
  const folders = readdirSync(join(root, "plugins"), { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    // Only Claude Code plugins belong in the marketplace. Other agents' extensions
    // live in plugins/ too (e.g. gemini-watch, a Gemini CLI extension) but have no
    // .claude-plugin/plugin.json and are not installed through the marketplace.
    .filter((entry) => existsSync(join(root, "plugins", entry.name, ".claude-plugin", "plugin.json")))
    .map((entry) => join(root, "plugins", entry.name));
  assert.equal(new Set(sources).size, sources.length, "duplicate marketplace source folders");
  assert.deepEqual(sources.sort(), folders.sort(), "marketplace sources must match the Claude plugin folders in plugins/");
});

// plugins/clipy is also an Agent Plugin (agent-plugins.org), the format that
// GitHub Copilot's marketplace and the Hermes catalog read. Its files repeat what
// the Claude manifest says, so keep the two in step.
test("the clipy Agent Plugin matches the Claude plugin", () => {
  const read = (file) => JSON.parse(readFileSync(join(root, "plugins/clipy", file), "utf8"));
  const claude = read(".claude-plugin/plugin.json");
  const agent = read("plugin.json");
  for (const field of ["name", "version", "homepage", "repository", "license"]) {
    assert.equal(agent[field], claude[field], `plugins/clipy: plugin.json and the Claude manifest differ on ${field}`);
  }
  assert.match(agent.description, /^Clipy is an AI screen recorder\./);
  assert.match(claude.description, /^Clipy is an AI screen recorder\./);
  assert.equal(read("mcp.json").mcpServers.clipy.url, read(".mcp.json").mcpServers.clipy.url);
});
