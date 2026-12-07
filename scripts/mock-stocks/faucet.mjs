// Devnet faucet for the mock tokens: POST /faucet {address, symbols?} mints a test amount of each asset to the wallet.
// The mint authority is the payer key (keys/payer.json), so this only works for the mocks made by mint.mjs/usdc.mjs.
// Runs behind nginx at /v1/faucet. Anti-spam: a Cloudflare Turnstile token on every claim (TURNSTILE_SECRET), then limits per
// wallet and token (each token once per 24 h), per IP (30 token claims per 24 h) and overall (3000 per 24 h). Counters survive restarts.
// GET /?address=<wallet> lists how long each token is still locked for that wallet (cooldowns).
//   FAUCET_PORT=3301 FAUCET_ASSETS=../../sama-backend-rust/assets/devnet.json node faucet.mjs
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  address, appendTransactionMessageInstructions, createKeyPairSignerFromBytes, createSolanaRpc, createTransactionMessage,
  getSignatureFromTransaction, lamports, pipe, sendTransactionWithoutConfirmingFactory, setTransactionMessageFeePayerSigner,
  setTransactionMessageLifetimeUsingBlockhash, signTransactionMessageWithSigners,
} from "@solana/kit";
import { getTransferSolInstruction } from "@solana-program/system";
import { TOKEN_PROGRAM_ADDRESS } from "@solana-program/token";
import { TOKEN_2022_PROGRAM_ADDRESS, findAssociatedTokenPda, getCreateAssociatedTokenIdempotentInstruction, getMintToInstruction } from "@solana-program/token-2022";

const here = (p) => new URL(p, import.meta.url);
const PORT = Number(process.env.FAUCET_PORT ?? 3301);
const RPC = process.env.DEVNET_RPC ?? "https://api.devnet.solana.com";
const ORIGINS = (process.env.FAUCET_ORIGINS ?? "https://samafi.xyz,https://www.samafi.xyz,http://localhost:3000,http://localhost:3200").split(",");
const DAY_MS = 24 * 60 * 60_000;
const WALLET_COOLDOWN_MS = Number(process.env.FAUCET_WALLET_COOLDOWN_MS ?? DAY_MS);
const IP_LIMIT = Number(process.env.FAUCET_IP_LIMIT ?? 30); // token claims per IP per 24 h
const GLOBAL_DAILY_CAP = Number(process.env.FAUCET_GLOBAL_DAILY_CAP ?? 3000); // token claims per 24 h, all wallets
const TURNSTILE_SECRET = process.env.TURNSTILE_SECRET ?? "";
const STATE_FILE = fileURLToPath(here(process.env.FAUCET_STATE ?? "./data/faucet-state.json"));
if (!TURNSTILE_SECRET) console.warn("TURNSTILE_SECRET is not set: claims are NOT captcha-checked. Set it before exposing the faucet.");
const DEFAULT_SYMBOLS = (process.env.FAUCET_DEFAULT ?? "USDC,AAPLX,NVDAX,TSLAX,MSFTX,METAX,AMZNX,GOOGLX,COINX,MSTRX").split(",");
const STOCK_UNITS = 10, USDC_UNITS = 10_000;
const GAS_TOPUP = 50_000_000n; // 0.05 SOL, only when the wallet has under 0.02

const rpc = createSolanaRpc(RPC);
const sendRaw = sendTransactionWithoutConfirmingFactory({ rpc });
const payer = await createKeyPairSignerFromBytes(Uint8Array.from(JSON.parse(fs.readFileSync(here("./keys/payer.json"), "utf8"))));
const file = process.env.FAUCET_ASSETS ? new URL(process.env.FAUCET_ASSETS, `file://${process.cwd()}/`) : here("./data/assets.json");
const raw = JSON.parse(fs.readFileSync(file, "utf8"));
const assets = new Map((raw.assets ?? raw).map((a) => [a.symbol.toUpperCase(), a]));
// Token claims from the last 24 h as { w: wallet, s: SYMBOL, ip, t: ms }, saved to disk so a restart does not reset the limits.
let claims = [];
try { claims = JSON.parse(fs.readFileSync(STATE_FILE, "utf8")).filter((c) => Date.now() - c.t < DAY_MS); } catch {}
const pending = new Set(); // "wallet:SYMBOL" claims in flight
const saveClaims = () => { try { fs.mkdirSync(path.dirname(STATE_FILE), { recursive: true }); fs.writeFileSync(STATE_FILE, JSON.stringify(claims)); } catch (e) { console.warn("could not save faucet state:", e.message); } };
const prune = () => { claims = claims.filter((c) => Date.now() - c.t < DAY_MS); };
/** Milliseconds until this wallet may claim this token again (0 when it can claim now). */
const tokenWait = (w, s) => { const c = claims.filter((x) => x.w === w && x.s === s).at(-1); return c ? Math.max(0, c.t + WALLET_COOLDOWN_MS - Date.now()) : 0; };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function retry(fn, tries = 6) {
  for (let k = 0; ; k++) {
    try { return await fn(); } catch (e) {
      const m = String(e?.message ?? e) + String(e?.cause?.message ?? "");
      if (k >= tries || !/429|Too Many|timed out|ETIMEDOUT|ECONNRESET|fetch failed|blockhash/i.test(m)) throw e;
      await sleep(1000 * 2 ** Math.min(k, 3));
    }
  }
}
async function exec(ixs) {
  const { value: bh } = await retry(() => rpc.getLatestBlockhash().send());
  const msg = pipe(createTransactionMessage({ version: 0 }), (m) => setTransactionMessageFeePayerSigner(payer, m), (m) => setTransactionMessageLifetimeUsingBlockhash(bh, m), (m) => appendTransactionMessageInstructions(ixs, m));
  const tx = await signTransactionMessageWithSigners(msg);
  await retry(() => sendRaw(tx, { commitment: "confirmed" }));
  const sig = getSignatureFromTransaction(tx);
  for (let k = 0; k < 45; k++) {
    await sleep(1000);
    const st = (await retry(() => rpc.getSignatureStatuses([sig]).send())).value[0];
    if (st?.err) throw new Error("transaction failed: " + JSON.stringify(st.err, (_, v) => (typeof v === "bigint" ? String(v) : v)));
    if (st && (st.confirmationStatus === "confirmed" || st.confirmationStatus === "finalized")) return sig;
  }
  throw new Error("not confirmed in time");
}

async function mintFor(owner, a) {
  const program = a.token_program === "token" ? TOKEN_PROGRAM_ADDRESS : TOKEN_2022_PROGRAM_ADDRESS;
  const [ata] = await findAssociatedTokenPda({ owner, mint: address(a.mint), tokenProgram: program });
  const units = a.kind === "cash" ? USDC_UNITS : STOCK_UNITS;
  const amount = BigInt(units) * 10n ** BigInt(a.decimals);
  return [
    getCreateAssociatedTokenIdempotentInstruction({ payer, ata, owner, mint: address(a.mint), tokenProgram: program }),
    getMintToInstruction({ mint: address(a.mint), token: ata, mintAuthority: payer, amount }, { programAddress: program }),
  ];
}

const failure = (status, message, extra = {}) => Object.assign(new Error(message), { status, ...extra });
const waitText = (ms) => { const m = Math.ceil(ms / 60000); return m >= 120 ? `${Math.ceil(m / 60)} hours` : `${m} min`; };

/** Cloudflare Turnstile: the token the widget gave the browser must verify (once) for this visitor's IP. */
async function verifyHuman(token, ip) {
  if (!TURNSTILE_SECRET) return;
  if (!token || typeof token !== "string" || token.length > 2048) throw failure(400, "Complete the human check first.");
  const form = new URLSearchParams({ secret: TURNSTILE_SECRET, response: token });
  if (ip) form.set("remoteip", ip);
  let out;
  try { out = await (await fetch("https://challenges.cloudflare.com/turnstile/v0/siteverify", { method: "POST", body: form, signal: AbortSignal.timeout(8000) })).json(); }
  catch { throw failure(503, "The human check is unreachable right now. Try again in a moment."); }
  if (!out?.success) throw failure(400, "The human check failed or expired. Please try again.");
}

async function claim(body, ip) {
  const owner = address(String(body.address ?? ""));
  const wanted = [...new Set((Array.isArray(body.symbols) && body.symbols.length ? body.symbols : DEFAULT_SYMBOLS).map((s) => String(s).toUpperCase()))].slice(0, 12);
  const list = wanted.map((s) => assets.get(s)).filter(Boolean);
  if (!list.length) throw failure(400, "no known symbols");
  prune();
  // Cheap checks first: a blocked visitor never spends a Turnstile verification or any SOL.
  for (const a of list) {
    const sym = a.symbol.toUpperCase();
    const wait = tokenWait(owner, sym);
    if (wait > 0 || pending.has(`${owner}:${sym}`)) throw failure(429, `You already claimed ${a.label}. Try again in ${waitText(wait || WALLET_COOLDOWN_MS)}.`, { retryAfterMs: wait });
  }
  if (ip && claims.filter((c) => c.ip === ip).length + list.length > IP_LIMIT) throw failure(429, "Too many claims from this network today. Try again tomorrow.");
  if (claims.length + list.length > GLOBAL_DAILY_CAP) throw failure(429, "The faucet reached its daily limit. Try again tomorrow.");
  await verifyHuman(body.token, ip);
  const keys = list.map((a) => `${owner}:${a.symbol.toUpperCase()}`);
  keys.forEach((k) => pending.add(k));
  const entries = list.map((a) => ({ w: owner, s: a.symbol.toUpperCase(), ip: ip ?? "", t: Date.now() }));
  claims.push(...entries);
  saveClaims();
  try {
    const ixs = [];
    const bal = (await retry(() => rpc.getBalance(owner).send())).value;
    if (bal < 20_000_000n) ixs.push(getTransferSolInstruction({ source: payer, destination: owner, amount: GAS_TOPUP }));
    const sigs = [];
    // Two assets per transaction keeps each one small enough for a legacy-size limit.
    for (let i = 0; i < list.length; i += 2) {
      const part = [...(i === 0 ? ixs : [])];
      for (const a of list.slice(i, i + 2)) part.push(...(await mintFor(owner, a)));
      sigs.push(await exec(part));
    }
    return { address: owner, minted: list.map((a) => ({ symbol: a.symbol, label: a.label, amount: a.kind === "cash" ? USDC_UNITS : STOCK_UNITS })), signatures: sigs, next_claim_in_s: Math.round(WALLET_COOLDOWN_MS / 1000) };
  } catch (e) { claims = claims.filter((c) => !entries.includes(c)); saveClaims(); throw e; }
  finally { keys.forEach((k) => pending.delete(k)); }
}

http.createServer(async (req, res) => {
  const origin = req.headers.origin;
  const h = { "content-type": "application/json", ...(origin && ORIGINS.includes(origin) ? { "access-control-allow-origin": origin, "access-control-allow-headers": "content-type", "access-control-allow-methods": "POST,GET,OPTIONS" } : {}) };
  const send = (c, o) => { res.writeHead(c, h); res.end(JSON.stringify(o)); };
  if (req.method === "OPTIONS") return send(204, {});
  // Behind nginx / Cloudflare the real visitor address arrives in a header; the server only listens on 127.0.0.1.
  const ip = String(req.headers["cf-connecting-ip"] ?? req.headers["x-real-ip"] ?? req.headers["x-forwarded-for"] ?? req.socket.remoteAddress ?? "").split(",")[0].trim();
  if (req.method === "GET") {
    prune();
    // Seconds each token is still locked for this wallet; a token that is free is left out.
    const cooldowns = {};
    try {
      const who = new URL(req.url, "http://x").searchParams.get("address");
      if (who) { const w = address(who); for (const s of DEFAULT_SYMBOLS) { const ms = tokenWait(w, s.toUpperCase()); if (ms > 0) cooldowns[s.toUpperCase()] = Math.ceil(ms / 1000); } }
    } catch {}
    return send(200, { cluster: "devnet", defaults: DEFAULT_SYMBOLS, stockUnits: STOCK_UNITS, usdcUnits: USDC_UNITS, humanCheck: !!TURNSTILE_SECRET, limits: { walletCooldownS: Math.round(WALLET_COOLDOWN_MS / 1000), perIpPerDay: IP_LIMIT, globalPerDay: GLOBAL_DAILY_CAP }, cooldowns, remainingToday: Math.max(0, GLOBAL_DAILY_CAP - claims.length) });
  }
  if (req.method !== "POST") return send(405, { error: "method" });
  let body = "";
  for await (const c of req) { body += c; if (body.length > 4096) return send(413, { error: "too large" }); }
  try { send(200, await claim(JSON.parse(body || "{}"), ip)); }
  catch (e) { send(e.status ?? 500, { error: String(e.message ?? e).slice(0, 200), ...(e.retryAfterMs ? { retry_in_s: Math.ceil(e.retryAfterMs / 1000) } : {}) }); }
}).listen(PORT, "127.0.0.1", () => console.log("faucet on", PORT, "payer", payer.address, "assets", assets.size));
