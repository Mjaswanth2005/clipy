import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["test/**/*.test.ts"],
    environment: "node",
    setupFiles: ["test/setup.ts"],
    // Vitest empties stylesheets unless told otherwise; windowsScrollbars.test.ts reads this one.
    css: { include: [/src\/styles\.css/] },
  },
});
