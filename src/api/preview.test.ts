import { describe, expect, it, vi } from 'vitest';
import { invokeWithPreview } from './preview';

const tauri = vi.hoisted(() => {
  const channel = { onmessage: (_message: unknown) => {} };
  return { channel, invoke: vi.fn() };
});

vi.mock('@tauri-apps/api/core', () => ({
  Channel: class {
    get onmessage() { return tauri.channel.onmessage; }
    set onmessage(handler: (message: unknown) => void) { tauri.channel.onmessage = handler; }
  },
  invoke: tauri.invoke,
}));

describe('生成预览', () => {
  it('命令结束后仍接收表格，忽略迟到的预览文本', async () => {
    const result = { wikitext: '最终版本' };
    const onData = vi.fn();
    const onPreview = vi.fn();
    tauri.invoke.mockResolvedValueOnce(result);
    const pending = invokeWithPreview<{ wikitext: string; data?: string[] }, typeof result>(
      'generate_work', { workId: 1 }, { onData, onPreview },
    );

    tauri.channel.onmessage({ wikitext: '首版' });
    await expect(pending).resolves.toEqual(result);
    tauri.channel.onmessage({ wikitext: '迟到的首版', data: ['制作人员'] });

    expect(onData).toHaveBeenCalledExactlyOnceWith(['制作人员']);
    expect(onPreview).toHaveBeenCalledExactlyOnceWith('首版', false);
  });
});
