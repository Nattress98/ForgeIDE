// Unit tests for the Tests panel helpers. Run: npm test (in ui/).
import { test } from "node:test";
import assert from "node:assert/strict";
import { count, firstLocation, formatDuration, inFilter, parseProgressLine, parseStackTrace, resolveFqn, shortName } from "./testparse.ts";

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

test("progress lines", () => {
  assert.deepEqual(parseProgressLine("  Passed Calc.Tests.MathTests.Add_Works [12 ms]"), {
    outcome: "passed",
    name: "Calc.Tests.MathTests.Add_Works",
    durationMs: 12,
  });
  assert.deepEqual(parseProgressLine("  Failed Ns.C.M(a: 1, b: \"x y\") [< 1 ms]\r"), {
    outcome: "failed",
    name: 'Ns.C.M(a: 1, b: "x y")',
    durationMs: 1,
  });
  assert.equal(parseProgressLine("  Skipped Ns.C.Ignored")?.outcome, "skipped");
  assert.equal(parseProgressLine("  Passed Ns.C.Slow [1 s 500 ms]")?.durationMs, 1500);
  assert.equal(parseProgressLine("\u001b[32m  Passed\u001b[0m Ns.C.M [2 ms]")?.name, "Ns.C.M");
  assert.equal(parseProgressLine("Passed!  - Failed:     0, Passed:     3"), null);
  assert.equal(parseProgressLine("    Error Message:"), null);
  assert.equal(parseProgressLine("Passed Ns.C.M [2 ms]"), null); // unindented: not logger output
});

test("fqn resolution and filters", () => {
  const known = ["A.B.C.One", "A.B.D.One", "A.B.C.Two"];
  assert.equal(resolveFqn("A.B.C.One(x: 1)", known), "A.B.C.One");
  assert.equal(resolveFqn("Two", known), "A.B.C.Two");
  assert.equal(resolveFqn("One", known), "One"); // ambiguous
  assert.equal(inFilter("A.B.C.One", undefined), true);
  assert.equal(inFilter("A.B.C.One", "A.B.C."), true);
  assert.equal(inFilter("A.B.CC.One", "A.B.C."), false);
  assert.equal(inFilter("A.B.C.One", "A.B.C.One"), true);
  assert.equal(inFilter("A.B.C.Two", "A.B.C.One"), false);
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
