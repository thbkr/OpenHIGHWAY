import assert from "node:assert/strict";
import { test } from "node:test";
import ts from "typescript";

test("every technical input and textarea disables automatic text corrections", () => {
  const files = ts.sys.readDirectory("src", [".tsx"], ["WaveViewer.tsx"]);
  assert.ok(files.length, "No TSX files found under src");
  const program = ts.createProgram(files, { jsx: ts.JsxEmit.Preserve, noResolve: true, noLib: true, types: [] });
  const checker = program.getTypeChecker();
  const nonText = new Set(["checkbox", "radio", "number", "range", "file", "hidden", "color"]);
  const missing = [];

  function isTechnical(prop) {
    if (!ts.isJsxSpreadAttribute(prop)) return false;
    if (prop.expression.getText() === "technicalInput") return true;
    if (prop.expression.getText() !== "attrs") return false;
    const attrs = checker.getSymbolAtLocation(prop.expression)?.valueDeclaration?.initializer;
    return attrs && ts.isObjectLiteralExpression(attrs) &&
      attrs.properties.some(p => ts.isSpreadAssignment(p) && p.expression.getText() === "technicalInput");
  }

  function visit(node) {
    if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
      const tag = node.tagName.getText();
      const props = node.attributes.properties;
      const type = props.find(p => ts.isJsxAttribute(p) && p.name.getText() === "type")?.initializer;
      const value = type && ts.isJsxExpression(type) ? type.expression : type;
      const text = tag === "textarea" || (tag === "input" && !nonText.has(value?.text));
      if (text && !props.some(isTechnical)) {
        const file = node.getSourceFile();
        missing.push(file.fileName + ":" + (file.getLineAndCharacterOfPosition(node.getStart()).line + 1));
      }
    }
    ts.forEachChild(node, visit);
  }

  for (const file of files) visit(program.getSourceFile(file));
  assert.deepEqual(missing, [], "Missing technicalInput in " + missing.join(", "));
});
