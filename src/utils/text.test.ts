import { describe, expect, it } from 'vitest';
import { isNumeric, resolveInputId } from '@/utils/text';

describe('isNumeric', () => {
  it('纯数字', () => {
    expect(isNumeric('123')).toBe(true);
  });

  it('两侧空格会被裁剪', () => {
    expect(isNumeric(' 123 ')).toBe(true);
  });

  it('空字符串不为数字', () => {
    expect(isNumeric('')).toBe(false);
  });

  it('含字母、小数、负号无效', () => {
    expect(isNumeric('12a')).toBe(false);
    expect(isNumeric('1.5')).toBe(false);
    expect(isNumeric('-1')).toBe(false);
  });
});

describe('resolveInputId', () => {
  it('已选项优先于输入内容', () => {
    expect(resolveInputId('1', 'abc')).toBe('1');
  });

  it('输入为纯数字时直接作为 id', () => {
    expect(resolveInputId(null, '123')).toBe('123');
  });

  it('输入带空格时裁剪后判断', () => {
    expect(resolveInputId(null, ' 123 ')).toBe('123');
  });

  it('输入非数字时返回 null', () => {
    expect(resolveInputId(null, 'abc')).toBe(null);
  });

  it('输入为空时返回 null', () => {
    expect(resolveInputId(null, '')).toBe(null);
  });
});
