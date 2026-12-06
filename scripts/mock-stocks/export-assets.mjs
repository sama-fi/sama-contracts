// Writes the backend's asset file from the mainnet snapshot and the devnet registry: one row per token, with the
import path from "node:path";
// DEVNET mint (the one the app can transact with), the real label and the CoinGecko id. Output: stdout or --out.
import fs from "node:fs";
const read = (f) => JSON.parse(fs.readFileSync(new URL(f, import.meta.url), "utf8"));
const snap = read("./data/mainnet-snapshot.json").assets, reg = read("./data/devnet-registry.json").mints;
const USDC = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const rows = [{ symbol: "USDC", label: "USDC", name: "USD Coin", kind: "cash", issuer: "circle", mint: reg[USDC].devnetMint, decimals: 6, token_program: "token", coingecko_id: "usd-coin", mainnet_mint: USDC }];
for (const a of snap) {
  const d = reg[a.mint]; if (!d) throw new Error(`no devnet clone for ${a.mint}`);
  const md = a.onchain.extensions.tokenMetadata;
  rows.push({ symbol: md.symbol.toUpperCase(), label: md.symbol, name: md.name, kind: "stock", issuer: a.issuer, mint: d.devnetMint, decimals: a.onchain.decimals, token_program: "token-2022", coingecko_id: a.coingeckoId, mainnet_mint: a.mint });
}
const sym = new Set(); for (const r of rows) { if (sym.has(r.symbol)) throw new Error(`duplicate symbol ${r.symbol}`); sym.add(r.symbol); }
const out = process.argv.includes("--out") ? process.argv[process.argv.indexOf("--out") + 1] : null;
const text = JSON.stringify(rows, null, 1);
if (out) { fs.mkdirSync(path.dirname(out), { recursive: true }); fs.writeFileSync(out, text); console.log(`${rows.length} assets -> ${out}`); } else console.log(text);
