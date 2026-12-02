// Unit tests for the Tests panel helpers. Run: npm test (in ui/).
import { test } from "node:test";
import assert from "node:assert/strict";
import { count, firstLocation, formatDuration, parseStackTrace, shortName } from "./testparse.ts";

test("stack frames with Windows and POSIX paths", () => {
  const stack = [
    "   at Xunit.Assert.Equal(Int32 e, Int32 a) in /_/src/Assert.cs:line 5",
    "   at Calc.Tests.MathTests.Sub_Fails() in C:\\src\\Calc.Tests\\MathTests.cs:line 21",
    "   at System.RuntimeMethodHandle.InvokeMethod()",
  ].join("\r\n");
  const f = parseStackTrace(stack);
  assert.equal(f.length, 3);
  assert.deepEqual([f[0].file, f[0].line], ["/_/src/Assert.cs", 5]);
  assert.deepEqual([f[1].file, f[1].line], ["C:\\src\\Calc.Tests\\MathTests.cs", 21]);
  assert.equal(f[2].file, null);
  assert.deepEqual(firstLocation(stack), { file: "C:\\src\\Calc.Tests\\MathTests.cs", line: 21 });
  assert.equal(firstLocation("   at X.Y()"), null);
  assert.equal(firstLocation(null), null);
});

test("short names", () => {
  assert.equal(shortName("Ns.C.M", "Ns.C.M"), "M");
  assert.equal(shortName("M(x: 1)", "Ns.C.M"), "M(x: 1)");
});

test("counts and durations", () => {
  const c = count([
    { outcome: "passed", durationMs: 10 },
    { outcome: "failed", durationMs: 1500 },
    { outcome: "skipped", durationMs: 0 },
  ]);
  assert.deepEqual(c, { passed: 1, failed: 1, skipped: 1, total: 3, durationMs: 1510 });
  assert.equal(formatDuration(12), "12 ms");
  assert.equal(formatDuration(1510), "1.5 s");
  assert.equal(formatDuration(125000), "2 min 5 s");
});
