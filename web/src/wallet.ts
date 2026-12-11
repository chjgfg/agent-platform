import { request } from './api';
import type { Principal, Session } from './api';
import { Transaction } from '@solana/web3.js';

// 钱包适配与页面分开。首版使用 Phantom 桌面注入接口，后续钱包在这里增加适配。
type PublicKey = { toString(): string };
type MessageWallet = {
  connect(): Promise<{ publicKey: PublicKey }>;
  signMessage(message: Uint8Array, display: 'utf8'): Promise<{ signature: Uint8Array; publicKey: PublicKey }>;
  signTransaction(transaction: Transaction): Promise<Transaction>;
};

function phantomWallet(): MessageWallet {
  const browser = window as Window & { phantom?: { solana?: MessageWallet } };
  const wallet = browser.phantom?.solana;
  if (!wallet) throw new Error('未检测到 Phantom 钱包扩展，请先准备钱包环境');
  return wallet;
}

export async function connectWalletAddress(): Promise<string> {
  return (await phantomWallet().connect()).publicKey.toString();
}

// 钱包确认与广播分开，签名后的消息必须与服务端准备的消息逐字一致。
export async function signPreparedTransaction(base64: string, expectedSigner: string, expectedProgram: string): Promise<string> {
  const wallet = phantomWallet();
  if ((await wallet.connect()).publicKey.toString() !== expectedSigner) throw new Error('当前钱包与交易签名者不一致');
  const transaction = Transaction.from(Uint8Array.from(atob(base64), char => char.charCodeAt(0)));
  if (transaction.signatures.length !== 1 || transaction.feePayer?.toString() !== expectedSigner
    || transaction.signatures[0].publicKey.toString() !== expectedSigner || transaction.instructions.length !== 1) {
    throw new Error('交易的付款钱包、签名者或指令数量不符合约定');
  }
  if (transaction.instructions[0].programId.toString() !== expectedProgram) throw new Error('交易程序与冻结资金条款不同');
  const original = transaction.serializeMessage();
  const signed = await wallet.signTransaction(transaction);
  const actual = signed.serializeMessage();
  if (original.length !== actual.length || original.some((byte,index) => byte !== actual[index]) || !signed.verifySignatures()) {
    throw new Error('钱包返回的交易消息或签名无效');
  }
  return btoa(String.fromCharCode(...signed.serialize()));
}

export async function signInWithWallet(): Promise<Session> {
  const wallet = phantomWallet();
  const connected = await wallet.connect();
  const address = connected.publicKey.toString();
  const challenge = await request<{ challenge_id: string; message: string; network: string; expires_at_unix: string }>(
    '', '/auth/wallet/challenge', 'POST', { wallet_address: address },
  );
  // 拒绝与当前页面不同来源、不同钱包的消息，防止把其他站点登录请求交给用户签。
  const lines = challenge.message.split('\n');
  if (lines[0] !== 'Agent Platform Login v1' || !lines.includes(`Origin: ${window.location.origin}`)
    || !lines.includes(`Wallet: ${address}`) || !lines.includes(`Challenge: ${challenge.challenge_id}`)
    || !lines.includes(`Network: ${challenge.network}`) || !lines.includes(`Expires-At-Unix: ${challenge.expires_at_unix}`)) {
    throw new Error('登录消息与当前页面或钱包不一致');
  }
  const expires = Number(challenge.expires_at_unix);
  if (!Number.isSafeInteger(expires) || expires <= Date.now() / 1000 || expires > Date.now() / 1000 + 330) {
    throw new Error('登录挑战已过期或有效期异常，请重新登录');
  }
  const signed = await wallet.signMessage(new TextEncoder().encode(challenge.message), 'utf8');
  if (signed.publicKey.toString() !== address || signed.signature.length !== 64) {
    throw new Error('签名期间钱包账户发生变化，请重新登录');
  }
  const signature_base64 = btoa(String.fromCharCode(...signed.signature));
  const login = await request<{ token: string; user_id: string; expires_in_seconds: number }>(
    '', '/auth/wallet/login', 'POST', { challenge_id: challenge.challenge_id, signature_base64 },
  );
  const principal = await request<Principal>(login.token, '/auth/me');
  return { token: login.token, principal };
}
