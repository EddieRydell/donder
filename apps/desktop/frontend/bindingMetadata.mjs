// Reflect the actual Specta commands with the TypeScript compiler at bundle time.
// Keep argument order even in minified builds. No functions are looked up by JS source text.
import ts from "typescript";
import { fileURLToPath, URL } from "node:url";

export function bindingMetadata() {
  const file = fileURLToPath(new URL("./src/generated/bindings.ts", import.meta.url));
  const host = fileURLToPath(new URL("./src/host/website.ts", import.meta.url));
  const program = ts.createProgram([file, host], { noResolve: true, noLib: true });
  const checker = program.getTypeChecker();
  const source = program.getSourceFile(file);
  const exports = checker.getExportsOfModule(checker.getSymbolAtLocation(source));
  const commands = exports.find((item) => item.name === "commands");
  const definitions = Object.fromEntries(exports.filter((item) => ts.isTypeAliasDeclaration(item.declarations[0]))
    .map((item) => [item.name, item.declarations[0].type]));
  const types = {};
  // Only the input types need runtime checks. Named references keep the contract small.
  function input(node) {
    if (ts.isParenthesizedTypeNode(node)) return input(node.type);
    if (ts.isTypeReferenceNode(node)) {
      const name = node.typeName.getText();
      if (name === "Channel") return { channel: true };
      if (!Object.hasOwn(types, name)) {
        types[name] = null;
        types[name] = input(definitions[name]);
      }
      return { ref: name };
    }
    if (ts.isLiteralTypeNode(node)) return { literal: JSON.parse(node.getText()) };
    if (ts.isUnionTypeNode(node)) return { any: node.types.map(input) };
    if (ts.isArrayTypeNode(node)) return { items: input(node.elementType) };
    if (ts.isTupleTypeNode(node)) return { tuple: node.elements.map(input) };
    if (ts.isMappedTypeNode(node)) return { values: input(node.type) };
    if (ts.isTypeLiteralNode(node) || ts.isIntersectionTypeNode(node)) {
      // Flatten intersections before checking for unexpected keys.
      const fields = checker.getTypeFromTypeNode(node).getProperties();
      return {
        fields: Object.fromEntries(fields.map((field) => [field.name, input(field.valueDeclaration.type)])),
        optional: fields.filter((field) => field.flags & ts.SymbolFlags.Optional).map((field) => field.name)
      };
    }
    if (["string", "number", "boolean", "never"].includes(node.getText())) return node.getText();
    throw new Error("Unsupported binding parameter " + node.getText());
  }

  const bindings = {};
  const cloud = checker.getExportsOfModule(checker.getSymbolAtLocation(program.getSourceFile(host)))
    .find(item => item.name === "CloudCommands");
  for (const member of [
    ...checker.getTypeOfSymbol(commands).getProperties(),
    ...checker.getDeclaredTypeOfSymbol(cloud).getProperties()
  ]) {
    // This is the reply channel for the transport itself, never an editor operation.
    if (member.name === "authoringReply") continue;
    const [signature] = checker.getTypeOfSymbol(member).getNonNullableType().getCallSignatures();
    const args = {};
    for (const parameter of signature.getParameters()) {
      const type = parameter.valueDeclaration.type;
      args[parameter.name] = { type: type.getText(), shape: input(type) };
    }
    bindings[member.name] = {
      args,
      description: ts.displayPartsToString(member.getDocumentationComment(checker))
    };
  }
  return { bindings, types, declarations: Object.fromEntries(
    Object.entries(definitions).map(([name, type]) => [name, type.getText()])
  ) };
}
