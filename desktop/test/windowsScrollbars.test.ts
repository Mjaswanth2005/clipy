import postcss, { type Declaration } from "postcss";
import { describe, expect, it } from "vitest";
import styles from "../src/styles.css?raw";

const css = postcss.parse(styles);

describe("scrollbars on Windows", () => {
  it("styles the bar and its thumb in every window, below any rule of its own", () => {
    const styled = new Set<string>();
    css.walkAtRules("media", (media) => {
      if (media.params === "(forced-colors: none)") media.walkRules((rule) => rule.selectors.forEach((s) => styled.add(s)));
    });
    for (const part of ["scrollbar", "scrollbar-track", "scrollbar-thumb"]) {
      // The page itself, and every box inside it.
      expect(styled).toContain(`:where([data-os="windows"])::-webkit-${part}`);
      expect(styled).toContain(`:where([data-os="windows"]) ::-webkit-${part}`);
    }
  });

  // From Chromium 121 on, either property on a box switches its
  // ::-webkit-scrollbar rules off and brings the arrows back.
  it("sets no standard scrollbar property that would undo it", () => {
    const undone: string[] = [];
    css.walkDecls(/^scrollbar-(color|width)$/, (decl: Declaration) => {
      if (decl.value !== "none") undone.push(`${decl.prop}: ${decl.value}`);
    });
    expect(undone).toEqual([]);
  });
});
