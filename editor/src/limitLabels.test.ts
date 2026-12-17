// A limit is named one way on screen: by holon-author's one table (`LIMIT_LABELS`, through the
// wasm's `limit_label`), as the server's sentences and the terminal name it. In the browser that is
// the deploy pane's field, a settings change's line, the Settings page's row, a limit's pill and
// its approval item, the review's check against the policy. If this fails, a
// place in the browser names a limit by its code name or by words of its own, and a person reads
// one limit two ways.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { initSync } from "../wasm/holon_wasm.js";
import { fieldOf, LIMITS, settingsChanges } from "./deploymentSettings";
import { limitRows } from "./flowFacts";
import { describeItem, limitLabel } from "./holon";
import { pillOf } from "./mayPill";
import { policyRows } from "./reviewMay";
import type { Grant } from "./server";

initSync({ module: readFileSync(join(process.cwd(), "wasm", "holon_wasm_bg.wasm")) });

describe("every place in the browser names a limit by its one plain label", () => {
  it.each(LIMITS.map(([name]) => name))("%s", (name) => {
    const plain = limitLabel(name);
    expect(plain, "the table has a label for it").not.toBe(name);
    expect(fieldOf(name).startsWith(plain), "the deploy pane's field").toBe(true);
    const changed = settingsChanges({ requirements: { limits: { [name]: 1 } }, browsers: [] }, { requirements: { limits: { [name]: 2 } }, browsers: [] });
    expect(changed.length).toBe(1);
    expect(changed[0].startsWith(`${plain}: `), "a settings change's line").toBe(true);
    const grant = { requirements: { limits: { [name]: 7 } }, items: [] } as unknown as Grant;
    expect(limitRows(grant, { [name]: 5 }, {}).map((r) => r.label), "the Settings page's row").toEqual([plain]);
    if (!name.startsWith("keep_")) {
      expect(pillOf(`Limit(${name}=45000)`).label.startsWith(`${plain} `), "a limit's pill").toBe(true);
      expect(describeItem(`Limit(${name}=45000)`).startsWith(`raise ${plain} to `), "its approval item").toBe(true);
    }
    const policy = { defaults: { [name]: 10 }, ceilings: { [name]: 50 }, auto: [], allow_plain_http: false, allow_private_addresses: false, agents_propose: true };
    const checked = policyRows({ touches: [], items: [], limits: { [name]: 20 }, policy, agent: false, may: true, approving: false }).map((r) => r.text);
    expect(checked.some((t) => t.startsWith(`${plain} `) && !t.includes(name)), `the review's check against the policy: ${checked.join(" | ")}`).toBe(true);
  });
});
