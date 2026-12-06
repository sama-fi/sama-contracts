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

const snap = JSON.parse(fs.readFileSync(here("./data/mainnet-snapshot.json"), "utf8"));
let todo = snap.assets.filter((a) => !reg.mints[a.mint]);
const only = opt("--only")?.split(","); if (only) todo = todo.filter((a) => only.includes(a.symbol));
const limit = Number(opt("--limit") ?? Infinity); todo = todo.slice(0, limit);
console.log(`to create: ${todo.length} (already: ${Object.keys(reg.mints).length})`);

for (const a of todo) {
  const ex = a.onchain.extensions, md = ex.tokenMetadata;
  const mint = await generateKeyPairSigner();
  const authority = payer.address;
  const fixed = [{ __kind: "MetadataPointer", authority: some(authority), metadataAddress: some(mint.address) }];
  if (ex.permanentDelegate) fixed.push({ __kind: "PermanentDelegate", delegate: authority });
  if (ex.defaultAccountState) fixed.push({ __kind: "DefaultAccountState", state: AccountState.Initialized });
  if (ex.scaledUiAmountConfig) fixed.push({ __kind: "ScaledUiAmountConfig", authority, multiplier: Number(ex.scaledUiAmountConfig.multiplier), newMultiplierEffectiveTimestamp: 0n, newMultiplier: Number(ex.scaledUiAmountConfig.multiplier) });
  if (ex.pausableConfig) fixed.push({ __kind: "PausableConfig", authority: some(authority), paused: false });
  if (ex.confidentialTransferMint) fixed.push({ __kind: "ConfidentialTransferMint", authority: some(authority), autoApproveNewAccounts: false, auditorElgamalPubkey: none() });
  if (ex.transferHook) fixed.push({ __kind: "TransferHook", authority, programId: ex.transferHook.programId ?? "11111111111111111111111111111111" });
  const space = getMintSize(fixed);
  const metaExt = { __kind: "TokenMetadata", updateAuthority: some(authority), mint: mint.address, name: md.name, symbol: md.symbol, uri: md.uri, additionalMetadata: new Map([["sama:mock", "devnet clone of " + a.mint]]) };
  const rent = await retry(() => rpc.getMinimumBalanceForRentExemption(BigInt(getMintSize([...fixed, metaExt]))).send());
  await ensureFunds(rent + 20_000_000n);

  const ixs = [
    getCreateAccountInstruction({ payer, newAccount: mint, lamports: rent, space: BigInt(space), programAddress: TOKEN_2022_PROGRAM_ADDRESS }),
    getInitializeMetadataPointerInstruction({ mint: mint.address, authority, metadataAddress: mint.address }),
  ];
  if (ex.permanentDelegate) ixs.push(getInitializePermanentDelegateInstruction({ mint: mint.address, delegate: authority }));
  if (ex.defaultAccountState) ixs.push(getInitializeDefaultAccountStateInstruction({ mint: mint.address, state: AccountState.Initialized }));
  if (ex.scaledUiAmountConfig) ixs.push(getInitializeScaledUiAmountMintInstruction({ mint: mint.address, authority, multiplier: Number(ex.scaledUiAmountConfig.multiplier) }));
  if (ex.pausableConfig) ixs.push(getInitializePausableConfigInstruction({ mint: mint.address, authority }));
  if (ex.confidentialTransferMint) ixs.push(getInitializeConfidentialTransferMintInstruction({ mint: mint.address, authority, autoApproveNewAccounts: false, auditorElgamalPubkey: null }));
  if (ex.transferHook) ixs.push(getInitializeTransferHookInstruction({ mint: mint.address, authority, programId: ex.transferHook.programId ?? null }));
  ixs.push(getInitializeMint2Instruction({ mint: mint.address, decimals: a.onchain.decimals, mintAuthority: authority, freezeAuthority: a.onchain.freezeAuthority ? authority : null }));
  const sig1 = await exec(ixs, [mint]);
  const sig2 = await exec([
    getInitializeTokenMetadataInstruction({ metadata: mint.address, updateAuthority: authority, mint: mint.address, mintAuthority: payer, name: md.name, symbol: md.symbol, uri: md.uri }),
    getUpdateTokenMetadataFieldInstruction({ metadata: mint.address, updateAuthority: payer, field: { __kind: "Key", fields: ["sama:mock"] }, value: "devnet clone of " + a.mint }),
  ]);
  reg.mints[a.mint] = { devnetMint: mint.address, symbol: md.symbol, issuer: a.issuer, coingeckoId: a.coingeckoId, decimals: a.onchain.decimals, sigs: [sig1, sig2] };
  save();
  await sleep(800);
  console.log(`${md.symbol.padEnd(8)} ${a.mint} -> ${mint.address}`);
}
console.log("done", Object.keys(reg.mints).length);
