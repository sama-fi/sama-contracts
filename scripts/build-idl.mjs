// Builds target/idl/sama.json without the Anchor CLI: runs the program's `idl-build` tests on the host and merges the
// printed fragments the way `anchor idl build` does. Usage: node scripts/build-idl.mjs  (set RUSTUP_TOOLCHAIN first on Windows)
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";

const out = execFileSync("cargo", ["test", "-p", "sama", "--features", "idl-build", "--lib", "--", "--show-output", "--test-threads=1"], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });

const blocks = [...out.matchAll(/--- IDL begin (\w+) ---\n([\s\S]*?)\n--- IDL end \1 ---/g)].map((m) => [m[1], JSON.parse(m[2])]);
const strip = (s) => s.replace(/^.*::/, "");
const idl = { ...blocks.find(([k]) => k === "program")[1] };
idl.address = JSON.parse(blocks.find(([k]) => k === "address")[1]);
idl.errors = blocks.find(([k]) => k === "errors")?.[1] ?? [];
idl.events = idl.events ?? [];
idl.types = idl.types ?? [];
for (const [kind, b] of blocks) {
  if (kind === "event") {
    idl.events.push({ name: strip(b.event.name), discriminator: b.event.discriminator });
    for (const t of b.types ?? []) idl.types.push(t);
  }
  if (kind === "account") {
    idl.accounts = [...(idl.accounts ?? []), { name: strip(b.account.name), discriminator: b.account.discriminator }];
    for (const t of b.types ?? []) idl.types.push(t);
  }
}
// Drop `sama::module::` prefixes, dedupe types by name.
const clean = (v) => {
  if (Array.isArray(v)) return v.map(clean);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, k === "name" && typeof x === "string" ? strip(x) : clean(x)]));
  return v;
};
const cleaned = clean(idl);
const seen = new Set();
cleaned.types = cleaned.types.filter((t) => (seen.has(t.name) ? false : seen.add(t.name)));
mkdirSync(new URL("../target/idl/", import.meta.url), { recursive: true });
writeFileSync(new URL("../target/idl/sama.json", import.meta.url), JSON.stringify(cleaned, null, 2) + "\n");
console.log(`instructions ${cleaned.instructions.length}, accounts ${(cleaned.accounts ?? []).length}, events ${cleaned.events.length}, errors ${cleaned.errors.length}, types ${cleaned.types.length}`);
