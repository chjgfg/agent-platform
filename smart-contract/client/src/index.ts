import { AnchorProvider, BN, Program } from '@coral-xyz/anchor';
import type { Idl, Wallet } from '@coral-xyz/anchor';
import { PublicKey, SystemProgram, SYSVAR_CLOCK_PUBKEY, SYSVAR_RENT_PUBKEY, Transaction } from '@solana/web3.js';
import type { Connection, TransactionInstruction } from '@solana/web3.js';

// 固定传统 SPL Token Program；不让调用方把 Token-2022 当作同一种资金语义。
const TOKEN_PROGRAM = new PublicKey('TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA');
const UPGRADEABLE_LOADER = new PublicKey('BPFLoaderUpgradeab1e11111111111111111111111');
const seed = (text: string) => new TextEncoder().encode(text);
export type Addresses = { escrow: PublicKey; vault: PublicKey; identity: PublicKey; config: PublicKey };
export type Milestone = { beneficiary: string; amount: string };
export type TaskTerms = { taskHash: Uint8Array; termsHash: Uint8Array; reviewer: string; arbitrator: string;
  deadline: number; reviewDeadline: number; disputeDeadline: number; arbitrationDeadline: number; milestones: Milestone[] };

export class EscrowClient {
  private program: Program;
  constructor(private connection: Connection, wallet: Wallet, idl: Idl, expectedProgram: PublicKey) {
    // IDL 必须来自当前构建，程序地址仍与环境锁定值核对，不能只相信网页拿到的 JSON。
    if (idl.address !== expectedProgram.toBase58()) throw new Error('IDL 与当前环境的 Program ID 不一致');
    this.program = new Program(idl, new AnchorProvider(connection, wallet, { commitment: 'finalized' }));
  }

  addresses(publisher: PublicKey, taskHash: Uint8Array): Addresses {
    if (taskHash.length !== 32) throw new Error('任务摘要必须是 32 字节');
    const program = this.program.programId;
    const [escrow] = PublicKey.findProgramAddressSync([seed('escrow'), publisher.toBytes(), taskHash], program);
    const [vault] = PublicKey.findProgramAddressSync([seed('vault'), escrow.toBytes()], program);
    const [identity] = PublicKey.findProgramAddressSync([seed('identity'), publisher.toBytes(), taskHash], program);
    const [config] = PublicKey.findProgramAddressSync([seed('config')], program);
    return { escrow, vault, identity, config };
  }

  // 所有运维方法只构造指令，由部署者明确检查账户、签名并发送。
  async initializeConfig(authority: PublicKey, mint: PublicKey, upgradeDelaySeconds: number) {
    if (!Number.isSafeInteger(upgradeDelaySeconds) || upgradeDelaySeconds < 86400) throw new Error('升级延迟至少一天');
    const { config, programData } = this.governanceAddresses();
    return this.program.methods.initializeConfig(new BN(String(upgradeDelaySeconds))).accountsStrict({
      authority, config, mint, program: this.program.programId, programData, loader: UPGRADEABLE_LOADER, systemProgram: SystemProgram.programId,
    }).instruction();
  }

  async setNewTasksPaused(administrator: PublicKey, paused: boolean) {
    const { config } = this.governanceAddresses();
    const method = paused ? this.program.methods.pauseNewTasks() : this.program.methods.resumeNewTasks();
    return method.accountsStrict({ administrator, config }).instruction();
  }

  async authorizeUpgradeBuffer(administrator: PublicKey, buffer: PublicKey) {
    const { config } = this.governanceAddresses();
    return this.program.methods.authorizeUpgradeBuffer().accountsStrict({ administrator, config, buffer, loader: UPGRADEABLE_LOADER }).instruction();
  }

  async proposeUpgrade(administrator: PublicKey, buffer: PublicKey) {
    const { config } = this.governanceAddresses();
    return this.program.methods.proposeUpgrade().accountsStrict({ administrator, config, buffer }).instruction();
  }

  async executeUpgrade(buffer: PublicKey, spill: PublicKey) {
    const { config, programData } = this.governanceAddresses();
    return this.program.methods.executeUpgrade().accountsStrict({ config, program: this.program.programId, programData, buffer, spill,
      loader: UPGRADEABLE_LOADER, rent: SYSVAR_RENT_PUBKEY, clock: SYSVAR_CLOCK_PUBKEY }).instruction();
  }

  private governanceAddresses() {
    const [config] = PublicKey.findProgramAddressSync([seed('config')], this.program.programId);
    const [programData] = PublicKey.findProgramAddressSync([this.program.programId.toBytes()], UPGRADEABLE_LOADER);
    return { config, programData };
  }

  async createTask(publisher: PublicKey, mint: PublicKey, terms: TaskTerms): Promise<TransactionInstruction> {
    if (terms.termsHash.length !== 32 || terms.milestones.length < 1 || terms.milestones.length > 8) throw new Error('任务条款或里程碑数量无效');
    const addresses = this.addresses(publisher, terms.taskHash);
    return this.program.methods.createTask({ taskHash: Array.from(terms.taskHash), termsHash: Array.from(terms.termsHash), ruleVersion: 1,
      reviewer: new PublicKey(terms.reviewer), arbitrator: new PublicKey(terms.arbitrator),
      deadline: unix(terms.deadline), reviewDeadline: unix(terms.reviewDeadline), disputeDeadline: unix(terms.disputeDeadline),
      arbitrationDeadline: unix(terms.arbitrationDeadline),
      milestones: terms.milestones.map(milestone => ({ beneficiary: new PublicKey(milestone.beneficiary), amount: amount(milestone.amount) })),
    }).accountsStrict({ ...addresses, publisher, mint, tokenProgram: TOKEN_PROGRAM, systemProgram: SystemProgram.programId }).instruction();
  }

  async fundTask(publisher: PublicKey, taskHash: Uint8Array, mint: PublicKey, source: PublicKey): Promise<TransactionInstruction> {
    const { escrow, vault } = this.addresses(publisher, taskHash);
    return this.program.methods.fundTask().accountsStrict({ publisher, escrow, vault, mint, source, tokenProgram: TOKEN_PROGRAM }).instruction();
  }

  async operate(action: 'acceptTask'|'lockPlan'|'triggerTimeout'|'cancelBeforeFunding', publisher: PublicKey, taskHash: Uint8Array, actor: PublicKey) {
    const { escrow } = this.addresses(publisher, taskHash);
    return this.program.methods[action]().accountsStrict({ escrow, actor }).instruction();
  }

  async submitMilestone(publisher: PublicKey, taskHash: Uint8Array, actor: PublicKey, index: number, artifactHash: Uint8Array) {
    milestoneIndex(index); if (artifactHash.length !== 32) throw new Error('交付物摘要无效');
    const { escrow } = this.addresses(publisher, taskHash);
    return this.program.methods.submitMilestone(index,Array.from(artifactHash)).accountsStrict({ escrow,actor }).instruction();
  }

  async reviewMilestone(action: 'approveMilestone'|'requestRevision', publisher: PublicKey, taskHash: Uint8Array, actor: PublicKey,index: number) {
    milestoneIndex(index); const { escrow } = this.addresses(publisher,taskHash);
    return this.program.methods[action](index).accountsStrict({ escrow,actor }).instruction();
  }

  async openDispute(publisher:PublicKey,taskHash:Uint8Array,actor:PublicKey,evidenceHash:Uint8Array) {
    if(evidenceHash.length!==32) throw new Error('争议证据摘要无效');
    const {escrow}=this.addresses(publisher,taskHash);
    return this.program.methods.openDispute(Array.from(evidenceHash)).accountsStrict({escrow,actor}).instruction();
  }

  async resolveDispute(publisher:PublicKey,taskHash:Uint8Array,actor:PublicKey,awards:string[],resolutionHash:Uint8Array) {
    if(resolutionHash.length!==32) throw new Error('裁决摘要无效');
    const {escrow}=this.addresses(publisher,taskHash);
    return this.program.methods.resolveDispute(awards.map(amount),Array.from(resolutionHash)).accountsStrict({escrow,actor}).instruction();
  }

  async payout(action:'claimMilestone'|'requestRefund',publisher:PublicKey,taskHash:Uint8Array,actor:PublicKey,mint:PublicKey,destination:PublicKey,index?:number) {
    const {escrow,vault}=this.addresses(publisher,taskHash);
    if(action==='claimMilestone') {
      if(index===undefined) throw new Error('领取必须指定里程碑');milestoneIndex(index);
      return this.program.methods.claimMilestone(index).accountsStrict({escrow,vault,actor,mint,destination,tokenProgram:TOKEN_PROGRAM}).instruction();
    }
    return this.program.methods.requestRefund().accountsStrict({escrow,vault,actor,mint,destination,tokenProgram:TOKEN_PROGRAM}).instruction();
  }

  async closeTask(publisher:PublicKey,taskHash:Uint8Array,mint:PublicKey,destination:PublicKey) {
    const {escrow,vault}=this.addresses(publisher,taskHash);
    return this.program.methods.closeTask().accountsStrict({escrow,vault,publisher,mint,destination,tokenProgram:TOKEN_PROGRAM}).instruction();
  }

  async transaction(payer:PublicKey,instructions:TransactionInstruction[]) {
    const latest=await this.connection.getLatestBlockhash('finalized');
    const transaction=new Transaction({feePayer:payer,...latest});
    transaction.add(...instructions);
    // 这里只构造交易，签名与提交由用户钱包在确认条款后执行。
    return {transaction,blockhash:latest.blockhash,lastValidBlockHeight:latest.lastValidBlockHeight};
  }
}

function amount(value:string):BN {
  if(!/^(0|[1-9][0-9]*)$/.test(value) || BigInt(value)>18446744073709551615n) throw new Error('金额须为 u64 最小单位整数');
  return new BN(value);
}
function unix(value:number):BN { if(!Number.isSafeInteger(value)||value<0) throw new Error('截止时间无效');return new BN(String(value)); }
function milestoneIndex(value:number) {if(!Number.isInteger(value)||value<0||value>=8) throw new Error('里程碑索引无效');}

// 升级治理常量供运维面板展示；初始化指令会显式把升级权限交给配置 PDA。
export const upgradeSysvars={clock:SYSVAR_CLOCK_PUBKEY,rent:SYSVAR_RENT_PUBKEY};
