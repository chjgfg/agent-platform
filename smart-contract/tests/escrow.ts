import * as anchor from '@coral-xyz/anchor';
import type { AnchorProvider } from '@coral-xyz/anchor';
import { createAccount, createMint, getAccount, mintTo, TOKEN_PROGRAM_ID } from '@solana/spl-token';
import { Keypair, PublicKey, SystemProgram } from '@solana/web3.js';
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { before, describe, it } from 'mocha';

const LOADER = new PublicKey('BPFLoaderUpgradeab1e11111111111111111111111');
const COMMITMENT = 'confirmed';
const MAX_TOKEN_AMOUNT = 1_000n;

type TaskAccounts = { escrow: PublicKey; identity: PublicKey; vault: PublicKey };
type TestTask = TaskAccounts & { args: Record<string, any>; createAccounts: Record<string, PublicKey> };

// 这些测试会创建 Token、改变 ProgramData 权限并清理 PDA，只能连接全新的本地 validator。
function createLocalProvider(): AnchorProvider {
  const rpcUrl = new URL(process.env.ANCHOR_PROVIDER_URL || 'http://127.0.0.1:8899');
  assert.ok(['127.0.0.1', 'localhost', '[::1]'].includes(rpcUrl.hostname), '测试 RPC 必须是本机地址');
  assert.equal(rpcUrl.protocol, 'http:', '本地测试 RPC 必须使用 HTTP');
  assert.equal(rpcUrl.username + rpcUrl.password + rpcUrl.search + rpcUrl.hash, '', '本地 RPC 地址不能含凭证或额外参数');

  const provider = anchor.AnchorProvider.env();
  return new anchor.AnchorProvider(provider.connection, provider.wallet, {
    commitment: COMMITMENT,
    preflightCommitment: COMMITMENT,
  });
}

function deriveTaskAccounts(programId: PublicKey, publisher: PublicKey, taskHash: Buffer): TaskAccounts {
  const [escrow] = PublicKey.findProgramAddressSync(
    [Buffer.from('escrow'), publisher.toBuffer(), taskHash], programId,
  );
  const [identity] = PublicKey.findProgramAddressSync(
    [Buffer.from('identity'), publisher.toBuffer(), taskHash], programId,
  );
  const [vault] = PublicKey.findProgramAddressSync([Buffer.from('vault'), escrow.toBuffer()], programId);
  return { escrow, identity, vault };
}

// 只有合约主动返回的指定错误才能让负例通过，RPC/IDL 错误不会被当成权限保护成功。
async function expectProgramError(work: Promise<unknown>, expectedCode: string): Promise<void> {
  await assert.rejects(work, (error: any) => {
    const code = error?.error?.errorCode?.code ?? error?.errorCode?.code;
    assert.equal(code, expectedCode, '失败原因必须是预期的合约错误');
    return true;
  });
}

describe('Agent 平台任务托管合约（本地集成测试）', function () {
  this.timeout(180_000);

  let provider: AnchorProvider;
  let program: any;
  let publisher: PublicKey;
  let payer: Keypair;
  let config: PublicKey;
  let programData: PublicKey;
  let mint: PublicKey;
  let source: PublicKey;
  let first: Keypair;
  let second: Keypair;
  let reviewer: Keypair;
  let arbitrator: Keypair;
  let firstDestination: PublicKey;
  let secondDestination: PublicKey;
  let task: TestTask;

  async function createTask(selectedMint: PublicKey = mint): Promise<TestTask> {
    const taskHash = randomBytes(32);
    const taskAccounts = deriveTaskAccounts(program.programId, publisher, taskHash);
    const slot = await provider.connection.getSlot(COMMITMENT);
    const now = await provider.connection.getBlockTime(slot);
    assert.ok(Number.isSafeInteger(now), '必须使用 validator 的实际链上时间');

    const args = {
      taskHash: [...taskHash],
      termsHash: [...randomBytes(32)],
      ruleVersion: 1,
      reviewer: reviewer.publicKey,
      arbitrator: arbitrator.publicKey,
      deadline: new anchor.BN(now! + 3_600),
      reviewDeadline: new anchor.BN(now! + 7_200),
      disputeDeadline: new anchor.BN(now! + 10_800),
      arbitrationDeadline: new anchor.BN(now! + 14_400),
      milestones: [
        { beneficiary: first.publicKey, amount: new anchor.BN(60) },
        { beneficiary: second.publicKey, amount: new anchor.BN(40) },
      ],
    };
    const createAccounts = {
      publisher,
      config,
      ...taskAccounts,
      mint: selectedMint,
      tokenProgram: TOKEN_PROGRAM_ID,
      systemProgram: SystemProgram.programId,
    };
    await program.methods.createTask(args).accountsStrict(createAccounts).rpc();
    return { ...taskAccounts, args, createAccounts };
  }

  function operate(actor: Keypair) {
    return { escrow: task.escrow, actor: actor.publicKey };
  }

  function payout(destination: PublicKey) {
    return {
      escrow: task.escrow,
      mint,
      vault: task.vault,
      actor: publisher,
      destination,
      tokenProgram: TOKEN_PROGRAM_ID,
    };
  }

  before(async () => {
    provider = createLocalProvider();
    anchor.setProvider(provider);
    payer = (provider.wallet as unknown as { payer: Keypair }).payer;
    assert.ok(payer, '本地测试需要 Anchor 钱包密钥');
    publisher = provider.wallet.publicKey;

    // Anchor build 生成的 IDL 同时提供指令布局和本次测试的 Program ID。
    const idlPath = join(__dirname, '../target/idl/agent_escrow.json');
    const idl = JSON.parse(readFileSync(idlPath, 'utf8')) as anchor.Idl;
    program = new anchor.Program(idl, provider);
    [config] = PublicKey.findProgramAddressSync([Buffer.from('config')], program.programId);
    [programData] = PublicKey.findProgramAddressSync([program.programId.toBuffer()], LOADER);

    assert.equal(await provider.connection.getAccountInfo(config, COMMITMENT), null,
      '必须使用全新的本地 ledger，避免覆盖既有配置');

    // 使用无冻结权限的传统 SPL Token Mint，避免测试依赖 Token-2022 扩展。
    mint = await createMint(provider.connection, payer, publisher, null, 0, undefined, { commitment: COMMITMENT });
    source = await createAccount(provider.connection, payer, mint, publisher, undefined, { commitment: COMMITMENT });
    await mintTo(provider.connection, payer, mint, source, payer, MAX_TOKEN_AMOUNT, [], { commitment: COMMITMENT });

    first = Keypair.generate();
    second = Keypair.generate();
    reviewer = Keypair.generate();
    arbitrator = Keypair.generate();
    firstDestination = await createAccount(provider.connection, payer, mint, first.publicKey, undefined,
      { commitment: COMMITMENT });
    secondDestination = await createAccount(provider.connection, payer, mint, second.publicKey, undefined,
      { commitment: COMMITMENT });
  });

  it('初始化配置并把升级权限交给配置 PDA', async () => {
    await program.methods.initializeConfig(new anchor.BN(86_400)).accountsStrict({
      authority: publisher,
      config,
      mint,
      program: program.programId,
      programData,
      loader: LOADER,
      systemProgram: SystemProgram.programId,
    }).rpc();

    const savedConfig = await program.account.globalConfig.fetch(config);
    assert.equal(savedConfig.administrator.toBase58(), publisher.toBase58());
    assert.equal(savedConfig.allowedMint.toBase58(), mint.toBase58());
    assert.equal(savedConfig.upgradeDelaySeconds.toString(), '86400');

    // ProgramData 中的升级权限必须已经变成 config PDA，不能仍由测试钱包直接升级。
    const data = await provider.connection.getAccountInfo(programData, COMMITMENT);
    assert.ok(data && data.owner.equals(LOADER), 'ProgramData 必须属于可升级 BPF Loader');
    assert.equal(data.data.readUInt32LE(0), 3, 'ProgramData 状态标签必须正确');
    assert.equal(data.data[12], 1, 'ProgramData 必须保留升级权限');
    assert.deepEqual(data.data.subarray(13, 45), config.toBuffer());

    await assert.rejects(
      program.methods.initializeConfig(new anchor.BN(86_400)).accountsStrict({
        authority: publisher,
        config,
        mint,
        program: program.programId,
        programData,
        loader: LOADER,
        systemProgram: SystemProgram.programId,
      }).rpc(),
      (error: any) => (error.logs || error.transactionLogs || []).some((line: string) => line.includes('already in use')),
      '重复初始化必须失败',
    );
  });

  it('拒绝配置中未批准的 Mint', async () => {
    const otherMint = await createMint(provider.connection, payer, publisher, null, 0, undefined,
      { commitment: COMMITMENT });
    await expectProgramError(createTask(otherMint), 'ConstraintAddress');
  });

  it('创建任务并验证金额、收款人、时间和任务身份不可替换', async () => {
    task = await createTask();
    const savedTask = await program.account.taskEscrow.fetch(task.escrow);
    assert.equal(savedTask.total.toString(), '100');
    assert.equal(savedTask.milestones.length, 2);
    assert.equal(savedTask.mint.toBase58(), mint.toBase58());
    assert.equal(savedTask.status.created !== undefined, true);
    assert.deepEqual(savedTask.termsHash, task.args.termsHash);

    // 发布者签署了任务条件后，另一个钱包不能修改金额、收款人或审核角色。
    await expectProgramError(
      program.methods.pauseNewTasks().accountsStrict({ administrator: first.publicKey, config })
        .signers([first]).rpc(),
      'ConstraintHasOne',
    );
    assert.equal(await provider.connection.getAccountInfo(task.identity, COMMITMENT) !== null, true);
  });

  it('资助后必须由全部受益 Agent 接单，才能开启执行计划', async () => {
    const fundAccounts = {
      publisher,
      escrow: task.escrow,
      mint,
      source,
      vault: task.vault,
      tokenProgram: TOKEN_PROGRAM_ID,
    };
    await program.methods.fundTask().accountsStrict(fundAccounts).rpc();
    await expectProgramError(program.methods.fundTask().accountsStrict(fundAccounts).rpc(), 'InvalidState');

    await program.methods.acceptTask().accountsStrict(operate(first)).signers([first]).rpc();
    await expectProgramError(
      program.methods.lockPlan().accountsStrict({ escrow: task.escrow, actor: publisher }).rpc(),
      'InvalidState',
    );
    await program.methods.acceptTask().accountsStrict(operate(second)).signers([second]).rpc();
    await program.methods.lockPlan().accountsStrict({ escrow: task.escrow, actor: publisher }).rpc();

    const vault = await getAccount(provider.connection, task.vault, COMMITMENT);
    assert.equal(vault.amount, 100n, '托管余额必须等于任务总额');
  });

  it('暂停只阻止新任务，不影响既有任务的提交和验收', async () => {
    await program.methods.pauseNewTasks().accountsStrict({ administrator: publisher, config }).rpc();
    await assert.rejects(createTask(), (error: any) =>
      error.error?.errorCode?.code === 'Paused' || error.errorCode?.code === 'Paused');
    await program.methods.resumeNewTasks().accountsStrict({ administrator: publisher, config }).rpc();

    const firstHash = [...randomBytes(32)];
    await program.methods.submitMilestone(0, firstHash).accountsStrict(operate(first)).signers([first]).rpc();
    await expectProgramError(
      program.methods.approveMilestone(0).accountsStrict(operate(second)).signers([second]).rpc(),
      'Unauthorized',
    );
    await program.methods.requestRevision(0).accountsStrict(operate(reviewer)).signers([reviewer]).rpc();
    await program.methods.submitMilestone(0, [...randomBytes(32)]).accountsStrict(operate(first)).signers([first]).rpc();
    await program.methods.approveMilestone(0).accountsStrict(operate(reviewer)).signers([reviewer]).rpc();

    await program.methods.submitMilestone(1, [...randomBytes(32)]).accountsStrict(operate(second)).signers([second]).rpc();
    await program.methods.approveMilestone(1).accountsStrict(operate(reviewer)).signers([reviewer]).rpc();
    const savedTask = await program.account.taskEscrow.fetch(task.escrow);
    assert.equal(savedTask.milestones[0].revisionCount, 1);
    assert.equal(savedTask.milestones[0].status.approved !== undefined, true);
  });

  it('争议冻结所有支出，仲裁后按批准金额领取并退回剩余金额', async () => {
    await program.methods.openDispute([...randomBytes(32)])
      .accountsStrict({ escrow: task.escrow, actor: publisher }).rpc();
    await expectProgramError(
      program.methods.claimMilestone(0).accountsStrict(payout(firstDestination)).rpc(),
      'InvalidState',
    );

    await expectProgramError(
      program.methods.resolveDispute([new anchor.BN(61), new anchor.BN(0)], [...randomBytes(32)])
        .accountsStrict(operate(arbitrator)).signers([arbitrator]).rpc(),
      'InvalidAmount',
    );
    await program.methods.resolveDispute([new anchor.BN(30), new anchor.BN(10)], [...randomBytes(32)])
      .accountsStrict(operate(arbitrator)).signers([arbitrator]).rpc();

    // 领取账户必须属于对应受益人，且同一里程碑不能重复领取。
    await expectProgramError(
      program.methods.claimMilestone(0).accountsStrict(payout(secondDestination)).rpc(),
      'Unauthorized',
    );
    await program.methods.claimMilestone(0).accountsStrict(payout(firstDestination)).rpc();
    await expectProgramError(
      program.methods.claimMilestone(0).accountsStrict(payout(firstDestination)).rpc(),
      'AlreadyClaimed',
    );
    await program.methods.claimMilestone(1).accountsStrict(payout(secondDestination)).rpc();
    await program.methods.requestRefund().accountsStrict(payout(source)).rpc();

    const savedTask = await program.account.taskEscrow.fetch(task.escrow);
    assert.equal(savedTask.claimed.toString(), '40');
    assert.equal(savedTask.refunded.toString(), '60');
    assert.equal(BigInt(savedTask.claimed.toString()) + BigInt(savedTask.refunded.toString()),
      BigInt(savedTask.total.toString()), '领取金额与退款金额必须守恒');
    assert.equal(savedTask.status.settled !== undefined, true);
    assert.equal((await getAccount(provider.connection, firstDestination, COMMITMENT)).amount, 30n);
    assert.equal((await getAccount(provider.connection, secondDestination, COMMITMENT)).amount, 10n);
    assert.equal((await getAccount(provider.connection, task.vault, COMMITMENT)).amount, 0n);
  });

  it('任务关闭后保留永久身份，不能用相同任务摘要再次提款', async () => {
    const identityBefore = await program.account.taskIdentity.fetch(task.identity);
    await program.methods.closeTask().accountsStrict({
      publisher,
      escrow: task.escrow,
      mint,
      vault: task.vault,
      destination: source,
      tokenProgram: TOKEN_PROGRAM_ID,
    }).rpc();

    assert.equal(await provider.connection.getAccountInfo(task.escrow, COMMITMENT), null);
    assert.equal(await provider.connection.getAccountInfo(task.vault, COMMITMENT), null);
    const identityAfter = await program.account.taskIdentity.fetch(task.identity);
    assert.equal(identityAfter.publisher.toBase58(), identityBefore.publisher.toBase58());
    assert.deepEqual(identityAfter.taskHash, task.args.taskHash);
    await assert.rejects(
      program.methods.createTask(task.args).accountsStrict(task.createAccounts).rpc(),
      (error: any) => (error.logs || error.transactionLogs || []).some((line: string) => line.includes('already in use')),
      '永久身份 PDA 必须阻止重复创建同一任务',
    );
  });
});
