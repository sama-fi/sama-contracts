// Creates a devnet clone of every mainnet token in data/mainnet-snapshot.json: same Token-2022 program, decimals,
// extension set and extension state, name/symbol/uri. Only the mint address differs (it cannot be forged) and a
// "sama:mock" field is added to the metadata. Mint/freeze/permanent-delegate/pause/hook authorities are the payer.
// Idempotent: data/devnet-registry.json records what exists; re-running skips it.
//   bun mint.mjs [--limit N] [--only nvdax,tslax]
import fs from "node:fs";
import {
  address, appendTransactionMessageInstructions, createKeyPairSignerFromBytes, createSolanaRpc, createTransactionMessage,
  generateKeyPairSigner, getSignatureFromTransaction, lamports, pipe, sendTransactionWithoutConfirmingFactory, getBase64EncodedWireTransaction, setTransactionMessageFeePayerSigner,
  setTransactionMessageLifetimeUsingBlockhash, signTransactionMessageWithSigners, some, none,
} from "@solana/kit";
import { getCreateAccountInstruction } from "@solana-program/system";
import { TOKEN_PROGRAM_ADDRESS } from "@solana-program/token";
import {
  TOKEN_2022_PROGRAM_ADDRESS, getMintSize, getInitializeMint2Instruction, getInitializeMetadataPointerInstruction, getInitializePermanentDelegateInstruction,
  getInitializeDefaultAccountStateInstruction, getInitializeScaledUiAmountMintInstruction, getInitializePausableConfigInstruction,
  getInitializeConfidentialTransferMintInstruction, getInitializeTransferHookInstruction, getInitializeTokenMetadataInstruction,
  getUpdateTokenMetadataFieldInstruction, getUpdateMultiplierScaledUiMintInstruction, AccountState,
} from "@solana-program/token-2022";

const here = (p) => new URL(p, import.meta.url);
const args = process.argv.slice(2);
const opt = (k) => { const i = args.indexOf(k); return i >= 0 ? args[i + 1] : undefined; };
const RPC = process.env.DEVNET_RPC ?? "https://api.devnet.solana.com";
const rpc = createSolanaRpc(RPC);
const sendRaw = sendTransactionWithoutConfirmingFactory({ rpc });

fs.mkdirSync(here("./keys/"), { recursive: true });
const keyFile = here("./keys/payer.json");
if (!fs.existsSync(keyFile)) {
  const kp = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"]);
  const pkcs8 = new Uint8Array(await crypto.subtle.exportKey("pkcs8", kp.privateKey)).slice(-32);
  const pub = new Uint8Array(await crypto.subtle.exportKey("raw", kp.publicKey));
  fs.writeFileSync(keyFile, JSON.stringify([...pkcs8, ...pub]));
}
const payer = await createKeyPairSignerFromBytes(Uint8Array.from(JSON.parse(fs.readFileSync(keyFile, "utf8"))));
console.log("payer", payer.address);

const regFile = here("./data/devnet-registry.json");
const reg = fs.existsSync(regFile) ? JSON.parse(fs.readFileSync(regFile, "utf8")) : { cluster: "devnet", payer: payer.address, mints: {} };
const save = () => fs.writeFileSync(regFile, JSON.stringify(reg, null, 1));

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// Public devnet RPC rate-limits hard (HTTP 429): retry with backoff. Set DEVNET_RPC to a private endpoint to go faster.
async function retry(fn, tries = 8) {
  for (let k = 0; ; k++) {
    try { return await fn(); } catch (e) {
      const m = String(e?.message ?? e) + String(e?.cause?.message ?? "");
      if (k >= tries || !/429|Too Many|timed out|ETIMEDOUT|ECONNRESET|fetch failed|blockhash/i.test(m)) throw e;
      await sleep(1500 * 2 ** Math.min(k, 4));
    }
  }
}
async function exec(ixs, signers = []) {
  return retry(() => exec1(ixs, signers));
}
async function exec1(ixs, signers = []) {
  const { value: bh } = await rpc.getLatestBlockhash().send();
  const msg = pipe(createTransactionMessage({ version: 0 }), (m) => setTransactionMessageFeePayerSigner(payer, m), (m) => setTransactionMessageLifetimeUsingBlockhash(bh, m), (m) => appendTransactionMessageInstructions(ixs, m));
  const tx = await signTransactionMessageWithSigners(msg);
  await sendRaw(tx, { commitment: "confirmed" });
  const sig = getSignatureFromTransaction(tx);
  // Poll instead of a websocket: the public devnet socket refuses connections under load.
  for (let k = 0; k < 60; k++) {
    await sleep(1000);
    const st = (await retry(() => rpc.getSignatureStatuses([sig]).send())).value[0];
    if (st?.err) throw new Error("transaction failed: " + JSON.stringify(st.err, (_, v) => (typeof v === "bigint" ? String(v) : v)));
    if (st && (st.confirmationStatus === "confirmed" || st.confirmationStatus === "finalized")) return sig;
  }
  throw new Error("blockhash expired before confirmation");
}

async function ensureFunds(need) {
  const bal = (await retry(() => rpc.getBalance(payer.address).send())).value;
  if (bal >= need) return;
  const b = (await rpc.getBalance(payer.address).send()).value;
  if (b < need) throw new Error(`payer ${payer.address} has ${Number(b) / 1e9} SOL; fund it at https://faucet.solana.com and re-run`);
}


// Devnet clone of mainnet USDC (classic Token program, 6 decimals, checked against mainnet RPC at build time).
const USDC_MAINNET = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
if (reg.mints[USDC_MAINNET]) { console.log("USDC already:", reg.mints[USDC_MAINNET].devnetMint); process.exit(0); }
const main = await fetch("https://api.mainnet-beta.solana.com", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "getAccountInfo", params: [USDC_MAINNET, { encoding: "jsonParsed" }] }) }).then((x) => x.json());
const info = main.result.value.data.parsed.info;
if (main.result.value.owner !== "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA" || info.decimals !== 6) throw new Error("unexpected mainnet USDC shape");
const mint = await generateKeyPairSigner();
const rent = await retry(() => rpc.getMinimumBalanceForRentExemption(82n).send());
await ensureFunds(rent + 20_000_000n);
const sig = await exec([
  getCreateAccountInstruction({ payer, newAccount: mint, lamports: rent, space: 82n, programAddress: TOKEN_PROGRAM_ADDRESS }),
  getInitializeMint2Instruction({ mint: mint.address, decimals: 6, mintAuthority: payer.address, freezeAuthority: info.freezeAuthority ? payer.address : null }, { programAddress: TOKEN_PROGRAM_ADDRESS }),
]);
reg.mints[USDC_MAINNET] = { devnetMint: mint.address, symbol: "USDC", issuer: "circle", coingeckoId: "usd-coin", decimals: 6, program: "token", sigs: [sig] };
save();
console.log("USDC", USDC_MAINNET, "->", mint.address);
