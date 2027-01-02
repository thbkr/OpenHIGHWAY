import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { effectiveDestination, projectDirectory, projectFilePath, projectFolderPreview } =
  await vite.ssrLoadModule("/src/projectFile.ts");

test("project subdirectories default on and match a whole slug case-insensitively", () => {
  const resolve = path => effectiveDestination(path, "My Chip");
  assert.equal(resolve("designs"), "designs/my_chip");
  assert.equal(resolve("/work/designs///"), "/work/designs/my_chip");
  assert.equal(resolve("/"), "/my_chip");
  assert.equal(resolve("work/MY_chip//"), "work/MY_chip");
  assert.equal(resolve("MY_CHIP"), "MY_CHIP");
  assert.equal(resolve("work/old_my_chip"), "work/old_my_chip/my_chip");
  assert.equal(resolve(""), "");
  assert.equal(effectiveDestination("designs", "  "), "designs");
  assert.equal(projectFilePath(resolve("/work/MY_CHIP/"), "My Chip"), "/work/MY_CHIP/my_chip.ohw");
});

test("unchecked destinations keep the entered directory, joining the filename only once", () => {
  for (const path of ["designs", "/work/designs///", "D:\\work\\"]) {
    assert.equal(effectiveDestination(path, "Core", false), path);
  }
  assert.equal(projectFilePath("/work/designs///", "Core"), "/work/designs/core.ohw");
  assert.equal(projectFilePath("D:\\work\\", "Core"), "D:\\work\\core.ohw");
});

test("Windows roots, shares and native separators survive the preview and directory lookup", () => {
  for (const [parent, dir] of [
    ["D:\\", "D:\\core"],
    ["D:\\work\\\\", "D:\\work\\core"],
    ["D:\\work\\CORE\\", "D:\\work\\CORE"],
    ["\\\\server\\share\\", "\\\\server\\share\\core"],
    ["D:/work/", "D:/work/core"],
  ]) {
    assert.equal(effectiveDestination(parent, "Core"), dir);
    assert.equal(projectDirectory(projectFilePath(dir, "Core")), dir);
  }
  assert.equal(projectDirectory("C:\\chip.ohw"), "C:\\");
  assert.equal(projectDirectory("/chip.ohw"), "/");
  assert.equal(projectDirectory("chip.ohw"), ".");
  assert.equal(projectDirectory(""), "");
});

test("preview shows the ordered folders for each design domain", () => {
  assert.deepEqual(projectFolderPreview("digital"),
    ["sources/rtl/", "sources/include/", "sim/", "constraints/", "macros/", "logs/", "outputs/"]);
  assert.deepEqual(projectFolderPreview("analog"), ["sources/analog/", "constraints/", "logs/", "outputs/"]);
  assert.deepEqual(projectFolderPreview("mixed_signal"),
    ["sources/rtl/", "sources/include/", "sources/analog/", "sim/", "constraints/", "macros/", "logs/", "outputs/"]);
});
