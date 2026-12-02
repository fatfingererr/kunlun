import { describe, expect, it } from 'vitest'
import { outsideGb2312 } from '@/lib/tasks'
import { en } from './en'
import dictionary from './error-codes.json'
import { isMessageKey, messages, translate } from './translate'
import { zhCN } from './zh-CN'

const placeholders = (s: string) =>
  [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort()

// Words no zh-CN text uses, separated by spaces: Taiwanese usage whose mainland word the texts
// use instead (设置, 导出, 文件, 连接, 加载, 备用, 消息, 列, 返回, 点击), 部位 (a position is
// 持仓), and 钱包 and 分行 (the bank is 银行, the fund 基金). The trading App and the client SDK
// check their texts against the same list.
const AVOIDED_WORDS =
  '设定 汇出 档案 连线 载入 备援 讯息 栏位 回传 点选 部位 钱包 分行'

describe('texts', () => {
  it('have the same keys in English and Simplified Chinese', () => {
    expect(Object.keys(zhCN).sort()).toEqual(Object.keys(en).sort())
    for (const [k, v] of Object.entries(zhCN)) {
      expect(v.trim(), k).not.toBe('')
    }
  })

  it('use the same placeholders in both languages', () => {
    for (const k of Object.keys(en) as (keyof typeof en)[]) {
      expect(placeholders(zhCN[k]), k).toEqual(placeholders(en[k]))
    }
  })

  it('fill placeholders and leave unknown ones', () => {
    expect(translate('en', 'pending.attempt', { n: 3 })).toBe('Attempt 3')
    expect(translate('zh-CN', 'pending.attempt', { n: 3 })).toBe('第 3 次')
    expect(translate('en', 'pending.attempt')).toBe('Attempt {n}')
    expect(messages['zh-CN']['nav.ledger']).toBe('账本')
  })

  it('name the drawdown columns of the PnL tables in GB2312', () => {
    const drawdown = {
      'pnl.mdd': ['Max drawdown', '最大回撤'],
      'pnl.mddTip': [
        'Largest fall of the P&L to date from its high ÷ deposits; a position starts again once it is back to zero',
        '至今盈亏自高点的最大回落 ÷ 初始资金；持仓行在归零后重新起算',
      ],
      'pnl.recovery': ['Recovery factor', '恢复因子'],
      'pnl.recoveryTip': [
        "P&L since the start day (a position: the round's P&L) ÷ max drawdown amount; 0.00 without a drawdown",
        '区间盈亏（持仓行为本轮盈亏）÷ 最大回撤金额；最大回撤为 0 时为 0.00',
      ],
    } as const
    for (const [k, [english, chinese]] of Object.entries(drawdown)) {
      const key = k as keyof typeof drawdown
      expect(isMessageKey(key), key).toBe(true)
      expect(en[key], key).toBe(english)
      expect(zhCN[key], key).toBe(chinese)
      expect(outsideGb2312(zhCN[key]), key).toEqual([])
    }
  })

  it('avoid the listed words in Simplified Chinese', () => {
    for (const word of AVOIDED_WORDS.split(' ')) {
      expect(
        Object.entries(zhCN).filter(([, v]) => v.includes(word)),
        word
      ).toEqual([])
      // The error texts too (codes, hints, reasons, kinds).
      expect(JSON.stringify(dictionary), word).not.toContain(word)
    }
  })

  it('say 当日 for the day in Simplified Chinese, never 今日', () => {
    expect(Object.values(zhCN).filter((v) => v.includes('今日'))).toEqual([])
    // The error texts too (codes, hints, reasons, kinds).
    expect(JSON.stringify(dictionary)).not.toContain('今日')
    expect([
      zhCN['board.dayPnl'],
      zhCN['board.unrealizedDay'],
      zhCN['board.realizedDay'],
      zhCN['dashboard.intraday'],
      zhCN['op.pnl.fund_board'],
      zhCN['board.chargesTip'],
    ]).toEqual([
      '当日盈亏',
      '当日未实现',
      '当日已实现',
      '当日盈亏走势',
      '基金当日盈亏',
      '– 当日手续费 – 当日税',
    ])
  })

  it('name every manager operation', () => {
    const ops = [
      'session.info',
      'session.change_password',
      'session.logout',
      'fund.list',
      'fund.get',
      'fund.create',
      'fund.update',
      'user.list',
      'user.get',
      'user.create',
      'user.update',
      'user.reset_password',
      'user.assign_fund',
      'user.unassign_fund',
      'account.list',
      'account.get',
      'account.create',
      'account.update',
      'account.reset_password',
      'account.close',
      'account.emergency_suspend',
      'bank.get',
      'bank.adjust',
      'bank.reverse',
      'transfer.allocate',
      'transfer.recall',
      'transfer.cancel',
      'transfer.list',
      'ledger.list',
      'ledger.get',
      'directory.status',
      'directory.publish',
      'directory.history',
      'pnl.fund',
      'pnl.accounts',
      'pnl.account_detail',
      'pnl.fund_board',
      'pnl.fund_days',
      'pnl.account_days',
      'store.status',
      'store.unblock',
      'audit.list',
      'calendar.status',
      'risk.list',
      'risk.get',
      'risk.set_limit',
      'risk.set_levels',
      'risk.reset',
      'risk.history',
      'task.list',
      'task.get',
      'task.create',
      'task.update',
      'task.remove',
      'task.history',
      'instrument.days',
      'instrument.list',
      'quote.fetch_status',
      'announcement.list',
    ]
    expect(ops).toHaveLength(59)
    for (const op of ops) expect(isMessageKey(`op.${op}`), op).toBe(true)
  })
})
