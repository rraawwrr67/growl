import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { compileFunc, compilerVersion } from "@ton-community/func-js";

const version = await compilerVersion();
console.log(`FunC compiler: ${version.funcVersion}`);

mkdirSync(new URL("./build/", import.meta.url), { recursive: true });
const targets = [
  "payments.fc",
  "content_registry.fc",
  "purchase_manager.fc",
  "license_manager.fc",
  "distribution_escrow.fc",
  "dispute_manager.fc",
];

for (const target of targets) {
  const result = await compileFunc({
    targets: [target],
    sources: Object.fromEntries(
      [...targets, "stdlib.fc"].map((name) => [
        name,
        readFileSync(new URL(`./${name}`, import.meta.url), "utf8"),
      ]),
    ),
  });
  if (result.status === "error") {
    throw new Error(`${target}: ${result.message}`);
  }
  const name = target.replace(/\.fc$/, "");
  writeFileSync(new URL(`./build/${name}.boc`, import.meta.url), Buffer.from(result.codeBoc, "base64"));
  writeFileSync(new URL(`./build/${name}.fift`, import.meta.url), result.fiftCode);
  console.log(`Compiled build/${name}.boc and build/${name}.fift`);
}
