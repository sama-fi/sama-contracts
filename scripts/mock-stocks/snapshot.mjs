// Builds data/mainnet-snapshot.json: every xStocks and Ondo token on Solana mainnet with its REAL on-chain
// shape (program, decimals, extensions and their state, metadata) and the CoinGecko price at fetch time.
// Nothing is invented: mint = CoinGecko platforms.solana, shape = mainnet RPC. Re-run to refresh.
import fs from "node:fs";
const CG = "https://api.coingecko.com/api/v3";
const RPC = process.env.MAINNET_RPC ?? "https://api.mainnet-beta.solana.com";
const j = async (u) => { const r = await fetch(u); if (!r.ok) throw new Error(`${u} ${r.status}`); return r.json(); };
const list = await j(`${CG}/coins/list?include_platform=true`);
const plat = new Map(list.map((c) => [c.id, c.platforms?.solana]));
const rows = [];
for (const [issuer, cat] of [["xstocks", "xstocks-ecosystem"], ["ondo", "ondo-tokenized-assets"]]) {
  const arr = await j(`${CG}/coins/markets?vs_currency=usd&category=${cat}&per_page=250&page=1`);
  for (const c of arr) { const mint = plat.get(c.id); if (mint) rows.push({ issuer, coingeckoId: c.id, symbol: c.symbol, name: c.name, mint, priceUsd: c.current_price, priceAt: c.last_updated }); }
  await new Promise((r) => setTimeout(r, 2500));
}
const assets = [];
for (let i = 0; i < rows.length; i += 100) {
  const chunk = rows.slice(i, i + 100);
  const r = await fetch(RPC, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "getMultipleAccounts", params: [chunk.map((c) => c.mint), { encoding: "jsonParsed" }] }) }).then((x) => x.json());
  r.result.value.forEach((a, k) => {
    const c = chunk[k];
    if (!a || a.data?.parsed?.type !== "mint") throw new Error(`not a mint on mainnet: ${c.mint}`);
    const p = a.data.parsed.info;
    const ext = Object.fromEntries((p.extensions ?? []).map((e) => [e.extension, e.state]));
    assets.push({ ...c, onchain: { program: a.owner, decimals: p.decimals, mintAuthority: p.mintAuthority, freezeAuthority: p.freezeAuthority, extensions: ext } });
  });
}
fs.writeFileSync(new URL("./data/mainnet-snapshot.json", import.meta.url), JSON.stringify({ fetchedAt: new Date().toISOString(), sources: ["CoinGecko /coins/markets + /coins/list platforms.solana", `Solana RPC ${RPC} getMultipleAccounts`], assets }, null, 1));
console.log("assets", assets.length);
