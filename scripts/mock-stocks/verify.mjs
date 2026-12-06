// Checks every devnet clone against its mainnet original: program, decimals, extension set + state, metadata.
import fs from "node:fs";
const reg = JSON.parse(fs.readFileSync(new URL("./data/devnet-registry.json", import.meta.url))).mints;
const snap = JSON.parse(fs.readFileSync(new URL("./data/mainnet-snapshot.json", import.meta.url))).assets;
const RPC = process.env.DEVNET_RPC ?? "https://api.devnet.solana.com";
const shape = (acc) => { const p = acc.data.parsed.info; const e = Object.fromEntries(p.extensions.map((x) => [x.extension, x.state]));
  return { program: acc.owner, decimals: p.decimals, freeze: !!p.freezeAuthority, ext: Object.keys(e).sort().join(","), multiplier: e.scaledUiAmountConfig?.multiplier, hook: e.transferHook?.programId ?? null, das: e.defaultAccountState?.accountState, paused: e.pausableConfig?.paused,
    name: e.tokenMetadata?.name, symbol: e.tokenMetadata?.symbol, uri: e.tokenMetadata?.uri, mock: (e.tokenMetadata?.additionalMetadata ?? []).some(([k]) => k === "sama:mock") }; };
let bad = 0;
for (let i = 0; i < snap.length; i += 50) {
  const chunk = snap.slice(i, i + 50);
  let r; for (let k = 0; k < 6; k++) { r = await fetch(RPC, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "getMultipleAccounts", params: [chunk.map((a) => reg[a.mint].devnetMint), { encoding: "jsonParsed" }] }) }).then((x) => x.json()); if (r.result) break; await new Promise((z) => setTimeout(z, 3000)); }
  chunk.forEach((a, k) => {
    const d = shape(r.result.value[k]);
    const m = { program: a.onchain.program, decimals: a.onchain.decimals, freeze: !!a.onchain.freezeAuthority, ext: Object.keys(a.onchain.extensions).sort().join(","), multiplier: a.onchain.extensions.scaledUiAmountConfig?.multiplier, hook: a.onchain.extensions.transferHook?.programId ?? null, das: a.onchain.extensions.defaultAccountState?.accountState, paused: a.onchain.extensions.pausableConfig?.paused,
      name: a.onchain.extensions.tokenMetadata?.name, symbol: a.onchain.extensions.tokenMetadata?.symbol, uri: a.onchain.extensions.tokenMetadata?.uri, mock: true };
    const diff = Object.keys(m).filter((f) => m[f] !== d[f]);
    if (diff.length) { bad++; console.log("MISMATCH", a.symbol, diff.map((f) => `${f}: ${m[f]} vs ${d[f]}`).join(" | ")); }
  });
}
console.log(bad ? `${bad} mismatches` : `all ${snap.length} clones match mainnet`);
