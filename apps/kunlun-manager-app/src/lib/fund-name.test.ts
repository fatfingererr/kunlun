import { describe, expect, it } from 'vitest'
import {
  MAX_FUND_NAME_WIDTH,
  displayWidth,
  fundHeadingName,
  fundLabel,
  fundNameProblem,
} from './fund-name'

describe('fund names', () => {
  it('counts Chinese, Japanese, Korean and full-width characters twice', () => {
    expect(displayWidth('A001')).toBe(4)
    expect(displayWidth('昆仑一号')).toBe(8)
    expect(displayWidth('崑崙壹號')).toBe(8)
    expect(displayWidth('Kunlun 一号')).toBe(11)
    expect(displayWidth('ＡＢ')).toBe(4)
    expect(displayWidth('　')).toBe(2)
    expect(displayWidth('𠀀')).toBe(2)
    expect(displayWidth('')).toBe(0)
  })

  it('takes 12 Chinese characters or 24 Latin letters', () => {
    expect(MAX_FUND_NAME_WIDTH).toBe(24)
    expect(fundNameProblem('昆仑价值成长一号基金十二')).toBeNull()
    expect(fundNameProblem('崑崙價值成長壹號基金十二')).toBeNull()
    expect(fundNameProblem('昆仑价值成长一号基金十二三')).toBe('tooWide')
    expect(fundNameProblem('Kunlun Value Growth Fund')).toBeNull()
    expect(fundNameProblem('Kunlun Value Growth Fund1')).toBe('tooWide')
    expect(fundNameProblem('  ')).toBe('empty')
    expect(fundNameProblem('　')).toBe('empty')
  })

  it('shows a fund as its name and code', () => {
    expect(fundLabel('A001', 'A0001')).toBe('A0001 (A001)')
    expect(fundLabel('A001', '昆仑一号')).toBe('昆仑一号 (A001)')
    expect(fundLabel('A001', 'A001')).toBe('A001')
    expect(fundLabel('A001', '')).toBe('A001')
    expect(fundLabel('A001')).toBe('A001')
  })

  it('gives a heading the name without its own trailing 基金', () => {
    expect(fundHeadingName('A001', '新手村')).toBe('新手村')
    expect(fundHeadingName('A001', ' 新手村基金 ')).toBe('新手村')
    expect(fundHeadingName('A001', '基金')).toBe('基金')
    expect(fundHeadingName('A001', 'A001')).toBeNull()
    expect(fundHeadingName('A001', '')).toBeNull()
    expect(fundHeadingName('A001')).toBeNull()
  })
})
